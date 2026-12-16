use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const HISTORY_DIR_PREFIX: &str = ".document-indexer-history-";
const DIFF_MIN_CHUNK_SIZE: usize = 64 * 1024;
const DIFF_AVG_CHUNK_BITS: u32 = 18;
const DIFF_MAX_CHUNK_SIZE: usize = 1024 * 1024;
const DIFF_READ_BUFFER_SIZE: usize = 64 * 1024;
const DIFF_ROLLING_WINDOW_SIZE: usize = 64;
const HISTORY_BUDGET_BYTES: u64 = 512 * 1024 * 1024;
const HISTORY_MAX_VERSIONS: usize = 200;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Version {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub size: u64,
    pub source: String,
    #[serde(default)]
    pub changed_bytes: u64,
    #[serde(default)]
    pub storage_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ChunkRef {
    hash: String,
    length: u32,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: Version,
    #[serde(default)]
    chunks: Vec<ChunkRef>,
}

fn valid_chunk_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn valid_chunk(chunk: &ChunkRef) -> bool {
    valid_chunk_hash(&chunk.hash)
        && chunk.length > 0
        && chunk.length as usize <= DIFF_MAX_CHUNK_SIZE
}

fn directory(path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .context("文件名称需要使用有效的 Unicode 字符")?;
    let key = blake3::hash(name.as_bytes()).to_hex();
    let dir = path
        .parent()
        .context("文件没有上级目录")?
        .join(format!("{HISTORY_DIR_PREFIX}{key}"));
    if let Ok(metadata) = fs::symlink_metadata(&dir) {
        ensure!(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            "历史版本目录无效"
        );
    }
    Ok(dir)
}

fn fingerprint_chunks(path: &Path) -> Result<Vec<ChunkRef>> {
    let mut file = File::open(path)?;
    let mut chunks = Vec::new();
    let mut read_buffer = vec![0u8; DIFF_READ_BUFFER_SIZE];
    let mut current = Vec::with_capacity(DIFF_MAX_CHUNK_SIZE);
    let mut window = [0u8; DIFF_ROLLING_WINDOW_SIZE];
    let mut window_position = 0usize;
    let mut window_length = 0usize;
    let mut rolling = 0u64;
    let boundary_mask = (1u64 << DIFF_AVG_CHUNK_BITS) - 1;
    let mut table = [0u64; 256];
    for (index, value) in table.iter_mut().enumerate() {
        let mut seed = (index as u64).wrapping_add(0x9e37_79b9_7f4a_7c15);
        seed = (seed ^ (seed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        seed = (seed ^ (seed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        *value = seed ^ (seed >> 31);
    }

    loop {
        let count = file.read(&mut read_buffer)?;
        if count == 0 {
            break;
        }
        for byte in &read_buffer[..count] {
            let outgoing_hash = if window_length == DIFF_ROLLING_WINDOW_SIZE {
                table[usize::from(window[window_position])]
            } else {
                0
            };
            window[window_position] = *byte;
            window_position = (window_position + 1) % DIFF_ROLLING_WINDOW_SIZE;
            window_length = (window_length + 1).min(DIFF_ROLLING_WINDOW_SIZE);
            rolling = rolling.rotate_left(1) ^ table[usize::from(*byte)] ^ outgoing_hash;
            current.push(*byte);
            if current.len() >= DIFF_MIN_CHUNK_SIZE
                && (rolling & boundary_mask == 0 || current.len() >= DIFF_MAX_CHUNK_SIZE)
            {
                chunks.push(ChunkRef {
                    hash: blake3::hash(&current).to_hex().to_string(),
                    length: current.len() as u32,
                });
                current.clear();
            }
        }
    }
    if !current.is_empty() {
        chunks.push(ChunkRef {
            hash: blake3::hash(&current).to_hex().to_string(),
            length: current.len() as u32,
        });
    }
    Ok(chunks)
}

fn read_manifest_file(path: &Path) -> Result<Option<Manifest>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink(),
        "历史版本清单必须是普通文件"
    );
    Ok(Some(serde_json::from_reader(File::open(path)?)?))
}

fn manifest_identity_valid(path: &Path, manifest: &Manifest) -> bool {
    let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
        return false;
    };
    stem == manifest.version.id && uuid::Uuid::parse_str(stem).is_ok()
}

fn previous_chunks(dir: &Path) -> Option<Vec<ChunkRef>> {
    let entries = fs::read_dir(dir).ok()?;
    let mut manifests = entries
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .filter_map(|entry| {
            let path = entry.path();
            let manifest = read_manifest_file(&path).ok()??;
            (manifest_identity_valid(&path, &manifest)
                && matches!(
                    manifest.version.source.as_str(),
                    "application-diff" | "filesystem-cow"
                ))
            .then_some(manifest)
        })
        .collect::<Vec<_>>();
    manifests.sort_by_key(|item| std::cmp::Reverse(item.version.created_at));
    manifests.into_iter().find_map(|manifest| {
        let valid_content = if manifest.version.source == "application-diff" {
            manifest.chunks.iter().all(|chunk| {
                valid_chunk(chunk)
                    && fs::symlink_metadata(dir.join(format!(".chunk-{}", chunk.hash))).is_ok_and(
                        |metadata| metadata.is_file() && !metadata.file_type().is_symlink(),
                    )
            })
        } else if manifest.version.source == "filesystem-cow" {
            fs::symlink_metadata(dir.join(format!("{}.cow", manifest.version.id)))
                .is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
        } else {
            false
        };
        valid_content.then_some(manifest.chunks)
    })
}

fn changed_bytes(previous: &[ChunkRef], current: &[ChunkRef]) -> u64 {
    use std::collections::{HashMap, HashSet};

    let mut positions: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, chunk) in previous.iter().enumerate() {
        positions.entry(&chunk.hash).or_default().push(index);
    }

    let mut matched = HashSet::new();
    let mut last_match = None;
    let mut changed = 0u64;
    for chunk in current {
        let candidate = positions.get(chunk.hash.as_str()).and_then(|indices| {
            let start =
                last_match.map_or(0, |last| indices.partition_point(|index| *index <= last));
            indices.get(start).copied()
        });
        if let Some(index) = candidate {
            matched.insert(index);
            last_match = Some(index);
        } else {
            changed = changed.saturating_add(u64::from(chunk.length));
        }
    }

    for (index, chunk) in previous.iter().enumerate() {
        if !matched.contains(&index) {
            changed = changed.saturating_add(u64::from(chunk.length));
        }
    }
    changed
}

fn store_diff_chunks(path: &Path, dir: &Path, chunks: &[ChunkRef]) -> Result<u64> {
    let mut input = File::open(path)?;
    let mut stored_bytes = 0u64;
    let mut buffer = vec![0u8; DIFF_MAX_CHUNK_SIZE];
    for chunk in chunks {
        let length = chunk.length as usize;
        input.read_exact(&mut buffer[..length])?;
        ensure!(
            blake3::hash(&buffer[..length]).to_hex().as_str() == chunk.hash,
            "文件在生成历史版本时发生变化"
        );
        let object = dir.join(format!(".chunk-{}", chunk.hash));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&object)
        {
            Ok(mut output) => {
                output.write_all(&buffer[..length])?;
                output.sync_all()?;
                stored_bytes += length as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let mut existing = File::open(&object)?;
                ensure!(
                    existing.metadata()?.len() == length as u64,
                    "历史版本数据块长度校验失败"
                );
                let mut existing_bytes = vec![0u8; length];
                existing.read_exact(&mut existing_bytes)?;
                ensure!(
                    blake3::hash(&existing_bytes).to_hex().as_str() == chunk.hash,
                    "历史版本数据块校验失败"
                );
            }
            Err(error) => return Err(error.into()),
        }
    }
    let mut extra = [0u8; 1];
    ensure!(input.read(&mut extra)? == 0, "文件在生成历史版本时发生变化");
    Ok(stored_bytes)
}

