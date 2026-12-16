use crate::{extract, types::*};
use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::{DateTime, Utc};
use globset::{Glob, GlobSet, GlobSetBuilder};
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, RwLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tantivy::{
    Index, IndexReader, IndexWriter, TantivyDocument, Term,
    collector::TopDocs,
    doc,
    query::{BooleanQuery, Occur, Query, QueryParser, TermSetQuery},
    schema::{
        Field, IndexRecordOption, STORED, STRING, Schema, TextFieldIndexing, TextOptions, Value,
    },
    tokenizer::{LowerCaser, TextAnalyzer},
};
use usearch::{Index as VectorIndex, IndexOptions, MetricKind, ScalarKind};
use walkdir::{DirEntry, WalkDir};

fn lock<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>> {
    mutex.lock().map_err(|_| anyhow!("索引状态锁不可用"))
}

fn now() -> String {
    Utc::now().to_rfc3339()
}
fn stable_id(value: &str) -> String {
    blake3::hash(value.as_bytes()).to_hex().to_string()
}

struct TextIndex {
    index: Index,
    writer: IndexWriter,
    reader: IndexReader,
    document_id: Field,
    chunk_id: Field,
    root_id: Field,
    extension: Field,
    title: Field,
    path: Field,
    text: Field,
}

impl TextIndex {
    fn open(directory: &Path) -> Result<Self> {
        fs::create_dir_all(directory)?;
        let mut schema = Schema::builder();
        let document_id = schema.add_text_field("document_id", STRING);
        let chunk_id = schema.add_text_field("chunk_id", STRING | STORED);
        let root_id = schema.add_text_field("root_id", STRING);
        let extension = schema.add_text_field("extension", STRING);
        let options = TextOptions::default().set_indexing_options(
            TextFieldIndexing::default()
                .set_tokenizer("chinese")
                .set_index_option(IndexRecordOption::WithFreqsAndPositions),
        );
        let title = schema.add_text_field("title", options.clone());
        let path = schema.add_text_field("path", options.clone());
        let text = schema.add_text_field("text", options);
        let schema = schema.build();
        let index = if directory.join("meta.json").exists() {
            let index = Index::open_in_dir(directory).context("无法打开全文索引")?;
            if index.schema() != schema {
                bail!("全文索引格式不兼容");
            }
            index
        } else {
            Index::create_in_dir(directory, schema).context("无法创建全文索引")?
        };
        index.tokenizers().register(
            "chinese",
            TextAnalyzer::builder(tantivy_jieba::JiebaTokenizer::with_search_mode(true))
                .filter(LowerCaser)
                .build(),
        );
        // All index updates publish a new reader snapshot synchronously in commit().
        let reader: IndexReader = index
            .reader_builder()
            .reload_policy(tantivy::ReloadPolicy::Manual)
            .try_into()
            .context("无法创建全文索引读取器")?;
        let writer = index
            .writer_with_num_threads(2, 32_000_000)
            .context("无法创建全文索引写入器")?;
        Ok(Self {
            index,
            reader,
            writer,
            document_id,
            chunk_id,
            root_id,
            extension,
            title,
            path,
            text,
        })
    }

    fn add(&mut self, hit: &SearchHit) -> Result<()> {
        self.writer.add_document(tantivy::doc!(
            self.document_id => hit.document_id.clone(), self.chunk_id => hit.chunk_id.clone(),
            self.root_id => hit.root_id.clone(), self.extension => hit.extension.clone(),
            self.title => hit.title.clone(), self.path => hit.path.clone(), self.text => hit.text.clone(),
        ))?;
        Ok(())
    }

    fn delete_document(&mut self, id: &str) {
        self.writer
            .delete_term(Term::from_field_text(self.document_id, id));
    }

    fn commit(&mut self) -> Result<()> {
        self.writer.commit().context("无法提交全文索引")?;
        self.reader.reload().context("无法刷新全文索引读取器")?;
        Ok(())
    }
}

struct VectorCache {
    index: VectorIndex,
    dimensions: usize,
}

struct IndexingGuard<'a>(&'a AtomicBool);

impl Drop for IndexingGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(crate) struct EmbeddingBatch {
    pub(crate) cursor: i64,
    pub(crate) rows: Vec<(String, String)>,
}

pub(crate) struct RootRegistration {
    pub(crate) id: String,
    pub(crate) path: String,
    pub(crate) watch: bool,
}

fn initialize_index_counts(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    let initialized: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM meta WHERE key='index-counts-v1')",
        [],
        |row| row.get(0),
    )?;
    if !initialized {
        tx.execute_batch(include_str!("index_counts.sql"))?;
        tx.execute(
            "INSERT INTO meta(key,value) VALUES('index-counts-v1','1')",
            [],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn index_count(db: &Connection, kind: &str, scope: &str) -> rusqlite::Result<i64> {
    db.query_row(
        "SELECT COALESCE((SELECT value FROM index_counts WHERE kind=?1 AND scope=?2),0)",
        params![kind, scope],
        |row| row.get(0),
    )
}

const DIRECTORY_SNAPSHOT_TTL: Duration = Duration::from_secs(300);
const DIRECTORY_SNAPSHOT_BYTES: usize = 128 * 1024 * 1024;
const DIRECTORY_SNAPSHOT_LIMIT: usize = 16;

#[derive(Debug)]
pub(crate) struct DirectorySnapshotExpired;

impl std::fmt::Display for DirectorySnapshotExpired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("目录分页记录已失效，请重新读取目录")
    }
}

impl std::error::Error for DirectorySnapshotExpired {}

#[derive(Debug)]
pub(crate) struct DocumentRevisionChanged;

impl std::fmt::Display for DocumentRevisionChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("文档正文已更新，请从第一页重新读取")
    }
}

impl std::error::Error for DocumentRevisionChanged {}

struct DirectorySnapshot {
    listing: DirectoryListing,
    root_path: PathBuf,
    access: Arc<AtomicBool>,
    bytes: usize,
    last_used: Instant,
}

impl DirectorySnapshot {
    fn valid(&self) -> bool {
        self.access.load(Ordering::Acquire) && self.last_used.elapsed() < DIRECTORY_SNAPSHOT_TTL
    }
}

fn directory_page(
    listing: &DirectoryListing,
    offset: usize,
    limit: usize,
    snapshot_id: Option<String>,
) -> DirectoryListing {
    let next = offset.saturating_add(limit);
    DirectoryListing {
        root_id: listing.root_id.clone(),
        path: listing.path.clone(),
        parent: listing.parent.clone(),
        entries: listing
            .entries
            .iter()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect(),
        total: listing.total,
        offset,
        next_offset: (next < listing.total).then_some(next),
        snapshot_id,
    }
}

fn directory_snapshot_bytes(listing: &DirectoryListing) -> usize {
    listing.entries.iter().fold(
        listing.entries.capacity() * std::mem::size_of::<DirectoryEntry>(),
        |bytes, entry| {
            bytes.saturating_add(
                entry.name.capacity()
                    + entry.path.capacity()
                    + entry.absolute_path.capacity()
                    + entry.kind.capacity()
                    + entry.extension.capacity()
                    + entry.document_id.as_ref().map_or(0, String::capacity)
                    + entry.modified_at.as_ref().map_or(0, String::capacity),
            )
        },
    )
}

pub struct Engine {
    data_dir: PathBuf,
    db: Mutex<Connection>,
    text: Mutex<TextIndex>,
    vectors: Mutex<HashMap<String, VectorCache>>,
    directory_snapshots: Mutex<HashMap<String, DirectorySnapshot>>,
    mutation: Mutex<()>,
    file_access: RwLock<()>,
    root_access: Mutex<HashMap<String, Arc<AtomicBool>>>,
    shutdown: tokio_util::sync::CancellationToken,
    text_dirty: AtomicBool,
    pub(crate) indexing: AtomicBool,
    pub(crate) watcher_running: AtomicBool,
    pub(crate) queue_depth: AtomicUsize,
    last_error: Mutex<Option<String>>,
}

