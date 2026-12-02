use super::{Engine, lock, stable_id};
use crate::{
    app::{ApiResult, AppState, blocking},
    types::{DocumentFilters, SearchRequest, display_path},
};
use anyhow::{Context, Result, ensure};
use axum::{Json, extract::{Path, Query, State}, http::StatusCode};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet, HashSet}, sync::Arc, path::Path as FsPath};

pub(super) fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS catalog_metadata (
            document_id TEXT PRIMARY KEY REFERENCES documents(id) ON DELETE CASCADE,
            favorite INTEGER NOT NULL DEFAULT 0,
            note TEXT NOT NULL DEFAULT '',
            properties TEXT NOT NULL DEFAULT '{}'
        );
        CREATE TABLE IF NOT EXISTS catalog_tags (
            document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
            tag TEXT NOT NULL,
            PRIMARY KEY(document_id, tag)
        );
        CREATE INDEX IF NOT EXISTS catalog_tags_tag ON catalog_tags(tag, document_id);
        CREATE TABLE IF NOT EXISTS catalog_collections (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NOT NULL,
            search_json TEXT,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS catalog_members (
            collection_id TEXT NOT NULL REFERENCES catalog_collections(id) ON DELETE CASCADE,
            document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
            PRIMARY KEY(collection_id, document_id)
        );
        CREATE TABLE IF NOT EXISTS catalog_pending (
            root_id TEXT NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
            path TEXT NOT NULL,
            content_hash TEXT NOT NULL,
            snapshot TEXT NOT NULL,
            PRIMARY KEY(root_id,path)
        );",
    )?;
    Ok(())
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct Metadata {
    favorite: bool,
    tags: Vec<String>,
    note: String,
    properties: BTreeMap<String, String>,
}

impl Metadata {
    fn normalize(mut self) -> Result<Self> {
        ensure!(self.tags.len() <= 50, "标签数量不能超过 50 个");
        self.tags = self.tags.into_iter()
            .map(|tag| tag.trim().to_owned())
            .filter(|tag| !tag.is_empty())
            .collect::<BTreeSet<_>>().into_iter().collect();
        ensure!(self.tags.iter().all(|tag| tag.chars().count() <= 80 && !tag.chars().any(char::is_control)), "标签内容无效");
        ensure!(self.note.chars().count() <= 16000, "备注不能超过 16000 个字符");
        ensure!(self.properties.len() <= 50, "自定义属性数量不能超过 50 个");
        ensure!(self.properties.iter().all(|(key, value)| !key.trim().is_empty() && key.chars().count() <= 80 && value.chars().count() <= 2000), "自定义属性内容无效");
        Ok(self)
    }
}