fn referenced_chunks(dir: &Path) -> Result<std::collections::HashSet<String>> {
    let mut referenced = std::collections::HashSet::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.path().extension().is_some_and(|ext| ext == "json") {
            let Some(manifest) = read_manifest_file(&entry.path())? else {
                continue;
            };
            if !manifest_identity_valid(&entry.path(), &manifest) {
                continue;
            }
            for chunk in manifest.chunks {
                ensure!(valid_chunk(&chunk), "历史版本数据块信息无效");
                referenced.insert(chunk.hash);
            }
        }
    }
    Ok(referenced)
}

fn collect_orphan_chunks(dir: &Path) -> Result<()> {
    let referenced = referenced_chunks(dir)?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if let Some(hash) = name.strip_prefix(".chunk-")
            && !referenced.contains(hash)
        {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn estimated_usage(dir: &Path, manifests: &[Manifest]) -> Result<u64> {
    let mut usage = manifests
        .iter()
        .filter(|item| item.version.source != "application-diff")
        .map(|item| {
            if item.version.changed_bytes == 0 {
                item.version.size
            } else {
                item.version.changed_bytes
            }
        })
        .sum::<u64>();
    let referenced = referenced_chunks(dir)?;
    for hash in referenced {
        let object = dir.join(format!(".chunk-{hash}"));
        if let Ok(metadata) = fs::metadata(object) {
            usage = usage.saturating_add(metadata.len());
        }
    }
    Ok(usage)
}

fn prune_history(dir: &Path) -> Result<()> {
    let mut manifests = fs::read_dir(dir)?
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .filter_map(|entry| {
            let path = entry.path();
            let manifest = read_manifest_file(&path).ok()??;
            (manifest_identity_valid(&path, &manifest)
                && matches!(
                    manifest.version.source.as_str(),
                    "application-diff" | "filesystem-cow"
                ))
            .then_some(manifest)
        })
        .collect::<Vec<_>>();
    manifests.sort_by_key(|item| item.version.created_at);
    while manifests.len() > 1
        && (manifests.len() > HISTORY_MAX_VERSIONS
            || estimated_usage(dir, &manifests)? > HISTORY_BUDGET_BYTES)
    {
        let newest = manifests
            .iter()
            .max_by_key(|item| item.version.created_at)
            .map(|item| item.version.id.clone())
            .context("历史版本列表为空")?;
        let candidate = manifests
            .iter()
            .filter(|item| item.version.id != newest)
            .min_by(|left, right| {
                left.version
                    .changed_bytes
                    .cmp(&right.version.changed_bytes)
                    .then_with(|| left.version.created_at.cmp(&right.version.created_at))
            })
            .map(|item| item.version.id.clone())
            .context("没有可轮转的历史版本")?;
        let manifest = dir.join(format!("{candidate}.json"));
        let stored: Manifest = serde_json::from_reader(File::open(&manifest)?)?;
        fs::remove_file(&manifest)?;
        if stored.version.source != "application-diff" {
            let snapshot = dir.join(format!("{candidate}.cow"));
            if snapshot.is_file() {
                fs::remove_file(snapshot)?;
            }
        }
        manifests.retain(|item| item.version.id != candidate);
    }
    collect_orphan_chunks(dir)?;
    Ok(())
}

pub fn capture(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink(),
        "历史版本仅支持普通文件"
    );
    let dir = directory(path)?;
    match fs::create_dir(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(&dir)?;
            ensure!(
                metadata.is_dir() && !metadata.file_type().is_symlink(),
                "历史版本目录无效"
            );
        }
        Err(error) => return Err(error.into()),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }

    let chunks = fingerprint_chunks(path)?;
    let captured_size = chunks
        .iter()
        .map(|chunk| u64::from(chunk.length))
        .sum::<u64>();
    ensure!(
        captured_size == metadata.len(),
        "文件在创建历史版本时发生了大小变化"
    );
    let previous = previous_chunks(&dir);
    if previous
        .as_ref()
        .is_some_and(|previous| previous == &chunks)
    {
        return Ok(());
    }
    let changed = previous
        .as_ref()
        .map(|previous| changed_bytes(previous, &chunks))
        .unwrap_or(metadata.len());
    let id = uuid::Uuid::new_v4().to_string();
    let snapshot = dir.join(format!("{id}.cow"));
    let mut cow = clone_file(path, &snapshot).unwrap_or(false);
    if cow && fingerprint_chunks(path)? != chunks {
        let _ = fs::remove_file(&snapshot);
        cow = false;
    }
    let (source, storage_bytes) = if cow {
        ("filesystem-cow", changed)
    } else {
        if snapshot.exists() {
            fs::remove_file(&snapshot)?;
        }
        match store_diff_chunks(path, &dir, &chunks) {
            Ok(bytes) => ("application-diff", bytes),
            Err(error) => {
                let _ = collect_orphan_chunks(&dir);
                return Err(error);
            }
        }
    };
    let version = Version {
        id: id.clone(),
        created_at: Utc::now(),
        size: metadata.len(),
        source: source.into(),
        changed_bytes: changed,
        storage_bytes,
    };
    let manifest = dir.join(format!("{id}.json"));
    let temporary = dir.join(format!(".{id}.tmp"));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        serde_json::to_writer(&mut file, &Manifest { version, chunks })?;
        file.flush()?;
        file.sync_all()?;
        fs::rename(&temporary, &manifest)?;
        #[cfg(unix)]
        File::open(&dir)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&manifest);
        let _ = fs::remove_file(&snapshot);
        let _ = fs::remove_file(&temporary);
        let _ = collect_orphan_chunks(&dir);
        return result;
    }
    prune_history(&dir)
}

