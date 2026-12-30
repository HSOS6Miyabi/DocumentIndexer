use crate::{
    app::{ApiError, ApiResult, AppState, blocking},
    core::Engine,
};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json,
    body::Body,
    extract::{Path, Query, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Component, Path as FsPath, PathBuf},
    sync::{Arc, atomic::Ordering},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use walkdir::WalkDir;
use zip::{ZipWriter, write::SimpleFileOptions};

const TEXT_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum Operation {
    Create {
        directory: String,
        name: String,
        folder: bool,
        #[serde(default)]
        exist_ok: bool,
    },
    Rename {
        path: String,
        name: String,
    },
    Transfer {
        paths: Vec<String>,
        destination_root: String,
        directory: String,
        move_files: bool,
        name: Option<String>,
    },
    Delete {
        paths: Vec<String>,
    },
    Recycle {
        paths: Vec<String>,
    },
    Restore {
        ids: Vec<String>,
        directory: Option<String>,
    },
    Purge {
        ids: Vec<String>,
    },
    Link {
        directory: String,
        name: String,
        target: String,
        hard: bool,
    },
    Compress {
        paths: Vec<String>,
        directory: String,
        name: String,
    },
    ExtractArchive {
        path: String,
        directory: String,
        name: String,
    },
    BatchRename {
        entries: Vec<RenameItem>,
    },
    Permissions {
        path: String,
        readonly: Option<bool>,
        mode: Option<u32>,
        acl: Option<String>,
    },
}

#[derive(Deserialize)]
pub(crate) struct RenameItem {
    path: String,
    name: String,
}

#[derive(Serialize)]
struct ItemResult {
    path: String,
    error: Option<String>,
}

#[derive(Default, Serialize)]
pub(crate) struct Report {
    items: Vec<ItemResult>,
    index_errors: Vec<String>,
    history_errors: Vec<String>,
    #[serde(skip)]
    changed: Vec<PathBuf>,
    #[serde(skip)]
    rescan_all: bool,
}

impl Report {
    fn record(&mut self, path: String, result: Result<()>) {
        self.items.push(ItemResult {
            path,
            error: result.err().map(|error| format!("{error:#}")),
        });
    }
}

pub(crate) fn internal_name(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        name.eq_ignore_ascii_case(".cloudsync-work")
            || name
                .get(..".document-indexer-".len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(".document-indexer-"))
    })
}

fn history_storage_directory(name: &std::ffi::OsStr) -> bool {
    crate::file_history::is_storage_directory(name)
}

pub(crate) fn internal_path(path: &FsPath) -> bool {
    path.components()
        .any(|component| internal_name(component.as_os_str()))
}

pub(crate) fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !internal_name(name.as_ref()),
        "此文件名保留给程序的临时文件和恢复备份"
    );
    ensure!(
        !name.is_empty()
            && !matches!(name, "." | "..")
            && !name.contains(['/', '\\', '\0'])
            && matches!(
                FsPath::new(name).components().next(),
                Some(Component::Normal(_))
            ),
        "无效的文件名称"
    );
    #[cfg(windows)]
    {
        ensure!(
            !name.contains([':', '<', '>', '"', '|', '?', '*'])
                && !name.ends_with(['.', ' '])
                && !name.chars().any(char::is_control),
            "无效的 Windows 文件名称"
        );
        let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
        ensure!(
            !matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) && !matches!(
                stem.strip_prefix("COM")
                    .or_else(|| stem.strip_prefix("LPT")),
                Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
            ),
            "Windows 保留设备名称不可用"
        );
    }
    Ok(())
}

pub(crate) fn ordinary(metadata: &Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    metadata.is_file() || metadata.is_dir()
}

fn contains_path(ancestor: &FsPath, path: &FsPath) -> Result<bool> {
    if path.starts_with(ancestor) {
        return Ok(true);
    }
    if !ancestor.is_dir() {
        return Ok(false);
    }
    for parent in path.ancestors() {
        if parent.exists() && same_file::is_same_file(ancestor, parent)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn root_path(engine: &Engine, id: &str) -> Result<PathBuf> {
    let path = engine.registered_root_path(id)?;
    let metadata = fs::symlink_metadata(&path).context("资料库无法访问")?;
    ensure!(
        ordinary(&metadata) && metadata.is_dir(),
        "资料库必须是普通目录"
    );
    let canonical = fs::canonicalize(path)?;
    ensure!(!internal_path(&canonical), "不能访问程序临时目录");
    ensure!(
        !contains_path(engine.data_directory(), &canonical)?,
        "无法访问应用数据目录"
    );
    Ok(canonical)
}

fn resolve(engine: &Engine, id: &str, relative: &str) -> Result<PathBuf> {
    let root = root_path(engine, id)?;
    let mut path = root.clone();
    if !relative.is_empty() {
        for name in relative.split('/') {
            validate_name(name)?;
            path.push(name);
            let metadata = fs::symlink_metadata(&path).context("文件或目录无法访问")?;
            ensure!(ordinary(&metadata), "不支持符号链接或特殊文件");
            path = fs::canonicalize(&path)?;
            ensure!(path.starts_with(&root), "文件超出资料库范围");
            ensure!(!internal_path(&path), "不能访问程序临时目录");
            ensure!(
                !contains_path(engine.data_directory(), &path)?,
                "无法访问应用数据目录"
            );
        }
    }
    Ok(path)
}

pub(crate) fn selected(engine: &Engine, id: &str, path: &str) -> Result<PathBuf> {
    ensure!(!path.is_empty(), "不能直接操作资料库根目录");
    let path = resolve(engine, id, path)?;
    ensure!(
        !contains_path(&path, engine.data_directory())?,
        "不能操作包含应用数据的目录"
    );
    Ok(path)
}

fn split_entry_path(path: &str) -> Result<(&str, &str)> {
    ensure!(
        !path.is_empty() && !path.starts_with('/'),
        "请使用资料库内的相对文件路径"
    );
    Ok(path.rsplit_once('/').unwrap_or(("", path)))
}

fn selected_entry(engine: &Engine, id: &str, path: &str) -> Result<PathBuf> {
    let (parent, name) = split_entry_path(path)?;
    let entry = destination(&directory(engine, id, parent)?, name)?;
    let metadata = fs::symlink_metadata(&entry)?;
    if metadata.file_type().is_symlink() {
        return Ok(entry);
    }
    selected(engine, id, path)
}

fn directory(engine: &Engine, id: &str, path: &str) -> Result<PathBuf> {
    let path = resolve(engine, id, path)?;
    ensure!(path.is_dir(), "请选择文件夹");
    Ok(path)
}

fn destination(parent: &FsPath, name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    Ok(parent.join(name))
}

fn absent(path: &FsPath) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => bail!("目标已存在：{}", path.display()),
        Err(error) => Err(error.into()),
    }
}

fn validate_tree(engine: &Engine, path: &FsPath, allow_links: bool) -> Result<()> {
    for entry in WalkDir::new(path)
        .follow_links(false)
        .follow_root_links(false)
        .into_iter()
        .filter_entry(|entry| !history_storage_directory(entry.file_name()))
    {
        let entry = entry?;
        ensure!(
            (ordinary(&fs::symlink_metadata(entry.path())?)
                || allow_links && entry.file_type().is_symlink())
                && !engine.is_data_path(entry.path())
                && !internal_name(entry.file_name()),
            "目录包含特殊文件、应用数据或程序临时文件：{}",
            entry.path().display()
        );
    }
    Ok(())
}