impl Engine {
    pub fn open(data_dir: &Path) -> Result<Self> {
        fs::create_dir_all(data_dir)?;
        let data_dir = fs::canonicalize(data_dir)?;
        let mut db = Connection::open(data_dir.join("document-indexer.sqlite"))?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON;
            CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            INSERT OR IGNORE INTO meta(key,value) VALUES('generation','0');
            CREATE TABLE IF NOT EXISTS roots (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, path TEXT NOT NULL UNIQUE,
                watch INTEGER NOT NULL, status TEXT NOT NULL, last_scan TEXT, error TEXT,
                read_only INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS documents (
                id TEXT PRIMARY KEY, root_id TEXT NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
                title TEXT NOT NULL, path TEXT NOT NULL, extension TEXT NOT NULL, modified_at TEXT NOT NULL,
                content TEXT NOT NULL, content_hash TEXT NOT NULL, chunk_spec TEXT NOT NULL,
                file_size INTEGER NOT NULL DEFAULT 0,
                UNIQUE(root_id,path));
            CREATE INDEX IF NOT EXISTS documents_root ON documents(root_id);
            CREATE INDEX IF NOT EXISTS documents_extension ON documents(extension);
            CREATE TABLE IF NOT EXISTS chunks (
                pk INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
                document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
                chunk_index INTEGER NOT NULL, text TEXT NOT NULL, visual_source TEXT);
            CREATE INDEX IF NOT EXISTS chunks_document ON chunks(document_id);
            CREATE TABLE IF NOT EXISTS vector_namespaces (namespace TEXT PRIMARY KEY, dimensions INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS embeddings (
                namespace TEXT NOT NULL REFERENCES vector_namespaces(namespace) ON DELETE CASCADE,
                chunk_id TEXT NOT NULL REFERENCES chunks(id) ON DELETE CASCADE, vector BLOB NOT NULL,
                PRIMARY KEY(namespace,chunk_id));
            CREATE INDEX IF NOT EXISTS embeddings_chunk ON embeddings(chunk_id);
            CREATE TABLE IF NOT EXISTS jobs (id TEXT PRIMARY KEY, root_id TEXT NOT NULL, data TEXT NOT NULL, started_at TEXT NOT NULL);")?;
        let has_read_only: bool = db.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('roots') WHERE name='read_only'",
            [],
            |row| row.get(0),
        )?;
        if !has_read_only {
            db.execute(
                "ALTER TABLE roots ADD COLUMN read_only INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        initialize_index_counts(&db)?;
        let has_visual_source: bool = db.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('chunks') WHERE name='visual_source'",
            [],
            |row| row.get(0),
        )?;
        if !has_visual_source {
            db.execute("ALTER TABLE chunks ADD COLUMN visual_source TEXT", [])?;
        }
        let recovery = db.transaction()?;
        recovery.execute(
            "UPDATE roots SET status='pending',error=NULL WHERE status='indexing'",
            [],
        )?;
        recovery.execute(
            "UPDATE jobs SET data=json_set(data,'$.status','failed','$.finished_at',?1,'$.errors[#]',?2)
             WHERE CASE WHEN json_valid(data) THEN json_extract(data,'$.status') END='running'",
            params![now(), "服务已重启，索引任务已中断"],
        )?;
        recovery.commit()?;
        let generation: String =
            db.query_row("SELECT value FROM meta WHERE key='generation'", [], |r| {
                r.get(0)
            })?;
        let marker = fs::read_to_string(data_dir.join("text-generation")).unwrap_or_default();
        let index_exists = data_dir.join("text-index/meta.json").exists();
        let engine = Self {
            text: Mutex::new(TextIndex::open(&data_dir.join("text-index"))?),
            data_dir,
            db: Mutex::new(db),
            vectors: Mutex::new(HashMap::new()),
            directory_snapshots: Mutex::new(HashMap::new()),
            mutation: Mutex::new(()),
            file_access: RwLock::new(()),
            root_access: Mutex::new(HashMap::new()),
            shutdown: tokio_util::sync::CancellationToken::new(),
            text_dirty: AtomicBool::new(marker != generation || !index_exists),
            indexing: AtomicBool::new(false),
            watcher_running: AtomicBool::new(false),
            queue_depth: AtomicUsize::new(0),
            last_error: Mutex::new(None),
        };
        engine.ensure_text()?;
        Ok(engine)
    }

    pub(crate) fn shutdown_token(&self) -> tokio_util::sync::CancellationToken {
        self.shutdown.clone()
    }

    pub(crate) fn ocr_capabilities(&self) -> crate::ocr::Capabilities {
        crate::ocr::OcrRuntime::discover().capabilities(&self.data_dir, &self.shutdown)
    }

    pub(crate) fn list_root_registrations(&self) -> Result<Vec<RootRegistration>> {
        let db = lock(&self.db)?;
        let mut stmt = db.prepare("SELECT id,path,watch FROM roots ORDER BY id")?;
        let registrations = stmt
            .query_map([], |row| {
                Ok(RootRegistration {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    watch: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(registrations)
    }

    pub fn list_roots(&self) -> Result<Vec<SourceRoot>> {
        let db = lock(&self.db)?;
        let mut stmt = db.prepare("SELECT r.id,r.name,r.path,r.watch,r.read_only,r.status,r.last_scan,
            COALESCE((SELECT value FROM index_counts WHERE kind='root_documents' AND scope=r.id),0),r.error FROM roots r ORDER BY r.name,r.path")?;
        let roots = stmt
            .query_map([], |r| {
                Ok(SourceRoot {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    path: r.get(2)?,
                    watch: r.get(3)?,
                    read_only: r.get(4)?,
                    status: r.get(5)?,
                    last_scan: r.get(6)?,
                    file_count: r.get::<_, i64>(7)? as usize,
                    error: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(roots)
    }

    pub fn add_root(&self, path: &str, name: Option<&str>, watch: bool) -> Result<SourceRoot> {
        self.add_root_with_access(path, name, watch, false)
    }

    pub(crate) fn add_read_only_root(&self, path: &str, name: Option<&str>) -> Result<SourceRoot> {
        self.add_root_with_access(path, name, false, true)
    }

    fn add_root_with_access(
        &self,
        path: &str,
        name: Option<&str>,
        watch: bool,
        read_only: bool,
    ) -> Result<SourceRoot> {
        let _mutation = lock(&self.mutation)?;
        let _access = self
            .file_access
            .write()
            .map_err(|_| anyhow!("文件访问锁不可用"))?;
        let path = fs::canonicalize(path).context("无法访问所选目录")?;
        if !path.is_dir() {
            bail!("请选择文件夹");
        }
        if path.starts_with(&self.data_dir) || crate::file_manager::internal_path(&path) {
            bail!("不能索引应用数据目录或程序临时目录");
        }
        let path_string = path
            .to_str()
            .context("目录路径需要使用有效的 Unicode 字符")?
            .to_owned();
        let id = stable_id(&path_string);
        let fallback_name = path
            .file_name()
            .and_then(|x| x.to_str())
            .unwrap_or(&path_string);
        let name = name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback_name)
            .trim();
        let db = lock(&self.db)?;
        let id: String = db.query_row(
            "INSERT INTO roots(id,name,path,watch,status,read_only) VALUES(?1,?2,?3,?4,'pending',?5)
            ON CONFLICT(path) DO UPDATE SET name=excluded.name,
                read_only=MAX(roots.read_only,excluded.read_only),
                watch=CASE WHEN MAX(roots.read_only,excluded.read_only) THEN 0 ELSE excluded.watch END
            RETURNING id",
            params![id, name, path_string, watch, read_only],
            |row| row.get(0),
        )?;
        drop(db);
        self.list_roots()?
            .into_iter()
            .find(|r| r.id == id)
            .ok_or_else(|| anyhow!("目录未保存"))
    }

    pub fn remove_root(&self, id: &str) -> Result<()> {
        let _mutation = lock(&self.mutation)?;
        let _access = self
            .file_access
            .write()
            .map_err(|_| anyhow!("文件访问锁不可用"))?;
        let mut db = lock(&self.db)?;
        let tx = db.transaction()?;
        let ids: Vec<String> = tx
            .prepare("SELECT id FROM documents WHERE root_id=?1")?
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        self.text_dirty.store(true, Ordering::Release);
        tx.execute("DELETE FROM roots WHERE id=?1", [id])?;
        tx.execute(
            "UPDATE meta SET value=CAST(value AS INTEGER)+1 WHERE key='generation'",
            [],
        )?;
        tx.commit()?;
        drop(db);
        if let Some(access) = lock(&self.root_access)?.remove(id) {
            access.store(false, Ordering::Release);
        }
        lock(&self.directory_snapshots)?.retain(|_, snapshot| snapshot.listing.root_id != id);
        lock(&self.vectors)?.clear();
        let mut text = lock(&self.text)?;
        for id in ids {
            text.delete_document(&id);
        }
        text.commit()?;
        drop(text);
        self.mark_text_current()
    }

    pub(crate) fn root_is_read_only(&self, id: &str) -> Result<bool> {
        let value: Option<bool> = lock(&self.db)?
            .query_row("SELECT read_only FROM roots WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .optional()?;
        value.context("资料库不存在")
    }

    pub(crate) fn root_exists(&self, id: &str) -> Result<bool> {
        Ok(lock(&self.db)?.query_row(
            "SELECT EXISTS(SELECT 1 FROM roots WHERE id=?1)",
            [id],
            |row| row.get(0),
        )?)
    }

    pub fn set_root_watch(&self, id: &str, watch: bool) -> Result<()> {
        ensure!(
            !watch || !self.root_is_read_only(id)?,
            "Synology Drive 资料库通过手动同步更新"
        );
        let changed =
            lock(&self.db)?.execute("UPDATE roots SET watch=?2 WHERE id=?1", params![id, watch])?;
        if changed == 0 {
            bail!("索引目录不存在");
        }
        Ok(())
    }

    pub(crate) fn registered_root_path(&self, id: &str) -> Result<PathBuf> {
        let root: Option<String> = lock(&self.db)?
            .query_row("SELECT path FROM roots WHERE id=?1", [id], |row| row.get(0))
            .optional()?;
        Ok(PathBuf::from(root.context("资料库不存在")?))
    }

    fn directory_path(&self, scope: &DirectoryScope) -> Result<PathBuf> {
        let relative = normalize_directory_path(&scope.path)?;
        let root = self.registered_root_path(&scope.root_id)?;
        let path = resolve_directory_path(&root, &relative)?;
        ensure!(
            !crate::file_manager::internal_path(&path),
            "不能访问程序临时目录"
        );
        Ok(path)
    }

    pub fn validate_directory_scope(&self, scope: &DirectoryScope) -> Result<()> {
        self.directory_path(scope).map(|_| ())
    }

    fn directory_bounds(&self, scope: &DirectoryScope) -> Result<(String, String)> {
        let path = self.directory_path(scope)?;
        let path = path
            .to_str()
            .context("目录路径需要使用有效的 Unicode 字符")?;
        Ok(path_prefix_bounds(path))
    }

    fn directory_documents(&self, scope: &DirectoryScope) -> Result<Vec<(String, String)>> {
        let (prefix, upper) = self.directory_bounds(scope)?;
        let db = lock(&self.db)?;
        let mut statement = db.prepare(
            "SELECT id,path FROM documents WHERE root_id=?1 AND path>=?2 AND path<?3
             AND (?4 OR instr(substr(path,length(?2)+1),?5)=0) ORDER BY path",
        )?;
        Ok(statement
            .query_map(
                params![
                    scope.root_id,
                    prefix,
                    upper,
                    scope.recursive,
                    std::path::MAIN_SEPARATOR.to_string()
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn directory_document_ids(&self, scope: &DirectoryScope) -> Result<HashSet<String>> {
        Ok(self
            .directory_documents(scope)?
            .into_iter()
            .map(|(id, _)| id)
            .collect())
    }

    pub fn list_directory(
        &self,
        root_id: &str,
        relative: &str,
        offset: usize,
        limit: usize,
    ) -> Result<DirectoryListing> {
        self.list_directory_snapshot(root_id, relative, offset, limit, None)
    }

    pub(crate) fn prune_directory_snapshots(&self) {
        if let Ok(mut snapshots) = self.directory_snapshots.lock() {
            snapshots.retain(|_, snapshot| snapshot.valid());
        }
    }

    pub(crate) fn list_directory_snapshot(
        &self,
        root_id: &str,
        relative: &str,
        offset: usize,
        limit: usize,
        snapshot_id: Option<&str>,
    ) -> Result<DirectoryListing> {
        ensure!(
            (1..=1000).contains(&limit),
            "目录分页长度应在 1 至 1000 之间"
        );
        let relative = normalize_directory_path(relative)?;
        let (root_path, access) = self.with_file_read(|| {
            Ok((
                self.registered_root_path(root_id)?,
                self.root_access_token(root_id)?,
            ))
        })?;
        if let Some(id) = snapshot_id {
            let mut snapshots = lock(&self.directory_snapshots)?;
            snapshots.retain(|_, snapshot| snapshot.valid());
            let snapshot = snapshots
                .get_mut(id)
                .filter(|snapshot| {
                    snapshot.listing.root_id == root_id
                        && snapshot.listing.path == relative
                        && snapshot.root_path == root_path
                        && Arc::ptr_eq(&snapshot.access, &access)
                        && access.load(Ordering::Acquire)
                })
                .ok_or(DirectorySnapshotExpired)?;
            snapshot.last_used = Instant::now();
            return Ok(directory_page(
                &snapshot.listing,
                offset,
                limit,
                Some(id.to_owned()),
            ));
        }

        let listing = self.collect_directory_listing(root_id, &relative)?;
        if !access.load(Ordering::Acquire) {
            return Err(DirectorySnapshotExpired.into());
        }
        let mut page = directory_page(&listing, offset, limit, None);
        if offset == 0 && page.next_offset.is_some() {
            let bytes = directory_snapshot_bytes(&listing);
            if bytes <= DIRECTORY_SNAPSHOT_BYTES {
                let mut snapshots = lock(&self.directory_snapshots)?;
                snapshots.retain(|_, snapshot| snapshot.valid());
                let mut used: usize = snapshots.values().map(|snapshot| snapshot.bytes).sum();
                while snapshots.len() >= DIRECTORY_SNAPSHOT_LIMIT
                    || used.saturating_add(bytes) > DIRECTORY_SNAPSHOT_BYTES
                {
                    let Some(oldest) = snapshots
                        .iter()
                        .min_by_key(|(_, snapshot)| snapshot.last_used)
                        .map(|(id, _)| id.clone())
                    else {
                        break;
                    };
                    if let Some(removed) = snapshots.remove(&oldest) {
                        used = used.saturating_sub(removed.bytes);
                    }
                }
                let id = uuid::Uuid::new_v4().to_string();
                snapshots.insert(
                    id.clone(),
                    DirectorySnapshot {
                        listing,
                        root_path,
                        access,
                        bytes,
                        last_used: Instant::now(),
                    },
                );
                page.snapshot_id = Some(id);
            }
        }
        Ok(page)
    }

    fn collect_directory_listing(&self, root_id: &str, relative: &str) -> Result<DirectoryListing> {
        let relative = normalize_directory_path(relative)?;
        let scope = DirectoryScope {
            root_id: root_id.into(),
            path: relative.clone(),
            recursive: false,
        };
        let root = self.directory_path(&DirectoryScope {
            path: String::new(),
            ..scope.clone()
        })?;
        ensure!(
            !fs::symlink_metadata(&root)
                .context("无法访问资料库目录")?
                .file_type()
                .is_symlink(),
            "资料库目录不能是符号链接"
        );
        let canonical_root = fs::canonicalize(&root).context("无法访问资料库目录")?;
        let directory = self.directory_path(&scope)?;
        ensure!(
            fs::canonicalize(&directory)?.starts_with(&canonical_root),
            "目录超出资料库范围"
        );
        let relative = directory
            .strip_prefix(&root)?
            .components()
            .map(|component| {
                component
                    .as_os_str()
                    .to_str()
                    .context("目录路径需要使用有效的 Unicode 字符")
            })
            .collect::<Result<Vec<_>>>()?
            .join("/");
        let documents: HashMap<String, String> = self
            .directory_documents(&scope)?
            .into_iter()
            .map(|(id, path)| (path, id))
            .collect();
        let mut entries = Vec::new();
        for entry in fs::read_dir(&directory).context("无法读取当前目录")? {
            let entry = entry.context("无法读取目录条目")?;
            let path = entry.path();
            if self.is_data_path(&path) || crate::file_manager::internal_name(&entry.file_name()) {
                continue;
            }
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error).context("无法读取文件信息"),
            };
            if !metadata.file_type().is_symlink() && !crate::file_manager::ordinary(&metadata) {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let Some(absolute_path) = path.to_str() else {
                continue;
            };
            if name.contains('\\') {
                continue;
            }
            let child = if relative.is_empty() {
                name.clone()
            } else {
                format!("{relative}/{name}")
            };
            entries.push(DirectoryEntry {
                name,
                path: child,
                absolute_path: display_path(absolute_path),
                kind: if metadata.file_type().is_symlink() {
                    "symlink"
                } else if metadata.is_dir() {
                    "directory"
                } else {
                    "file"
                }
                .into(),
                document_id: if metadata.file_type().is_symlink() {
                    None
                } else {
                    documents.get(absolute_path).cloned()
                },
                extension: if metadata.is_file() {
                    path.extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                        .to_ascii_lowercase()
                } else {
                    String::new()
                },
                size: metadata.is_file().then_some(metadata.len()),
                modified_at: metadata
                    .modified()
                    .ok()
                    .map(|time| DateTime::<Utc>::from(time).to_rfc3339()),
            });
        }
        entries.sort_by_cached_key(|entry| {
            (
                entry.kind.clone(),
                entry.name.to_lowercase(),
                entry.name.clone(),
            )
        });
        let total = entries.len();
        let parent = (!relative.is_empty()).then(|| {
            relative
                .rsplit_once('/')
                .map(|(parent, _)| parent)
                .unwrap_or("")
                .to_owned()
        });
        Ok(DirectoryListing {
            root_id: root_id.into(),
            path: relative,
            parent,
            entries,
            total,
            offset: 0,
            next_offset: None,
            snapshot_id: None,
        })
    }

    pub(crate) fn visual_source(
        &self,
        document_id: &str,
        chunk_id: &str,
    ) -> Result<Option<String>> {
        Ok(lock(&self.db)?
            .query_row(
                "SELECT visual_source FROM chunks WHERE document_id=?1 AND id=?2",
                params![document_id, chunk_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    pub(crate) fn document_hash(&self, id: &str) -> Result<Option<String>> {
        Ok(lock(&self.db)?
            .query_row(
                "SELECT content_hash FROM documents WHERE id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub(crate) fn document_location(&self, id: &str) -> Result<Option<(String, String)>> {
        Ok(lock(&self.db)?
            .query_row(
                "SELECT root_id,path FROM documents WHERE id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    pub fn get_document(&self, id: &str) -> Result<Option<Document>> {
        Ok(lock(&self.db)?.query_row("SELECT id,root_id,title,path,extension,modified_at,content FROM documents WHERE id=?1", [id], |r| Ok(Document {
            id:r.get(0)?,root_id:r.get(1)?,title:r.get(2)?,path:display_path(&r.get::<_,String>(3)?),extension:r.get(4)?,modified_at:r.get(5)?,content:r.get(6)?,
        })).optional()?)
    }

    pub fn get_document_page(
        &self,
        id: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Option<DocumentPage>> {
        self.get_document_page_checked(id, offset, limit, None)
    }

    pub(crate) fn get_document_page_checked(
        &self,
        id: &str,
        offset: usize,
        limit: usize,
        expected_revision: Option<&str>,
    ) -> Result<Option<DocumentPage>> {
        if limit == 0 {
            bail!("分页长度必须大于 0");
        }
        let start = i64::try_from(offset).unwrap_or(i64::MAX).saturating_add(1);
        let length = i64::try_from(limit).context("分页长度超出支持范围")?;
        let db = lock(&self.db)?;
        let revision = db
            .query_row(
                "SELECT content_hash,chunk_spec,COALESCE((SELECT MAX(pk) FROM chunks WHERE document_id=documents.id),0)
                 FROM documents WHERE id=?1",
                [id],
                |row| {
                    let hash: String = row.get(0)?;
                    let spec: String = row.get(1)?;
                    let pk: i64 = row.get(2)?;
                    Ok(stable_id(&format!("{hash}\0{spec}\0{pk}")))
                },
            )
            .optional()?;
        let Some(revision) = revision else {
            return Ok(None);
        };
        if expected_revision.is_some_and(|expected| expected != revision) {
            return Err(DocumentRevisionChanged.into());
        }
        Ok(db.query_row(
            "SELECT id,root_id,title,path,extension,modified_at,substr(content,?2,?3),length(content) FROM documents WHERE id=?1",
            params![id,start,length],
            |row| {
                let total_characters=row.get::<_,i64>(7)? as usize;
                let next=offset.saturating_add(limit);
                Ok(DocumentPage {
                    document:Document {id:row.get(0)?,root_id:row.get(1)?,title:row.get(2)?,path:display_path(&row.get::<_,String>(3)?),extension:row.get(4)?,modified_at:row.get(5)?,content:row.get(6)?},
                    offset,total_characters,next_offset:(next<total_characters).then_some(next),
                    revision,
                })
            },
        ).optional()?)
    }

    pub fn list_jobs(&self) -> Result<Vec<IndexJob>> {
        let db = lock(&self.db)?;
        let mut stmt = db.prepare("SELECT data FROM jobs ORDER BY started_at DESC LIMIT 40")?;
        let data: Vec<String> = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        data.into_iter()
            .map(|s| serde_json::from_str(&s).map_err(Into::into))
            .collect()
    }

    pub fn status(&self) -> Result<Status> {
        self.status_with_count(|db| index_count(db, "embedded_chunks", ""))
    }

    pub(crate) fn status_for_embedding(&self, namespace: Option<&str>) -> Result<Status> {
        self.status_with_count(|db| match namespace {
            Some(namespace) => index_count(db, "namespace_embeddings", namespace),
            None => Ok(0),
        })
    }

    fn status_with_count(
        &self,
        count: impl FnOnce(&Connection) -> rusqlite::Result<i64>,
    ) -> Result<Status> {
        let db = lock(&self.db)?;
        Ok(Status {
            version: env!("CARGO_PKG_VERSION").into(),
            documents: index_count(&db, "documents", "")? as usize,
            chunks: index_count(&db, "chunks", "")? as usize,
            embedded_chunks: count(&db)? as usize,
            roots: db.query_row("SELECT COUNT(*) FROM roots", [], |r| r.get::<_, i64>(0))? as usize,
            watcher_running: self.watcher_running.load(Ordering::Acquire),
            queue_depth: self.queue_depth.load(Ordering::Acquire),
            indexing: self.indexing.load(Ordering::Acquire),
            last_error: lock(&self.last_error)?.clone(),
        })
    }

    pub(crate) fn set_error(&self, message: Option<String>) {
        if let Ok(mut error) = self.last_error.lock() {
            *error = message;
        }
    }

    pub(crate) fn with_file_operation<T>(
        &self,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let _mutation = lock(&self.mutation)?;
        let _access = self
            .file_access
            .write()
            .map_err(|_| anyhow!("文件访问锁不可用"))?;
        operation()
    }

    pub(crate) fn with_file_read<T>(&self, operation: impl FnOnce() -> Result<T>) -> Result<T> {
        let _access = self
            .file_access
            .read()
            .map_err(|_| anyhow!("文件访问锁不可用"))?;
        operation()
    }

    // Call while holding file_access for a validated root. Each registration
    // owns a distinct token even when its stable path-based ID is reused.
    pub(crate) fn root_access_token(&self, id: &str) -> Result<Arc<AtomicBool>> {
        Ok(lock(&self.root_access)?
            .entry(id.to_owned())
            .or_insert_with(|| Arc::new(AtomicBool::new(true)))
            .clone())
    }

    pub(crate) fn data_directory(&self) -> &Path {
        &self.data_dir
    }

    pub(crate) fn is_data_path(&self, path: &Path) -> bool {
        path.starts_with(&self.data_dir)
    }

    fn save_job(&self, job: &IndexJob) -> Result<()> {
        let db = lock(&self.db)?;
        db.execute(
            "INSERT INTO jobs(id,root_id,data,started_at) VALUES(?1,?2,?3,?4)
            ON CONFLICT(id) DO UPDATE SET data=excluded.data",
            params![
                job.id,
                job.root_id,
                serde_json::to_string(job)?,
                job.started_at
            ],
        )?;
        db.execute("DELETE FROM jobs WHERE id NOT IN (SELECT id FROM jobs ORDER BY started_at DESC LIMIT 100)", [])?;
        Ok(())
    }

    fn save_scan_progress(&self, job: &IndexJob, last_saved: &mut Instant) -> Result<()> {
        if last_saved.elapsed() >= Duration::from_secs(1) {
            self.save_job(job)?;
            *last_saved = Instant::now();
        }
        Ok(())
    }

    pub fn scan(&self, root_id: &str, config: &AppConfig) -> Result<IndexJob> {
        self.scan_impl(root_id, || config.clone(), None, true)
    }

    pub fn reconcile(&self, root_id: &str, config: &AppConfig) -> Result<IndexJob> {
        self.scan_impl(root_id, || config.clone(), None, false)
    }

    pub fn scan_paths(
        &self,
        root_id: &str,
        paths: &[PathBuf],
        config: &AppConfig,
    ) -> Result<IndexJob> {
        self.scan_impl(root_id, || config.clone(), Some(paths), true)
    }

    pub(crate) fn scan_current(
        &self,
        root_id: &str,
        config: &RwLock<AppConfig>,
        paths: Option<&[PathBuf]>,
        force_hash: bool,
    ) -> Result<IndexJob> {
        self.scan_impl(
            root_id,
            || config.read().unwrap_or_else(|e| e.into_inner()).clone(),
            paths,
            force_hash,
        )
    }

    fn scan_impl(
        &self,
        root_id: &str,
        settings: impl FnOnce() -> AppConfig,
        paths: Option<&[PathBuf]>,
        force_hash: bool,
    ) -> Result<IndexJob> {
        let _mutation = lock(&self.mutation)?;
        let config = settings();
        let root = self
            .list_root_registrations()?
            .into_iter()
            .find(|r| r.id == root_id)
            .ok_or_else(|| anyhow!("索引目录不存在"))?;
        let mut job = IndexJob {
            id: uuid::Uuid::new_v4().to_string(),
            root_id: root_id.into(),
            status: "running".into(),
            started_at: now(),
            ..Default::default()
        };
        self.indexing.store(true, Ordering::Release);
        let _indexing = IndexingGuard(&self.indexing);
        self.save_job(&job)?;
        lock(&self.db)?.execute(
            "UPDATE roots SET status='indexing',error=NULL WHERE id=?1",
            [root_id],
        )?;
        let result = self.scan_inner(&root, &config, &mut job, paths, force_hash);
        if let Err(error) = &result {
            job.errors.push(format!("{error:#}"));
        }
        job.status = if result.is_err() {
            "failed"
        } else if job.errors.is_empty() {
            "completed"
        } else {
            "completed_with_errors"
        }
        .into();
        job.finished_at = Some(now());
        let summary = job.errors.first().cloned();
        self.set_error(summary.clone());
        self.indexing.store(false, Ordering::Release);
        let status = if !Path::new(&root.path).is_dir() {
            "unavailable"
        } else if summary.is_some() {
            "error"
        } else {
            "ready"
        };
        lock(&self.db)?.execute(
            "UPDATE roots SET status=?2,last_scan=?3,error=?4 WHERE id=?1",
            params![root_id, status, job.finished_at, summary],
        )?;
        self.save_job(&job)?;
        if self.text_dirty.load(Ordering::Acquire) {
            self.rebuild_text()?;
        }
        Ok(job)
    }

    fn scan_inner(
        &self,
        root: &RootRegistration,
        config: &AppConfig,
        job: &mut IndexJob,
        paths: Option<&[PathBuf]>,
        force_hash: bool,
    ) -> Result<()> {
        let stored_root_path = Path::new(&root.path);
        let root_metadata = fs::symlink_metadata(stored_root_path)
            .with_context(|| format!("无法访问索引目录: {}", root.path))?;
        if !root_metadata.is_dir() || !crate::file_manager::ordinary(&root_metadata) {
            bail!("无法访问索引目录: {}", root.path);
        }
        let canonical_root = fs::canonicalize(stored_root_path)
            .with_context(|| format!("无法访问索引目录: {}", root.path))?;
        let root_path = canonical_root.as_path();
        let root_path_changed = root_path != stored_root_path;
        if root_path_changed {
            let current_path = root_path
                .to_str()
                .context("目录路径需要使用有效的 Unicode 字符")?;
            lock(&self.db)?.execute(
                "UPDATE roots SET path=?2 WHERE id=?1",
                params![root.id, current_path],
            )?;
        }
        let full_scope = paths.is_none() || root_path_changed;
        let exclusions = exclusion_set(&config.indexing.exclude_patterns)?;
        let max_bytes = config
            .indexing
            .max_file_size_mb
            .clamp(1, 1024)
            .saturating_mul(1024 * 1024);
        let base_chunk_spec = format!("4:{}:{}", config.rag.chunk_size, config.rag.chunk_overlap);
        let ocr = crate::ocr::OcrRuntime::discover();
        let mut seen = HashSet::new();
        let mut invalidated = HashSet::new();
        let mut complete_walk = true;
        let mut changed = false;
        let targets = scan_targets(root_path, if root_path_changed { None } else { paths });
        let entries = targets
            .iter()
            .filter(|p| p.try_exists().unwrap_or(true))
            .flat_map(|path| {
                WalkDir::new(path)
                    .follow_links(false)
                    .follow_root_links(false)
                    .into_iter()
                    .filter_entry(|entry| {
                        entry.path() == root_path
                            || !entry.path().starts_with(&self.data_dir)
                                && !excluded(entry, root_path, &exclusions)
                    })
            });
        let mut last_progress = Instant::now();
        'files: for entry in entries {
            ensure!(!self.shutdown.is_cancelled(), "服务正在停止");
            self.save_scan_progress(job, &mut last_progress)?;
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    complete_walk = false;
                    push_error(job, format!("无法读取目录: {error}"));
                    continue;
                }
            };
            if entry.file_type().is_symlink() || !entry.file_type().is_file() {
                continue;
            }
            let event_path = entry.path();
            let canonical_file = match fs::canonicalize(event_path) {
                Ok(p) if p.starts_with(root_path) && !p.starts_with(&self.data_dir) => p,
                Ok(_) => continue,
                Err(error) => {
                    complete_walk = false;
                    push_error(job, format!("{}: {error}", event_path.display()));
                    continue;
                }
            };
            let path = canonical_file.as_path();
            let extension = path
                .extension()
                .and_then(|x| x.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let use_ocr = config.indexing.ocr.enabled
                && (extension == "pdf" || crate::ocr::is_image(&extension));
            let vision_model =
                crate::vision::model(config).filter(|_| crate::vision::supports(&extension));
            let use_vision = vision_model.is_some();
            if !extract::supported_extension(&extension) && !use_ocr && !use_vision {
                job.skipped += 1;
                continue;
            }
            let chunk_spec = if use_ocr {
                crate::ocr::OcrRuntime::chunk_spec(&base_chunk_spec, &config.indexing.ocr)
            } else if extension == "epub" {
                format!("{base_chunk_spec}:epub-v3")
            } else if matches!(extension.as_str(), "html" | "htm" | "xhtml") {
                format!("{base_chunk_spec}:html-v2")
            } else {
                base_chunk_spec.clone()
            };
            let chunk_spec = if let Some(model) = vision_model {
                let spec = crate::vision::chunk_spec(
                    &chunk_spec,
                    model,
                    config.indexing.vision.max_images,
                );
                if extension == "pdf" {
                    format!("{spec}:white-pages-v2")
                } else if crate::vision::package(&extension) {
                    format!("{spec}:asset-path-v1")
                } else {
                    spec
                }
            } else {
                chunk_spec
            };
            let Some(path_string) = path.to_str().map(str::to_owned) else {
                complete_walk = false;
                push_error(job, "文件路径包含无效的 Unicode 字符".into());
                continue;
            };
            let id = stable_id(&format!("{}\0{}", root.id, path_string));
            job.scanned += 1;
            // Windows directory entries can retain obsolete size and write times
            // for a hard-link alias. Obtain metadata from the actual open file.
            let mut file = match fs::File::open(path) {
                Ok(file) => file,
                Err(error) => {
                    seen.insert(id);
                    push_error(job, format!("{}: {error}", path.display()));
                    continue;
                }
            };
            let metadata = match file.metadata() {
                Ok(metadata) => metadata,
                Err(error) => {
                    seen.insert(id);
                    push_error(job, format!("{}: {error}", path.display()));
                    continue;
                }
            };
            if metadata.len() > max_bytes {
                invalidated.insert(id);
                job.skipped += 1;
                push_error(
                    job,
                    format!(
                        "{}: 文件大小超过 {} MiB",
                        path.display(),
                        config.indexing.max_file_size_mb
                    ),
                );
                continue;
            }
            seen.insert(id.clone());
            let modified_at = metadata
                .modified()
                .map(DateTime::<Utc>::from)
                .unwrap_or_else(|_| Utc::now())
                .to_rfc3339();
            if !force_hash {
                let same_stat: bool = lock(&self.db)?.query_row("SELECT file_size=?2 AND modified_at=?3 AND chunk_spec=?4 FROM documents WHERE id=?1", params![id,metadata.len() as i64,modified_at,chunk_spec], |r| r.get(0)).optional()?.unwrap_or(false);
                if same_stat {
                    job.skipped += 1;
                    continue;
                }
            }
            let bytes = match read_bounded(&mut file, max_bytes) {
                Ok(bytes) if bytes.len() as u64 <= max_bytes => bytes,
                Ok(_) => {
                    job.skipped += 1;
                    push_error(job, format!("{}: 文件大小超过限制", path.display()));
                    continue;
                }
                Err(error) => {
                    push_error(job, format!("{}: {error}", path.display()));
                    continue;
                }
            };
            let hash = blake3::hash(&bytes).to_hex().to_string();
            let unchanged: bool = lock(&self.db)?
                .query_row(
                    "SELECT content_hash=?2 AND chunk_spec=?3 FROM documents WHERE id=?1",
                    params![id, hash, chunk_spec],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(false);
            if unchanged {
                lock(&self.db)?.execute(
                    "UPDATE documents SET modified_at=?2,file_size=?3 WHERE id=?1",
                    params![id, modified_at, metadata.len() as i64],
                )?;
                job.skipped += 1;
                continue;
            }
            let extracted = if use_ocr {
                ocr.extract(
                    &self.data_dir,
                    &extension,
                    &bytes,
                    &config.indexing.ocr,
                    &self.shutdown,
                )
            } else if use_vision && crate::vision::is_image(&extension) {
                Ok(crate::ocr::Output::plain(String::new()))
            } else {
                extract::extract(path, &bytes).map(crate::ocr::Output::plain)
            };
            let extracted = if let Some(model) = vision_model {
                crate::vision::augment(
                    extracted,
                    &self.data_dir,
                    &extension,
                    &bytes,
                    model,
                    config.indexing.vision.max_images,
                    &self.shutdown,
                )
            } else {
                extracted
            };
            ensure!(!self.shutdown.is_cancelled(), "服务正在停止");
            let stable = (|| -> std::io::Result<bool> {
                let current = fs::symlink_metadata(path)?;
                let after = file.metadata()?;
                Ok(crate::file_manager::ordinary(&current)
                    && current.is_file()
                    && after.len() == metadata.len()
                    && bytes.len() as u64 == metadata.len()
                    && after.modified().ok() == metadata.modified().ok()
                    && same_file::Handle::from_file(file.try_clone()?)?
                        == same_file::Handle::from_path(path)?)
            })();
            if !stable.unwrap_or(false) {
                push_error(
                    job,
                    format!("{}: 文件仍在修改，等待下次更新", path.display()),
                );
                continue;
            }
            let mut chunk_spec = chunk_spec;
            let visual_offset;
            let mut visual_chunks = Vec::new();
            let mut chunk_budget = extract::ChunkBudget::default();
            let content = match extracted {
                Ok(output) => {
                    for warning in output.warnings {
                        push_error(job, format!("{}: {warning}", path.display()));
                    }
                    if use_ocr || use_vision {
                        // A transient failure must not replace usable text for the same file
                        // and OCR configuration. Retry unchanged content without regenerating vectors.
                        let retry_spec = format!("{chunk_spec}:retry");
                        let candidate_text = (!output.retry).then_some(output.text.as_str());
                        let previous_matches: bool = lock(&self.db)?
                            .query_row(
                                "SELECT CASE WHEN content_hash=?2 AND chunk_spec IN (?3,?4)
                                 THEN CASE WHEN ?5 IS NULL THEN 1 ELSE content=?5 END ELSE 0 END
                                 FROM documents WHERE id=?1",
                                params![id, hash, chunk_spec, retry_spec, candidate_text],
                                |row| row.get(0),
                            )
                            .optional()?
                            .unwrap_or(false);
                        if previous_matches {
                            lock(&self.db)?.execute(
                                "UPDATE documents SET modified_at=?2,file_size=?3,chunk_spec=?4 WHERE id=?1",
                                params![id, modified_at, metadata.len() as i64, if output.retry { &retry_spec } else { &chunk_spec }],
                            )?;
                            job.skipped += 1;
                            continue;
                        }
                        if output.retry {
                            chunk_spec = retry_spec;
                        }
                    }
                    if output.text.is_empty() {
                        invalidated.insert(id);
                        job.skipped += 1;
                        push_error(job, format!("{}: 未提取到文本", path.display()));
                        continue;
                    }
                    visual_offset = output.visual_offset;
                    for (label, description) in output.visuals {
                        let chunks = match chunk_budget.split(
                            &description,
                            config.rag.chunk_size,
                            config.rag.chunk_overlap,
                        ) {
                            Ok(chunks) => chunks,
                            Err(error) => {
                                invalidated.insert(id);
                                push_error(job, format!("{}: {error:#}", path.display()));
                                continue 'files;
                            }
                        };
                        for text in chunks {
                            visual_chunks.push((text, Some(label.clone())));
                        }
                    }
                    output.text
                }
                Err(error) => {
                    // Preserve a valid index if OCR tools become temporarily unavailable.
                    // If the file contents have changed, the previous index is obsolete.
                    let previous_hash: Option<String> = lock(&self.db)?
                        .query_row(
                            "SELECT content_hash FROM documents WHERE id=?1",
                            [&id],
                            |row| row.get(0),
                        )
                        .optional()?;
                    if (!use_ocr && !use_vision) || previous_hash.as_deref() != Some(hash.as_str())
                    {
                        invalidated.insert(id);
                    }
                    push_error(job, format!("{}: {error:#}", path.display()));
                    continue;
                }
            };
            let chunks = match chunk_budget.split(
                &content[..visual_offset.unwrap_or(content.len())],
                config.rag.chunk_size,
                config.rag.chunk_overlap,
            ) {
                Ok(chunks) => chunks,
                Err(error) => {
                    invalidated.insert(id);
                    push_error(job, format!("{}: {error:#}", path.display()));
                    continue;
                }
            };
            let chunks = chunks
                .into_iter()
                .map(|text| (text, None))
                .chain(visual_chunks);
            let title = path
                .file_name()
                .and_then(|x| x.to_str())
                .unwrap_or(&path_string)
                .to_owned();
            let hits: Vec<SearchHit> = chunks
                .enumerate()
                .map(|(i, (text, visual_source))| SearchHit {
                    chunk_id: if use_ocr || use_vision {
                        stable_id(&format!(
                            "{id}\0{hash}\0{}\0{i}\0{}",
                            chunk_spec.strip_suffix(":retry").unwrap_or(&chunk_spec),
                            blake3::hash(text.as_bytes()).to_hex()
                        ))
                    } else {
                        stable_id(&format!("{id}\0{hash}\0{chunk_spec}\0{i}"))
                    },
                    document_id: id.clone(),
                    root_id: root.id.clone(),
                    title: title.clone(),
                    path: path_string.clone(),
                    extension: extension.clone(),
                    chunk_index: i,
                    visual_source,
                    snippet: text.chars().take(320).collect(),
                    text,
                    ..Default::default()
                })
                .collect();
            let mut db = lock(&self.db)?;
            let tx = db.transaction()?;
            let old_keys: Vec<u64> = tx
                .prepare("SELECT pk FROM chunks WHERE document_id=?1")?
                .query_map([&id], |r| Ok(r.get::<_, i64>(0)? as u64))?
                .collect::<rusqlite::Result<_>>()?;
            self.text_dirty.store(true, Ordering::Release);
            tx.execute("INSERT INTO documents(id,root_id,title,path,extension,modified_at,content,content_hash,chunk_spec,file_size)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) ON CONFLICT(id) DO UPDATE SET
                title=excluded.title,path=excluded.path,extension=excluded.extension,modified_at=excluded.modified_at,
                content=excluded.content,content_hash=excluded.content_hash,chunk_spec=excluded.chunk_spec,file_size=excluded.file_size",
                params![id,root.id,title,path_string,extension,modified_at,content,hash,chunk_spec,metadata.len() as i64])?;
            tx.execute("DELETE FROM chunks WHERE document_id=?1", [&id])?;
            for hit in &hits {
                tx.execute(
                    "INSERT INTO chunks(id,document_id,chunk_index,text,visual_source) VALUES(?1,?2,?3,?4,?5)",
                    params![hit.chunk_id, id, hit.chunk_index as i64, hit.text, hit.visual_source],
                )?;
            }
            tx.execute(
                "UPDATE meta SET value=CAST(value AS INTEGER)+1 WHERE key='generation'",
                [],
            )?;
            tx.commit()?;
            drop(db);
            self.remove_vector_keys(&old_keys)?;
            let mut text = lock(&self.text)?;
            text.delete_document(&id);
            for hit in &hits {
                text.add(hit)?;
            }
            drop(text);
            changed = true;
            job.indexed += 1;
            if job.indexed.is_multiple_of(128) {
                lock(&self.text)?.commit()?;
                self.mark_text_current()?;
            }
        }
        if complete_walk || !invalidated.is_empty() {
            let current_root = fs::symlink_metadata(root_path)
                .with_context(|| format!("无法访问索引目录: {}", root.path))?;
            if !current_root.is_dir() {
                bail!("无法访问索引目录: {}", root.path);
            }
            if fs::canonicalize(root_path)? != canonical_root {
                bail!("索引目录仍在修改，等待下次更新");
            }
            let mut db = lock(&self.db)?;
            let mut missing = HashSet::new();
            if complete_walk {
                if full_scope {
                    let sql = "SELECT id FROM documents WHERE root_id=?1";
                    let mut stmt = db.prepare(sql)?;
                    let ids = stmt.query_map([&root.id], |r| r.get::<_, String>(0))?;
                    for id in ids {
                        let id = id?;
                        if !seen.contains(&id) {
                            missing.insert(id);
                        }
                    }
                } else {
                    let mut statement = db.prepare(
                        "SELECT id FROM documents WHERE root_id=?1 AND path=?2
                         UNION ALL
                         SELECT id FROM documents WHERE root_id=?1 AND path>=?3 AND path<?4",
                    )?;
                    for target in &targets {
                        let Some(path) = target.to_str() else {
                            continue;
                        };
                        let (prefix, upper) = path_prefix_bounds(path);
                        let values = [root.id.as_str(), path, &prefix, &upper];
                        let ids = statement.query_map(values, |r| r.get::<_, String>(0))?;
                        for id in ids {
                            let id = id?;
                            if !seen.contains(&id) {
                                missing.insert(id);
                            }
                        }
                    }
                }
            }
            if !invalidated.is_empty() {
                let sql = "SELECT 1 FROM documents WHERE id=?1 AND root_id=?2";
                let mut stmt = db.prepare(sql)?;
                for id in &invalidated {
                    if stmt.exists(params![id, root.id])? {
                        missing.insert(id.clone());
                    }
                }
            }
            if !missing.is_empty() {
                let tx = db.transaction()?;
                let mut old_keys = Vec::new();
                self.text_dirty.store(true, Ordering::Release);
                for id in &missing {
                    old_keys.extend(
                        tx.prepare("SELECT pk FROM chunks WHERE document_id=?1")?
                            .query_map([id], |r| Ok(r.get::<_, i64>(0)? as u64))?
                            .collect::<rusqlite::Result<Vec<_>>>()?,
                    );
                    tx.execute("DELETE FROM documents WHERE id=?1", [id])?;
                }
                tx.execute(
                    "UPDATE meta SET value=CAST(value AS INTEGER)+1 WHERE key='generation'",
                    [],
                )?;
                tx.commit()?;
                drop(db);
                self.remove_vector_keys(&old_keys)?;
                let mut text = lock(&self.text)?;
                for id in &missing {
                    text.delete_document(id);
                }
                job.removed = missing.len();
                changed = true;
            }
        }
        if changed {
            lock(&self.text)?.commit()?;
            self.mark_text_current()?;
        }
        Ok(())
    }

    fn remove_vector_keys(&self, keys: &[u64]) -> Result<()> {
        let mut caches = lock(&self.vectors)?;
        let mut failed = Vec::new();
        for (namespace, cache) in caches.iter() {
            for &key in keys {
                if cache.index.remove(key).is_err() {
                    failed.push(namespace.clone());
                    break;
                }
            }
        }
        for namespace in failed {
            caches.remove(&namespace);
        }
        Ok(())
    }

    fn mark_text_current(&self) -> Result<()> {
        let generation: String = lock(&self.db)?.query_row(
            "SELECT value FROM meta WHERE key='generation'",
            [],
            |r| r.get(0),
        )?;
        fs::write(self.data_dir.join("text-generation"), generation)?;
        self.text_dirty.store(false, Ordering::Release);
        Ok(())
    }

    fn ensure_text(&self) -> Result<()> {
        if self.indexing.load(Ordering::Acquire) {
            return Ok(());
        }
        if self.text_dirty.load(Ordering::Acquire) {
            let _mutation = lock(&self.mutation)?;
            if self.text_dirty.load(Ordering::Acquire) {
                self.rebuild_text()?;
            }
        }
        Ok(())
    }

    fn rebuild_text(&self) -> Result<()> {
        let mut text = lock(&self.text)?;
        text.writer.delete_all_documents()?;
        let db = lock(&self.db)?;
        let mut stmt = db.prepare("SELECT c.id,c.document_id,d.root_id,d.title,d.path,d.extension,c.text,c.chunk_index,c.visual_source FROM chunks c JOIN documents d ON d.id=c.document_id")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            text.add(&row_to_hit(row)?)?;
        }
        drop(rows);
        drop(stmt);
        drop(db);
        text.commit()?;
        drop(text);
        self.mark_text_current()
    }

    pub fn keyword_search(
        &self,
        request: &SearchRequest,
        candidate_k: usize,
    ) -> Result<Vec<SearchHit>> {
        if request.query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let directory_ids = request
            .directory
            .as_ref()
            .map(|scope| self.directory_document_ids(scope))
            .transpose()?;
        if directory_ids.as_ref().is_some_and(HashSet::is_empty) {
            return Ok(Vec::new());
        }
        self.ensure_text()?;
        let text = lock(&self.text)?;
        let mut parser =
            QueryParser::for_index(&text.index, vec![text.title, text.path, text.text]);
        parser.set_field_boost(text.title, 3.0);
        parser.set_field_boost(text.path, 1.2);
        let searcher = text.reader.searcher();
        let root_field = text.root_id;
        let extension_field = text.extension;
        let chunk_field = text.chunk_id;
        let document_field = text.document_id;
        drop(text);
        let (query, _) = parser.parse_query_lenient(&request.query);
        let mut clauses: Vec<(Occur, Box<dyn Query>)> = vec![(Occur::Must, query)];
        if let Some(ids) = &directory_ids {
            clauses.push((
                Occur::Must,
                Box::new(TermSetQuery::new(
                    ids.iter()
                        .map(|id| Term::from_field_text(document_field, id)),
                )),
            ));
        }
        if !request.root_ids.is_empty() {
            clauses.push((
                Occur::Must,
                filter_terms(root_field, request.root_ids.iter().map(String::as_str)),
            ));
        }
        let extensions: Vec<String> = request
            .extensions
            .iter()
            .map(|e| e.trim_start_matches('.').to_ascii_lowercase())
            .collect();
        if !extensions.is_empty() {
            clauses.push((
                Occur::Must,
                filter_terms(extension_field, extensions.iter().map(String::as_str)),
            ));
        }
        let results = searcher.search(
            &BooleanQuery::new(clauses),
            &TopDocs::with_limit(candidate_k.clamp(1, 1000)).order_by_score(),
        )?;
        let mut scored = Vec::with_capacity(results.len());
        for (score, address) in results {
            let document: TantivyDocument = searcher.doc(address)?;
            if let Some(id) = document.get_first(chunk_field).and_then(|v| v.as_str()) {
                scored.push((id.to_owned(), score));
            }
        }
        let db = lock(&self.db)?;
        let mut stmt = db.prepare("SELECT c.id,c.document_id,d.root_id,d.title,d.path,d.extension,c.text,c.chunk_index,c.visual_source FROM chunks c JOIN documents d ON d.id=c.document_id WHERE c.id=?1")?;
        let mut hits = Vec::with_capacity(scored.len());
        for (id, score) in scored {
            if let Some(mut hit) = stmt.query_row([id], row_to_hit).optional()?
                && matches_filters(&hit, request)
                && directory_ids
                    .as_ref()
                    .is_none_or(|ids| ids.contains(&hit.document_id))
            {
                hit.score = score;
                hit.lexical_score = Some(score);
                hits.push(hit);
            }
        }
        Ok(hits)
    }

    pub fn pending_embeddings(
        &self,
        namespace: &str,
        limit: usize,
    ) -> Result<Vec<(String, String)>> {
        Ok(self.pending_embeddings_after(namespace, 0, limit)?.rows)
    }

    pub(crate) fn pending_embeddings_after(
        &self,
        namespace: &str,
        after: i64,
        limit: usize,
    ) -> Result<EmbeddingBatch> {
        let db = lock(&self.db)?;
        let limit = limit.clamp(1, 1000);
        let mut stmt = db.prepare("SELECT c.pk,c.id,c.text FROM chunks c LEFT JOIN embeddings e ON e.chunk_id=c.id AND e.namespace=?1 WHERE c.pk>?2 AND e.chunk_id IS NULL ORDER BY c.pk LIMIT ?3")?;
        let mut cursor = after;
        let mut rows = Vec::new();
        for row in stmt.query_map(params![namespace, after, limit as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get(1)?, r.get(2)?))
        })? {
            let (pk, id, text) = row?;
            cursor = pk;
            rows.push((id, text));
        }
        if rows.len() < limit {
            let high_water: i64 =
                db.query_row("SELECT COALESCE(MAX(pk),0) FROM chunks", [], |r| r.get(0))?;
            cursor = cursor.max(high_water);
        }
        Ok(EmbeddingBatch { cursor, rows })
    }

    pub(crate) fn has_embeddings(&self, namespace: &str) -> Result<bool> {
        let db = lock(&self.db)?;
        Ok(index_count(&db, "namespace_embeddings", namespace)? > 0)
    }

    pub fn embedding_count(&self, namespace: &str) -> Result<usize> {
        let db = lock(&self.db)?;
        Ok(index_count(&db, "namespace_embeddings", namespace)? as usize)
    }

    pub fn clear_embeddings(&self, namespace: &str) -> Result<()> {
        let mut caches = lock(&self.vectors)?;
        lock(&self.db)?.execute(
            "DELETE FROM vector_namespaces WHERE namespace=?1",
            [namespace],
        )?;
        caches.remove(namespace);
        Ok(())
    }

    pub fn save_embeddings(
        &self,
        namespace: &str,
        embeddings: Vec<(String, Vec<f32>)>,
    ) -> Result<()> {
        if embeddings.is_empty() {
            return Ok(());
        }
        let dimensions = embeddings[0].1.len();
        for (_, vector) in &embeddings {
            validate_vector(vector, dimensions)?;
        }
        let mut caches = lock(&self.vectors)?;
        let mut db = lock(&self.db)?;
        let tx = db.transaction()?;
        let existing: Option<usize> = tx
            .query_row(
                "SELECT dimensions FROM vector_namespaces WHERE namespace=?1",
                [namespace],
                |r| Ok(r.get::<_, i64>(0)? as usize),
            )
            .optional()?;
        if existing.is_some_and(|d| d != dimensions) {
            bail!("嵌入向量维度发生变化，请重新生成该模型的向量索引");
        }
        tx.execute(
            "INSERT OR IGNORE INTO vector_namespaces(namespace,dimensions) VALUES(?1,?2)",
            params![namespace, dimensions as i64],
        )?;
        let mut stored = Vec::new();
        for (id, vector) in embeddings {
            let vector = normalized_vector(&vector);
            let pk: Option<u64> = tx
                .query_row("SELECT pk FROM chunks WHERE id=?1", [&id], |r| {
                    Ok(r.get::<_, i64>(0)? as u64)
                })
                .optional()?;
            if let Some(pk) = pk {
                let bytes: Vec<u8> = vector.iter().flat_map(|v| v.to_le_bytes()).collect();
                tx.execute("INSERT INTO embeddings(namespace,chunk_id,vector) VALUES(?1,?2,?3) ON CONFLICT(namespace,chunk_id) DO UPDATE SET vector=excluded.vector", params![namespace,id,bytes])?;
                stored.push((pk, vector));
            }
        }
        tx.commit()?;
        drop(db);
        if let Some(cache) = caches.get_mut(namespace) {
            let result = (|| -> Result<()> {
                cache.index.reserve(
                    (cache.index.size() + stored.len())
                        .max(64)
                        .next_power_of_two(),
                )?;
                for (key, vector) in &stored {
                    cache.index.remove(*key)?;
                    cache.index.add(*key, vector)?;
                }
                Ok(())
            })();
            if result.is_err() {
                caches.remove(namespace);
            }
        }
        Ok(())
    }

    fn eligible_vector_keys(
        &self,
        request: &SearchRequest,
        namespace: &str,
        directory_bounds: Option<&(String, String)>,
    ) -> Result<HashSet<u64>> {
        // Start from matching documents so a scoped search does not enumerate the entire
        // embedding namespace. The joins use chunks_document and the embeddings primary key.
        let mut sql = String::from(
            "SELECT c.pk FROM documents d CROSS JOIN chunks c ON c.document_id=d.id
             CROSS JOIN embeddings e ON e.chunk_id=c.id WHERE e.namespace=?",
        );
        let mut values = vec![namespace.to_owned()];
        if !request.root_ids.is_empty() {
            sql.push_str(" AND d.root_id IN (");
            sql.push_str(&vec!["?"; request.root_ids.len()].join(","));
            sql.push(')');
            values.extend(request.root_ids.iter().cloned());
        }
        if !request.extensions.is_empty() {
            sql.push_str(" AND d.extension IN (");
            sql.push_str(&vec!["?"; request.extensions.len()].join(","));
            sql.push(')');
            values.extend(
                request
                    .extensions
                    .iter()
                    .map(|extension| extension.trim_start_matches('.').to_ascii_lowercase()),
            );
        }
        if let (Some(scope), Some((prefix, upper))) = (&request.directory, directory_bounds) {
            sql.push_str(" AND d.root_id=? AND d.path>=? AND d.path<?");
            values.extend([scope.root_id.clone(), prefix.clone(), upper.clone()]);
            if !scope.recursive {
                sql.push_str(" AND instr(substr(d.path,length(?)+1),?)=0");
                values.extend([prefix.clone(), std::path::MAIN_SEPARATOR.to_string()]);
            }
        }
        let db = lock(&self.db)?;
        let mut statement = db.prepare(&sql)?;
        Ok(statement
            .query_map(params_from_iter(values.iter()), |row| {
                Ok(row.get::<_, i64>(0)? as u64)
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn vector_search(
        &self,
        request: &SearchRequest,
        namespace: &str,
        query: &[f32],
        candidate_k: usize,
    ) -> Result<Vec<SearchHit>> {
        let directory_bounds = request
            .directory
            .as_ref()
            .map(|scope| self.directory_bounds(scope))
            .transpose()?;
        validate_vector(query, query.len())?;
        let normalized_query = normalized_vector(query);
        let query = normalized_query.as_slice();
        let mut caches = lock(&self.vectors)?;
        let eligible = if request.root_ids.is_empty()
            && request.extensions.is_empty()
            && directory_bounds.is_none()
        {
            None
        } else {
            let keys = self.eligible_vector_keys(request, namespace, directory_bounds.as_ref())?;
            if keys.is_empty() {
                return Ok(Vec::new());
            }
            Some(keys)
        };
        if !caches.contains_key(namespace) {
            let db = lock(&self.db)?;
            let dimensions: Option<usize> = db
                .query_row(
                    "SELECT dimensions FROM vector_namespaces WHERE namespace=?1",
                    [namespace],
                    |r| Ok(r.get::<_, i64>(0)? as usize),
                )
                .optional()?;
            let Some(dimensions) = dimensions else {
                return Ok(Vec::new());
            };
            if dimensions != query.len() {
                bail!("查询向量与已保存向量的维度不一致，请重新生成向量索引");
            }
            let index = VectorIndex::new(&IndexOptions {
                dimensions,
                metric: MetricKind::Cos,
                quantization: ScalarKind::F32,
                connectivity: 16,
                expansion_add: 128,
                expansion_search: 64,
                ..Default::default()
            })?;
            let count = index_count(&db, "namespace_embeddings", namespace)? as usize;
            drop(db);
            index.reserve(count.max(64).next_power_of_two())?;
            let mut last_key = 0i64;
            loop {
                let batch: Vec<(i64, Vec<u8>)> = {
                    let db = lock(&self.db)?;
                    let mut stmt=db.prepare("SELECT c.pk,e.vector FROM chunks c CROSS JOIN embeddings e ON e.chunk_id=c.id WHERE e.namespace=?1 AND c.pk>?2 ORDER BY c.pk LIMIT 512")?;
                    stmt.query_map(params![namespace, last_key], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?
                };
                if batch.is_empty() {
                    break;
                }
                index.reserve((index.size() + batch.len()).max(64).next_power_of_two())?;
                for (key, bytes) in batch {
                    if bytes.len() != dimensions * 4 {
                        bail!("已保存的向量数据长度无效");
                    }
                    let vector: Vec<f32> = bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| f32::from_le_bytes(*b))
                        .collect();
                    validate_vector(&vector, dimensions)?;
                    index.add(key as u64, &vector)?;
                    last_key = key;
                }
            }
            caches.insert(namespace.into(), VectorCache { index, dimensions });
        }
        let cache = caches.get(namespace).unwrap();
        validate_vector(query, cache.dimensions)?;
        if cache.index.size() == 0 {
            return Ok(Vec::new());
        }
        let count = candidate_k.clamp(1, 1000);
        let matches = if let Some(keys) = &eligible {
            cache
                .index
                .filtered_search(query, count.min(keys.len()), |key| keys.contains(&key))?
        } else {
            cache.index.search(query, count)?
        };
        let db = lock(&self.db)?;
        let mut stmt=db.prepare("SELECT c.id,c.document_id,d.root_id,d.title,d.path,d.extension,c.text,c.chunk_index,c.visual_source FROM chunks c JOIN documents d ON d.id=c.document_id WHERE c.pk=?1")?;
        let mut hits = Vec::with_capacity(matches.keys.len());
        for (key, distance) in matches.keys.into_iter().zip(matches.distances) {
            if let Some(mut hit) = stmt.query_row([key as i64], row_to_hit).optional()?
                && matches_filters(&hit, request)
                && eligible.as_ref().is_none_or(|keys| keys.contains(&key))
            {
                hit.score = (1.0 - distance).clamp(-1.0, 1.0);
                hit.vector_score = Some(hit.score);
                hit.snippet = hit.text.chars().take(320).collect();
                hits.push(hit);
            }
        }
        Ok(hits)
    }
}

fn normalize_directory_path(path: &str) -> Result<String> {
    ensure!(
        path.len() <= 4096 && !path.starts_with('/') && !path.contains(['\\', '\0']),
        "请使用资料库内的相对目录路径"
    );
    if path.is_empty() {
        return Ok(String::new());
    }
    let path = path.trim_end_matches('/');
    ensure!(
        path.split('/').all(|part| !part.is_empty()
            && part != "."
            && part != ".."
            && !crate::file_manager::internal_name(part.as_ref())
            && Path::new(part)
                .components()
                .all(|component| matches!(component, std::path::Component::Normal(_)))),
        "目录路径包含无效的层级"
    );
    Ok(path.into())
}

fn resolve_directory_path(root: &Path, relative: &str) -> Result<PathBuf> {
    let mut path = root.to_owned();
    let canonical_root = match fs::symlink_metadata(root) {
        Ok(metadata) => {
            ensure!(
                metadata.is_dir() && crate::file_manager::ordinary(&metadata),
                "资料库目录必须是普通目录"
            );
            fs::canonicalize(root).ok()
        }
        Err(_) => None,
    };
    if let Some(canonical) = &canonical_root {
        path = canonical.clone();
    }
    let mut available = canonical_root.is_some();
    for component in relative.split('/').filter(|part| !part.is_empty()) {
        let candidate = path.join(component);
        if !available {
            path = candidate;
            continue;
        }
        let boundary = canonical_root.as_ref().unwrap();
        let metadata = match fs::symlink_metadata(&candidate) {
            Ok(metadata) => metadata,
            Err(_) => {
                available = false;
                path = candidate;
                continue;
            }
        };
        ensure!(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            "请选择资料库中的普通目录"
        );
        match fs::canonicalize(&candidate) {
            Ok(canonical) => {
                ensure!(canonical.starts_with(boundary), "目录超出资料库范围");
                #[cfg(target_os = "macos")]
                let canonical =
                    actual_directory_entry(&path, &candidate, &metadata).unwrap_or(canonical);
                path = canonical;
            }
            Err(_) => {
                available = false;
                path = candidate;
            }
        }
    }
    match canonical_root {
        Some(canonical) => Ok(root.join(path.strip_prefix(canonical)?)),
        None => Ok(path),
    }
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn actual_directory_entry(
    parent: &Path,
    candidate: &Path,
    metadata: &fs::Metadata,
) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let existing = fs::symlink_metadata(entry.path())?;
        if existing.is_dir()
            && !existing.file_type().is_symlink()
            && existing.dev() == metadata.dev()
            && existing.ino() == metadata.ino()
        {
            return Ok(entry.path());
        }
    }
    Ok(candidate.to_owned())
}

fn row_to_hit(row: &rusqlite::Row<'_>) -> rusqlite::Result<SearchHit> {
    let text: String = row.get(6)?;
    Ok(SearchHit {
        chunk_id: row.get(0)?,
        document_id: row.get(1)?,
        root_id: row.get(2)?,
        title: row.get(3)?,
        path: display_path(&row.get::<_, String>(4)?),
        extension: row.get(5)?,
        snippet: text.chars().take(320).collect(),
        text,
        chunk_index: row.get::<_, i64>(7)? as usize,
        visual_source: row.get(8)?,
        ..Default::default()
    })
}

fn read_bounded(file: &mut fs::File, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn filter_terms<'a>(field: Field, values: impl Iterator<Item = &'a str>) -> Box<dyn Query> {
    Box::new(TermSetQuery::new(
        values.map(|value| Term::from_field_text(field, value)),
    ))
}

fn matches_filters(hit: &SearchHit, request: &SearchRequest) -> bool {
    (request.root_ids.is_empty() || request.root_ids.contains(&hit.root_id))
        && (request.extensions.is_empty()
            || request.extensions.iter().any(|e| {
                e.trim_start_matches('.')
                    .eq_ignore_ascii_case(&hit.extension)
            }))
}

pub(crate) const MAX_VECTOR_DIMENSIONS: usize = 32_768;

pub fn validate_vector(vector: &[f32], dimensions: usize) -> Result<()> {
    if dimensions == 0 || dimensions > MAX_VECTOR_DIMENSIONS || vector.len() != dimensions {
        bail!("嵌入向量维度无效或不一致");
    }
    if vector.iter().any(|v| !v.is_finite()) {
        bail!("嵌入向量包含无效数值");
    }
    let norm: f64 = vector.iter().map(|&v| (v as f64) * (v as f64)).sum();
    if norm <= 1e-24 {
        bail!("嵌入接口返回了零向量");
    }
    Ok(())
}

fn normalized_vector(vector: &[f32]) -> Vec<f32> {
    let norm = vector
        .iter()
        .map(|&v| (v as f64) * (v as f64))
        .sum::<f64>()
        .sqrt();
    vector.iter().map(|&v| (v as f64 / norm) as f32).collect()
}

fn exclusion_set(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        builder.add(Glob::new(pattern).with_context(|| format!("排除规则无效: {pattern}"))?);
    }
    Ok(builder.build()?)
}

fn excluded(entry: &DirEntry, root: &Path, exclusions: &GlobSet) -> bool {
    crate::file_manager::internal_name(entry.file_name())
        || exclusions.is_match(entry.file_name())
        || entry.path().strip_prefix(root).is_ok_and(|p| {
            p.ancestors()
                .take_while(|ancestor| !ancestor.as_os_str().is_empty())
                .any(|ancestor| exclusions.is_match(ancestor))
                || p.components().any(|part| {
                    crate::file_manager::internal_name(part.as_os_str())
                        || exclusions.is_match(Path::new(part.as_os_str()))
                })
        })
}

fn path_prefix_bounds(path: &str) -> (String, String) {
    let mut prefix = path.to_owned();
    let separator = std::path::MAIN_SEPARATOR;
    if !prefix.ends_with(separator) {
        prefix.push(separator);
    }
    let mut upper = prefix.clone();
    upper.pop();
    upper.push(char::from_u32(separator as u32 + 1).unwrap());
    (prefix, upper)
}

fn scan_targets(root: &Path, paths: Option<&[PathBuf]>) -> Vec<PathBuf> {
    let Some(paths) = paths else {
        return vec![root.to_owned()];
    };
    let candidates: HashSet<PathBuf> = paths
        .iter()
        .map(|p| normalize_candidate(p))
        .filter(|p| p.starts_with(root))
        .collect();
    let mut targets: Vec<PathBuf> = candidates
        .iter()
        .filter(|path| !path.ancestors().skip(1).any(|p| candidates.contains(p)))
        .cloned()
        .collect();
    targets.sort();
    targets
}

fn normalize_candidate(path: &Path) -> PathBuf {
    let mut ancestor = path.parent().unwrap_or(path);
    while let Some(parent) = ancestor.parent() {
        if let Ok(mut base) = fs::canonicalize(ancestor) {
            let suffix = path.strip_prefix(ancestor).unwrap_or(Path::new(""));
            for component in suffix.components() {
                base.push(component.as_os_str());
            }
            return base;
        }
        ancestor = parent;
    }
    path.to_owned()
}

fn push_error(job: &mut IndexJob, message: String) {
    if job.errors.len() < 100 {
        job.errors.push(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn request(query: &str) -> SearchRequest {
        SearchRequest {
            query: query.into(),
            ..Default::default()
        }
    }

    #[test]
    fn scan_selects_configuration_under_the_mutation_lock() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        let content = "indexed document ".repeat(30);
        fs::write(folder.path().join("notes.txt"), content)?;
        let config = || {
            assert!(matches!(
                engine.mutation.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
            let mut config = AppConfig::default();
            config.rag.chunk_size = 100;
            config.rag.chunk_overlap = 0;
            config
        };
        let job = engine.scan_impl(&root.id, config, None, true)?;
        assert_eq!(job.status, "completed");
        assert!(engine.status()?.chunks > 1);
        Ok(())
    }

    #[test]
    fn directory_snapshot_keeps_page_order_after_file_changes() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        for name in ["a.bin", "b.bin", "c.bin"] {
            fs::write(folder.path().join(name), b"file")?;
        }
        let first = engine.list_directory(&root.id, "", 0, 1)?;
        assert_eq!(first.entries[0].name, "a.bin");
        let id = first.snapshot_id.as_deref().unwrap();
        fs::remove_file(folder.path().join("a.bin"))?;
        fs::write(folder.path().join("0.bin"), b"file")?;
        let second = engine.list_directory_snapshot(&root.id, "", 1, 1, Some(id))?;
        assert_eq!(second.entries[0].name, "b.bin");
        assert_eq!(second.total, first.total);
        let fresh = engine.list_directory(&root.id, "", 0, 1)?;
        assert_eq!(fresh.entries[0].name, "0.bin");
        assert_ne!(fresh.snapshot_id, first.snapshot_id);
        assert!(
            engine
                .list_directory_snapshot(&root.id, "wrong", 1, 1, Some(id))
                .unwrap_err()
                .is::<DirectorySnapshotExpired>()
        );
        lock(&engine.directory_snapshots)?.clear();
        assert!(
            engine
                .list_directory_snapshot(&root.id, "", 1, 1, Some(id))
                .unwrap_err()
                .is::<DirectorySnapshotExpired>()
        );
        Ok(())
    }

    #[test]
    fn directory_snapshots_belong_to_a_single_root_registration() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        fs::write(folder.path().join("a.bin"), b"first")?;
        fs::write(folder.path().join("b.bin"), b"second")?;
        let engine = Engine::open(data.path())?;
        let path = folder.path().to_str().unwrap();
        let root = engine.add_root(path, None, false)?;
        let first = engine.list_directory(&root.id, "", 0, 1)?;
        let snapshot = first.snapshot_id.unwrap();
        engine.remove_root(&root.id)?;
        fs::remove_file(folder.path().join("b.bin"))?;
        fs::write(folder.path().join("c.bin"), b"third")?;
        let registered = engine.add_root(path, None, false)?;
        assert_eq!(root.id, registered.id);
        assert!(
            engine
                .list_directory_snapshot(&registered.id, "", 1, 1, Some(&snapshot))
                .unwrap_err()
                .is::<DirectorySnapshotExpired>()
        );
        let current = engine.list_directory(&registered.id, "", 1, 1)?;
        assert_eq!(current.entries[0].name, "c.bin");
        Ok(())
    }

    #[test]
    fn index_counts_migrate_and_track_cascades_and_replacements() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON;
             CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             CREATE TABLE roots(id TEXT PRIMARY KEY);
             CREATE TABLE documents(id TEXT PRIMARY KEY,root_id TEXT NOT NULL REFERENCES roots(id) ON DELETE CASCADE);
             CREATE TABLE chunks(id TEXT PRIMARY KEY,document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE);
             CREATE TABLE vector_namespaces(namespace TEXT PRIMARY KEY);
             CREATE TABLE embeddings(namespace TEXT REFERENCES vector_namespaces(namespace) ON DELETE CASCADE,
                 chunk_id TEXT REFERENCES chunks(id) ON DELETE CASCADE,vector BLOB,PRIMARY KEY(namespace,chunk_id));
             CREATE INDEX embeddings_chunk ON embeddings(chunk_id);
             INSERT INTO roots VALUES('a'),('b');
             INSERT INTO documents VALUES('d1','a'),('d2','b');
             INSERT INTO chunks VALUES('c1','d1'),('c2','d2');
             INSERT INTO vector_namespaces VALUES('n1'),('n2');
             INSERT INTO embeddings VALUES('n1','c1',X'00'),('n2','c1',X'00');",
        )?;
        initialize_index_counts(&db)?;
        initialize_index_counts(&db)?;
        assert_eq!(index_count(&db, "documents", "")?, 2);
        assert_eq!(index_count(&db, "chunks", "")?, 2);
        assert_eq!(index_count(&db, "embedded_chunks", "")?, 1);
        assert_eq!(index_count(&db, "root_documents", "a")?, 1);
        assert_eq!(index_count(&db, "namespace_embeddings", "n1")?, 1);
        db.execute_batch(
            "INSERT OR REPLACE INTO embeddings VALUES('n1','c1',X'01');
             INSERT INTO embeddings VALUES('n1','c2',X'01');
             UPDATE documents SET root_id='a' WHERE id='d2';",
        )?;
        assert_eq!(index_count(&db, "embedded_chunks", "")?, 2);
        assert_eq!(index_count(&db, "root_documents", "a")?, 2);
        assert_eq!(index_count(&db, "root_documents", "b")?, 0);
        assert_eq!(index_count(&db, "namespace_embeddings", "n1")?, 2);
        db.execute_batch("DELETE FROM vector_namespaces WHERE namespace='n1';")?;
        assert_eq!(index_count(&db, "embedded_chunks", "")?, 1);
        assert_eq!(index_count(&db, "namespace_embeddings", "n1")?, 0);
        db.execute_batch("DELETE FROM roots WHERE id='a';")?;
        assert_eq!(index_count(&db, "documents", "")?, 0);
        assert_eq!(index_count(&db, "chunks", "")?, 0);
        assert_eq!(index_count(&db, "embedded_chunks", "")?, 0);
        assert_eq!(index_count(&db, "root_documents", "a")?, 0);
        assert_eq!(index_count(&db, "namespace_embeddings", "n2")?, 0);
        Ok(())
    }

    #[test]
    fn root_registrations_do_not_depend_on_document_counts() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, true)?;
        fs::write(folder.path().join("document.txt"), "Indexed document")?;
        engine.scan(&root.id, &AppConfig::default())?;
        let registrations = engine.list_root_registrations()?;
        assert_eq!(registrations.len(), 1);
        assert_eq!(registrations[0].id, root.id);
        assert_eq!(registrations[0].path, root.path);
        assert!(registrations[0].watch);
        assert_eq!(engine.list_roots()?[0].file_count, 1);
        engine.set_root_watch(&root.id, false)?;
        assert!(!engine.list_root_registrations()?[0].watch);
        engine.remove_root(&root.id)?;
        assert!(engine.list_root_registrations()?.is_empty());
        Ok(())
    }

    #[test]
    fn read_only_roots_cannot_be_made_writable_by_re_registering_them() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_read_only_root(folder.path().to_str().unwrap(), Some("Remote"))?;
        assert!(root.read_only);
        assert!(!root.watch);
        assert!(engine.root_is_read_only(&root.id)?);
        assert!(engine.set_root_watch(&root.id, true).is_err());

        let registered = engine.add_root(folder.path().to_str().unwrap(), None, true)?;
        assert!(registered.read_only);
        assert!(!registered.watch);
        assert!(engine.root_is_read_only(&registered.id)?);

        engine.remove_root(&root.id)?;
        let local = engine.add_root(folder.path().to_str().unwrap(), None, true)?;
        assert!(!local.read_only);
        assert!(local.watch);
        Ok(())
    }

    #[test]
    fn embedding_batches_advance_past_completed_chunks_and_include_new_documents() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        let config = AppConfig::default();
        fs::write(folder.path().join("first.txt"), "first document")?;
        fs::write(folder.path().join("second.txt"), "second document")?;
        engine.scan(&root.id, &config)?;
        let first = engine.pending_embeddings_after("cursor", 0, 1)?;
        assert_eq!(first.rows.len(), 1);
        let second = engine.pending_embeddings_after("cursor", first.cursor, 1)?;
        assert_eq!(second.rows.len(), 1);
        assert!(second.cursor > first.cursor);
        assert_ne!(first.rows[0].0, second.rows[0].0);
        let idle = engine.pending_embeddings_after("cursor", second.cursor, 1)?;
        assert!(idle.rows.is_empty());
        assert_eq!(idle.cursor, second.cursor);
        let new_file = folder.path().join("third.txt");
        fs::write(&new_file, "third document")?;
        engine.scan_paths(&root.id, &[new_file], &config)?;
        let third = engine.pending_embeddings_after("cursor", idle.cursor, 1)?;
        assert_eq!(third.rows.len(), 1);
        assert_eq!(third.rows[0].1, "third document");
        assert!(third.cursor > idle.cursor);
        Ok(())
    }

    #[test]
    fn excessive_chunk_overlap_does_not_prevent_indexing_other_documents() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        fs::write(folder.path().join("large.txt"), "a".repeat(100_200))?;
        fs::write(folder.path().join("small.txt"), "IndependentDocumentMarker")?;
        let mut config = AppConfig::default();
        config.rag.chunk_size = 100;
        config.rag.chunk_overlap = 99;
        let job = engine.scan(&root.id, &config)?;
        assert_eq!(job.indexed, 1);
        assert!(job.errors.iter().any(|error| error.contains("100000")));
        assert_eq!(engine.status()?.documents, 1);
        assert_eq!(
            engine
                .keyword_search(&request("IndependentDocumentMarker"), 10)?
                .len(),
            1
        );
        Ok(())
    }

    #[test]
    fn original_file_reads_do_not_wait_for_indexing() -> Result<()> {
        let data = TempDir::new()?;
        let engine = Engine::open(data.path())?;
        let mutation = lock(&engine.mutation)?;
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let result = engine.with_file_read(|| Ok(42));
                sender.send(result).unwrap();
            });
            let result = receiver.recv_timeout(std::time::Duration::from_secs(2));
            drop(mutation);
            assert_eq!(
                result
                    .expect("file read blocked by index mutation")
                    .unwrap(),
                42
            );
        });
        Ok(())
    }

    #[tokio::test]
    async fn original_file_endpoints_do_not_wait_for_indexing() -> Result<()> {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;

        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        fs::write(folder.path().join("notes.txt"), "content")?;
        let state =
            crate::app::AppState::open(data.path(), None, vec!["localhost".into()], vec![])?;
        let root = state
            .engine
            .add_root(folder.path().to_str().unwrap(), None, false)?;
        let (locked, ready) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let engine = state.engine.clone();
        let holder = std::thread::spawn(move || {
            let _mutation = lock(&engine.mutation)?;
            locked.send(()).unwrap();
            Ok::<_, anyhow::Error>(
                released
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .is_ok(),
            )
        });
        ready.await?;
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            for endpoint in ["text?path=notes.txt", "file?path=notes.txt"] {
                let response = crate::app::router(state.clone())
                    .oneshot(
                        Request::builder()
                            .uri(format!("/api/roots/{}/{endpoint}", root.id))
                            .header("host", "localhost")
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), 200);
            }
        })
        .await;
        let released_before_timeout = release.send(()).is_ok();
        assert!(holder.join().unwrap()?);
        assert!(released_before_timeout);
        result.expect("original file endpoints blocked by index mutation");
        Ok(())
    }

    #[test]
    fn chinese_incremental_rename_delete_and_restart() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        fs::write(
            folder.path().join("中文.md"),
            "南京市长江大桥的建设与自然语言处理。全文检索支持中文分词。",
        )?;
        let root;
        {
            let engine = Engine::open(data.path())?;
            root = engine.add_root(folder.path().to_str().unwrap(), None, true)?;
            let job = engine.scan(&root.id, &AppConfig::default())?;
            assert_eq!(job.indexed, 1);
            let hits = engine.keyword_search(&request("中文分词"), 10)?;
            assert_eq!(hits.len(), 1);
            assert!(hits[0].text.contains("南京市"));
            assert_eq!(engine.scan(&root.id, &AppConfig::default())?.indexed, 0);
            fs::write(folder.path().join("中文.md"), "向量数据库支持语义查询。")?;
            engine.scan(&root.id, &AppConfig::default())?;
            assert!(engine.keyword_search(&request("长江大桥"), 10)?.is_empty());
            assert_eq!(engine.keyword_search(&request("语义查询"), 10)?.len(), 1);
            fs::rename(
                folder.path().join("中文.md"),
                folder.path().join("重命名.md"),
            )?;
            let job = engine.scan(&root.id, &AppConfig::default())?;
            assert_eq!((job.indexed, job.removed), (1, 1));
        }
        let engine = Engine::open(data.path())?;
        assert_eq!(engine.keyword_search(&request("语义查询"), 10)?.len(), 1);
        fs::remove_file(folder.path().join("重命名.md"))?;
        assert_eq!(engine.scan(&root.id, &AppConfig::default())?.removed, 1);
        assert_eq!(engine.status()?.chunks, 0);
        assert!(engine.keyword_search(&request("语义查询"), 10)?.is_empty());
        Ok(())
    }

    #[test]
    fn restarting_marks_interrupted_index_jobs_as_failed() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        fs::write(folder.path().join("document.txt"), "Indexed content")?;
        let root_id;
        let completed_id;
        {
            let engine = Engine::open(data.path())?;
            let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
            root_id = root.id;
            let completed = engine.scan(&root_id, &AppConfig::default())?;
            assert_eq!(completed.status, "completed");
            completed_id = completed.id;
            let interrupted = IndexJob {
                id: "interrupted".into(),
                root_id: root_id.clone(),
                status: "running".into(),
                started_at: now(),
                scanned: 17,
                indexed: 3,
                skipped: 14,
                errors: vec!["已有错误".into()],
                ..Default::default()
            };
            engine.save_job(&interrupted)?;
            lock(&engine.db)?
                .execute("UPDATE roots SET status='indexing' WHERE id=?1", [&root_id])?;
        }

        let engine = Engine::open(data.path())?;
        assert_eq!(engine.list_roots()?[0].status, "pending");
        assert!(!engine.status()?.indexing);
        let jobs = engine.list_jobs()?;
        let interrupted = jobs.iter().find(|job| job.id == "interrupted").unwrap();
        assert_eq!(interrupted.status, "failed");
        assert_eq!(interrupted.scanned, 17);
        assert_eq!(interrupted.indexed, 3);
        assert_eq!(interrupted.skipped, 14);
        assert_eq!(interrupted.errors.len(), 2);
        assert_eq!(interrupted.errors[0], "已有错误");
        assert_eq!(interrupted.errors[1], "服务已重启，索引任务已中断");
        let finished = interrupted.finished_at.clone().unwrap();
        let completed = jobs.iter().find(|job| job.id == completed_id).unwrap();
        assert_eq!(completed.status, "completed");
        assert!(completed.errors.is_empty());
        assert_eq!(completed.indexed, 1);
        drop(engine);

        let engine = Engine::open(data.path())?;
        let jobs = engine.list_jobs()?;
        let interrupted = jobs.iter().find(|job| job.id == "interrupted").unwrap();
        assert_eq!(interrupted.finished_at.as_deref(), Some(finished.as_str()));
        assert_eq!(interrupted.errors.len(), 2);
        Ok(())
    }

    #[test]
    fn keyword_filters_are_independent_of_duplicate_values() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        fs::write(folder.path().join("a.txt"), "document search")?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        engine.scan(&root.id, &AppConfig::default())?;
        let mut query = request("document");
        query.root_ids = vec![root.id.clone()];
        query.extensions = vec!["txt".into()];
        let first = engine.keyword_search(&query, 10)?;
        assert_eq!(first.len(), 1);
        query.root_ids.push(root.id);
        query.extensions.push(".TXT".into());
        let duplicate = engine.keyword_search(&query, 10)?;
        assert_eq!(duplicate.len(), 1);
        assert_eq!(first[0].chunk_id, duplicate[0].chunk_id);
        assert_eq!(first[0].score, duplicate[0].score);
        Ok(())
    }

    #[test]
    fn vector_namespaces_filters_and_reindex() -> Result<()> {
        let data = TempDir::new()?;
        let first = TempDir::new()?;
        let second = TempDir::new()?;
        fs::write(first.path().join("a.md"), "人工智能文件索引")?;
        fs::write(second.path().join("b.txt"), "自然语言文件检索")?;
        let engine = Engine::open(data.path())?;
        let a = engine.add_root(first.path().to_str().unwrap(), None, true)?;
        let b = engine.add_root(second.path().to_str().unwrap(), None, true)?;
        engine.scan(&a.id, &AppConfig::default())?;
        engine.scan(&b.id, &AppConfig::default())?;
        let chunks = engine.pending_embeddings("model-a", 20)?;
        engine.save_embeddings(
            "model-a",
            chunks
                .iter()
                .enumerate()
                .map(|(i, (id, _))| {
                    (
                        id.clone(),
                        if i == 0 {
                            vec![1.0, 0.0]
                        } else {
                            vec![0.0, 1.0]
                        },
                    )
                })
                .collect(),
        )?;
        assert_eq!(engine.embedding_count("model-a")?, 2);
        assert!(engine.has_embeddings("model-a")?);
        assert!(!engine.has_embeddings("missing")?);
        assert!(!engine.has_embeddings("model-b")?);
        assert!(engine.pending_embeddings("model-a", 20)?.is_empty());
        assert_eq!(engine.pending_embeddings("model-b", 20)?.len(), 2);
        engine.save_embeddings("model-b", vec![(chunks[0].0.clone(), vec![1.0, 0.0])])?;
        assert!(engine.has_embeddings("model-b")?);
        assert_eq!(engine.status()?.embedded_chunks, 2);
        assert_eq!(
            engine
                .status_for_embedding(Some("model-a"))?
                .embedded_chunks,
            2
        );
        assert_eq!(
            engine
                .status_for_embedding(Some("model-b"))?
                .embedded_chunks,
            1
        );
        assert_eq!(
            engine
                .status_for_embedding(Some("missing"))?
                .embedded_chunks,
            0
        );
        assert_eq!(engine.status_for_embedding(None)?.embedded_chunks, 0);
        let mut query = request("索引");
        query.root_ids = vec![b.id.clone()];
        query.extensions = vec![".MD".into()];
        assert!(
            engine
                .vector_search(&query, "model-a", &[1.0, 0.0], 20)?
                .is_empty()
        );
        assert!(!lock(&engine.vectors)?.contains_key("model-a"));
        query.extensions = vec![".TXT".into()];
        let hits = engine.vector_search(&query, "model-a", &[1.0, 0.0], 20)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].root_id, b.id);
        let mut extension_query = request("索引");
        extension_query.extensions = vec![".MD".into(), "md".into()];
        let hits = engine.vector_search(&extension_query, "model-a", &[0.0, 1.0], 20)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].root_id, a.id);
        assert!(
            engine
                .save_embeddings("model-a", vec![(chunks[0].0.clone(), vec![1.0, 0.0, 0.0])])
                .is_err()
        );
        assert!(
            engine
                .vector_search(&query, "model-a", &[0.0, 0.0], 10)
                .is_err()
        );
        engine.remove_root(&b.id)?;
        assert!(
            engine
                .vector_search(&query, "model-a", &[1.0, 0.0], 20)?
                .is_empty()
        );
        let other_ready = engine.has_embeddings("model-b")?;
        engine.clear_embeddings("model-a")?;
        assert_eq!(engine.embedding_count("model-a")?, 0);
        assert!(!engine.has_embeddings("model-a")?);
        assert_eq!(engine.has_embeddings("model-b")?, other_ready);
        Ok(())
    }

    #[test]
    fn scan_progress_persists_skipped_files_without_new_index_entries() -> Result<()> {
        let data = TempDir::new()?;
        let engine = Engine::open(data.path())?;
        let mut job = IndexJob {
            id: "progress".into(),
            root_id: "root".into(),
            status: "running".into(),
            started_at: now(),
            ..Default::default()
        };
        engine.save_job(&job)?;
        job.scanned = 400;
        job.skipped = 400;
        let mut last_saved = Instant::now() - Duration::from_secs(2);
        engine.save_scan_progress(&job, &mut last_saved)?;
        let jobs = engine.list_jobs()?;
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, "running");
        assert_eq!(
            (jobs[0].scanned, jobs[0].indexed, jobs[0].skipped),
            (400, 0, 400)
        );
        Ok(())
    }