pub(crate) fn is_storage_directory(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|value| {
        value
            .get(..HISTORY_DIR_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(HISTORY_DIR_PREFIX))
    })
}

fn copy_history_directory(source: &Path, target: &Path) -> Result<()> {
    fs::create_dir(target)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(target, fs::Permissions::from_mode(0o700))?;
    }
    let result = (|| -> Result<()> {
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let metadata = fs::symlink_metadata(entry.path())?;
            ensure!(
                metadata.is_file() && !metadata.file_type().is_symlink(),
                "历史版本目录包含无效条目"
            );
            let mut input = File::open(entry.path())?;
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(target.join(entry.file_name()))?;
            io::copy(&mut input, &mut output)?;
            output.sync_all()?;
        }
        #[cfg(unix)]
        File::open(target)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(target);
    }
    result
}

pub fn relocate(source: &Path, target: &Path) -> Result<()> {
    let source_dir = directory(source)?;
    let target_dir = directory(target)?;
    match fs::symlink_metadata(&source_dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return match fs::symlink_metadata(&target_dir) {
                Err(target_error) if target_error.kind() == io::ErrorKind::NotFound => Ok(()),
                Ok(_) => anyhow::bail!("目标位置已存在历史版本目录"),
                Err(target_error) => Err(target_error.into()),
            };
        }
        Err(error) => return Err(error.into()),
        Ok(metadata) => ensure!(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            "历史版本目录无效"
        ),
    }
    match fs::symlink_metadata(&target_dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Ok(_) => anyhow::bail!("目标位置已存在历史版本目录"),
        Err(error) => return Err(error.into()),
    }
    match fs::rename(&source_dir, &target_dir) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
            let temporary = target_dir
                .with_file_name(format!("{HISTORY_DIR_PREFIX}move-{}", uuid::Uuid::new_v4()));
            copy_history_directory(&source_dir, &temporary)?;
            if let Err(error) = fs::rename(&temporary, &target_dir) {
                let _ = fs::remove_dir_all(&temporary);
                return Err(error.into());
            }
            fs::remove_dir_all(&source_dir)?;
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

