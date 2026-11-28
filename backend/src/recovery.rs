use crate::{
    app::{ApiResult, AppState, blocking},
    file_manager::{download_recovery, ordinary},
};
use anyhow::{Context, Result, ensure};
use axum::{
    Json,
    extract::{Path, State},
    response::Response,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path as FsPath, PathBuf},
    sync::Arc,
};

const PREFIX: &str = "hardlink-recovery-";
const MANIFEST_LIMIT: u64 = 64 * 1024;

#[derive(Deserialize)]
struct Manifest {
    path: PathBuf,
    blake3: String,
}

#[derive(Serialize)]
pub(crate) struct Entry {
    id: String,
    original_path: String,
    original_name: String,
    size: u64,
    created_at: Option<String>,
}

#[derive(Default, Serialize)]
pub(crate) struct Listing {
    entries: Vec<Entry>,
    unreadable: usize,
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix(PREFIX).is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix.len() <= 64
            && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

fn open_regular(path: &FsPath) -> Result<File> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        ordinary(&metadata) && metadata.is_file(),
        "恢复备份文件无效"
    );
    let file = File::open(path)?;
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        ordinary(&metadata)
            && metadata.is_file()
            && same_file::Handle::from_file(file.try_clone()?)?
                == same_file::Handle::from_path(path)?,
        "恢复备份文件已发生变化"
    );
    Ok(file)
}

fn open_entry(data_dir: &FsPath, id: &str) -> Result<(Entry, Manifest, File)> {
    ensure!(valid_id(id), "恢复备份标识无效");
    let folder = data_dir.join(id);
    let metadata = fs::symlink_metadata(&folder)?;
    ensure!(ordinary(&metadata) && metadata.is_dir(), "恢复备份目录无效");
    ensure!(
        fs::canonicalize(&folder)?.parent() == Some(data_dir),
        "恢复备份目录超出应用数据目录"
    );
    let manifest_file = open_regular(&folder.join("entry.json"))?;
    let created_at = manifest_file
        .metadata()?
        .modified()
        .ok()
        .map(|time| chrono::DateTime::<chrono::Utc>::from(time).to_rfc3339());
    let mut bytes = Vec::new();
    manifest_file
        .take(MANIFEST_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MANIFEST_LIMIT, "恢复备份记录过大");
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    ensure!(manifest.path.is_absolute(), "恢复备份原路径无效");
    ensure!(
        manifest.blake3.len() == 64 && manifest.blake3.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "恢复备份摘要无效"
    );
    let original_name = manifest
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .context("恢复备份原文件名无效")?
        .to_owned();
    let original_path = manifest
        .path
        .to_str()
        .context("恢复备份原路径无效")?
        .to_owned();
    #[cfg(windows)]
    let original_path = original_path
        .strip_prefix(r"\\?\UNC\")
        .map(|path| format!(r"\\{path}"))
        .unwrap_or_else(|| {
            original_path
                .strip_prefix(r"\\?\")
                .unwrap_or(&original_path)
                .to_owned()
        });
    let original = open_regular(&folder.join("original"))?;
    let entry = Entry {
        id: id.to_owned(),
        original_path,
        original_name,
        size: original.metadata()?.len(),
        created_at,
    };
    Ok((entry, manifest, original))
}

fn listing(data_dir: &FsPath) -> Result<Listing> {
    let mut listing = Listing::default();
    for result in fs::read_dir(data_dir)? {
        let entry = result?;
        let name = entry.file_name();
        let Some(id) = name.to_str() else {
            continue;
        };
        if !id.starts_with(PREFIX) {
            continue;
        }
        match open_entry(data_dir, id) {
            Ok((entry, _, _)) => listing.entries.push(entry),
            Err(_) => listing.unreadable += 1,
        }
    }
    listing.entries.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(listing)
}

pub(crate) async fn list(State(state): State<Arc<AppState>>) -> ApiResult<Json<Listing>> {
    Ok(Json(
        blocking(move || {
            state
                .engine
                .with_file_read(|| listing(state.engine.data_directory()))
        })
        .await?,
    ))
}

pub(crate) async fn download(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let (entry, file) = blocking(move || {
        state.engine.with_file_read(|| {
            let (entry, manifest, mut file) = open_entry(state.engine.data_directory(), &id)?;
            let mut hash = blake3::Hasher::new();
            hash.update_reader((&mut file).take(entry.size.saturating_add(1)))?;
            ensure!(
                hash.count() == entry.size
                    && hash
                        .finalize()
                        .to_hex()
                        .as_str()
                        .eq_ignore_ascii_case(&manifest.blake3),
                "恢复备份完整性校验失败"
            );
            file.seek(SeekFrom::Start(0))?;
            Ok((entry, file))
        })
    })
    .await?;
    Ok(download_recovery(file, &entry.original_name, entry.size))
}

pub(crate) async fn download_ticket(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<crate::download::Ticket>> {
    let response = download(State(state.clone()), Path(id)).await?;
    Ok(Json(state.downloads.issue(response, None)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_ids_cannot_escape_the_data_directory() {
        assert!(valid_id("hardlink-recovery-aB0123"));
        for id in [
            "",
            "hardlink-recovery-",
            "../hardlink-recovery-aB0123",
            "hardlink-recovery-../config",
            "hardlink-recovery-a/b",
            "hardlink-recovery-a\\b",
            "hardlink-recovery-a:b",
        ] {
            assert!(!valid_id(id), "{id}");
        }
    }
}
