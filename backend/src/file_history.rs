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
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        serde_json::to_writer(&mut file, &Manifest { version })?;
        use std::io::Write;
        file.flush()?;
        file.sync_all()?;
        fs::rename(&temporary, &manifest)?;
        #[cfg(unix)]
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
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if let Some(entries) = entries {
        for entry in entries {
            let entry = entry?;
            if entry.path().extension().is_some_and(|ext| ext == "json") {
                let manifest: Manifest = serde_json::from_reader(File::open(entry.path())?)?;
                if uuid::Uuid::parse_str(&manifest.version.id).is_ok()
                    && dir.join(format!("{}.cow", manifest.version.id)).is_file()
                {
                    versions.push(manifest.version);
                }
            }
        }
    }
    #[cfg(windows)]
    versions.extend(vss_versions(path)?);
    versions.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(versions)
}

pub fn version_path(path: &Path, id: &str) -> Result<PathBuf> {
    ensure!(uuid::Uuid::parse_str(id).is_ok(), "历史版本编号无效");
    let dir = directory(path)?;
    let manifest_path = dir.join(format!("{id}.json"));
    if !manifest_path.is_file() {
        #[cfg(windows)]
        {
            return vss_path(path, id);
        }
        #[cfg(not(windows))]
        {
            anyhow::bail!("历史版本不存在");
        }
    }
    let manifest: Manifest =
        serde_json::from_reader(File::open(manifest_path).context("历史版本不存在")?)?;
    ensure!(manifest.version.id == id, "历史版本信息无效");
    let snapshot = dir.join(format!("{id}.cow"));
    ensure!(snapshot.is_file(), "历史版本内容不存在");
    Ok(snapshot)
}

pub fn delete(path: &Path, id: &str) -> Result<()> {
    ensure!(uuid::Uuid::parse_str(id).is_ok(), "历史版本编号无效");
    let dir = directory(path)?;
    let manifest = dir.join(format!("{id}.json"));
    let snapshot = dir.join(format!("{id}.cow"));
    if manifest.is_file() {
        let stored: Manifest = serde_json::from_reader(File::open(&manifest)?)?;
        ensure!(stored.version.id == id, "历史版本信息无效");
        fs::remove_file(&manifest)?;
        if snapshot.is_file() {
            fs::remove_file(snapshot)?;
        }
        return Ok(());
    }
    #[cfg(windows)]
    anyhow::bail!("Windows VSS 历史版本由系统管理，不能从此处删除");
    #[cfg(not(windows))]
    anyhow::bail!("历史版本不存在")
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
fn restore(path: &Path, id: &str) -> Result<()> {
    let snapshot = version_path(path, id)?;
    let mut input = File::open(snapshot)?;
    let mut output = OpenOptions::new().write(true).truncate(true).open(path)?;
    io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn clone_file(source: &Path, target: &Path) -> Result<()> {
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
    Ok(())
}

#[cfg(target_os = "macos")]
fn clone_file(source: &Path, target: &Path) -> Result<()> {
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
    Ok(())
}

#[cfg(windows)]
fn clone_file(source: &Path, target: &Path) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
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
    }
    const FSCTL_DUPLICATE_EXTENTS_TO_FILE: u32 = 0x0009_8344;
    let input = File::open(source)?;
    let length = input.metadata()?.len();
    let output = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(target)?;
    output.set_len(length)?;
    if length == 0 {
        output.sync_all()?;
        return Ok(());
    }
    let mut data = DuplicateExtentsData {
        file_handle: input.as_raw_handle(),
        source_file_offset: 0,
        target_file_offset: 0,
        byte_count: i64::try_from(length)?,
    };
    let mut returned = 0u32;
    let result = unsafe {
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
    };
    if result == 0 {
        let error = io::Error::last_os_error();
        drop(output);
        let _ = fs::remove_file(target);
        return Err(error.into());
    }
    output.sync_all()?;
    Ok(())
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
        let shadow_id = shadow.id.trim_matches(|character| character == '{' || character == '}');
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
        let candidate = PathBuf::from(shadow.device_object).join(relative);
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
        });
    }
    Ok(versions)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn clone_file(_source: &Path, _target: &Path) -> Result<()> {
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
                fs::read(version_path(&path, &versions[0].id).unwrap()).unwrap(),
                b"original"
            );
            fs::write(&path, "changed").unwrap();
            restore(&path, &versions[0].id).unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"original");
            delete(&path, &versions[0].id).unwrap();
            assert!(list(&path).unwrap().is_empty());
        } else {
            assert!(list(&path).unwrap().is_empty());
        }
    }
}