pub fn discard(path: &Path) -> Result<()> {
    let dir = directory(path)?;
    match fs::symlink_metadata(&dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(metadata) => {
            ensure!(
                metadata.is_dir() && !metadata.file_type().is_symlink(),
                "历史版本目录无效"
            );
            fs::remove_dir_all(dir)?;
            Ok(())
        }
    }
}

pub fn list(path: &Path) -> Result<Vec<Version>> {
    let dir = directory(path)?;
    let mut versions = Vec::new();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if let Some(entries) = entries {
        for entry in entries {
            let entry = entry?;
            if entry.path().extension().is_some_and(|ext| ext == "json") {
                let Some(manifest) = read_manifest_file(&entry.path())? else {
                    continue;
                };
                if !manifest_identity_valid(&entry.path(), &manifest) {
                    continue;
                }
                let content_exists = if manifest.version.source == "application-diff" {
                    manifest.chunks.iter().all(|chunk| {
                        valid_chunk(chunk)
                            && fs::symlink_metadata(dir.join(format!(".chunk-{}", chunk.hash)))
                                .is_ok_and(|metadata| {
                                    metadata.is_file() && !metadata.file_type().is_symlink()
                                })
                    })
                } else if manifest.version.source == "filesystem-cow" {
                    fs::symlink_metadata(dir.join(format!("{}.cow", manifest.version.id)))
                        .is_ok_and(|metadata| {
                            metadata.is_file() && !metadata.file_type().is_symlink()
                        })
                } else {
                    false
                };
                if content_exists {
                    versions.push(manifest.version);
                }
            }
        }
    }
    #[cfg(windows)]
    versions.extend(vss_versions(path).unwrap_or_default());
    versions.sort_by_key(|version| std::cmp::Reverse(version.created_at));
    Ok(versions)
}