fn protect_registered_roots(engine: &Engine, path: &FsPath) -> Result<()> {
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Ok(());
    }
    for root in engine.list_root_registrations()? {
        let stored = PathBuf::from(root.path);
        let canonical = fs::canonicalize(&stored).unwrap_or(stored);
        ensure!(
            !contains_path(path, &canonical)?,
            "请先移除该目录或其子目录对应的资料库"
        );
    }
    Ok(())
}

fn copy_file_into(source: &FsPath, target: &FsPath, preserve_permissions: bool) -> Result<()> {
    let mut input = File::open(source)?;
    let metadata = input.metadata()?;
    ensure!(metadata.is_file(), "请选择普通文件");
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    let copied = io::copy(
        &mut (&mut input).take(metadata.len().saturating_add(1)),
        &mut output,
    )?;
    let current = fs::symlink_metadata(source)?;
    let after = input.metadata()?;
    ensure!(
        ordinary(&current)
            && current.is_file()
            && copied == metadata.len()
            && after.len() == metadata.len()
            && after.modified()? == metadata.modified()?
            && same_file::Handle::from_file(input.try_clone()?)?
                == same_file::Handle::from_path(source)?,
        "源文件在复制期间发生变化，请重试"
    );
    let mut times = fs::FileTimes::new();
    if let Ok(modified) = metadata.modified() {
        times = times.set_modified(modified);
    }
    output.set_times(times)?;
    if preserve_permissions {
        output.set_permissions(metadata.permissions())?;
    }
    output.sync_all()?;
    Ok(())
}

// On Windows, clearing readonly removes the DOS attribute from staging files.
#[cfg_attr(windows, allow(clippy::permissions_set_readonly_false))]
fn prepare_cleanup(path: &FsPath) {
    for entry in WalkDir::new(path).follow_links(false).into_iter().flatten() {
        if entry.file_type().is_symlink() {
            continue;
        }
        #[cfg(unix)]
        if entry.file_type().is_dir() {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o700));
        }
        #[cfg(windows)]
        if let Ok(metadata) = entry.metadata() {
            let mut permissions = metadata.permissions();
            if permissions.readonly() {
                permissions.set_readonly(false);
                let _ = fs::set_permissions(entry.path(), permissions);
            }
        }
    }
}

fn publish_new(target: &FsPath, build: impl FnOnce(&FsPath) -> Result<()>) -> Result<()> {
    absent(target)?;
    let stage = tempfile::Builder::new()
        .prefix(".document-indexer-stage-")
        .tempdir_in(target.parent().context("没有上级目录")?)?;
    crate::config::private_directory(stage.path())?;
    let content = stage.path().join("content");
    let result = (|| -> Result<()> {
        build(&content)?;
        match rename_exclusive(&content, target) {
            Ok(()) => Ok(()),
            #[cfg(unix)]
            Err(error) if error.kind() == io::ErrorKind::Unsupported && content.is_file() => {
                fs::hard_link(&content, target)?;
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    })();
    if result.is_err() {
        prepare_cleanup(stage.path());
    }
    result
}

fn copy_file(source: &FsPath, target: &FsPath) -> Result<()> {
    publish_new(target, |content| copy_file_into(source, content, false))
}

fn create_symbolic_link(target: &FsPath, link: &FsPath, _directory: bool) -> Result<()> {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link)?;
    #[cfg(windows)]
    if _directory {
        std::os::windows::fs::symlink_dir(target, link)?;
    } else {
        std::os::windows::fs::symlink_file(target, link)?;
    }
    #[cfg(not(any(unix, windows)))]
    bail!("当前系统不支持符号链接");
    Ok(())
}

fn copy_link(source: &FsPath, target: &FsPath) -> Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    #[cfg(windows)]
    let directory = {
        use std::os::windows::fs::FileTypeExt;
        metadata.file_type().is_symlink_dir()
    };
    #[cfg(not(windows))]
    let directory = metadata.is_dir();
    create_symbolic_link(&fs::read_link(source)?, target, directory)
}

fn copy_tree(source: &FsPath, target: &FsPath) -> Result<()> {
    copy_tree_with_history(source, target, false)
}

fn copy_tree_with_history(source: &FsPath, target: &FsPath, preserve_history: bool) -> Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if metadata.file_type().is_symlink() {
        return copy_link(source, target);
    }
    publish_new(target, |content| {
        if metadata.is_file() {
            return copy_file_into(source, content, true);
        }
        ensure!(
            ordinary(&metadata) && metadata.is_dir(),
            "请选择普通文件或目录"
        );
        fs::create_dir(content)?;
        let mut directories = vec![(content.to_owned(), metadata.permissions())];
        for entry in WalkDir::new(source)
            .min_depth(1)
            .follow_links(false)
            .follow_root_links(false)
            .into_iter()
            .filter_entry(|entry| preserve_history || !history_storage_directory(entry.file_name()))
        {
            let entry = entry?;
            let path = entry.path();
            let output = content.join(path.strip_prefix(source)?);
            let metadata = fs::symlink_metadata(path)?;
            ensure!(
                (ordinary(&metadata) || metadata.file_type().is_symlink())
                    && (!internal_name(entry.file_name())
                        || preserve_history && history_storage_directory(entry.file_name())),
                "目录包含特殊文件或程序临时文件"
            );
            if metadata.file_type().is_symlink() {
                copy_link(path, &output)?;
            } else if metadata.is_dir() {
                fs::create_dir(&output)?;
                directories.push((output, metadata.permissions()));
            } else {
                copy_file_into(path, &output, true)?;
            }
        }
        for (directory, permissions) in directories.into_iter().rev() {
            fs::set_permissions(directory, permissions)?;
        }
        Ok(())
    })
}

fn remove(path: &FsPath) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if metadata.file_type().is_symlink_dir() {
            fs::remove_dir(path)?;
            return Ok(());
        }
    }
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn c_path(path: &FsPath) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

#[cfg(target_os = "linux")]
fn rename_exclusive(source: &FsPath, target: &FsPath) -> io::Result<()> {
    let source = c_path(source)?;
    let target = c_path(target)?;
    // Both paths are valid NUL-terminated strings throughout the syscall.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            target.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if matches!(
        error.raw_os_error(),
        Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP)
    ) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Err(error)
}

#[cfg(target_os = "macos")]
fn rename_exclusive(source: &FsPath, target: &FsPath) -> io::Result<()> {
    let source = c_path(source)?;
    let target = c_path(target)?;
    // Both paths remain valid and NUL-terminated throughout the call.
    let result = unsafe { libc::renamex_np(source.as_ptr(), target.as_ptr(), libc::RENAME_EXCL) };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if matches!(error.raw_os_error(), Some(libc::ENOTSUP | libc::EINVAL)) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Err(error)
}

#[cfg(windows)]
fn rename_exclusive(source: &FsPath, target: &FsPath) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let source: Vec<u16> = source.as_os_str().encode_wide().chain([0]).collect();
    let target: Vec<u16> = target.as_os_str().encode_wide().chain([0]).collect();
    // The UTF-16 paths are NUL-terminated; zero flags disallow replacement.
    let result = unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), 0) };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn rename_exclusive(_source: &FsPath, _target: &FsPath) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn move_new(source: &FsPath, target: &FsPath) -> Result<()> {
    match rename_exclusive(source, target) {
        Ok(()) => return Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::CrossesDevices | io::ErrorKind::Unsupported
            ) => {}
        Err(error) => return Err(error.into()),
    }
    copy_tree_with_history(source, target, true)?;
    remove(source).context("文件已复制，但未能完全删除源文件")
}

