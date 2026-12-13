//! Optional source-file metadata cache, with SQLite fallback.
use crate::{
    cloud::Version,
    thumbnail_cache::{HEADER, MAX_IMAGE, Origin},
};
use anyhow::{Result, ensure};
#[cfg(any(target_os = "linux", windows))]
use std::fs::{self, File};
use std::path::Path;

#[cfg(any(target_os = "linux", windows))]
fn matches(file: &File, path: &Path, version: &Version) -> Result<()> {
    let metadata = file.metadata()?;
    ensure!(
        crate::file_manager::ordinary(&metadata)
            && metadata.is_file()
            && metadata.len() == version.size
            && crate::cloud::modified(&metadata)? == version.modified
            && crate::cloud::version(path, &version.path)? == *version
            && same_file::Handle::from_file(file.try_clone()?)?
                == same_file::Handle::from_path(path)?,
        "文件版本已变化"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::{
        ffi::CString,
        os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    };

    const LIMIT: usize = 64 * 1024;

    fn open(path: &Path) -> Result<File> {
        Ok(fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?)
    }

    fn attribute(origin: Origin) -> Result<CString> {
        Ok(CString::new(format!("user.{}", origin.name()))?)
    }

    pub(super) fn read(path: &Path, version: &Version, origin: Origin) -> Result<Vec<u8>> {
        let file = open(path)?;
        matches(&file, path, version)?;
        let name = attribute(origin)?;
        let fd = file.as_raw_fd();
        let len = unsafe { libc::fgetxattr(fd, name.as_ptr(), std::ptr::null_mut(), 0) };
        ensure!(
            (HEADER as isize + 1..=LIMIT as isize).contains(&len),
            "扩展属性长度无效"
        );
        let mut bytes = vec![0; len as usize];
        let actual =
            unsafe { libc::fgetxattr(fd, name.as_ptr(), bytes.as_mut_ptr().cast(), bytes.len()) };
        ensure!(actual == len, "扩展属性已变化");
        matches(&file, path, version)?;
        Ok(bytes)
    }

    pub(super) fn write(
        path: &Path,
        version: &Version,
        origin: Origin,
        bytes: &[u8],
    ) -> Result<()> {
        ensure!(bytes.len() <= LIMIT, "扩展属性超过容量限制");
        let file = open(path)?;
        matches(&file, path, version)?;
        ensure!(
            crate::file_metadata::hard_link_count(&file)? == 1,
            "文件存在其他硬链接"
        );
        ensure!(!file.metadata()?.permissions().readonly(), "只读文件");
        let name = attribute(origin)?;
        let result = unsafe {
            libc::fsetxattr(
                file.as_raw_fd(),
                name.as_ptr(),
                bytes.as_ptr().cast(),
                bytes.len(),
                0,
            )
        };
        if result != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        matches(&file, path, version)
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        io::{Read, Write},
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        path::PathBuf,
    };
    use windows_sys::Win32::{
        Foundation::FILETIME,
        Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_READ,
            FILE_WRITE_ATTRIBUTES, SetFileTime,
        },
    };

    fn stream_path(path: &Path, origin: Origin) -> PathBuf {
        let mut name = path.as_os_str().to_os_string();
        name.push(":");
        name.push(origin.name());
        PathBuf::from(name)
    }

    fn base(path: &Path, write: bool) -> Result<File> {
        let access =
            FILE_READ_DATA | FILE_READ_ATTRIBUTES | if write { FILE_WRITE_ATTRIBUTES } else { 0 };
        Ok(fs::OpenOptions::new()
            .access_mode(access)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?)
    }

    fn same_stream(file: &File, stream: &File) -> Result<()> {
        ensure!(
            same_file::Handle::from_file(file.try_clone()?)?
                == same_file::Handle::from_file(stream.try_clone()?)?,
            "备用数据流与原文件不匹配"
        );
        Ok(())
    }

    pub(super) fn read(path: &Path, version: &Version, origin: Origin) -> Result<Vec<u8>> {
        let file = base(path, false)?;
        matches(&file, path, version)?;
        let stream = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(stream_path(path, origin))?;
        same_stream(&file, &stream)?;
        let mut bytes = Vec::new();
        stream
            .take((HEADER + MAX_IMAGE + 1) as u64)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= HEADER + MAX_IMAGE, "备用数据流超过容量限制");
        matches(&file, path, version)?;
        Ok(bytes)
    }

    pub(super) fn write(
        path: &Path,
        version: &Version,
        origin: Origin,
        bytes: &[u8],
    ) -> Result<()> {
        // Prevent concurrent data writes and deletion while preserving the
        // original file timestamp across modifications to our named stream.
        let file = base(path, true)?;
        matches(&file, path, version)?;
        let before = file.metadata()?;
        ensure!(
            crate::file_metadata::hard_link_count(&file)? == 1,
            "文件存在其他硬链接"
        );
        ensure!(!before.permissions().readonly(), "只读文件");
        let modified = before.modified()?;
        let result = (|| -> Result<()> {
            let mut stream = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(stream_path(path, origin))?;
            same_stream(&file, &stream)?;
            let unchanged = FILETIME {
                dwLowDateTime: u32::MAX,
                dwHighDateTime: u32::MAX,
            };
            if unsafe {
                SetFileTime(
                    stream.as_raw_handle(),
                    std::ptr::null(),
                    &unchanged,
                    &unchanged,
                )
            } == 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
            stream.write_all(bytes)?;
            stream.set_len(bytes.len() as u64)?;
            Ok(())
        })();
        if file.metadata()?.modified()? != modified {
            file.set_times(fs::FileTimes::new().set_modified(modified))?;
        }
        result?;
        matches(&file, path, version)
    }
}

pub(crate) fn read(path: &Path, version: &Version, origin: Origin) -> Result<Vec<u8>> {
    #[cfg(any(target_os = "linux", windows))]
    {
        platform::read(path, version, origin)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (path, version, origin);
        anyhow::bail!("文件系统扩展缓存不可用")
    }
}

pub(crate) fn write(path: &Path, version: &Version, origin: Origin, bytes: &[u8]) -> Result<()> {
    ensure!(
        (HEADER + 1..=HEADER + MAX_IMAGE).contains(&bytes.len()),
        "缩略图记录长度无效"
    );
    #[cfg(any(target_os = "linux", windows))]
    {
        platform::write(path, version, origin, bytes)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (path, version, origin);
        anyhow::bail!("文件系统扩展缓存不可用")
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;

    #[test]
    fn attached_record_preserves_file_content_and_timestamp() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("a.png");
        fs::write(&path, b"source content")?;
        let version = crate::cloud::version(&path, "a.png")?;
        let record = vec![7; HEADER + 512];
        write(&path, &version, Origin::Local, &record)?;
        assert_eq!(crate::cloud::version(&path, "a.png")?, version);
        assert_eq!(fs::read(&path)?, b"source content");
        assert_eq!(read(&path, &version, Origin::Local)?, record);
        assert!(read(&path, &version, Origin::Cloud).is_err());
        Ok(())
    }

    #[test]
    fn hard_link_is_not_modified() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("a.png");
        fs::write(&path, b"source")?;
        fs::hard_link(&path, directory.path().join("alias.png"))?;
        let version = crate::cloud::version(&path, "a.png")?;
        assert!(write(&path, &version, Origin::Local, &vec![1; HEADER + 512]).is_err());
        Ok(())
    }
}