pub fn write_version(path: &Path, id: &str, output: &mut impl Write) -> Result<()> {
    ensure!(uuid::Uuid::parse_str(id).is_ok(), "历史版本编号无效");
    let dir = directory(path)?;
    let manifest_path = dir.join(format!("{id}.json"));
    if let Some(manifest) = read_manifest_file(&manifest_path)? {
        ensure!(
            manifest_identity_valid(&manifest_path, &manifest),
            "历史版本信息无效"
        );
        ensure!(
            matches!(
                manifest.version.source.as_str(),
                "application-diff" | "filesystem-cow"
            ),
            "历史版本来源无效"
        );
        if manifest.version.source == "application-diff" {
            let reconstructed_size = manifest.chunks.iter().try_fold(0u64, |total, chunk| {
                ensure!(valid_chunk(chunk), "历史版本数据块信息无效");
                total
                    .checked_add(u64::from(chunk.length))
                    .context("历史版本数据长度溢出")
            })?;
            ensure!(
                reconstructed_size == manifest.version.size,
                "历史版本数据长度与清单不一致"
            );
            for chunk in manifest.chunks {
                let object = dir.join(format!(".chunk-{}", chunk.hash));
                let object_metadata = fs::symlink_metadata(&object)?;
                ensure!(
                    object_metadata.is_file() && !object_metadata.file_type().is_symlink(),
                    "历史版本数据块必须是普通文件"
                );
                let mut input = File::open(object)?;
                ensure!(
                    input.metadata()?.len() == u64::from(chunk.length),
                    "历史版本数据块长度校验失败"
                );
                let mut bytes = vec![0u8; chunk.length as usize];
                input.read_exact(&mut bytes)?;
                ensure!(
                    blake3::hash(&bytes).to_hex().as_str() == chunk.hash,
                    "历史版本数据块校验失败"
                );
                output.write_all(&bytes)?;
            }
        } else {
            let snapshot = dir.join(format!("{id}.cow"));
            let snapshot_metadata = fs::symlink_metadata(&snapshot)?;
            ensure!(
                snapshot_metadata.is_file() && !snapshot_metadata.file_type().is_symlink(),
                "历史版本快照必须是普通文件"
            );
            let mut input = File::open(snapshot)?;
            ensure!(
                input.metadata()?.len() == manifest.version.size,
                "历史版本文件长度与清单不一致"
            );
            ensure!(
                io::copy(&mut input, output)? == manifest.version.size,
                "历史版本读取长度不匹配"
            );
        }
        return Ok(());
    }
    #[cfg(windows)]
    {
        let snapshot = vss_path(path, id)?;
        let mut input = File::open(snapshot)?;
        let expected_size = fs::metadata(&input)?.len();
        ensure!(
            io::copy(&mut input, output)? == expected_size,
            "VSS 历史版本读取长度不匹配"
        );
        Ok(())
    }
    #[cfg(not(windows))]
    anyhow::bail!("历史版本不存在")
}

pub fn read_version(path: &Path, id: &str, limit: usize) -> Result<Vec<u8>> {
    let version = list(path)?
        .into_iter()
        .find(|version| version.id == id)
        .context("历史版本不存在")?;
    ensure!(version.size <= limit as u64, "历史版本超过允许的读取大小");
    let mut bytes = Vec::with_capacity(version.size as usize);
    write_version(path, id, &mut bytes)?;
    ensure!(bytes.len() as u64 == version.size, "历史版本内容长度不匹配");
    Ok(bytes)
}

pub fn delete(path: &Path, id: &str) -> Result<()> {
    ensure!(uuid::Uuid::parse_str(id).is_ok(), "历史版本编号无效");
    let dir = directory(path)?;
    let manifest = dir.join(format!("{id}.json"));
    let snapshot = dir.join(format!("{id}.cow"));
    if let Some(stored) = read_manifest_file(&manifest)? {
        ensure!(
            manifest_identity_valid(&manifest, &stored),
            "历史版本信息无效"
        );
        ensure!(
            matches!(
                stored.version.source.as_str(),
                "application-diff" | "filesystem-cow"
            ),
            "历史版本来源无效"
        );
        fs::remove_file(&manifest)?;
        if snapshot.is_file() {
            fs::remove_file(snapshot)?;
        }
        collect_orphan_chunks(&dir)?;
        return Ok(());
    }
    #[cfg(windows)]
    anyhow::bail!("Windows VSS 历史版本由系统管理，不能从此处删除");
    #[cfg(not(windows))]
    anyhow::bail!("历史版本不存在")
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
fn restore(path: &Path, id: &str) -> Result<()> {
    let mut input = Vec::new();
    write_version(path, id, &mut input)?;
    let mut input = io::Cursor::new(input);
    let mut output = OpenOptions::new().write(true).truncate(true).open(path)?;
    io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn clone_file(source: &Path, target: &Path) -> Result<bool> {
    use std::os::fd::AsRawFd;
    let source_file = File::open(source)?;
    let target_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    const FICLONE: libc::c_ulong = 0x4004_9409;
    // FICLONE shares extents on filesystems implementing the Linux reflink ioctl.
    let result = unsafe { libc::ioctl(target_file.as_raw_fd(), FICLONE, source_file.as_raw_fd()) };
    if result != 0 {
        let error = io::Error::last_os_error();
        drop(target_file);
        let _ = fs::remove_file(target);
        return Err(error.into());
    }
    target_file.sync_all()?;
    Ok(true)
}

#[cfg(target_os = "macos")]
fn clone_file(source: &Path, target: &Path) -> Result<bool> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn clonefile(src: *const i8, dst: *const i8, flags: u32) -> i32;
    }
    let src = CString::new(source.as_os_str().as_bytes())?;
    let dst = CString::new(target.as_os_str().as_bytes())?;
    let result = unsafe { clonefile(src.as_ptr(), dst.as_ptr(), 0) };
    if result != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(true)
}