    #[test]
    fn unreadable_document_contents_remove_stale_search_results() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let path = folder.path().join("document.txt");
        fs::write(&path, "OriginalDocumentMarker")?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        let config = AppConfig::default();
        engine.scan(&root.id, &config)?;
        let query = request("OriginalDocumentMarker");
        assert_eq!(engine.keyword_search(&query, 10)?.len(), 1);
        let chunks = engine.pending_embeddings("test", 10)?;
        assert_eq!(chunks.len(), 1);
        engine.save_embeddings("test", vec![(chunks[0].0.clone(), vec![1.0, 0.0])])?;
        assert_eq!(
            engine.vector_search(&query, "test", &[1.0, 0.0], 10)?.len(),
            1
        );

        fs::write(&path, b"\0invalid binary content")?;
        let job = engine.scan_paths(&root.id, std::slice::from_ref(&path), &config)?;
        assert_eq!(job.status, "completed_with_errors");
        assert_eq!(job.removed, 1);
        assert!(engine.keyword_search(&query, 10)?.is_empty());
        assert!(
            engine
                .vector_search(&query, "test", &[1.0, 0.0], 10)?
                .is_empty()
        );
        assert_eq!(engine.embedding_count("test")?, 0);
        drop(engine);

        let engine = Engine::open(data.path())?;
        assert!(engine.keyword_search(&query, 10)?.is_empty());
        fs::write(&path, "RecoveredDocumentMarker")?;
        assert_eq!(engine.reconcile(&root.id, &config)?.indexed, 1);
        assert_eq!(
            engine
                .keyword_search(&request("RecoveredDocumentMarker"), 10)?
                .len(),
            1
        );
        Ok(())
    }

    #[test]
    fn unavailable_root_preserves_data_and_exclusions_apply() -> Result<()> {
        let data = TempDir::new()?;
        let parent = TempDir::new()?;
        let folder = parent.path().join("docs");
        fs::create_dir(&folder)?;
        fs::create_dir(folder.join("node_modules"))?;
        fs::write(folder.join("node_modules/ignore.txt"), "不应检索到的内容")?;
        fs::write(folder.join("visible.txt"), "目录断开后保留已有索引")?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.to_str().unwrap(), None, true)?;
        engine.scan(&root.id, &AppConfig::default())?;
        assert_eq!(engine.status()?.documents, 1);
        fs::rename(&folder, parent.path().join("disconnected"))?;
        let job = engine.scan(&root.id, &AppConfig::default())?;
        assert_eq!(job.status, "failed");
        assert_eq!(engine.status()?.documents, 1);
        assert_eq!(engine.list_roots()?[0].status, "unavailable");
        fs::rename(parent.path().join("disconnected"), &folder)?;
        engine.scan(&root.id, &AppConfig::default())?;
        assert_eq!(engine.list_roots()?[0].status, "ready");
        Ok(())
    }

    #[test]
    fn incremental_scope_and_hash_checks() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let first = folder.path().join("first.md");
        let second = folder.path().join("second.md");
        fs::write(&first, "第一份中文记录")?;
        fs::write(&second, "第二份中文记录")?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, true)?;
        engine.scan(&root.id, &AppConfig::default())?;
        let old_time = fs::metadata(&first)?.modified()?;
        fs::write(&first, "第一份向量记录")?;
        fs::File::options()
            .write(true)
            .open(&first)?
            .set_modified(old_time)?;
        fs::write(&second, "第三份改变记录")?;
        let job = engine.scan_paths(
            &root.id,
            std::slice::from_ref(&first),
            &AppConfig::default(),
        )?;
        assert_eq!((job.scanned, job.indexed, job.removed), (1, 1, 0));
        assert_eq!(engine.keyword_search(&request("向量"), 10)?.len(), 1);
        assert!(engine.keyword_search(&request("改变"), 10)?.is_empty());
        fs::remove_file(&first)?;
        let job = engine.scan_paths(
            &root.id,
            std::slice::from_ref(&first),
            &AppConfig::default(),
        )?;
        assert_eq!(job.removed, 1);
        assert_eq!(engine.status()?.documents, 1);
        engine.reconcile(&root.id, &AppConfig::default())?;
        assert_eq!(engine.keyword_search(&request("改变"), 10)?.len(), 1);
        Ok(())
    }

    #[test]
    fn incremental_scans_respect_excluded_relative_ancestors() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let excluded = folder.path().join("reports/archive/nested");
        fs::create_dir_all(&excluded)?;
        let document = excluded.join("hidden.txt");
        let visible = folder.path().join("reports/visible.txt");
        fs::write(&document, "ExcludedDocumentMarker")?;
        fs::write(&visible, "VisibleDocumentMarker")?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        let mut config = AppConfig::default();
        config.indexing.exclude_patterns = vec!["reports/archive".into()];
        engine.scan(&root.id, &config)?;
        assert_eq!(engine.status()?.documents, 1);
        engine.scan_paths(&root.id, std::slice::from_ref(&document), &config)?;
        engine.scan_paths(&root.id, std::slice::from_ref(&excluded), &config)?;
        assert_eq!(engine.status()?.documents, 1);
        assert!(
            engine
                .keyword_search(&request("ExcludedDocumentMarker"), 10)?
                .is_empty()
        );
        assert_eq!(
            engine
                .keyword_search(&request("VisibleDocumentMarker"), 10)?
                .len(),
            1
        );
        Ok(())
    }

    #[test]
    fn incremental_directory_cleanup_respects_path_component_boundaries() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let removed = folder.path().join("Reports");
        let sibling = folder.path().join("ReportsArchive");
        fs::create_dir_all(removed.join("Nested"))?;
        fs::create_dir(&sibling)?;
        fs::write(removed.join("first.md"), "RemovedMarker")?;
        fs::write(removed.join("Nested/second.md"), "RemovedMarker")?;
        fs::write(sibling.join("keep.md"), "RetainedMarker")?;
        fs::write(folder.path().join("Reports.md"), "RetainedMarker")?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        let config = AppConfig::default();
        engine.scan(&root.id, &config)?;
        fs::remove_dir_all(&removed)?;
        let job = engine.scan_paths(
            &root.id,
            &[removed.join("first.md"), removed.clone(), removed],
            &config,
        )?;
        assert_eq!(job.removed, 2);
        assert_eq!(engine.status()?.documents, 2);
        let removed_hits = engine.keyword_search(&request("RemovedMarker"), 10)?;
        let retained_hits = engine.keyword_search(&request("RetainedMarker"), 10)?;
        assert!(removed_hits.is_empty());
        assert_eq!(retained_hits.len(), 2);
        Ok(())
    }

    #[test]
    fn vectors_survive_restart_and_large_values_are_normalized() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        fs::write(folder.path().join("document.txt"), "向量持久化")?;
        {
            let engine = Engine::open(data.path())?;
            let root = engine.add_root(folder.path().to_str().unwrap(), None, true)?;
            engine.scan(&root.id, &AppConfig::default())?;
            let chunks = engine.pending_embeddings("large", 1)?;
            engine.save_embeddings(
                "large",
                vec![(chunks[0].0.clone(), vec![f32::MAX, f32::MAX])],
            )?;
            assert!(
                engine.vector_search(&request("向量"), "large", &[f32::MAX, f32::MAX], 1)?[0].score
                    > 0.999
            );
        }
        let engine = Engine::open(data.path())?;
        let hits = engine.vector_search(&request("向量"), "large", &[1.0, 1.0], 1)?;
        assert_eq!(hits.len(), 1);
        assert!(hits[0].score > 0.999);
        Ok(())
    }

    #[test]
    fn repeated_root_registration_publishes_committed_search_results() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        fs::write(folder.path().join("document.txt"), "索引重复注册测试")?;
        {
            let engine = Engine::open(data.path())?;
            for _ in 0..12 {
                let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
                engine.scan(&root.id, &AppConfig::default())?;
                assert_eq!(engine.keyword_search(&request("注册"), 10)?.len(), 1);
                engine.remove_root(&root.id)?;
                assert!(engine.keyword_search(&request("注册"), 10)?.is_empty());
            }
            let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
            engine.scan(&root.id, &AppConfig::default())?;
        }
        let engine = Engine::open(data.path())?;
        assert_eq!(engine.keyword_search(&request("注册"), 10)?.len(), 1);
        Ok(())
    }

    #[test]
    fn committed_search_remains_available_during_updates() -> Result<()> {
        use std::sync::{Arc, mpsc};
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        fs::write(folder.path().join("document.txt"), "并发查询保持响应")?;
        let engine = Arc::new(Engine::open(data.path())?);
        let root = engine.add_root(folder.path().to_str().unwrap(), None, true)?;
        engine.scan(&root.id, &AppConfig::default())?;
        let mutation = lock(&engine.mutation)?;
        engine.indexing.store(true, Ordering::Release);
        engine.text_dirty.store(true, Ordering::Release);
        let (tx, rx) = mpsc::channel();
        let worker = engine.clone();
        let thread = std::thread::spawn(move || {
            tx.send(worker.keyword_search(&request("查询"), 10))
                .unwrap();
        });
        let result = rx.recv_timeout(std::time::Duration::from_secs(2));
        engine.text_dirty.store(false, Ordering::Release);
        engine.indexing.store(false, Ordering::Release);
        drop(mutation);
        thread.join().unwrap();
        assert_eq!(result??.len(), 1);
        Ok(())
    }

    #[test]
    fn vector_cache_loads_multiple_batches() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        fs::write(
            folder.path().join("vectors.txt"),
            "数据向量检索测试与计算机系统研究的资料内容。".repeat(800),
        )?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        let mut config = AppConfig::default();
        config.rag.chunk_size = 32;
        config.rag.chunk_overlap = 0;
        engine.scan(&root.id, &config)?;
        let pending = engine.pending_embeddings("batched", 1000)?;
        assert!(pending.len() > 512);
        let expected = pending.len();
        engine.save_embeddings(
            "batched",
            pending
                .into_iter()
                .enumerate()
                .map(|(i, (id, _))| (id, vec![1.0, (i as f32) / 1000.0]))
                .collect(),
        )?;
        let hits = engine.vector_search(&request("数据"), "batched", &[1.0, 0.0], 10)?;
        assert_eq!(hits.len(), 10);
        assert!(hits[0].score > 0.999);
        assert_eq!(
            lock(&engine.vectors)?.get("batched").unwrap().index.size(),
            expected
        );
        Ok(())
    }

    #[test]
    fn document_pages_use_unicode_offsets_and_handle_end() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let content = "甲乙🦀ABC中文🙂尾";
        fs::write(folder.path().join("unicode.txt"), content)?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        engine.scan(&root.id, &AppConfig::default())?;
        let id = engine.keyword_search(&request("unicode"), 1)?[0]
            .document_id
            .clone();
        let first = engine.get_document_page(&id, 0, 3)?.unwrap();
        assert_eq!(first.document.content, "甲乙🦀");
        assert_eq!(first.total_characters, content.chars().count());
        assert_eq!(first.next_offset, Some(3));
        let second = engine.get_document_page(&id, 3, 3)?.unwrap();
        assert_eq!(second.document.content, "ABC");
        assert_eq!(second.offset, 3);
        let mut joined = String::new();
        let mut offset = 0;
        loop {
            let page = engine.get_document_page(&id, offset, 3)?.unwrap();
            joined.push_str(&page.document.content);
            match page.next_offset {
                Some(next) => offset = next,
                None => break,
            }
        }
        assert_eq!(joined, content);
        for offset in [
            content.chars().count(),
            content.chars().count() + 20,
            usize::MAX,
        ] {
            let page = engine.get_document_page(&id, offset, 4)?.unwrap();
            assert!(page.document.content.is_empty());
            assert_eq!(page.next_offset, None);
        }
        assert!(engine.get_document_page("missing", 0, 10)?.is_none());
        assert!(engine.get_document_page(&id, 0, 0).is_err());
        lock(&engine.db)?.execute("UPDATE documents SET content='' WHERE id=?1", [&id])?;
        let empty = engine.get_document_page(&id, 0, 10)?.unwrap();
        assert_eq!(empty.total_characters, 0);
        assert!(empty.document.content.is_empty());
        assert_eq!(empty.next_offset, None);
        Ok(())
    }

    #[test]
    fn document_pages_reject_revision_changes_between_reads() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let path = folder.path().join("document.txt");
        fs::write(&path, "AlphaMarker first revision")?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        let config = AppConfig::default();
        engine.scan(&root.id, &config)?;
        let id = engine.keyword_search(&request("AlphaMarker"), 10)?[0]
            .document_id
            .clone();
        let first = engine.get_document_page(&id, 0, 5)?.unwrap();
        let second = engine
            .get_document_page_checked(&id, 5, 10, Some(&first.revision))?
            .unwrap();
        assert_eq!(first.revision, second.revision);
        engine.reconcile(&root.id, &config)?;
        assert_eq!(
            engine.get_document_page(&id, 0, 5)?.unwrap().revision,
            first.revision
        );
        fs::write(&path, "BetaMarker revised document")?;
        engine.reconcile(&root.id, &config)?;
        assert!(
            engine
                .get_document_page_checked(&id, 5, 10, Some(&first.revision))
                .unwrap_err()
                .is::<DocumentRevisionChanged>()
        );
        let current = engine.get_document_page(&id, 0, 5)?.unwrap();
        assert_ne!(current.revision, first.revision);
        assert_eq!(current.document.content, "BetaM");
        Ok(())
    }

    #[test]
    fn document_pages_read_a_bounded_slice_of_large_text() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        fs::write(folder.path().join("large.txt"), "Large document")?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        engine.scan(&root.id, &AppConfig::default())?;
        let id = engine.keyword_search(&request("Large"), 1)?[0]
            .document_id
            .clone();
        let pattern = "中文🦀ABC";
        lock(&engine.db)?.execute(
            "UPDATE documents SET content=?2 WHERE id=?1",
            params![id, pattern.repeat(300_000)],
        )?;
        let page = engine.get_document_page(&id, 1_500_000, 17)?.unwrap();
        assert_eq!(
            page.document.content,
            pattern.chars().cycle().take(17).collect::<String>()
        );
        assert_eq!(page.total_characters, 1_800_000);
        assert_eq!(page.next_offset, Some(1_500_017));
        let end = engine.get_document_page(&id, 1_799_998, 100)?.unwrap();
        assert_eq!(end.document.content, "BC");
        assert_eq!(end.next_offset, None);
        assert_eq!(
            engine.get_document(&id)?.unwrap().content.chars().count(),
            1_800_000
        );
        Ok(())
    }

    #[test]
    fn case_only_renames_keep_one_document_and_remove_old_vectors() -> Result<()> {
        let data = TempDir::new()?;
        let parent = TempDir::new()?;
        let original_root = parent.path().join("Documents");
        let original_dir = original_root.join("Folder");
        fs::create_dir_all(&original_dir)?;
        let original_file = original_dir.join("File.md");
        fs::write(&original_file, "Case rename 中文文档")?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(original_root.to_str().unwrap(), None, false)?;
        let config = AppConfig::default();
        engine.scan(&root.id, &config)?;
        let original_id = engine.keyword_search(&request("Case"), 10)?[0]
            .document_id
            .clone();
        let chunk = engine.pending_embeddings("case", 1)?.remove(0);
        engine.save_embeddings("case", vec![(chunk.0, vec![1.0, 0.0])])?;
        let renamed_file = original_dir.join("file.md");
        fs::rename(&original_file, &renamed_file)?;
        engine.scan_paths(&root.id, &[original_file, renamed_file], &config)?;
        assert_eq!(engine.status()?.documents, 1);
        assert!(engine.get_document(&original_id)?.is_none());
        assert_eq!(engine.embedding_count("case")?, 0);
        let renamed_dir = original_root.join("folder");
        fs::rename(&original_dir, &renamed_dir)?;
        engine.scan_paths(&root.id, &[original_dir, renamed_dir], &config)?;
        assert_eq!(engine.status()?.documents, 1);
        let renamed_root = parent.path().join("documents");
        fs::rename(&original_root, &renamed_root)?;
        let current_root = if original_root.is_dir() {
            engine.scan_paths(
                &root.id,
                &[original_root.clone(), renamed_root.clone()],
                &config,
            )?;
            renamed_root
        } else {
            fs::rename(&renamed_root, &original_root)?;
            original_root
        };
        assert_eq!(engine.status()?.documents, 1);
        let hits = engine.keyword_search(&request("Case"), 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "file.md");
        assert!(
            Path::new(&hits[0].path).ends_with(
                Path::new(current_root.file_name().unwrap())
                    .join("folder")
                    .join("file.md")
            )
        );
        let page = engine
            .get_document_page(&hits[0].document_id, 0, 10)?
            .unwrap();
        assert_eq!(page.document.path, hits[0].path);
        let roots = engine.list_roots()?;
        assert!(Path::new(&roots[0].path).ends_with(current_root.file_name().unwrap()));
        #[cfg(windows)]
        {
            assert!(!hits[0].path.starts_with(r"\\?\"));
            assert!(!page.document.path.starts_with(r"\\?\"));
            assert!(
                !serde_json::to_value(&roots[0])?["path"]
                    .as_str()
                    .unwrap()
                    .starts_with(r"\\?\")
            );
            assert_eq!(
                display_path(r"\\?\UNC\server\share\文档.md"),
                r"\\server\share\文档.md"
            );
            assert_eq!(display_path(r"\\?\C:\资料\文档.md"), r"C:\资料\文档.md");
        }
        let file = current_root.join("folder").join("file.md");
        fs::remove_file(&file)?;
        engine.scan_paths(&root.id, &[file], &config)?;
        assert_eq!(engine.status()?.documents, 0);
        assert!(engine.keyword_search(&request("Case"), 10)?.is_empty());
        Ok(())
    }

    #[test]
    fn concurrent_embedding_updates_match_persisted_vectors() -> Result<()> {
        use std::sync::{Arc, Barrier};
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        fs::write(folder.path().join("vectors.md"), "并发向量更新")?;
        let engine = Arc::new(Engine::open(data.path())?);
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        engine.scan(&root.id, &AppConfig::default())?;
        let chunk = engine.pending_embeddings("concurrent", 1)?.remove(0).0;
        engine.save_embeddings("concurrent", vec![(chunk.clone(), vec![1.0, 0.0])])?;
        engine.vector_search(&request("更新"), "concurrent", &[1.0, 0.0], 1)?;
        let barrier = Arc::new(Barrier::new(5));
        let mut threads = Vec::new();
        for worker in 0usize..4 {
            let engine = engine.clone();
            let barrier = barrier.clone();
            let chunk = chunk.clone();
            threads.push(std::thread::spawn(move || {
                for round in 0..40 {
                    barrier.wait();
                    let vector = if (worker + round).is_multiple_of(2) {
                        vec![1.0, 0.0]
                    } else {
                        vec![0.0, 1.0]
                    };
                    engine
                        .save_embeddings("concurrent", vec![(chunk.clone(), vector)])
                        .unwrap();
                    barrier.wait();
                }
            }));
        }
        let mut mismatch = false;
        for _ in 0..40 {
            barrier.wait();
            barrier.wait();
            let bytes: Vec<u8> = lock(&engine.db)?.query_row(
                "SELECT vector FROM embeddings WHERE namespace='concurrent' AND chunk_id=?1",
                [&chunk],
                |row| row.get(0),
            )?;
            let expected = f32::from_le_bytes(bytes[..4].try_into().unwrap());
            let hits = engine.vector_search(&request("更新"), "concurrent", &[1.0, 0.0], 1)?;
            mismatch |= hits.len() != 1 || (hits[0].score - expected).abs() > 1e-5;
        }
        for worker in threads {
            worker.join().unwrap();
        }
        assert!(!mismatch);
        drop(engine);
        let reopened = Engine::open(data.path())?;
        assert_eq!(
            reopened
                .vector_search(&request("更新"), "concurrent", &[1.0, 0.0], 1)?
                .len(),
            1
        );
        Ok(())
    }

    #[test]
    fn adding_a_root_returns_its_persisted_identity() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        lock(&engine.db)?.execute(
            "UPDATE roots SET id='persisted-root-id' WHERE id=?1",
            [&root.id],
        )?;
        let updated = engine.add_root(folder.path().to_str().unwrap(), Some("资料"), true)?;
        assert_eq!(updated.id, "persisted-root-id");
        assert_eq!(updated.name, "资料");
        assert!(updated.watch);
        assert_eq!(engine.list_roots()?.len(), 1);
        Ok(())
    }

    #[test]
    fn directory_scope_preserves_filesystem_case_rules() -> Result<()> {
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let actual = folder.path().join("Reports").join("Ärchive");
        let alternate = folder.path().join("reports").join("ärchive");
        fs::create_dir_all(&actual)?;
        fs::write(actual.join("upper.md"), "目录范围检索内容 Upper")?;
        let insensitive = alternate.is_dir();
        if !insensitive {
            fs::create_dir_all(&alternate)?;
            fs::write(alternate.join("lower.md"), "目录范围检索内容 Lower")?;
        }
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        engine.scan(&root.id, &AppConfig::default())?;
        let embeddings = engine
            .pending_embeddings("directory-case", 10)?
            .into_iter()
            .map(|(id, _)| (id, vec![1.0, 0.0]))
            .collect();
        engine.save_embeddings("directory-case", embeddings)?;
        let mut query = request("目录");
        query.directory = Some(DirectoryScope {
            root_id: root.id.clone(),
            path: "reports/ärchive".into(),
            recursive: true,
        });
        let expected = if insensitive { "upper.md" } else { "lower.md" };
        let lexical = engine.keyword_search(&query, 10)?;
        assert_eq!(lexical.len(), 1);
        assert_eq!(lexical[0].title, expected);
        let vector = engine.vector_search(&query, "directory-case", &[1.0, 0.0], 10)?;
        assert_eq!(vector.len(), 1);
        assert_eq!(vector[0].document_id, lexical[0].document_id);
        let listing = engine.list_directory(&root.id, "reports/ärchive", 0, 10)?;
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(
            listing.entries[0].document_id.as_ref(),
            Some(&lexical[0].document_id)
        );
        assert_eq!(
            listing.path,
            if insensitive {
                "Reports/Ärchive"
            } else {
                "reports/ärchive"
            }
        );
        query.directory.as_mut().unwrap().path = "Reports/Ärchive".into();
        let original = engine.keyword_search(&query, 10)?;
        assert_eq!(original.len(), 1);
        assert_eq!(original[0].title, "upper.md");
        if !insensitive {
            assert_ne!(original[0].document_id, lexical[0].document_id);
            query.directory.as_mut().unwrap().path = "REPORTS/ÄRCHIVE".into();
            assert!(engine.keyword_search(&query, 10)?.is_empty());
        }
        Ok(())
    }

    #[test]
    fn directory_scope_remains_searchable_while_offline() -> Result<()> {
        let data = TempDir::new()?;
        let parent = TempDir::new()?;
        let root_path = parent.path().join("Library");
        let selected = root_path.join("Reports").join("Archive");
        fs::create_dir_all(&selected)?;
        fs::write(selected.join("notes.md"), "离线目录资料仍可检索")?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(root_path.to_str().unwrap(), None, false)?;
        engine.scan(&root.id, &AppConfig::default())?;
        let scope = DirectoryScope {
            root_id: root.id.clone(),
            path: "Reports/Archive".into(),
            recursive: true,
        };
        let retained = engine.directory_path(&scope)?;
        let mut query = request("资料");
        query.directory = Some(scope.clone());
        fs::rename(&selected, parent.path().join("detached"))?;
        assert_eq!(engine.directory_path(&scope)?, retained);
        assert_eq!(engine.keyword_search(&query, 10)?.len(), 1);
        fs::rename(&root_path, parent.path().join("offline"))?;
        assert_eq!(engine.directory_path(&scope)?, retained);
        assert_eq!(engine.keyword_search(&query, 10)?.len(), 1);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn directory_scope_rejects_symbolic_link_redirects() -> Result<()> {
        use std::os::unix::fs::symlink;
        let data = TempDir::new()?;
        let folder = TempDir::new()?;
        let external = TempDir::new()?;
        let selected = folder.path().join("Reports");
        fs::create_dir(&selected)?;
        fs::write(selected.join("notes.md"), "目录资料")?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(folder.path().to_str().unwrap(), None, false)?;
        engine.scan(&root.id, &AppConfig::default())?;
        symlink(&selected, folder.path().join("Alias"))?;
        let mut scope = DirectoryScope {
            root_id: root.id.clone(),
            path: "Alias".into(),
            recursive: true,
        };
        assert!(engine.validate_directory_scope(&scope).is_err());
        fs::rename(&selected, folder.path().join("Original"))?;
        symlink(external.path(), &selected)?;
        scope.path = "Reports".into();
        assert!(engine.validate_directory_scope(&scope).is_err());
        assert!(engine.list_directory(&root.id, "Reports", 0, 10).is_err());
        let mut query = request("资料");
        query.directory = Some(scope);
        assert!(engine.keyword_search(&query, 10).is_err());
        Ok(())
    }

    #[test]
    fn directory_scope_preserves_the_stored_root_prefix() -> Result<()> {
        let data = TempDir::new()?;
        let parent = TempDir::new()?;
        let root_path = parent.path().join("Library");
        fs::create_dir_all(root_path.join("Reports"))?;
        fs::write(root_path.join("Reports/notes.md"), "资料库范围检索")?;
        let engine = Engine::open(data.path())?;
        let root = engine.add_root(root_path.to_str().unwrap(), None, false)?;
        engine.scan(&root.id, &AppConfig::default())?;
        let scope = DirectoryScope {
            root_id: root.id.clone(),
            path: "Reports".into(),
            recursive: true,
        };
        let retained = engine.directory_path(&scope)?;
        fs::rename(&root_path, parent.path().join("library"))?;
        assert_eq!(engine.directory_path(&scope)?, retained);
        let mut query = request("检索");
        query.directory = Some(scope);
        let hits = engine.keyword_search(&query, 10)?;
        assert_eq!(hits.len(), 1);
        if root_path.is_dir() {
            let listing = engine.list_directory(&root.id, "Reports", 0, 10)?;
            assert_eq!(listing.entries.len(), 1);
            assert_eq!(
                listing.entries[0].document_id.as_ref(),
                Some(&hits[0].document_id)
            );
            assert_eq!(listing.path, "Reports");
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn directory_scope_resolves_entry_names_by_file_identity() -> Result<()> {
        let folder = TempDir::new()?;
        let actual = folder.path().join("École");
        fs::create_dir(&actual)?;
        let metadata = fs::symlink_metadata(&actual)?;
        assert_eq!(
            actual_directory_entry(folder.path(), &folder.path().join("éCOLE"), &metadata)?,
            actual
        );
        Ok(())
    }
}
