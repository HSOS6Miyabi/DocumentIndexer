//! Reconstructible thumbnail cache, independent of the main document index.
use crate::cloud::Version;
use anyhow::{Result, ensure};
use axum::body::Bytes;
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::VecDeque,
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(crate) type Image = (Bytes, &'static str);
pub(crate) const MAX_IMAGE: usize = 1024 * 1024;
pub(crate) const HEADER: usize = 73;
const MEMORY_BYTES: usize = 16 * 1024 * 1024;
const MEMORY_ENTRIES: usize = 128;
const PAGE_SIZE: i64 = 8192;
const MAX_ENTRIES: i64 = 250_000;
const MAGIC: &[u8; 8] = b"DITHUMB1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    Local,
    Cloud,
}

impl Origin {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Local => "documentindexer.thumbnail",
            Self::Cloud => "documentindexer.cloud-thumbnail",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    id: [u8; 32],
    stamp: [u8; 32],
    pub(crate) origin: Origin,
}

impl Key {
    pub(crate) fn new(
        path: &Path,
        version: &Version,
        file_identity: &str,
        remote: Option<&[u8]>,
    ) -> Self {
        let origin = if remote.is_some() {
            Origin::Cloud
        } else {
            Origin::Local
        };
        let mut id = blake3::Hasher::new();
        id.update(origin.name().as_bytes());
        id.update(&[0]);
        id.update(path.as_os_str().as_encoded_bytes());
        let mut stamp = blake3::Hasher::new();
        stamp.update(b"document-indexer-thumbnail-v2-256");
        stamp.update(file_identity.as_bytes());
        stamp.update(&[0]);
        stamp.update(origin.name().as_bytes());
        stamp.update(&[0]);
        stamp.update(version.modified.as_bytes());
        stamp.update(&[0]);
        stamp.update(&version.size.to_le_bytes());
        stamp.update(
            path.extension()
                .and_then(|value| value.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_bytes(),
        );
        stamp.update(&[0]);
        if let Some(remote) = remote {
            stamp.update(remote);
        }
        Self {
            id: *id.finalize().as_bytes(),
            stamp: *stamp.finalize().as_bytes(),
            origin,
        }
    }
}

fn encode(key: Key, image: &Image) -> Option<Vec<u8>> {
    let format = match image.1 {
        "image/png" => 1,
        "image/jpeg" => 2,
        _ => return None,
    };
    if image.0.is_empty()
        || image.0.len() > MAX_IMAGE
        || crate::vision::mime(&image.0) != Some(image.1)
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(HEADER + image.0.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&key.stamp);
    bytes.extend_from_slice(blake3::hash(&image.0).as_bytes());
    bytes.push(format);
    bytes.extend_from_slice(&image.0);
    Some(bytes)
}

fn decode(key: Key, bytes: Vec<u8>) -> Option<Image> {
    if !(HEADER + 1..=HEADER + MAX_IMAGE).contains(&bytes.len())
        || &bytes[..8] != MAGIC
        || bytes[8..40] != key.stamp
        || bytes[40..72] != *blake3::hash(&bytes[HEADER..]).as_bytes()
    {
        return None;
    }
    let mime = match bytes[72] {
        1 => "image/png",
        2 => "image/jpeg",
        _ => return None,
    };
    let bytes = Bytes::from(bytes).slice(HEADER..);
    (crate::vision::mime(&bytes) == Some(mime)).then_some((bytes, mime))
}

#[derive(Default)]
struct Memory {
    entries: VecDeque<(Key, Image)>,
    bytes: usize,
}

impl Memory {
    fn get(&mut self, key: Key) -> Option<Image> {
        let index = self.entries.iter().position(|(entry, _)| *entry == key)?;
        let entry = self.entries.remove(index)?;
        let image = entry.1.clone();
        self.entries.push_back(entry);
        Some(image)
    }