#[cfg(windows)]
fn clone_file(source: &Path, target: &Path) -> Result<bool> {
    use std::{
        io::{Read, Seek, SeekFrom},
        os::windows::{ffi::OsStrExt, io::AsRawHandle},
    };

    #[repr(C)]
    struct DuplicateExtentsData {
        file_handle: *mut std::ffi::c_void,
        source_file_offset: i64,
        target_file_offset: i64,
        byte_count: i64,
    }

    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(
            device: *mut std::ffi::c_void,
            control_code: u32,
            input: *mut std::ffi::c_void,
            input_size: u32,
            output: *mut std::ffi::c_void,
            output_size: u32,
            returned: *mut u32,
            overlapped: *mut std::ffi::c_void,
        ) -> i32;
        fn GetVolumePathNameW(
            file_name: *const u16,
            volume_path_name: *mut u16,
            buffer_length: u32,
        ) -> i32;
        fn GetDiskFreeSpaceW(
            root: *const u16,
            sectors_per_cluster: *mut u32,
            bytes_per_sector: *mut u32,
            free_clusters: *mut u32,
            total_clusters: *mut u32,
        ) -> i32;
    }

    const FSCTL_DUPLICATE_EXTENTS_TO_FILE: u32 = 0x0009_8344;
    let mut input = File::open(source)?;
    let length = input.metadata()?.len();
    let mut output = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(target)?;

    let result = (|| -> Result<bool> {
        output.set_len(length)?;
        if length == 0 {
            output.sync_all()?;
            return Ok(false);
        }

        let source_path = source
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        let mut wide_root = vec![0u16; 32_768];
        ensure!(
            unsafe {
                GetVolumePathNameW(
                    source_path.as_ptr(),
                    wide_root.as_mut_ptr(),
                    wide_root.len() as u32,
                )
            } != 0,
            "无法确定文件所在卷：{}",
            io::Error::last_os_error()
        );
        let mut sectors_per_cluster = 0u32;
        let mut bytes_per_sector = 0u32;
        let mut free_clusters = 0u32;
        let mut total_clusters = 0u32;
        ensure!(
            unsafe {
                GetDiskFreeSpaceW(
                    wide_root.as_ptr(),
                    &mut sectors_per_cluster,
                    &mut bytes_per_sector,
                    &mut free_clusters,
                    &mut total_clusters,
                )
            } != 0,
            "无法读取文件系统簇大小：{}",
            io::Error::last_os_error()
        );
        let cluster_size = u64::from(sectors_per_cluster) * u64::from(bytes_per_sector);
        ensure!(cluster_size > 0, "文件系统簇大小无效");

        let aligned_length = length / cluster_size * cluster_size;
        let maximum_chunk =
            ((4 * 1024 * 1024 * 1024u64 - cluster_size) / cluster_size) * cluster_size;
        ensure!(maximum_chunk > 0, "文件系统簇大小超过块克隆限制");

        let mut data = DuplicateExtentsData {
            file_handle: input.as_raw_handle(),
            source_file_offset: 0,
            target_file_offset: 0,
            byte_count: 0,
        };
        let mut returned = 0u32;
        let mut offset = 0u64;
        while offset < aligned_length {
            let count = maximum_chunk.min(aligned_length - offset);
            data.source_file_offset = i64::try_from(offset)?;
            data.target_file_offset = i64::try_from(offset)?;
            data.byte_count = i64::try_from(count)?;
            ensure!(
                unsafe {
                    DeviceIoControl(
                        output.as_raw_handle(),
                        FSCTL_DUPLICATE_EXTENTS_TO_FILE,
                        (&mut data as *mut DuplicateExtentsData).cast(),
                        std::mem::size_of::<DuplicateExtentsData>() as u32,
                        std::ptr::null_mut(),
                        0,
                        &mut returned,
                        std::ptr::null_mut(),
                    )
                } != 0,
                "ReFS 块克隆失败：{}",
                io::Error::last_os_error()
            );
            offset += count;
        }

        if aligned_length < length {
            input.seek(SeekFrom::Start(aligned_length))?;
            output.seek(SeekFrom::Start(aligned_length))?;
            io::copy(&mut (&mut input).take(length - aligned_length), &mut output)?;
            output.sync_all()?;
        } else {
            output.sync_all()?;
        }
        Ok(aligned_length > 0)
    })();

    if result.is_err() {
        drop(output);
        let _ = fs::remove_file(target);
    }
    result
}

#[cfg(windows)]
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ShadowCopy {
    id: String,
    device_object: String,
    install_date: String,
}

