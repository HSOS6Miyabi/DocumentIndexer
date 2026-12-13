use anyhow::{Result, ensure};
use std::{
    fs::{self, File, Metadata},
    io::{self, Read},
    path::Path,
};

fn verify_preview_snapshot(
    path: &Path,
    file: &File,
    before: &Metadata,
    bytes_read: u64,
) -> Result<()> {
    let after = file.metadata()?;
    let current = fs::symlink_metadata(path)?;
    ensure!(
        crate::file_manager::ordinary(&current)
            && current.is_file()
            && bytes_read == before.len()
            && after.len() == before.len()
            && current.len() == before.len()
            && after.modified()? == before.modified()?
            && current.modified()? == before.modified()?
            && same_file::Handle::from_file(file.try_clone()?)?
                == same_file::Handle::from_path(path)?,
        "文件在读取期间发生变化，请刷新预览"
    );
    Ok(())
}

pub(crate) fn read_preview_file(path: &Path, max: u64) -> Result<Vec<u8>> {
    let initial = fs::symlink_metadata(path)?;
    ensure!(
        crate::file_manager::ordinary(&initial) && initial.is_file(),
        "请选择普通文件"
    );
    ensure!(
        initial.len() <= max,
        "原始文件预览支持最大 {} MiB 的文件",
        max / (1024 * 1024)
    );
    let mut file = File::open(path)?;
    let before = file.metadata()?;
    ensure!(
        crate::file_manager::ordinary(&before)
            && before.is_file()
            && before.len() == initial.len()
            && before.modified()? == initial.modified()?,
        "文件在读取期间发生变化，请刷新预览"
    );
    let mut bytes = Vec::with_capacity(before.len() as usize);
    (&mut file).take(max + 1).read_to_end(&mut bytes)?;
    verify_preview_snapshot(path, &file, &before, bytes.len() as u64)?;
    Ok(bytes)
}

/// File identity compatible with CloudSync's observed file records.
#[cfg(unix)]
pub(crate) fn source_identity(path: &Path) -> Result<String> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        crate::file_manager::ordinary(&metadata) && metadata.is_file(),
        "请选择普通文件"
    );
    Ok(format!("{}:{}", metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
pub(crate) fn source_identity(path: &Path) -> Result<String> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetFileInformationByHandle,
    };
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_READ_DATA)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        crate::file_manager::ordinary(&metadata) && metadata.is_file(),
        "请选择普通文件"
    );
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    let id = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok(format!("{:x}:{id:x}", info.dwVolumeSerialNumber))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn source_identity(_path: &Path) -> Result<String> {
    anyhow::bail!("无法识别文件身份")
}

#[cfg(unix)]
pub(crate) fn hard_link_count(file: &File) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.nlink())
}