    fn put(&mut self, key: Key, image: Image) {
        if let Some(index) = self
            .entries
            .iter()
            .position(|(entry, _)| entry.id == key.id)
            && let Some((_, old)) = self.entries.remove(index)
        {
            self.bytes -= old.0.len();
        }
        while self.entries.len() >= MEMORY_ENTRIES || self.bytes + image.0.len() > MEMORY_BYTES {
            let Some((_, old)) = self.entries.pop_front() else {
                return;
            };
            self.bytes -= old.0.len();
        }
        self.bytes += image.0.len();
        self.entries.push_back((key, image));
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

// Explicitly release the advisory lock even if an inherited/duplicated file
// descriptor outlives the connection. Only the final owner may release it.
struct CacheLock(fs::File);

impl Drop for CacheLock {
    fn drop(&mut self) {
        if let Err(error) = fs2::FileExt::unlock(&self.0) {
            tracing::warn!("无法释放缩略图缓存锁：{error:#}");
        }
    }
}

struct Disk {
    // Struct fields are dropped in declaration order: finish SQLite before
    // releasing the exclusive cache lock, including on the error path.
    db: Connection,
    budget: i64,
    _lock: Arc<CacheLock>,
}

impl Disk {
    fn open(path: &Path, limit: i64) -> Result<Self> {
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock)?;
        let lock = Arc::new(CacheLock(lock));
        match Self::open_db(path, limit, lock.clone()) {
            Ok(disk) => Ok(disk),
            Err(error) => {
                let corrupt = error
                    .downcast_ref::<rusqlite::Error>()
                    .and_then(rusqlite::Error::sqlite_error_code)
                    .is_some_and(|code| {
                        matches!(
                            code,
                            rusqlite::ErrorCode::DatabaseCorrupt
                                | rusqlite::ErrorCode::NotADatabase
                        )
                    });
                if !corrupt {
                    return Err(error);
                }
                // Derived records can be rebuilt. Never remove files on a busy,
                // read-only, permission or general I/O error.
                for suffix in ["-wal", "-shm", "-journal", ""] {
                    let mut name = path.as_os_str().to_os_string();
                    name.push(suffix);
                    match fs::remove_file(&name) {
                        Ok(()) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error.into()),
                    }
                }
                Self::open_db(path, limit, lock)
            }
        }
    }