fn move_with_history(source: &FsPath, target: &FsPath, alias: bool) -> Result<()> {
    crate::file_history::relocate(source, target)?;
    let result = if alias {
        fs::rename(source, target).map_err(anyhow::Error::from)
    } else {
        move_new(source, target)
    };
    if let Err(error) = result {
        if let Err(rollback) = crate::file_history::relocate(target, source) {
            return Err(error.context(format!("移动失败，历史版本目录回滚也失败：{rollback:#}")));
        }
        return Err(error);
    }
    Ok(())
}

fn transfer(engine: &Engine, source: &FsPath, target: &FsPath, moving: bool) -> Result<()> {
    ensure!(
        fs::symlink_metadata(source)?.file_type().is_symlink() || !contains_path(source, target)?,
        "不能将文件或目录复制或移动到自身内部"
    );
    absent(target)?;
    validate_tree(engine, source, true)?;
    if moving {
        protect_registered_roots(engine, source)?;
        move_with_history(source, target, false)
    } else {
        copy_tree(source, target)
    }
}

fn apply(engine: &Engine, id: &str, operation: Operation) -> Result<Report> {
    let mut report = Report::default();
    match operation {
        Operation::Create {
            directory: parent,
            name,
            folder,
            exist_ok,
        } => {
            let result = (|| -> Result<()> {
                let target = destination(&directory(engine, id, &parent)?, &name)?;
                if folder && exist_ok {
                    match fs::create_dir(&target) {
                        Ok(()) => report.changed.push(target),
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                            directory(engine, id, &format_path(&parent, &name))?;
                        }
                        Err(error) => return Err(error.into()),
                    }
                    return Ok(());
                }
                absent(&target)?;
                report.changed.push(target.clone());
                if folder {
                    fs::create_dir(target)?;
                } else {
                    File::create_new(target)?;
                }
                Ok(())
            })();
            report.record(name, result);
        }
        Operation::Rename { path, name } => {
            let result = (|| -> Result<()> {
                let source = selected_entry(engine, id, &path)?;
                let target = destination(source.parent().context("没有上级目录")?, &name)?;
                if source == target {
                    return Ok(());
                }
                protect_registered_roots(engine, &source)?;
                validate_tree(engine, &source, true)?;
                let alias = match fs::symlink_metadata(&target) {
                    Ok(metadata) => {
                        ensure!(
                            ordinary(&metadata)
                                && ordinary(&fs::symlink_metadata(&source)?)
                                && same_file::is_same_file(&source, &target)?,
                            "目标已存在"
                        );
                        for entry in fs::read_dir(source.parent().context("没有上级目录")?)? {
                            ensure!(
                                Some(entry?.file_name().as_os_str()) != target.file_name(),
                                "目标已存在"
                            );
                        }
                        true
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                    Err(error) => return Err(error.into()),
                };
                report.changed.extend([source.clone(), target.clone()]);
                move_with_history(&source, &target, alias)
            })();
            report.record(path, result);
        }
        Operation::Transfer {
            paths,
            destination_root,
            directory: parent,
            move_files,
            name,
        } => {
            ensure!(!paths.is_empty(), "请选择需要操作的文件");
            ensure!(name.is_none() || paths.len() == 1, "只能为单个文件指定名称");
            let parent = directory(engine, &destination_root, &parent)?;
            for path in paths {
                let result = (|| -> Result<()> {
                    let source = selected_entry(engine, id, &path)?;
                    let filename = match &name {
                        Some(name) => name.as_str(),
                        None => source
                            .file_name()
                            .and_then(|name| name.to_str())
                            .context("文件名称无效")?,
                    };
                    let target = destination(&parent, filename)?;
                    if move_files {
                        report.changed.extend([source.clone(), target.clone()]);
                        transfer(engine, &source, &target, true)?;
                        Ok(())
                    } else {
                        transfer(engine, &source, &target, false)?;
                        report.changed.push(target);
                        Ok(())
                    }
                })();
                report.record(path, result);
            }
        }
        Operation::Recycle { paths } => {
            ensure!(!paths.is_empty(), "请选择需要删除的文件");
            for path in paths {
                let result = recycle(engine, id, &path, &mut report);
                report.record(path, result);
            }
        }
        Operation::Restore {
            ids,
            directory: parent,
        } => {
            ensure!(!ids.is_empty(), "请选择需要恢复的文件");
            for entry in ids {
                let result = restore(engine, id, &entry, parent.as_deref(), &mut report.changed);
                report.record(entry, result);
            }
        }
        Operation::Purge { ids } => {
            ensure!(!ids.is_empty(), "请选择需要清除的文件");
            for entry in ids {
                let result = (|| -> Result<()> {
                    let (_, folder) = trash_record(engine, id, &entry)?;
                    remove(&folder)
                })();
                report.record(entry, result);
            }
        }
        Operation::Link {
            directory: parent,
            name,
            target,
            hard,
        } => {
            let result = (|| -> Result<()> {
                let target = selected(engine, id, &target)?;
                let link = destination(&directory(engine, id, &parent)?, &name)?;
                absent(&link)?;
                if hard {
                    ensure!(target.is_file(), "硬链接的目标必须是普通文件");
                    fs::hard_link(&target, &link)?;
                } else {
                    create_symbolic_link(&target, &link, target.is_dir())?;
                }
                report.changed.push(link);
                Ok(())
            })();
            report.record(name, result);
        }
        Operation::Compress {
            paths,
            directory: parent,
            name,
        } => {
            let result = (|| -> Result<()> {
                ensure!(
                    name.to_ascii_lowercase().ends_with(".zip"),
                    "请使用 .zip 扩展名"
                );
                let target = destination(&directory(engine, id, &parent)?, &name)?;
                absent(&target)?;
                let paths = paths
                    .iter()
                    .map(|path| selected(engine, id, path))
                    .collect::<Result<Vec<_>>>()?;
                let (temporary, file) = zip_paths(engine, &paths)?;
                drop(file);
                report.changed.push(target.clone());
                copy_file(&temporary.0, &target)
            })();
            report.record(name, result);
        }
        Operation::ExtractArchive {
            path,
            directory: parent,
            name,
        } => {
            let result = (|| -> Result<()> {
                let source = selected(engine, id, &path)?;
                let target = destination(&directory(engine, id, &parent)?, &name)?;
                absent(&target)?;
                report.changed.push(target.clone());
                extract_zip(&source, &target)
            })();
            report.record(path, result);
        }
        Operation::BatchRename { entries } => {
            ensure!(!entries.is_empty(), "请选择需要重命名的文件");
            let mut seen = std::collections::HashSet::new();
            let sources = entries
                .into_iter()
                .map(|entry| {
                    let source = selected_entry(engine, id, &entry.path).and_then(|source| {
                        ensure!(seen.insert(source.clone()), "重复的源路径");
                        Ok(source)
                    });
                    (entry, source)
                })
                .collect::<Vec<_>>();
            let mut moved_sources = std::collections::HashSet::new();
            for (entry, source) in sources {
                let source = match source {
                    Ok(source) => source,
                    Err(error) => {
                        report.record(entry.path, Err(error));
                        continue;
                    }
                };
                if source.ancestors().any(|path| moved_sources.contains(path)) {
                    report.record(entry.path, Err(anyhow::anyhow!("源路径已在本次操作中移动")));
                    continue;
                }
                let result = apply(
                    engine,
                    id,
                    Operation::Rename {
                        path: entry.path,
                        name: entry.name,
                    },
                )?;
                if !result.changed.is_empty()
                    && result.items.iter().all(|item| item.error.is_none())
                {
                    moved_sources.insert(source);
                }
                report.items.extend(result.items);
                report.changed.extend(result.changed);
            }
        }
        Operation::Permissions {
            path,
            readonly,
            mode,
            acl,
        } => {
            let result = (|| -> Result<()> {
                let source = selected(engine, id, &path)?;
                crate::file_properties::set_permissions(&source, readonly, mode, acl.as_deref())?;
                report.changed.push(source);
                Ok(())
            })();
            report.record(path, result);
        }
        Operation::Delete { paths } => {
            ensure!(!paths.is_empty(), "请选择需要删除的文件");
            for path in paths {
                let result = (|| -> Result<()> {
                    let source = selected_entry(engine, id, &path)?;
                    protect_registered_roots(engine, &source)?;
                    validate_tree(engine, &source, true)?;
                    report.changed.push(source.clone());
                    remove(&source)?;
                    if let Err(error) = crate::file_history::discard(&source) {
                        report
                            .history_errors
                            .push(format!("{}：{error:#}", source.display()));
                    }
                    Ok(())
                })();
                report.record(path, result);
            }
        }
    }
    Ok(report)
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct TrashEntry {
    id: String,
    root_id: String,
    original_path: String,
    original_name: String,
    kind: String,
    deleted_at: String,
}

fn trash_directory(engine: &Engine) -> Result<PathBuf> {
    let path = engine.data_directory().join("recycle-bin");
    match fs::create_dir(&path) {
        Ok(()) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
            }
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let metadata = fs::symlink_metadata(&path)?;
    ensure!(ordinary(&metadata) && metadata.is_dir(), "回收站不可访问");
    Ok(path)
}

fn trash_record(engine: &Engine, root: &str, id: &str) -> Result<(TrashEntry, PathBuf)> {
    let id = uuid::Uuid::parse_str(id)?.to_string();
    let folder = trash_directory(engine)?.join(&id);
    let metadata = fs::symlink_metadata(&folder)?;
    ensure!(
        ordinary(&metadata) && metadata.is_dir(),
        "回收站条目不可访问"
    );
    let record: TrashEntry = serde_json::from_slice(&fs::read(folder.join("entry.json"))?)?;
    ensure!(
        record.id == id && record.root_id == root,
        "回收站条目不存在"
    );
    Ok((record, folder))
}

fn capture_history_tree(path: &FsPath, report: &mut Report) {
    for entry in WalkDir::new(path)
        .follow_links(false)
        .follow_root_links(false)
        .into_iter()
        .filter_entry(|entry| !internal_name(entry.file_name()))
    {
        match entry {
            Ok(entry) if entry.file_type().is_file() => {
                if let Err(error) = crate::file_history::capture(entry.path()) {
                    report
                        .history_errors
                        .push(format!("{}：{error:#}", entry.path().display()));
                }
            }
            Ok(_) => {}
            Err(error) => report
                .history_errors
                .push(format!("无法读取待回收目录：{error}")),
        }
    }
}

fn recycle(engine: &Engine, root: &str, path: &str, report: &mut Report) -> Result<()> {
    let source = selected_entry(engine, root, path)?;
    protect_registered_roots(engine, &source)?;
    validate_tree(engine, &source, true)?;
    let metadata = fs::symlink_metadata(&source)?;
    capture_history_tree(&source, report);
    let id = uuid::Uuid::new_v4().to_string();
    let folder = trash_directory(engine)?.join(&id);
    fs::create_dir(&folder)?;
    let record = TrashEntry {
        id,
        root_id: root.to_owned(),
        original_path: path.to_owned(),
        original_name: source
            .file_name()
            .and_then(|value| value.to_str())
            .context("文件名称无效")?
            .to_owned(),
        kind: if metadata.file_type().is_symlink() {
            "symlink"
        } else if metadata.is_dir() {
            "directory"
        } else {
            "file"
        }
        .to_owned(),
        deleted_at: chrono::Utc::now().to_rfc3339(),
    };
    let content = folder.join("content");
    let result = (|| -> Result<()> {
        let mut info = File::create_new(folder.join("entry.json"))?;
        serde_json::to_writer(&mut info, &record)?;
        info.sync_all()?;
        report.changed.push(source.clone());
        move_with_history(&source, &content, false)
    })();
    if result.is_err() && fs::symlink_metadata(&content).is_err() {
        let _ = fs::remove_dir_all(&folder);
    }
    result
}

fn restore(
    engine: &Engine,
    root: &str,
    id: &str,
    parent: Option<&str>,
    changed: &mut Vec<PathBuf>,
) -> Result<()> {
    let (record, folder) = trash_record(engine, root, id)?;
    let content = folder.join("content");
    let original_parent = record
        .original_path
        .rsplit_once('/')
        .map_or("", |(parent, _)| parent);
    let target = destination(
        &directory(engine, root, parent.unwrap_or(original_parent))?,
        &record.original_name,
    )?;
    absent(&target)?;
    changed.push(target.clone());
    move_with_history(&content, &target, false)?;
    fs::remove_dir_all(folder)?;
    Ok(())
}

pub(crate) async fn list_trash(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<TrashEntry>>> {
    Ok(Json(
        blocking(move || {
            state.engine.with_file_operation(|| {
                ensure!(state.engine.root_exists(&id)?, "资料库不存在");
                let mut entries = Vec::new();
                for entry in fs::read_dir(trash_directory(&state.engine)?)? {
                    let entry = entry?;
                    if let Some(name) = entry.file_name().to_str()
                        && let Ok((record, folder)) = trash_record(&state.engine, &id, name)
                        && fs::symlink_metadata(folder.join("content")).is_ok()
                    {
                        entries.push(record);
                    }
                }
                entries.sort_by(|a, b| b.deleted_at.cmp(&a.deleted_at));
                Ok(entries)
            })
        })
        .await?,
    ))
}

pub(crate) async fn properties(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(request): Query<FileRequest>,
) -> ApiResult<Json<crate::file_properties::Properties>> {
    Ok(Json(
        blocking(move || {
            state.engine.with_file_read(|| {
                let path = selected_entry(&state.engine, &id, &request.path)?;
                crate::file_properties::properties(&path)
            })
        })
        .await?,
    ))
}

fn update_indexes(state: &AppState, report: &mut Report) -> Result<()> {
    for root in state.engine.list_root_registrations()? {
        let stored = PathBuf::from(&root.path);
        let paths: Vec<_> = report
            .changed
            .iter()
            .filter(|path| path.starts_with(&stored))
            .cloned()
            .collect();
        if paths.is_empty() && !report.rescan_all {
            continue;
        }
        let targets = (!report.rescan_all).then_some(paths.as_slice());
        let result = state
            .engine
            .scan_current(&root.id, &state.config.current, targets, true);
        match result {
            Ok(job) => report.index_errors.extend(job.errors),
            Err(error) => report.index_errors.push(format!("{error:#}")),
        }
    }
    Ok(())
}

pub(crate) async fn operate(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(operation): Json<Operation>,
) -> ApiResult<Json<Report>> {
    Ok(Json(
        blocking(move || {
            let mut report = state.engine.with_file_operation(|| {
                ensure!(state.engine.root_exists(&id)?, "资料库不存在");
                ensure!(
                    !state.engine.root_is_read_only(&id)?,
                    "此资料库为只读，不能修改其中的文件"
                );
                apply(&state.engine, &id, operation)
            })?;
            if let Err(error) = update_indexes(&state, &mut report) {
                report.index_errors.push(format!("{error:#}"));
            }
            Ok(report)
        })
        .await?,
    ))
}

#[derive(Deserialize)]
pub(crate) struct FileRequest {
    path: String,
    #[serde(default)]
    replace: bool,
}

#[derive(Serialize)]
pub(crate) struct TextDocument {
    content: String,
    revision: String,
    encoding: String,
    #[serde(skip)]
    crlf: bool,
}

#[derive(Deserialize)]
pub(crate) struct TextUpdate {
    path: String,
    revision: String,
    content: String,
}

fn load_text(path: &FsPath) -> Result<TextDocument> {
    ensure!(path.is_file(), "请选择普通文件");
    let mut bytes = Vec::new();
    File::open(path)?
        .take((TEXT_LIMIT + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= TEXT_LIMIT, "文本编辑器支持最大 2 MiB 的文件");
    let revision = blake3::hash(&bytes).to_hex().to_string();
    let (content, encoding) = if let Some(bytes) = bytes.strip_prefix(&[0xff, 0xfe]) {
        let (text, invalid) = encoding_rs::UTF_16LE.decode_without_bom_handling(bytes);
        ensure!(!invalid, "UTF-16LE 文本无效");
        (text.into_owned(), "UTF-16LE")
    } else if let Some(bytes) = bytes.strip_prefix(&[0xfe, 0xff]) {
        let (text, invalid) = encoding_rs::UTF_16BE.decode_without_bom_handling(bytes);
        ensure!(!invalid, "UTF-16BE 文本无效");
        (text.into_owned(), "UTF-16BE")
    } else if let Some(bytes) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        (std::str::from_utf8(bytes)?.to_owned(), "UTF-8 BOM")
    } else if let Ok(text) = std::str::from_utf8(&bytes) {
        (text.to_owned(), "UTF-8")
    } else {
        let (text, _, invalid) = encoding_rs::GB18030.decode(&bytes);
        ensure!(!invalid, "无法识别文本编码");
        (text.into_owned(), "GB18030")
    };
    ensure!(
        !content
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t')),
        "该文件不是普通文本文件"
    );
    let crlf = content.contains("\r\n") && !content.replace("\r\n", "").contains('\n');
    Ok(TextDocument {
        content,
        revision,
        encoding: encoding.into(),
        crlf,
    })
}

pub(crate) async fn read_text(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(request): Query<FileRequest>,
) -> ApiResult<Json<TextDocument>> {
    Ok(Json(
        blocking(move || {
            state
                .engine
                .with_file_read(|| load_text(&selected(&state.engine, &id, &request.path)?))
        })
        .await?,
    ))
}

struct Temporary(PathBuf);
impl Temporary {
    fn create(parent: &FsPath) -> Result<(Self, File)> {
        let path = parent.join(format!(".document-indexer-{}", uuid::Uuid::new_v4()));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path)?;
        Ok((Self(path), file))
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct ReplacementVersion {
    identity: same_file::Handle,
    hash: blake3::Hash,
}

impl ReplacementVersion {
    fn capture(path: &FsPath) -> Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        ensure!(
            ordinary(&metadata) && metadata.is_file() && !metadata.permissions().readonly(),
            "文件不可写"
        );
        let mut file = OpenOptions::new().read(true).write(true).open(path)?;
        let before = file.metadata()?;
        let mut hash = blake3::Hasher::new();
        hash.update_reader((&mut file).take(before.len().saturating_add(1)))?;
        let after = file.metadata()?;
        let identity = same_file::Handle::from_file(file)?;
        let current = fs::symlink_metadata(path)?;
        ensure!(
            ordinary(&current)
                && current.is_file()
                && identity == same_file::Handle::from_path(path)?
                && hash.count() == before.len()
                && before.len() == after.len()
                && after.len() == current.len()
                && before.modified()? == after.modified()?
                && after.modified()? == current.modified()?,
            "文件正在修改，请稍后重试"
        );
        Ok(Self {
            identity,
            hash: hash.finalize(),
        })
    }

    fn verify(&self, path: &FsPath) -> Result<()> {
        let current = Self::capture(path)?;
        ensure!(
            self.identity == current.identity && self.hash == current.hash,
            "文件已发生变化，请重新打开后再修改"
        );
        Ok(())
    }
}

fn overwrite_contents(source: &mut File, target: &mut File) -> Result<()> {
    source.seek(SeekFrom::Start(0))?;
    target.seek(SeekFrom::Start(0))?;
    let count = io::copy(source, target)?;
    target.set_len(count)?;
    target.sync_all()?;
    Ok(())
}

fn replace_linked_file(
    path: &FsPath,
    expected: &ReplacementVersion,
    data_dir: &FsPath,
    source: &mut File,
    target: &mut File,
) -> Result<()> {
    let recovery = tempfile::Builder::new()
        .prefix("hardlink-recovery-")
        .tempdir_in(data_dir)?;
    crate::config::private_directory(recovery.path())?;
    let mut backup = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(recovery.path().join("original"))?;
    target.seek(SeekFrom::Start(0))?;
    io::copy(target, &mut backup)?;
    backup.sync_all()?;
    backup.seek(SeekFrom::Start(0))?;
    let mut hash = blake3::Hasher::new();
    hash.update_reader(&mut backup)?;
    ensure!(
        hash.finalize() == expected.hash,
        "文件已发生变化，请重新打开后再修改"
    );
    let mut manifest = File::create_new(recovery.path().join("entry.json"))?;
    serde_json::to_writer(
        &mut manifest,
        &serde_json::json!({"path":path,"blake3":expected.hash.to_hex().as_str()}),
    )?;
    manifest.sync_all()?;
    drop(manifest);
    #[cfg(unix)]
    {
        File::open(recovery.path())?.sync_all()?;
        File::open(data_dir)?.sync_all()?;
    }
    expected.verify(path)?;
    if let Err(error) = overwrite_contents(source, target) {
        if let Err(restore_error) = overwrite_contents(&mut backup, target) {
            drop(backup);
            let directory = recovery.keep();
            bail!(
                "文件写入失败：{error:#}；恢复失败：{restore_error:#}；原始内容备份：{}",
                directory.display()
            );
        }
        return Err(error);
    }
    Ok(())
}

fn replace_file(
    path: &FsPath,
    expected: ReplacementVersion,
    data_dir: &FsPath,
    report: &mut Report,
    write: impl FnOnce(&mut File) -> Result<()>,
) -> Result<()> {
    let (temporary, mut file) = Temporary::create(path.parent().context("没有上级目录")?)?;
    write(&mut file)?;
    file.sync_all()?;
    expected.verify(path)?;
    if let Err(error) = crate::file_history::capture(path) {
        report
            .history_errors
            .push(format!("{}：{error:#}", path.display()));
    }
    expected.verify(path)?;
    let mut original = OpenOptions::new().read(true).write(true).open(path)?;
    ensure!(
        same_file::Handle::from_file(original.try_clone()?)? == expected.identity,
        "文件已发生变化，请重新打开后再修改"
    );
    if crate::file_metadata::hard_link_count(&original)? > 1 {
        report.rescan_all = true;
        replace_linked_file(path, &expected, data_dir, &mut file, &mut original)?;
    } else {
        crate::file_metadata::prepare_replacement(&original, &file)?;
        file.sync_all()?;
        expected.verify(path)?;
        ensure!(
            crate::file_metadata::hard_link_count(&original)? == 1,
            "文件的硬链接数量已发生变化，请重新保存"
        );
        drop(original);
        drop(file);
        drop(expected);
        crate::file_metadata::replace(path, &temporary.0)?;
    }
    Ok(())
}

#[derive(Deserialize)]
pub(crate) struct HistoryRequest {
    path: String,
}

#[derive(Deserialize)]
pub(crate) struct HistoryRestoreRequest {
    path: String,
    version_id: String,
}

#[derive(Serialize)]
pub(crate) struct HistoryContent {
    version: crate::file_history::Version,
    content: String,
}

pub(crate) async fn history(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(request): Query<HistoryRequest>,
) -> ApiResult<Json<Vec<crate::file_history::Version>>> {
    Ok(Json(
        blocking(move || {
            state.engine.with_file_read(|| {
                let path = selected(&state.engine, &id, &request.path)?;
                crate::file_history::list(&path)
            })
        })
        .await?,
    ))
}

pub(crate) async fn history_content(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(request): Query<HistoryRestoreRequest>,
) -> ApiResult<Json<HistoryContent>> {
    Ok(Json(
        blocking(move || {
            state.engine.with_file_read(|| {
                let path = selected(&state.engine, &id, &request.path)?;
                let version = crate::file_history::list(&path)?
                    .into_iter()
                    .find(|item| item.id == request.version_id)
                    .context("历史版本不存在")?;
                let bytes = crate::file_history::read_version(&path, &version.id, TEXT_LIMIT)
                    .context("历史版本超过 2 MiB，或无法读取历史版本内容")?;
                let content =
                    String::from_utf8(bytes).context("该历史版本不是 UTF-8 文本，无法在线预览")?;
                Ok(HistoryContent { version, content })
            })
        })
        .await?,
    ))
}

#[derive(Deserialize)]
pub(crate) struct HistoryDeleteRequest {
    path: String,
    version_id: String,
}

pub(crate) async fn delete_history(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(request): Json<HistoryDeleteRequest>,
) -> ApiResult<StatusCode> {
    blocking(move || {
        state.engine.with_file_operation(|| {
            ensure!(
                !state.engine.root_is_read_only(&id)?,
                "此资料库为只读，不能删除历史版本"
            );
            let path = selected(&state.engine, &id, &request.path)?;
            crate::file_history::delete(&path, &request.version_id)
        })
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn restore_history(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(request): Json<HistoryRestoreRequest>,
) -> ApiResult<Json<Report>> {
    Ok(Json(
        blocking(move || {
            let mut report = state.engine.with_file_operation(|| {
                ensure!(
                    !state.engine.root_is_read_only(&id)?,
                    "此资料库为只读，不能恢复历史版本"
                );
                let mut report = Report::default();
                let result = (|| -> Result<()> {
                    let path = selected(&state.engine, &id, &request.path)?;
                    let (history_copy, mut history_file) =
                        Temporary::create(state.engine.data_directory())?;
                    crate::file_history::write_version(
                        &path,
                        &request.version_id,
                        &mut history_file,
                    )?;
                    history_file.sync_all()?;
                    let expected = ReplacementVersion::capture(&path)?;
                    replace_file(
                        &path,
                        expected,
                        state.engine.data_directory(),
                        &mut report,
                        |output| {
                            io::copy(&mut File::open(&history_copy.0)?, output)?;
                            Ok(())
                        },
                    )?;
                    report.changed.push(path);
                    Ok(())
                })();
                report.record(request.path, result);
                Ok(report)
            })?;
            if let Err(error) = update_indexes(&state, &mut report) {
                report.index_errors.push(format!("{error:#}"));
            }
            Ok(report)
        })
        .await?,
    ))
}

pub(crate) async fn write_text(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(request): Json<TextUpdate>,
) -> ApiResult<Json<Report>> {
    Ok(Json(
        blocking(move || {
            let mut report = state.engine.with_file_operation(|| {
                ensure!(
                    !state.engine.root_is_read_only(&id)?,
                    "此资料库为只读，不能修改文件内容"
                );
                let mut report = Report::default();
                let result = (|| -> Result<()> {
                    ensure!(
                        request.content.len() <= TEXT_LIMIT * 2,
                        "文本内容超过编辑器处理限制"
                    );
                    ensure!(
                        !request
                            .content
                            .chars()
                            .any(|character| character.is_control()
                                && !matches!(character, '\n' | '\r' | '\t')),
                        "文本包含不支持的控制字符"
                    );
                    let path = selected(&state.engine, &id, &request.path)?;
                    let current = load_text(&path)?;
                    ensure!(
                        current.revision == request.revision,
                        "文件已发生变化，请重新打开后再保存"
                    );
                    let text = if current.crlf {
                        request.content.replace("\r\n", "\n").replace('\n', "\r\n")
                    } else {
                        request.content
                    };
                    let bytes = match current.encoding.as_str() {
                        "UTF-8 BOM" => [&[0xef, 0xbb, 0xbf], text.as_bytes()].concat(),
                        "UTF-16LE" | "UTF-16BE" => {
                            let little = current.encoding == "UTF-16LE";
                            let mut bytes = if little {
                                vec![0xff, 0xfe]
                            } else {
                                vec![0xfe, 0xff]
                            };
                            for unit in text.encode_utf16() {
                                bytes.extend(if little {
                                    unit.to_le_bytes()
                                } else {
                                    unit.to_be_bytes()
                                });
                            }
                            bytes
                        }
                        "GB18030" => {
                            let (encoded, _, invalid) = encoding_rs::GB18030.encode(&text);
                            ensure!(!invalid, "新内容无法使用 GB18030 编码");
                            encoded.into_owned()
                        }
                        _ => text.into_bytes(),
                    };
                    ensure!(bytes.len() <= TEXT_LIMIT, "保存后的文本超过 2 MiB");
                    let expected = ReplacementVersion::capture(&path)?;
                    ensure!(
                        expected.hash.to_hex().as_str() == request.revision,
                        "文件已发生变化，请重新打开后再保存"
                    );
                    if blake3::hash(&bytes) == expected.hash {
                        return Ok(());
                    }
                    replace_file(
                        &path,
                        expected,
                        state.engine.data_directory(),
                        &mut report,
                        |file| {
                            file.write_all(&bytes)?;
                            Ok(())
                        },
                    )?;
                    report.changed.push(path);
                    Ok(())
                })();
                report.record(request.path, result);
                Ok(report)
            })?;
            if let Err(error) = update_indexes(&state, &mut report) {
                report.index_errors.push(format!("{error:#}"));
            }
            Ok(report)
        })
        .await?,
    ))
}

pub(crate) async fn upload(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(request): Query<FileRequest>,
    body: Request,
) -> ApiResult<Json<Report>> {
    let (parent, name) = split_entry_path(&request.path)?;
    let parent = parent.to_owned();
    let name = name.to_owned();
    let engine = state.engine.clone();
    let check_id = id.clone();
    let check_parent = parent.clone();
    let check_name = name.clone();
    let replace = request.replace;
    let (temporary, file, access, expected) = blocking(move || {
        engine.with_file_operation(|| {
            ensure!(
                !engine.root_is_read_only(&check_id)?,
                "此资料库为只读，不能上传文件"
            );
            let target = destination(&directory(&engine, &check_id, &check_parent)?, &check_name)?;
            let expected = if replace {
                let existing =
                    selected(&engine, &check_id, &format_path(&check_parent, &check_name))?;
                Some(ReplacementVersion::capture(&existing)?)
            } else {
                absent(&target)?;
                None
            };
            let access = engine.root_access_token(&check_id)?;
            let (temporary, file) = Temporary::create(engine.data_directory())?;
            Ok((temporary, file, access, expected))
        })
    })
    .await?;
    let mut file = tokio::fs::File::from_std(file);
    let mut stream = body.into_body().into_data_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|error| ApiError(StatusCode::BAD_REQUEST, error.to_string()))?;
        file.write_all(&bytes).await.map_err(anyhow::Error::from)?;
    }
    file.sync_all().await.map_err(anyhow::Error::from)?;
    drop(file);
    Ok(Json(
        blocking(move || {
            let mut report = state.engine.with_file_operation(|| {
                let mut report = Report::default();
                let result = (|| -> Result<()> {
                    ensure!(
                        access.load(Ordering::Acquire),
                        "资料库已移除，请重新上传文件"
                    );
                    let target = destination(&directory(&state.engine, &id, &parent)?, &name)?;
                    if let Some(expected) = expected {
                        let target = selected(&state.engine, &id, &request.path)?;
                        replace_file(
                            &target,
                            expected,
                            state.engine.data_directory(),
                            &mut report,
                            |output| {
                                io::copy(&mut File::open(&temporary.0)?, output)?;
                                Ok(())
                            },
                        )?;
                        report.changed.push(target);
                    } else {
                        absent(&target)?;
                        copy_file(&temporary.0, &target)?;
                        report.changed.push(target);
                    }
                    Ok(())
                })();
                report.record(request.path, result);
                Ok(report)
            })?;
            if let Err(error) = update_indexes(&state, &mut report) {
                report.index_errors.push(format!("{error:#}"));
            }
            Ok(report)
        })
        .await?,
    ))
}

fn format_path(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}

fn zip_paths(engine: &Engine, paths: &[PathBuf]) -> Result<(Temporary, File)> {
    use std::collections::HashSet;
    ensure!(!paths.is_empty(), "请选择文件或目录");
    let mut names = HashSet::new();
    for path in paths {
        validate_tree(engine, path, false)?;
        ensure!(
            names.insert(path.file_name().context("文件名称无效")?),
            "下载的文件名称重复"
        );
    }
    let (temporary, file) = Temporary::create(engine.data_directory())?;
    let mut archive = ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(true);
    for path in paths {
        let parent = path.parent().context("没有上级目录")?;
        for entry in WalkDir::new(path)
            .follow_links(false)
            .follow_root_links(false)
            .into_iter()
            .filter_entry(|entry| !history_storage_directory(entry.file_name()))
        {
            let entry = entry?;
            let metadata = fs::symlink_metadata(entry.path())?;
            ensure!(ordinary(&metadata), "目录包含特殊文件");
            let name = entry
                .path()
                .strip_prefix(parent)?
                .components()
                .map(|component| {
                    let name = component.as_os_str().to_str().context("文件名称无效")?;
                    validate_name(name)?;
                    Ok(name)
                })
                .collect::<Result<Vec<_>>>()?
                .join("/");
            if metadata.is_dir() {
                archive.add_directory(format!("{name}/"), options)?;
            } else {
                archive.start_file(name, options)?;
                io::copy(&mut File::open(entry.path())?, &mut archive)?;
            }
        }
    }
    let file = archive.finish()?;
    drop(file);
    let file = File::open(&temporary.0)?;
    Ok((temporary, file))
}

fn extract_zip(source: &FsPath, target: &FsPath) -> Result<()> {
    publish_new(target, |content| extract_zip_into(source, content))
}

fn extract_zip_into(source: &FsPath, target: &FsPath) -> Result<()> {
    const MAX_ENTRIES: usize = 100_000;
    const MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
    let mut archive = zip::ZipArchive::new(File::open(source)?)?;
    ensure!(archive.len() <= MAX_ENTRIES, "ZIP 条目数量超过 100000");
    fs::create_dir(target)?;
    let result = (|| -> Result<()> {
        let mut total = 0u64;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            let name = entry.name().trim_end_matches('/');
            ensure!(!name.is_empty() && name.len() <= 4096, "ZIP 条目路径无效");
            let mut output = target.to_owned();
            for part in name.split('/') {
                validate_name(part)?;
                ensure!(!part.contains(':'), "ZIP 条目路径无效");
                output.push(part);
            }
            if let Some(mode) = entry.unix_mode() {
                let kind = mode & 0o170000;
                ensure!(
                    kind == 0 || kind == 0o100000 || kind == 0o040000,
                    "ZIP 包含符号链接或特殊文件"
                );
            }
            if entry.is_dir() {
                fs::create_dir_all(&output)?;
                continue;
            }
            let size = entry.size();
            total = total.checked_add(size).context("ZIP 解压大小超出范围")?;
            ensure!(total <= MAX_BYTES, "ZIP 解压后的文件超过 8 GiB");
            fs::create_dir_all(output.parent().context("ZIP 条目缺少上级目录")?)?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&output)?;
            let copied = io::copy(&mut (&mut entry).take(size + 1), &mut file)?;
            ensure!(copied == size, "ZIP 条目的实际大小与声明不一致");
            file.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(target);
    }
    result
}

pub(crate) fn attachment(name: &str) -> String {
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename=\"download\"; filename*=UTF-8''{encoded}")
}

pub(crate) async fn download(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(request): Query<FileRequest>,
) -> ApiResult<Response> {
    let (file, temporary, name, length) = blocking(move || {
        state.engine.with_file_read(|| {
            let path = if request.path.is_empty() {
                let root = directory(&state.engine, &id, "")?;
                ensure!(
                    !contains_path(&root, state.engine.data_directory())?,
                    "不能下载包含应用数据的目录"
                );
                root
            } else {
                selected(&state.engine, &id, &request.path)?
            };
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .context("文件名称无效")?;
            let (file, temporary, name) = if path.is_dir() {
                let Ok(_permit) = state.archive_slots.try_acquire() else {
                    return Ok(None);
                };
                let (temporary, file) = zip_paths(&state.engine, std::slice::from_ref(&path))?;
                (file, Some(temporary), format!("{name}.zip"))
            } else {
                (File::open(&path)?, None, name.to_owned())
            };
            let length = file.metadata()?.len();
            Ok(Some((file, temporary, name, length)))
        })
    })
    .await?
    .ok_or_else(archive_busy)?;
    Ok(download_response(file, temporary, &name, length))
}

#[derive(Deserialize)]
pub(crate) struct ArchiveRequest {
    paths: Vec<String>,
}

pub(crate) async fn archive(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(request): Json<ArchiveRequest>,
) -> ApiResult<Response> {
    let (temporary, file, length) = blocking(move || {
        let Ok(_permit) = state.archive_slots.try_acquire() else {
            return Ok(None);
        };
        state.engine.with_file_read(|| {
            let paths = request
                .paths
                .iter()
                .map(|path| selected(&state.engine, &id, path))
                .collect::<Result<Vec<_>>>()?;
            let (temporary, file) = zip_paths(&state.engine, &paths)?;
            let length = file.metadata()?.len();
            Ok(Some((temporary, file, length)))
        })
    })
    .await?
    .ok_or_else(archive_busy)?;
    Ok(download_response(
        file,
        Some(temporary),
        "files.zip",
        length,
    ))
}

fn archive_busy() -> ApiError {
    ApiError(
        StatusCode::TOO_MANY_REQUESTS,
        "正在准备其他压缩包，请稍后重试".into(),
    )
}

pub(crate) async fn download_ticket(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(mut request): Json<ArchiveRequest>,
) -> ApiResult<Json<crate::download::Ticket>> {
    let engine = state.engine.clone();
    let root_id = id.clone();
    let access = blocking(move || {
        engine.with_file_read(|| {
            root_path(&engine, &root_id)?;
            engine.root_access_token(&root_id)
        })
    })
    .await?;
    let response = if request.paths.len() == 1 {
        download(
            State(state.clone()),
            Path(id),
            Query(FileRequest {
                path: request.paths.remove(0),
                replace: false,
            }),
        )
        .await?
    } else {
        archive(State(state.clone()), Path(id), Json(request)).await?
    };
    Ok(Json(state.downloads.issue(response, Some(access))?))
}

pub(crate) fn download_recovery(file: File, name: &str, length: u64) -> Response {
    download_response(file, None, name, length)
}

fn download_response(
    file: File,
    temporary: Option<Temporary>,
    name: &str,
    length: u64,
) -> Response {
    let file = tokio::fs::File::from_std(file);
    let stream = stream::try_unfold(
        (file, temporary, length),
        |(mut file, temporary, remaining)| async move {
            if remaining == 0 {
                drop(file);
                drop(temporary);
                return Ok::<_, io::Error>(None);
            }
            let mut bytes = vec![0; remaining.min(64 * 1024) as usize];
            let read = file.read(&mut bytes).await?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "下载期间文件长度发生变化",
                ));
            }
            bytes.truncate(read);
            Ok(Some((bytes, (file, temporary, remaining - read as u64))))
        },
    );
    (
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (header::CONTENT_DISPOSITION, attachment(name)),
            (header::CONTENT_LENGTH, length.to_string()),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_files_are_published_without_exposing_partial_data() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let target = directory.path().join("target.txt");
        publish_new(&target, |content| {
            assert!(!target.exists());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let parent = content.parent().unwrap();
                assert_eq!(fs::metadata(parent)?.permissions().mode() & 0o777, 0o700);
            }
            fs::write(content, "first")?;
            assert!(!target.exists());
            fs::write(content, "completed")?;
            Ok(())
        })?;
        assert_eq!(fs::read_to_string(&target)?, "completed");
        assert_eq!(fs::read_dir(directory.path())?.count(), 1);
        let other = directory.path().join("other.txt");
        assert!(
            publish_new(&other, |content| {
                fs::write(content, "unfinished")?;
                bail!("simulated write failure")
            })
            .is_err()
        );
        assert!(!other.exists());
        assert_eq!(fs::read_dir(directory.path())?.count(), 1);
        assert!(
            publish_new(&other, |content| {
                fs::write(content, "new")?;
                fs::write(&other, "concurrent")?;
                Ok(())
            })
            .is_err()
        );
        assert_eq!(fs::read_to_string(&other)?, "concurrent");
        assert_eq!(fs::read_dir(directory.path())?.count(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn streamed_download_enforces_the_advertised_length() -> Result<()> {
        use http_body_util::BodyExt;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("test.txt");
        fs::write(&path, "first")?;
        let response = download_response(File::open(&path)?, None, "test.txt", 5);
        OpenOptions::new()
            .append(true)
            .open(&path)?
            .write_all(b"extra")?;
        let bytes = response.into_body().collect().await?.to_bytes();
        assert_eq!(bytes.as_ref(), b"first");
        let response = download_response(File::open(&path)?, None, "test.txt", 10);
        OpenOptions::new().write(true).open(&path)?.set_len(3)?;
        assert!(response.into_body().collect().await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn archive_capacity_does_not_limit_regular_downloads() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("source");
        fs::create_dir(&source)?;
        fs::write(source.join("notes.txt"), "content")?;
        let state = AppState::open(
            &directory.path().join("data"),
            None,
            vec!["localhost".into()],
            vec![],
        )?;
        let root = state
            .engine
            .add_root(source.to_str().unwrap(), None, false)?;
        let permit = state.archive_slots.acquire_many(2).await?;
        let ordinary = download(
            State(state.clone()),
            Path(root.id.clone()),
            Query(FileRequest {
                path: "notes.txt".into(),
                replace: false,
            }),
        )
        .await
        .unwrap();
        assert_eq!(ordinary.status(), StatusCode::OK);
        let folder = download(
            State(state.clone()),
            Path(root.id.clone()),
            Query(FileRequest {
                path: String::new(),
                replace: false,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(folder.0, StatusCode::TOO_MANY_REQUESTS);
        let batch = archive(
            State(state.clone()),
            Path(root.id.clone()),
            Json(ArchiveRequest {
                paths: vec!["notes.txt".into()],
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(batch.0, StatusCode::TOO_MANY_REQUESTS);
        drop(permit);
        let batch = archive(
            State(state.clone()),
            Path(root.id),
            Json(ArchiveRequest {
                paths: vec!["notes.txt".into()],
            }),
        )
        .await
        .unwrap();
        assert_eq!(batch.status(), StatusCode::OK);
        Ok(())
    }

    #[tokio::test]
    async fn waiting_for_a_download_ticket_does_not_block_the_runtime() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("source");
        fs::create_dir(&source)?;
        fs::write(source.join("notes.txt"), "content")?;
        let state = AppState::open(
            &directory.path().join("data"),
            None,
            vec!["localhost".into()],
            vec![],
        )?;
        let root = state
            .engine
            .add_root(source.to_str().unwrap(), None, false)?;
        let (locked, ready) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let engine = state.engine.clone();
        let holder = std::thread::spawn(move || {
            engine.with_file_operation(|| {
                locked.send(()).unwrap();
                Ok(released
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .is_ok())
            })
        });
        ready.await?;
        let mut ticket = Box::pin(download_ticket(
            State(state),
            Path(root.id),
            Json(ArchiveRequest {
                paths: vec!["notes.txt".into()],
            }),
        ));
        tokio::select! {
            biased;
            _ = &mut ticket => panic!("download completed while the file lock was held"),
            () = tokio::task::yield_now() => {}
        }
        let released_before_timeout = release.send(()).is_ok();
        assert!(holder.join().unwrap()?);
        assert!(released_before_timeout);
        assert!(ticket.await.is_ok());
        Ok(())
    }

    #[test]
    fn recycle_capture_creates_history_for_files_in_a_directory() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("folder");
        fs::create_dir(&source)?;
        let file = source.join("document.txt");
        fs::write(&file, "last version")?;
        let mut report = Report::default();

        capture_history_tree(&source, &mut report);

        assert!(report.history_errors.is_empty());
        assert_eq!(crate::file_history::list(&file)?.len(), 1);
        Ok(())
    }

    #[test]
    fn cross_volume_copy_mode_preserves_nested_history_storage() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("source");
        fs::create_dir(&source)?;
        fs::write(source.join("notes.txt"), "content")?;
        let history = source.join(".document-indexer-history-test");
        fs::create_dir(&history)?;
        fs::write(history.join("version.json"), "{}")?;
        fs::write(history.join("version.cow"), "old")?;

        let ordinary_copy = directory.path().join("ordinary-copy");
        copy_tree(&source, &ordinary_copy)?;
        assert!(ordinary_copy.join("notes.txt").is_file());
        assert!(
            !ordinary_copy
                .join(".document-indexer-history-test")
                .exists()
        );

        let move_copy = directory.path().join("move-copy");
        copy_tree_with_history(&source, &move_copy, true)?;
        assert!(move_copy.join("notes.txt").is_file());
        assert_eq!(
            fs::read_to_string(
                move_copy
                    .join(".document-indexer-history-test")
                    .join("version.cow")
            )?,
            "old"
        );
        Ok(())
    }

    #[test]
    fn move_never_replaces_an_existing_destination() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("source.txt");
        let target = directory.path().join("target.txt");
        fs::write(&source, "source")?;
        fs::write(&target, "target")?;
        assert!(move_new(&source, &target).is_err());
        assert_eq!(fs::read_to_string(&source)?, "source");
        assert_eq!(fs::read_to_string(&target)?, "target");
        fs::remove_file(&target)?;
        move_new(&source, &target)?;
        assert!(!source.exists());
        assert_eq!(fs::read_to_string(&target)?, "source");
        Ok(())
    }
}