#[cfg(windows)]
fn vss_volume_path(path: &Path) -> Result<(String, PathBuf)> {
    let value = path.to_string_lossy();
    let value = value.strip_prefix(r"\\?\").unwrap_or(&value);
    let bytes = value.as_bytes();
    ensure!(
        bytes.len() >= 3 && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/'),
        "VSS 仅支持本地盘符路径"
    );
    Ok((value[..2].to_owned(), PathBuf::from(&value[3..])))
}

#[cfg(windows)]
fn vss_copies(path: &Path) -> Result<Vec<ShadowCopy>> {
    use std::process::Command;
    let (drive, _) = vss_volume_path(path)?;
    let script = format!(
        "$d='{}'; $v=Get-CimInstance Win32_Volume | Where-Object {{$_.DriveLetter -eq $d}}; if ($v) {{ @(Get-CimInstance Win32_ShadowCopy | Where-Object {{$_.VolumeName -eq $v.DeviceID}} | Select-Object ID,DeviceObject,InstallDate) | ConvertTo-Json -Compress }}",
        drive.replace("'", "''")
    );
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .output()?;
    ensure!(output.status.success(), "无法读取 Windows 卷影副本");
    if output.stdout.iter().all(u8::is_ascii_whitespace) {
        return Ok(Vec::new());
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let values = if value.is_array() {
        value
    } else {
        serde_json::Value::Array(vec![value])
    };
    Ok(serde_json::from_value(values)?)
}

#[cfg(windows)]
fn vss_path(path: &Path, id: &str) -> Result<PathBuf> {
    let requested = uuid::Uuid::parse_str(id)?;
    let (_drive, relative) = vss_volume_path(path)?;
    for shadow in vss_copies(path)? {
        let shadow_id = shadow.id.trim_matches(&['{', '}'][..]);
        if uuid::Uuid::parse_str(shadow_id).ok() == Some(requested) {
            let candidate = PathBuf::from(shadow.device_object).join(&relative);
            ensure!(candidate.is_file(), "卷影副本中不存在该文件");
            return Ok(candidate);
        }
    }
    anyhow::bail!("Windows 卷影副本已不存在")
}

#[cfg(windows)]
fn vss_versions(path: &Path) -> Result<Vec<Version>> {
    let mut versions = Vec::new();
    let Ok((_, relative)) = vss_volume_path(path) else {
        return Ok(versions);
    };
    for shadow in vss_copies(path)? {
        let id = shadow.id.trim_matches(['{', '}']).to_ascii_lowercase();
        let Ok(parsed) = uuid::Uuid::parse_str(&id) else {
            continue;
        };
        let candidate = PathBuf::from(shadow.device_object).join(&relative);
        let Ok(metadata) = fs::metadata(&candidate) else {
            continue;
        };
        let date = shadow
            .install_date
            .get(..14)
            .and_then(|value| chrono::NaiveDateTime::parse_from_str(value, "%Y%m%d%H%M%S").ok())
            .map(|value| DateTime::<Utc>::from_naive_utc_and_offset(value, Utc))
            .or_else(|| {
                DateTime::parse_from_rfc3339(&shadow.install_date)
                    .ok()
                    .map(|value| value.with_timezone(&Utc))
            })
            .unwrap_or_else(Utc::now);
        versions.push(Version {
            id: parsed.to_string(),
            created_at: date,
            size: metadata.len(),
            source: "vss".into(),
            changed_bytes: 0,
            storage_bytes: 0,
        });
    }
    Ok(versions)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn clone_file(_source: &Path, _target: &Path) -> Result<bool> {
    anyhow::bail!("当前操作系统尚未实现原生 CoW 克隆")
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn cow_versions_can_be_listed_restored_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("document.txt");
        fs::write(&path, "original").unwrap();
        if capture(&path).is_ok() {
            let versions = list(&path).unwrap();
            assert_eq!(versions.len(), 1);
            assert_eq!(
                read_version(&path, &versions[0].id, 1024).unwrap(),
                b"original"
            );
            fs::write(&path, "changed").unwrap();
            restore(&path, &versions[0].id).unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"original");
            let renamed = dir.path().join("renamed.txt");
            fs::rename(&path, &renamed).unwrap();
            relocate(&path, &renamed).unwrap();
            assert_eq!(list(&renamed).unwrap().len(), 1);
            delete(&renamed, &versions[0].id).unwrap();
            assert!(list(&renamed).unwrap().is_empty());
        } else {
            assert!(list(&path).unwrap().is_empty());
        }
    }
}

#[cfg(test)]
mod application_diff_tests {
    use super::*;

    #[test]
    fn manifest_identity_must_match_its_filename() {
        let temporary = tempfile::tempdir().unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let manifest = Manifest {
            version: Version {
                id: id.clone(),
                created_at: Utc::now(),
                size: 0,
                source: "application-diff".into(),
                changed_bytes: 0,
                storage_bytes: 0,
            },
            chunks: Vec::new(),
        };
        assert!(manifest_identity_valid(
            &temporary.path().join(format!("{id}.json")),
            &manifest
        ));
        assert!(!manifest_identity_valid(
            &temporary.path().join("other.json"),
            &manifest
        ));
        let mut traversal = manifest;
        traversal.version.id = "../outside".into();
        assert!(!manifest_identity_valid(
            &temporary.path().join("outside.json"),
            &traversal
        ));
    }

    #[test]
    fn identical_captures_are_deduplicated_and_history_can_be_discarded() {
        let temporary_directory = tempfile::tempdir().unwrap();
        let path = temporary_directory.path().join("document.txt");
        fs::write(&path, "unchanged content").unwrap();

        capture(&path).unwrap();
        capture(&path).unwrap();
        assert_eq!(list(&path).unwrap().len(), 1);

        discard(&path).unwrap();
        assert!(list(&path).unwrap().is_empty());
    }

    #[test]
    fn application_diff_reconstructs_original_bytes_and_deduplicates_chunks() {
        let temporary_directory = tempfile::tempdir().unwrap();
        let path = temporary_directory.path().join("document.bin");
        let history_dir = directory(&path).unwrap();
        fs::create_dir(&history_dir).unwrap();
        let mut original = vec![0u8; DIFF_MAX_CHUNK_SIZE + 17];
        let mut state = 0x8765_4321u32;
        for byte in &mut original {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            *byte = state as u8;
        }
        fs::write(&path, &original).unwrap();

        let chunks = fingerprint_chunks(&path).unwrap();
        let stored = store_diff_chunks(&path, &history_dir, &chunks).unwrap();
        assert_eq!(stored, original.len() as u64);

        let id = uuid::Uuid::new_v4().to_string();
        let version = Version {
            id: id.clone(),
            created_at: Utc::now(),
            size: original.len() as u64,
            source: "application-diff".into(),
            changed_bytes: original.len() as u64,
            storage_bytes: stored,
        };
        serde_json::to_writer(
            File::create(history_dir.join(format!("{id}.json"))).unwrap(),
            &Manifest {
                version,
                chunks: chunks.clone(),
            },
        )
        .unwrap();

        let mut restored = Vec::new();
        write_version(&path, &id, &mut restored).unwrap();
        assert_eq!(restored, original);

        let second_store = store_diff_chunks(&path, &history_dir, &chunks).unwrap();
        assert_eq!(second_store, 0);
    }

    #[test]
    fn content_defined_chunks_resynchronize_after_an_insertion() {
        let temporary_directory = tempfile::tempdir().unwrap();
        let original_path = temporary_directory.path().join("original.bin");
        let modified_path = temporary_directory.path().join("modified.bin");
        let mut original = vec![0u8; 8 * 1024 * 1024];
        let mut state = 0x1234_5678u32;
        for byte in &mut original {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            *byte = state as u8;
        }
        let mut modified = b"inserted".to_vec();
        modified.extend_from_slice(&original);
        fs::write(&original_path, &original).unwrap();
        fs::write(&modified_path, &modified).unwrap();

        let old_chunks = fingerprint_chunks(&original_path).unwrap();
        let new_chunks = fingerprint_chunks(&modified_path).unwrap();
        let delta = changed_bytes(&old_chunks, &new_chunks);
        assert!(delta < (2 * DIFF_MAX_CHUNK_SIZE) as u64);
        assert!(delta < modified.len() as u64 / 2);
    }

    #[test]
    fn retention_keeps_the_newest_and_prefers_larger_changes() {
        let directory = tempfile::tempdir().unwrap();
        let mut ids = Vec::new();
        let base_time = Utc::now();
        for index in 0..=HISTORY_MAX_VERSIONS {
            let id = uuid::Uuid::new_v4().to_string();
            ids.push(id.clone());
            let version = Version {
                id: id.clone(),
                created_at: base_time + chrono::Duration::milliseconds(index as i64),
                size: 1,
                source: "application-diff".into(),
                changed_bytes: index as u64,
                storage_bytes: 0,
            };
            serde_json::to_writer(
                File::create(directory.path().join(format!("{id}.json"))).unwrap(),
                &Manifest {
                    version,
                    chunks: Vec::new(),
                },
            )
            .unwrap();
        }

        prune_history(directory.path()).unwrap();
        let remaining = fs::read_dir(directory.path()).unwrap().count();
        assert_eq!(remaining, HISTORY_MAX_VERSIONS);
        assert!(!directory.path().join(format!("{}.json", ids[0])).exists());
        assert!(
            directory
                .path()
                .join(format!("{}.json", ids[HISTORY_MAX_VERSIONS]))
                .exists()
        );
    }
}