#[derive(Serialize)]
pub(crate) struct CatalogDocument {
    pub id: String,
    pub root_id: String,
    pub title: String,
    pub path: String,
    pub extension: String,
    pub modified_at: String,
    pub size: u64,
    pub metadata: Metadata,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct ListQuery {
    query: String,
    tag: Option<String>,
    favorite: bool,
    collection_id: Option<String>,
    offset: usize,
    limit: Option<usize>,
}

#[derive(Serialize)]
pub(crate) struct CatalogPage {
    documents: Vec<CatalogDocument>,
    total: usize,
    offset: usize,
    next_offset: Option<usize>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Collection {
    id: String,
    name: String,
    description: String,
    search: Option<SearchRequest>,
    updated_at: String,
    count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    document_ids: Option<Vec<String>>,
}

#[derive(Deserialize)]
pub(crate) struct CollectionInput {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    search: Option<SearchRequest>,
    #[serde(default)]
    document_ids: Vec<String>,
}

impl CollectionInput {
    fn validate(&mut self) -> Result<()> {
        self.name = self.name.trim().to_owned();
        ensure!(!self.name.is_empty() && self.name.chars().count() <= 100, "资料集名称应为 1 至 100 个字符");
        ensure!(self.description.chars().count() <= 4000, "资料集说明过长");
        ensure!(self.document_ids.len() <= 5000, "资料集最多包含 5000 个文件");
        self.document_ids.sort_unstable();
        self.document_ids.dedup();
        if let Some(search) = &self.search {
            ensure!(self.document_ids.is_empty(), "智能资料集不能同时保存固定文档");
            ensure!(!search.query.trim().is_empty() && search.query.chars().count() <= 8000, "搜索内容无效");
            ensure!(["keyword", "vector", "hybrid"].contains(&search.mode.as_str()), "检索模式无效");
            ensure!((1..=50).contains(&search.top_k), "结果数量无效");
            ensure!(search.root_ids.len() <= 100 && search.extensions.len() <= 100 && search.document_ids.as_ref().is_none_or(|ids| ids.len() <= 5000), "筛选条件过多");
            search.filters.validate()?;
        }
        Ok(())
    }
}

fn exists(db: &Connection, id: &str) -> Result<()> {
    ensure!(db.query_row("SELECT EXISTS(SELECT 1 FROM documents WHERE id=?1)", [id], |row| row.get::<_, bool>(0))?, "文档不存在或尚未建立索引");
    Ok(())
}

fn metadata(db: &Connection, id: &str) -> Result<Metadata> {
    let stored: Option<(bool, String, String)> = db.query_row(
        "SELECT favorite,note,properties FROM catalog_metadata WHERE document_id=?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional()?;
    let (favorite, note, properties) = stored.unwrap_or((false, String::new(), "{}".into()));
    let mut stmt = db.prepare("SELECT tag FROM catalog_tags WHERE document_id=?1 ORDER BY tag")?;
    let tags = stmt.query_map([id], |row| row.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(Metadata { favorite, tags, note, properties: serde_json::from_str(&properties)? })
}

fn save_metadata(db: &mut Connection, id: &str, value: Metadata) -> Result<Metadata> {
    let value = value.normalize()?;
    let tx = db.transaction()?;
    exists(&tx, id)?;
    write_metadata(&tx, id, &value)?;
    tx.commit()?;
    Ok(value)
}

fn write_metadata(tx: &Connection, id: &str, value: &Metadata) -> Result<()> {
    tx.execute(
        "INSERT INTO catalog_metadata(document_id,favorite,note,properties) VALUES(?1,?2,?3,?4)
         ON CONFLICT(document_id) DO UPDATE SET favorite=excluded.favorite,note=excluded.note,properties=excluded.properties",
        params![id, value.favorite, value.note, serde_json::to_string(&value.properties)?],
    )?;
    tx.execute("DELETE FROM catalog_tags WHERE document_id=?1", [id])?;
    for tag in &value.tags {
        tx.execute("INSERT INTO catalog_tags(document_id,tag) VALUES(?1,?2)", params![id, tag])?;
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct CatalogSnapshot {
    metadata: Metadata,
    members: Vec<String>,
}

pub(super) fn apply_pending(db: &Connection, root: &str, path: &str, hash: &str) -> Result<()> {
    let entry: Option<(String,String)> = db.query_row(
        "SELECT content_hash,snapshot FROM catalog_pending WHERE root_id=?1 AND path=?2",
        params![root,path], |row| Ok((row.get(0)?,row.get(1)?))
    ).optional()?;
    let Some((expected, snapshot)) = entry else { return Ok(()); };
    if expected == hash {
        let id = stable_id(&format!("{root}\0{path}"));
        let value: CatalogSnapshot = serde_json::from_str(&snapshot)?;
        write_metadata(db,&id,&value.metadata)?;
        db.execute("DELETE FROM catalog_members WHERE document_id=?1",[&id])?;
        for member in value.members {
            db.execute("INSERT OR IGNORE INTO catalog_members(collection_id,document_id) SELECT id,?2 FROM catalog_collections WHERE id=?1 AND search_json IS NULL",params![member,id])?;
        }
    }
    db.execute("DELETE FROM catalog_pending WHERE root_id=?1 AND path=?2",params![root,path])?;
    Ok(())
}

impl Engine {
    /// Called while the file-operation lock is held, after a successful move.
    /// The content digest is checked when the new path is indexed.
    pub(crate) fn relocate_catalog(&self, from_root: &str, from: &FsPath, to_root: &str, to: &FsPath) -> Result<()> {
        let mut db = lock(&self.db)?;
        let tx = db.transaction()?;
        let docs: Vec<(String,String,String)> = tx.prepare(
            "SELECT d.id,d.path,d.content_hash FROM documents d WHERE d.root_id=?1
             AND (EXISTS(SELECT 1 FROM catalog_metadata m WHERE m.document_id=d.id)
             OR EXISTS(SELECT 1 FROM catalog_members c WHERE c.document_id=d.id))"
        )?.query_map([from_root], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let pending: Vec<(String,String,String)> = tx.prepare(
            "SELECT path,content_hash,snapshot FROM catalog_pending WHERE root_id=?1"
        )?.query_map([from_root], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id,path,hash) in docs {
            let Ok(relative) = FsPath::new(&path).strip_prefix(from) else { continue; };
            let target = if relative.as_os_str().is_empty() { to.to_path_buf() } else { to.join(relative) };
            let target = target.to_str().context("目标路径包含无效字符")?;
            let members = tx.prepare("SELECT collection_id FROM catalog_members WHERE document_id=?1 ORDER BY collection_id")?
                .query_map([&id], |row| row.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let snapshot = serde_json::to_string(&CatalogSnapshot {metadata:metadata(&tx,&id)?,members})?;
            tx.execute("INSERT INTO catalog_pending(root_id,path,content_hash,snapshot) VALUES(?1,?2,?3,?4)
                ON CONFLICT(root_id,path) DO UPDATE SET content_hash=excluded.content_hash,snapshot=excluded.snapshot",
                params![to_root,target,hash,snapshot])?;
        }
        for (path,hash,snapshot) in pending {
            let Ok(relative) = FsPath::new(&path).strip_prefix(from) else { continue; };
            let target = if relative.as_os_str().is_empty() { to.to_path_buf() } else { to.join(relative) };
            let target = target.to_str().context("目标路径包含无效字符")?;
            tx.execute("DELETE FROM catalog_pending WHERE root_id=?1 AND path=?2",params![from_root,path])?;
            tx.execute("INSERT INTO catalog_pending(root_id,path,content_hash,snapshot) VALUES(?1,?2,?3,?4)
                ON CONFLICT(root_id,path) DO UPDATE SET content_hash=excluded.content_hash,snapshot=excluded.snapshot",
                params![to_root,target,hash,snapshot])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn discard_pending_catalog(&self, root: &str, path: &FsPath) -> Result<()> {
        let mut db = lock(&self.db)?;
        let tx = db.transaction()?;
        let paths: Vec<String> = tx.prepare("SELECT path FROM catalog_pending WHERE root_id=?1")?
            .query_map([root], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
        for candidate in paths {
            if FsPath::new(&candidate).starts_with(path) {
                tx.execute("DELETE FROM catalog_pending WHERE root_id=?1 AND path=?2",params![root,candidate])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(super) fn catalog_filter_ids(&self, filters: &DocumentFilters) -> Result<HashSet<String>> {
        let db = lock(&self.db)?;
        let mut stmt = db.prepare(
            "SELECT d.id FROM documents d LEFT JOIN catalog_metadata m ON m.document_id=d.id
             WHERE (NOT ?1 OR coalesce(m.favorite,0)=1)
               AND (?2 IS NULL OR substr(d.modified_at,1,10)>=?2)
               AND (?3 IS NULL OR substr(d.modified_at,1,10)<=?3)
               AND (?4 IS NULL OR d.file_size>=?4)
               AND (?5 IS NULL OR d.file_size<=?5)",
        )?;
        let mut ids = stmt.query_map(params![
            filters.favorite, filters.modified_from, filters.modified_to,
            filters.min_size.map(|size| size as i64), filters.max_size.map(|size| size as i64)
        ], |row| row.get(0))?.collect::<rusqlite::Result<HashSet<String>>>()?;
        let mut tags = db.prepare("SELECT document_id FROM catalog_tags WHERE tag=?1")?;
        for tag in &filters.tags {
            let matching = tags.query_map([tag], |row| row.get(0))?.collect::<rusqlite::Result<HashSet<String>>>()?;
            ids.retain(|id| matching.contains(id));
        }
        Ok(ids)
    }
}

pub(crate) async fn get_metadata(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Metadata>> {
    Ok(Json(blocking(move || {
        let db = lock(&state.engine.db)?;
        exists(&db, &id)?;
        metadata(&db, &id)
    }).await?))
}

pub(crate) async fn put_metadata(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(value): Json<Metadata>,
) -> ApiResult<Json<Metadata>> {
    Ok(Json(blocking(move || { let mut db = lock(&state.engine.db)?; save_metadata(&mut db, &id, value) }).await?))
}

pub(crate) async fn list(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ListQuery>,
) -> ApiResult<Json<CatalogPage>> {
    Ok(Json(blocking(move || {
        let limit = query.limit.unwrap_or(100);
        ensure!((1..=200).contains(&limit) && query.offset <= i64::MAX as usize, "分页参数无效");
        ensure!(query.query.chars().count() <= 500, "文件名筛选内容过长");
        let db = lock(&state.engine.db)?;
        if let Some(id) = &query.collection_id {
            let smart: Option<bool> = db.query_row(
                "SELECT search_json IS NOT NULL FROM catalog_collections WHERE id=?1", [id], |row| row.get(0)
            ).optional()?;
            ensure!(smart == Some(false), "请选择普通资料集");
        }
        const WHERE: &str = " FROM documents d LEFT JOIN catalog_metadata m ON m.document_id=d.id
            WHERE (NOT ?1 OR coalesce(m.favorite,0)=1)
            AND (?2 IS NULL OR EXISTS(SELECT 1 FROM catalog_tags t WHERE t.document_id=d.id AND t.tag=?2))
            AND (?3 IS NULL OR EXISTS(SELECT 1 FROM catalog_members c WHERE c.document_id=d.id AND c.collection_id=?3))
            AND (?4='' OR instr(lower(d.title),lower(?4))>0 OR instr(lower(d.path),lower(?4))>0)";
        let total: i64 = db.query_row(&format!("SELECT count(*){WHERE}"), params![query.favorite, query.tag, query.collection_id, query.query], |row| row.get(0))?;
        let total = usize::try_from(total)?;
        let mut stmt = db.prepare(&format!("SELECT d.id,d.root_id,d.title,d.path,d.extension,d.modified_at,d.file_size{WHERE} ORDER BY d.title COLLATE NOCASE,d.id LIMIT ?5 OFFSET ?6"))?;
        let mut documents = stmt.query_map(
            params![query.favorite, query.tag, query.collection_id, query.query, limit as i64, query.offset as i64],
            |row| Ok(CatalogDocument {
                id: row.get(0)?, root_id: row.get(1)?, title: row.get(2)?,
                path: display_path(&row.get::<_, String>(3)?), extension: row.get(4)?,
                modified_at: row.get(5)?, size: row.get::<_, i64>(6)?.max(0) as u64, metadata: Metadata::default(),
            }),
        )?.collect::<rusqlite::Result<Vec<_>>>()?;
        for document in &mut documents {
            document.metadata = metadata(&db, &document.id)?;
        }
        let next = query.offset.saturating_add(documents.len());
        Ok(CatalogPage { documents, total, offset: query.offset, next_offset: (next < total).then_some(next) })
    }).await?))
}

fn collection(db: &Connection, id: &str, members: bool) -> Result<Collection> {
    let (name, description, search, updated_at): (String, String, Option<String>, String) = db.query_row(
        "SELECT name,description,search_json,updated_at FROM catalog_collections WHERE id=?1",
        [id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
    ).optional()?.context("资料集不存在")?;
    let count: i64 = db.query_row("SELECT count(*) FROM catalog_members WHERE collection_id=?1", [id], |row| row.get(0))?;
    let document_ids = if members {
        let mut stmt = db.prepare("SELECT document_id FROM catalog_members WHERE collection_id=?1 ORDER BY document_id")?;
        Some(stmt.query_map([id], |row| row.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?)
    } else { None };
    Ok(Collection { id: id.into(), name, description, search: search.map(|s| serde_json::from_str(&s)).transpose()?, updated_at, count: usize::try_from(count)?, document_ids })
}

fn write_collection(db: &mut Connection, id: &str, mut value: CollectionInput, creating: bool) -> Result<Collection> {
    value.validate()?;
    let tx = db.transaction()?;
    let search_json = value.search.as_ref().map(serde_json::to_string).transpose()?;
    let updated_at = chrono::Utc::now().to_rfc3339();
    if creating {
        let count: i64 = tx.query_row("SELECT count(*) FROM catalog_collections", [], |row| row.get(0))?;
        ensure!(count < 500, "资料集数量已达到上限");
        tx.execute(
            "INSERT INTO catalog_collections(id,name,description,search_json,updated_at) VALUES(?1,?2,?3,?4,?5)",
            params![id,value.name,value.description,search_json,updated_at],
        )?;
    } else {
        ensure!(tx.execute(
            "UPDATE catalog_collections SET name=?2,description=?3,search_json=?4,updated_at=?5 WHERE id=?1",
            params![id,value.name,value.description,search_json,updated_at],
        )? == 1, "资料集不存在");
        tx.execute("DELETE FROM catalog_members WHERE collection_id=?1", [id])?;
    }
    for document in &value.document_ids {
        exists(&tx, document)?;
        tx.execute("INSERT INTO catalog_members(collection_id,document_id) VALUES(?1,?2)", params![id,document])?;
    }
    let result = collection(&tx, id, true)?;
    tx.commit()?;
    Ok(result)
}

pub(crate) async fn collections(State(state): State<Arc<AppState>>) -> ApiResult<Json<Vec<Collection>>> {
    Ok(Json(blocking(move || {
        let db = lock(&state.engine.db)?;
        let mut stmt = db.prepare("SELECT id FROM catalog_collections ORDER BY updated_at DESC,id")?;
        let ids = stmt.query_map([], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        ids.iter().map(|id| collection(&db, id, false)).collect()
    }).await?))
}

pub(crate) async fn get_collection(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Collection>> {
    Ok(Json(blocking(move || { let db = lock(&state.engine.db)?; collection(&db, &id, true) }).await?))
}

pub(crate) async fn create_collection(
    State(state): State<Arc<AppState>>,
    Json(value): Json<CollectionInput>,
) -> ApiResult<Json<Collection>> {
    Ok(Json(blocking(move || { let mut db = lock(&state.engine.db)?; write_collection(&mut db, &uuid::Uuid::new_v4().to_string(), value, true) }).await?))
}

pub(crate) async fn update_collection(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(value): Json<CollectionInput>,
) -> ApiResult<Json<Collection>> {
    Ok(Json(blocking(move || { let mut db = lock(&state.engine.db)?; write_collection(&mut db, &id, value, false) }).await?))
}

#[derive(Deserialize)]
pub(crate) struct MemberChange {
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
}

pub(crate) async fn change_members(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(value): Json<MemberChange>,
) -> ApiResult<Json<Collection>> {
    Ok(Json(blocking(move || {
        ensure!(value.add.len() <= 5000 && value.remove.len() <= 5000, "所选文档过多");
        let mut db = lock(&state.engine.db)?;
        let tx = db.transaction()?;
        let current = collection(&tx, &id, false)?;
        ensure!(current.search.is_none(), "智能资料集根据保存的搜索条件更新");
        for document in value.remove {
            tx.execute("DELETE FROM catalog_members WHERE collection_id=?1 AND document_id=?2", params![id,document])?;
        }
        for document in value.add {
            exists(&tx, &document)?;
            tx.execute("INSERT OR IGNORE INTO catalog_members(collection_id,document_id) VALUES(?1,?2)", params![id,document])?;
        }
        tx.execute("UPDATE catalog_collections SET updated_at=?2 WHERE id=?1", params![id,chrono::Utc::now().to_rfc3339()])?;
        let result = collection(&tx, &id, true)?;
        ensure!(result.count <= 5000, "资料集最多包含 5000 个文件");
        tx.commit()?;
        Ok(result)
    }).await?))
}

pub(crate) async fn delete_collection(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    blocking(move || {
        ensure!(lock(&state.engine.db)?.execute("DELETE FROM catalog_collections WHERE id=?1", [&id])? == 1, "资料集不存在");
        Ok(())
    }).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_and_collection_transactions() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON; CREATE TABLE roots(id TEXT PRIMARY KEY); CREATE TABLE documents(id TEXT PRIMARY KEY); INSERT INTO documents VALUES('a'),('b');")?;
        initialize(&db)?;
        let value = save_metadata(&mut db, "a", Metadata {
            favorite: true, tags: vec![" 科研 ".into(), "科研".into()],
            note: "备注".into(), properties: BTreeMap::from([("作者".into(),"甲".into())]),
        })?;
        assert_eq!(value.tags, ["科研"]);
        assert!(metadata(&db, "a")?.favorite);
        assert_eq!(metadata(&db, "a")?.properties["作者"], "甲");
        let result = write_collection(&mut db, "one", CollectionInput {
            name: "实验".into(), description: String::new(), search: None,
            document_ids: vec!["a".into(),"b".into(),"a".into()],
        }, true)?;
        assert_eq!(result.count,2);
        assert!(write_collection(&mut db, "one", CollectionInput {
            name: "新名称".into(), description: String::new(), search: None,
            document_ids: vec!["missing".into()],
        }, false).is_err());
        assert_eq!(collection(&db,"one",true)?.name,"实验");
        db.execute("DELETE FROM documents WHERE id='a'", [])?;
        assert_eq!(collection(&db,"one",true)?.count,1);
        assert!(!metadata(&db,"a")?.favorite);
        Ok(())
    }
}
