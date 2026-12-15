use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

const HISTORY_DIR_PREFIX: &str = ".document-indexer-history-";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Version {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub size: u64,
    pub source: String,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: Version,
}

fn directory(path: &Path) -> Result<PathBuf> {
    let name = path.file_name().context("文件名称无效")?.to_string_lossy();
    let key = blake3::hash(name.as_bytes()).to_hex();
    Ok(path.parent().context("文件没有上级目录")?
        .join(format!("{HISTORY_DIR_PREFIX}{key}")))
}

pub fn capture(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(metadata.is_file() && !metadata.file_type().is_symlink(), "历史版本仅支持普通文件");
    let dir = directory(path)?;
    fs::create_dir_all(&dir)?;
    let id = uuid::Uuid::new_v4().to_string();
    let snapshot = dir.join(format!("{id}.cow"));
    clone_file(path, &snapshot).context("当前文件系统不支持 CoW 克隆，未创建历史版本")?;
    let version = Version {
        id: id.clone(),
        created_at: Utc::now(),
        size: metadata.len(),
        source: "filesystem-cow".into(),
    };
    let manifest = dir.join(format!("{id}.json"));
    let temporary = dir.join(format!(".{id}.tmp"));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&temporary)?;
        serde_json::to_writer(&mut file, &Manifest { version })?;
        use std::io::Write;
        file.flush()?;
        file.sync_all()?;
        fs::rename(&temporary, &manifest)?;
        File::open(&dir)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&snapshot);
        let _ = fs::remove_file(&temporary);
    }
    result
}

pub fn list(path: &Path) -> Result<Vec<Version>> {
    let dir = directory(path)?;
    let mut versions = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(versions),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        if entry.path().extension().is_some_and(|ext| ext == "json") {
            let manifest: Manifest = serde_json::from_reader(File::open(entry.path())?)?;
            if dir.join(format!("{}.cow", manifest.version.id)).is_file() {
                versions.push(manifest.version);
            }
        }
    }
    versions.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(versions)
}

pub fn version_path(path: &Path, id: &str) -> Result<PathBuf> {
    ensure!(uuid::Uuid::parse_str(id).is_ok(), "历史版本编号无效");
    let dir = directory(path)?;
    let manifest: Manifest = serde_json::from_reader(
        File::open(dir.join(format!("{id}.json"))).context("历史版本不存在")?
    )?;
    ensure!(manifest.version.id == id, "历史版本信息无效");
    let snapshot = dir.join(format!("{id}.cow"));
    ensure!(snapshot.is_file(), "历史版本内容不存在");
    Ok(snapshot)
}

pub fn restore(path: &Path, id: &str) -> Result<()> {
    let snapshot = version_path(path, id)?;
    let mut input = File::open(snapshot)?;
    let mut output = OpenOptions::new().write(true).truncate(true).open(path)?;
    io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn clone_file(source: &Path, target: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let source_file = File::open(source)?;
    let target_file = OpenOptions::new().write(true).create_new(true).open(target)?;
    const FICLONE: libc::c_ulong = 0x4004_9409;
    // FICLONE shares extents on filesystems implementing the Linux reflink ioctl.
    let result = unsafe { libc::ioctl(std::os::fd::AsRawFd::as_raw_fd(&target_file), FICLONE, std::os::fd::AsRawFd::as_raw_fd(&source_file)) };
    if result != 0 {
        let error = io::Error::last_os_error();
        drop(target_file);
        let _ = fs::remove_file(target);
        return Err(error.into());
    }
    target_file.sync_all()?;
    let _ = CString::new(source.as_os_str().as_bytes())?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn clone_file(source: &Path, target: &Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    use std::ffi::CString;
    unsafe extern "C" { fn clonefile(src: *const i8, dst: *const i8, flags: u32) -> i32; }
    let src = CString::new(source.as_os_str().as_bytes())?;
    let dst = CString::new(target.as_os_str().as_bytes())?;
    let result = unsafe { clonefile(src.as_ptr(), dst.as_ptr(), 0) };
    if result != 0 { return Err(io::Error::last_os_error().into()); }
    Ok(())
}

#[cfg(windows)]
fn clone_file(_source: &Path, _target: &Path) -> Result<()> {
    anyhow::bail!("Windows 本地 CoW 克隆暂不可用；可以读取系统 VSS 历史版本")
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn clone_file(_source: &Path, _target: &Path) -> Result<()> {
    anyhow::bail!("当前操作系统尚未实现原生 CoW 克隆")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_clone_does_not_create_a_fake_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("document.txt");
        fs::write(&path, "original").unwrap();
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            if capture(&path).is_ok() {
                let versions = list(&path).unwrap();
                assert_eq!(versions.len(), 1);
                assert_eq!(fs::read(version_path(&path, &versions[0].id).unwrap()).unwrap(), b"original");
                fs::write(&path, "changed").unwrap();
                restore(&path, &versions[0].id).unwrap();
                assert_eq!(fs::read(&path).unwrap(), b"original");
            } else {
                assert!(list(&path).unwrap().is_empty());
            }
        }
    }
}