    fn open_db(path: &Path, limit: i64, lock: Arc<CacheLock>) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_millis(200))?;
        db.pragma_update(None, "page_size", PAGE_SIZE)?;
        db.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        let journal: String = db.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
        ensure!(journal.eq_ignore_ascii_case("wal"), "缩略图缓存需要 WAL");
        db.execute_batch(
            "PRAGMA synchronous=NORMAL;
             PRAGMA cache_size=-8192;
             PRAGMA mmap_size=134217728;
             PRAGMA wal_autocheckpoint=256;
             PRAGMA journal_size_limit=16777216;
             CREATE TABLE IF NOT EXISTS thumbnails(
                key BLOB PRIMARY KEY NOT NULL, stamp BLOB NOT NULL,
                touched INTEGER NOT NULL, cost INTEGER NOT NULL, record BLOB NOT NULL
             );
             CREATE INDEX IF NOT EXISTS thumbnail_lru ON thumbnails(touched,key);
             CREATE TABLE IF NOT EXISTS usage(
                singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                bytes INTEGER NOT NULL, entries INTEGER NOT NULL
             );
             INSERT OR IGNORE INTO usage VALUES(1,0,0);
             CREATE TRIGGER IF NOT EXISTS thumbnail_insert AFTER INSERT ON thumbnails
             BEGIN UPDATE usage SET bytes=bytes+NEW.cost,entries=entries+1; END;
             CREATE TRIGGER IF NOT EXISTS thumbnail_delete AFTER DELETE ON thumbnails
             BEGIN UPDATE usage SET bytes=bytes-OLD.cost,entries=entries-1; END;
             CREATE TRIGGER IF NOT EXISTS thumbnail_update AFTER UPDATE OF cost ON thumbnails
             BEGIN UPDATE usage SET bytes=bytes+NEW.cost-OLD.cost; END;",
        )?;
        let disk = Self {
            db,
            budget: limit * 3 / 4,
            _lock: lock,
        };
        let pages: i64 = disk.db.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        let page_size: i64 = disk.db.query_row("PRAGMA page_size", [], |r| r.get(0))?;
        let cap = limit / page_size;
        if pages > cap {
            // The cache is derived data; reclaim space when the configured cap shrinks.
            disk.db.execute("DELETE FROM thumbnails", [])?;
            {
                let mut statement = disk.db.prepare("PRAGMA incremental_vacuum")?;
                let mut rows = statement.query([])?;
                while rows.next()?.is_some() {}
            }
            let busy: i64 = disk
                .db
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
            ensure!(busy == 0, "缩略图缓存检查点尚未完成");
        }
        let actual: i64 = disk
            .db
            .query_row(&format!("PRAGMA max_page_count={cap}"), [], |r| r.get(0))?;
        ensure!(actual <= cap, "缩略图缓存数据库超过容量限制");
        disk.prune(0)?;
        Ok(disk)
    }

    fn evict(&self) -> Result<usize> {
        Ok(self.db.execute(
            "DELETE FROM thumbnails WHERE key IN
             (SELECT key FROM thumbnails ORDER BY touched,key LIMIT 128)",
            [],
        )?)
    }

    fn prune(&self, extra: i64) -> Result<()> {
        loop {
            let (bytes, entries): (i64, i64) = self.db.query_row(
                "SELECT bytes,entries FROM usage WHERE singleton=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if bytes + extra <= self.budget && entries < MAX_ENTRIES {
                return Ok(());
            }
            ensure!(self.evict()? > 0, "缩略图缓存容量不足");
        }
    }

    fn get(&self, key: Key) -> Result<Option<Vec<u8>>> {
        let found: Option<(Vec<u8>, i64)> = self
            .db
            .prepare_cached("SELECT record,touched FROM thumbnails WHERE key=?1 AND stamp=?2")?
            .query_row(params![key.id.as_slice(), key.stamp.as_slice()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        if let Some((record, touched)) = found {
            let time = now();
            if time.saturating_sub(touched) >= 300 {
                let _ = self.db.execute(
                    "UPDATE thumbnails SET touched=?2 WHERE key=?1",
                    params![key.id.as_slice(), time],
                );
            }
            Ok(Some(record))
        } else {
            Ok(None)
        }
    }

    fn remove(&self, key: Key) {
        let _ = self
            .db
            .execute("DELETE FROM thumbnails WHERE key=?1", [key.id.as_slice()]);
    }

    fn put(&self, key: Key, record: &[u8]) -> Result<()> {
        let cost = record.len() as i64 + 128;
        self.prune(cost)?;
        let insert = || {
            self.db.execute(
                "INSERT INTO thumbnails(key,stamp,touched,cost,record) VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(key) DO UPDATE SET stamp=excluded.stamp,touched=excluded.touched,
                 cost=excluded.cost,record=excluded.record",
                params![key.id.as_slice(), key.stamp.as_slice(), now(), cost, record],
            )
        };
        if let Err(error) = insert() {
            if error.sqlite_error_code() != Some(rusqlite::ErrorCode::DiskFull) {
                return Err(error.into());
            }
            self.evict()?;
            insert()?;
        }
        Ok(())
    }
}

pub(crate) struct Cache {
    memory: Mutex<Memory>,
    disk: Option<Mutex<Disk>>,
    attached: bool,
}

impl Cache {
    pub(crate) fn open(directory: &Path) -> Self {
        let mode = std::env::var("DOCUMENT_INDEXER_THUMBNAIL_STORAGE").unwrap_or_default();
        let mib = std::env::var("DOCUMENT_INDEXER_THUMBNAIL_CACHE_MIB")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| *value == 0 || (16..=8192).contains(value))
            .unwrap_or(1024);
        Self::with_options(
            directory,
            mode == "xattr",
            if mode == "memory" { 0 } else { mib },
        )
    }

    fn with_options(directory: &Path, attached: bool, mib: u64) -> Self {
        let disk = if mib == 0 {
            None
        } else {
            let open = || -> Result<Disk> {
                let directory = directory.join("thumbnail-cache");
                fs::create_dir_all(&directory)?;
                crate::config::private_directory(&directory)?;
                Disk::open(&directory.join("v1.sqlite"), mib as i64 * 1024 * 1024)
            };
            match open() {
                Ok(disk) => Some(Mutex::new(disk)),
                Err(error) => {
                    tracing::warn!("缩略图持久化缓存不可用：{error:#}");
                    None
                }
            }
        };
        Self {
            memory: Mutex::new(Memory::default()),
            disk,
            attached,
        }
    }

    fn remember(&self, key: Key, image: Image) {
        if let Ok(mut memory) = self.memory.lock() {
            memory.put(key, image);
        }
    }

    pub(crate) fn get(&self, path: &Path, version: &Version, key: Key) -> Option<Image> {
        if let Some(image) = self
            .memory
            .lock()
            .ok()
            .and_then(|mut memory| memory.get(key))
        {
            return Some(image);
        }
        if self.attached
            && let Ok(bytes) = crate::thumbnail_attached::read(path, version, key.origin)
            && let Some(image) = decode(key, bytes)
        {
            self.remember(key, image.clone());
            return Some(image);
        }
        let record = self.disk.as_ref()?.lock().ok()?.get(key).ok()??;
        let image = decode(key, record)?;
        self.remember(key, image.clone());
        Some(image)
    }

    pub(crate) fn put(&self, path: &Path, version: &Version, key: Key, image: &Image) {
        let Some(record) = encode(key, image) else {
            return;
        };
        self.remember(key, image.clone());
        if self.attached
            && crate::thumbnail_attached::write(path, version, key.origin, &record).is_ok()
        {
            if let Some(disk) = &self.disk
                && let Ok(disk) = disk.lock()
            {
                disk.remove(key);
            }
            return;
        }
        if let Some(disk) = &self.disk
            && let Ok(disk) = disk.lock()
            && let Err(error) = disk.put(key, &record)
        {
            tracing::debug!("无法保存缩略图缓存：{error:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    fn image(value: u8, length: usize) -> Image {
        let mut bytes = vec![value; length.max(9)];
        bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        (Bytes::from(bytes), "image/png")
    }

    #[test]
    fn restart_versions_and_origins() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("file.png");
        fs::write(&path, b"source")?;
        let version = crate::cloud::version(&path, "file.png")?;
        let identity = crate::file_metadata::source_identity(&path)?;
        let local = Key::new(&path, &version, &identity, None);
        let cloud = Key::new(&path, &version, &identity, Some(b"remote version"));
        {
            let cache = Cache::with_options(directory.path(), false, 16);
            cache.put(&path, &version, local, &image(7, 1024));
            cache.put(&path, &version, cloud, &image(8, 2048));
        }
        let cache = Cache::with_options(directory.path(), false, 16);
        assert_eq!(
            cache.get(&path, &version, local).context("local cache")?,
            image(7, 1024)
        );
        assert_eq!(
            cache.get(&path, &version, cloud).context("cloud cache")?,
            image(8, 2048)
        );
        let newer = Version {
            modified: "1".into(),
            ..version.clone()
        };
        assert!(
            cache
                .get(&path, &newer, Key::new(&path, &newer, &identity, None))
                .is_none()
        );
        assert!(
            cache
                .get(
                    &path,
                    &version,
                    Key::new(&path, &version, &identity, Some(b"new remote"))
                )
                .is_none()
        );
        let mut bad = encode(local, &image(7, 1024)).context("record")?;
        bad[HEADER + 8] ^= 1;
        assert!(decode(local, bad).is_none());
        Ok(())
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn attached_cache_survives_rename_and_reopen() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("a.png");
        let moved = directory.path().join("b.png");
        fs::write(&path, b"source")?;
        let version = crate::cloud::version(&path, "a.png")?;
        let identity = crate::file_metadata::source_identity(&path)?;
        let key = Key::new(&path, &version, &identity, None);
        let value = image(3, 512);
        Cache::with_options(directory.path(), true, 0).put(&path, &version, key, &value);
        fs::rename(&path, &moved)?;
        let next = crate::cloud::version(&moved, "b.png")?;
        assert_eq!(next.modified, version.modified);
        let cache = Cache::with_options(directory.path(), true, 0);
        assert_eq!(
            cache
                .get(&moved, &next, Key::new(&moved, &next, &identity, None))
                .context("attached cache")?,
            value
        );
        fs::write(&moved, b"new source")?;
        let next = crate::cloud::version(&moved, "b.png")?;
        assert!(
            cache
                .get(&moved, &next, Key::new(&moved, &next, &identity, None))
                .is_none()
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn attached_large_record_falls_back_to_disk() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("large.png");
        fs::write(&path, b"source")?;
        let version = crate::cloud::version(&path, "large.png")?;
        let identity = crate::file_metadata::source_identity(&path)?;
        let key = Key::new(&path, &version, &identity, None);
        let value = image(9, 128 * 1024);
        Cache::with_options(directory.path(), true, 16).put(&path, &version, key, &value);
        let cache = Cache::with_options(directory.path(), true, 16);
        assert_eq!(
            cache.get(&path, &version, key).context("disk fallback")?,
            value
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn attached_medium_record_respects_filesystem_capacity() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("medium.png");
        fs::write(&path, b"source")?;
        let version = crate::cloud::version(&path, "medium.png")?;
        let identity = crate::file_metadata::source_identity(&path)?;
        let key = Key::new(&path, &version, &identity, None);
        let value = image(6, 16 * 1024);
        Cache::with_options(directory.path(), true, 16).put(&path, &version, key, &value);
        let attached = crate::thumbnail_attached::read(&path, &version, Origin::Local)
            .ok()
            .and_then(|record| decode(key, record))
            .is_some();
        match std::env::var("DOCUMENT_INDEXER_TEST_XATTR_16K").as_deref() {
            Ok("attached") => assert!(attached),
            Ok("sqlite") => assert!(!attached),
            _ => {}
        }
        let cache = Cache::with_options(directory.path(), true, 16);
        assert_eq!(
            cache.get(&path, &version, key).context("medium record")?,
            value
        );
        assert_eq!(crate::cloud::version(&path, "medium.png")?, version);
        Ok(())
    }

    #[test]
    fn replacement_with_identical_metadata_misses_old_cache() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("source.png");
        let old = directory.path().join("original.png");
        fs::write(&path, b"old")?;
        let modified = fs::metadata(&path)?.modified()?;
        let version = crate::cloud::version(&path, "source.png")?;
        let identity = crate::file_metadata::source_identity(&path)?;
        let key = Key::new(&path, &version, &identity, None);
        Cache::with_options(directory.path(), false, 16).put(&path, &version, key, &image(1, 512));
        fs::rename(&path, &old)?;
        fs::write(&path, b"new")?;
        fs::File::options()
            .write(true)
            .open(&path)?
            .set_times(fs::FileTimes::new().set_modified(modified))?;
        assert_eq!(crate::cloud::version(&path, "source.png")?, version);
        let replacement = crate::file_metadata::source_identity(&path)?;
        assert_ne!(identity, replacement);
        let cache = Cache::with_options(directory.path(), false, 16);
        assert!(
            cache
                .get(
                    &path,
                    &version,
                    Key::new(&path, &version, &replacement, None)
                )
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn corrupt_cache_is_recreated_without_touching_index() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let cache_dir = directory.path().join("thumbnail-cache");
        fs::create_dir(&cache_dir)?;
        fs::write(cache_dir.join("v1.sqlite"), b"not a SQLite database")?;
        let main_index = directory.path().join("document-indexer.sqlite");
        fs::write(&main_index, b"main index")?;
        let path = directory.path().join("source.png");
        fs::write(&path, b"source")?;
        let version = crate::cloud::version(&path, "source.png")?;
        let identity = crate::file_metadata::source_identity(&path)?;
        let key = Key::new(&path, &version, &identity, None);
        let value = image(4, 1024);
        Cache::with_options(directory.path(), false, 16).put(&path, &version, key, &value);
        let cache = Cache::with_options(directory.path(), false, 16);
        assert_eq!(
            cache.get(&path, &version, key).context("recovered cache")?,
            value
        );
        assert_eq!(fs::read(main_index)?, b"main index");
        Ok(())
    }

    #[test]
    fn cache_lock_is_held_until_connection_closes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("v1.sqlite");
        let first = Disk::open(&path, 16 * 1024 * 1024)?;
        assert!(Disk::open(&path, 16 * 1024 * 1024).is_err());
        // A duplicated descriptor can outlive the owner (e.g. during fork).
        // Closing only the original handle is not sufficient on flock systems.
        let retained_handle = first._lock.0.try_clone()?;
        let active_owner = first._lock.clone();
        let pages: i64 = first
            .db
            .query_row("PRAGMA page_count", [], |row| row.get(0))?;
        assert!(pages > 0);
        drop(first);
        assert!(Disk::open(&path, 16 * 1024 * 1024).is_err());
        drop(active_owner);
        let second = Disk::open(&path, 16 * 1024 * 1024)?;
        assert!(Disk::open(&path, 16 * 1024 * 1024).is_err());
        drop(retained_handle);
        assert!(Disk::open(&path, 16 * 1024 * 1024).is_err());
        drop(second);
        Ok(())
    }

    #[test]
    fn smaller_capacity_reclaims_database_pages() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let version = Version {
            path: "source.png".into(),
            modified: "10".into(),
            size: 12,
        };
        let value = image(5, 256 * 1024);
        {
            let cache = Cache::with_options(directory.path(), false, 64);
            for index in 0..100 {
                let path = directory.path().join(format!("{index}.png"));
                cache.put(
                    &path,
                    &version,
                    Key::new(&path, &version, "test-file", None),
                    &value,
                );
            }
            let disk = cache.disk.as_ref().context("large cache")?.lock().unwrap();
            let pages: i64 = disk.db.query_row("PRAGMA page_count", [], |r| r.get(0))?;
            assert!(pages * PAGE_SIZE > 16 * 1024 * 1024);
        }
        let cache = Cache::with_options(directory.path(), false, 16);
        let disk = cache.disk.as_ref().context("small cache")?.lock().unwrap();
        let pages: i64 = disk.db.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        assert!(pages * PAGE_SIZE <= 16 * 1024 * 1024);
        Ok(())
    }

    #[test]
    fn persistent_budget_and_memory_bound() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let cache = Cache::with_options(directory.path(), false, 16);
        let version = Version {
            path: "a.png".into(),
            modified: "10".into(),
            size: 12,
        };
        let value = image(5, 256 * 1024);
        for index in 0..100 {
            let path = directory.path().join(format!("{index}.png"));
            cache.put(
                &path,
                &version,
                Key::new(&path, &version, "test-file", None),
                &value,
            );
        }
        let memory = cache.memory.lock().unwrap();
        assert!(memory.bytes <= MEMORY_BYTES);
        assert!(memory.entries.len() <= MEMORY_ENTRIES);
        let disk = cache
            .disk
            .as_ref()
            .context("persistent cache")?
            .lock()
            .unwrap();
        let (bytes, count): (i64, i64) =
            disk.db
                .query_row("SELECT bytes,entries FROM usage", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
        assert!(bytes <= disk.budget && count > 0 && count < 100);
        let pages: i64 = disk.db.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        assert!(pages * PAGE_SIZE <= 16 * 1024 * 1024);
        Ok(())
    }
}