#[cfg(windows)]
pub(crate) fn hard_link_count(file: &File) -> io::Result<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(u64::from(info.nNumberOfLinks))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn hard_link_count(_file: &File) -> io::Result<u64> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::{
        collections::BTreeMap,
        ffi::CString,
        os::{fd::AsRawFd, unix::fs::MetadataExt},
        ptr,
    };

    fn checked(result: libc::ssize_t) -> io::Result<usize> {
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(result as usize)
        }
    }

    fn attributes(file: &File) -> io::Result<BTreeMap<Vec<u8>, Vec<u8>>> {
        let fd = file.as_raw_fd();
        let size = match checked(unsafe { libc::flistxattr(fd, ptr::null_mut(), 0) }) {
            Ok(size) => size,
            Err(error) if error.raw_os_error() == Some(libc::ENOTSUP) => {
                return Ok(BTreeMap::new());
            }
            Err(error) => return Err(error),
        };
        let mut names = vec![0u8; size];
        if size > 0 {
            let count =
                checked(unsafe { libc::flistxattr(fd, names.as_mut_ptr().cast(), names.len()) })?;
            names.truncate(count);
        }
        let mut result = BTreeMap::new();
        for name in names
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
        {
            let key = CString::new(name)?;
            let size = checked(unsafe { libc::fgetxattr(fd, key.as_ptr(), ptr::null_mut(), 0) })?;
            let mut value = vec![0u8; size];
            let count = checked(unsafe {
                libc::fgetxattr(fd, key.as_ptr(), value.as_mut_ptr().cast(), value.len())
            })?;
            if count != value.len() {
                return Err(io::Error::other("文件扩展属性正在变化"));
            }
            result.insert(name.to_vec(), value);
        }
        Ok(result)
    }

    pub(super) fn prepare(source: &File, destination: &File) -> Result<()> {
        let before = source.metadata()?;
        let after = destination.metadata()?;
        let original = attributes(source)?;
        let fd = destination.as_raw_fd();
        if (before.uid() != after.uid() || before.gid() != after.gid())
            && unsafe { libc::fchown(fd, before.uid(), before.gid()) } != 0
        {
            return Err(io::Error::last_os_error().into());
        }
        destination.set_permissions(before.permissions())?;
        // Copy extended attributes after ownership and mode changes, including POSIX ACLs.
        let current = attributes(destination)?;
        for name in current.keys().filter(|name| !original.contains_key(*name)) {
            let name = CString::new(name.as_slice())?;
            if unsafe { libc::fremovexattr(fd, name.as_ptr()) } != 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        for (name, value) in &original {
            if current.get(name) == Some(value) {
                continue;
            }
            let name = CString::new(name.as_slice())?;
            if unsafe { libc::fsetxattr(fd, name.as_ptr(), value.as_ptr().cast(), value.len(), 0) }
                != 0
            {
                return Err(io::Error::last_os_error().into());
            }
        }
        ensure!(
            attributes(destination)? == original,
            "无法完整保留文件扩展属性"
        );
        if let Ok(accessed) = before.accessed() {
            destination.set_times(std::fs::FileTimes::new().set_accessed(accessed))?;
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn prepare_replacement(source: &File, destination: &File) -> Result<()> {
    linux::prepare(source, destination)
}

#[cfg(target_os = "macos")]
pub(crate) fn prepare_replacement(source: &File, destination: &File) -> Result<()> {
    use std::os::fd::AsRawFd;
    let modified = destination.metadata()?.modified()?;
    if unsafe {
        libc::fcopyfile(
            source.as_raw_fd(),
            destination.as_raw_fd(),
            std::ptr::null_mut(),
            libc::COPYFILE_METADATA,
        )
    } != 0
    {
        return Err(io::Error::last_os_error().into());
    }
    destination.set_times(std::fs::FileTimes::new().set_modified(modified))?;
    Ok(())
}

#[cfg(windows)]
pub(crate) fn prepare_replacement(_source: &File, _destination: &File) -> Result<()> {
    // ReplaceFileW transfers the original DACL, named streams and supported attributes.
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn prepare_replacement(source: &File, destination: &File) -> Result<()> {
    destination.set_permissions(source.metadata()?.permissions())?;
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn replace(path: &Path, temporary: &Path) -> Result<()> {
    std::fs::rename(temporary, path)?;
    Ok(())
}

#[cfg(windows)]
pub(crate) fn replace(path: &Path, temporary: &Path) -> Result<()> {
    use anyhow::{Context, bail};
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    let backup = tempfile::Builder::new()
        .prefix(".document-indexer-recovery-")
        .tempdir_in(path.parent().context("没有上级目录")?)?;
    let backup_path = backup.path().join("original");
    let wide = |value: &Path| -> Vec<u16> { value.as_os_str().encode_wide().chain([0]).collect() };
    let result = unsafe {
        ReplaceFileW(
            wide(path).as_ptr(),
            wide(temporary).as_ptr(),
            wide(&backup_path).as_ptr(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if result != 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if backup_path.exists() {
        if !path.exists() && std::fs::rename(&backup_path, path).is_ok() {
            return Err(error.into());
        }
        let directory = backup.keep();
        bail!(
            "文件替换失败：{error}；原始文件备份：{}",
            directory.display()
        );
    }
    Err(error.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_reads_reject_oversized_and_replaced_files() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("document");
        fs::write(&path, b"original")?;
        assert_eq!(read_preview_file(&path, 8)?, b"original");
        assert!(read_preview_file(&path, 7).is_err());

        let file = File::open(&path)?;
        let before = file.metadata()?;
        assert!(verify_preview_snapshot(&path, &file, &before, 7).is_err());
        fs::rename(&path, directory.path().join("old"))?;
        fs::write(&path, b"modified")?;
        File::options()
            .write(true)
            .open(&path)?
            .set_times(fs::FileTimes::new().set_modified(before.modified()?))?;
        assert!(verify_preview_snapshot(&path, &file, &before, 8).is_err());
        Ok(())
    }
}
