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
    io::{self, Read, Write},
    path::{Component, Path as FsPath, PathBuf},
    sync::Arc,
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
    #[serde(skip)]
    changed: Vec<PathBuf>,
}

impl Report {
    fn record(&mut self, path: String, result: Result<()>) {
        self.items.push(ItemResult {
            path,
            error: result.err().map(|error| format!("{error:#}")),
        });
    }
}

fn validate_name(name: &str) -> Result<()> {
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

fn ordinary(metadata: &Metadata) -> bool {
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

fn root_path(engine: &Engine, id: &str) -> Result<PathBuf> {
    let root = engine
        .list_roots()?
        .into_iter()
        .find(|root| root.id == id)
        .context("资料库不存在")?;
    let path = PathBuf::from(root.path);
    let metadata = fs::symlink_metadata(&path).context("资料库无法访问")?;
    ensure!(
        ordinary(&metadata) && metadata.is_dir(),
        "资料库必须是普通目录"
    );
    let canonical = fs::canonicalize(path)?;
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
            ensure!(
                !contains_path(engine.data_directory(), &path)?,
                "无法访问应用数据目录"
            );
        }
    }
    Ok(path)
}

fn selected(engine: &Engine, id: &str, path: &str) -> Result<PathBuf> {
    ensure!(!path.is_empty(), "不能直接操作资料库根目录");
    let path = resolve(engine, id, path)?;
    ensure!(
        !contains_path(&path, engine.data_directory())?,
        "不能操作包含应用数据的目录"
    );
    Ok(path)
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

fn validate_tree(engine: &Engine, path: &FsPath) -> Result<()> {
    for entry in WalkDir::new(path).follow_links(false) {
        let entry = entry?;
        ensure!(
            ordinary(&fs::symlink_metadata(entry.path())?) && !engine.is_data_path(entry.path()),
            "目录包含特殊文件或应用数据：{}",
            entry.path().display()
        );
    }
    Ok(())
}

fn protect_registered_roots(engine: &Engine, path: &FsPath) -> Result<()> {
    for root in engine.list_roots()? {
        let stored = PathBuf::from(root.path);
        let canonical = fs::canonicalize(&stored).unwrap_or(stored);
        ensure!(
            !contains_path(path, &canonical)?,
            "请先移除该目录或其子目录对应的资料库"
        );
    }
    Ok(())
}

fn copy_file(source: &FsPath, target: &FsPath) -> Result<()> {
    let mut input = File::open(source)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    let result = (|| -> io::Result<()> {
        let metadata = input.metadata()?;
        io::copy(&mut input, &mut output)?;
        let mut times = fs::FileTimes::new();
        if let Ok(modified) = metadata.modified() {
            times = times.set_modified(modified);
        }
        output.set_times(times)?;
        output.sync_all()
    })();
    drop(output);
    if let Err(error) = result {
        let _ = fs::remove_file(target);
        return Err(error.into());
    }
    Ok(())
}

fn copy_tree(source: &FsPath, target: &FsPath) -> Result<()> {
    if source.is_file() {
        return copy_file(source, target);
    }
    fs::create_dir(target)?;
    let result = (|| -> Result<()> {
        for entry in WalkDir::new(source).min_depth(1).follow_links(false) {
            let entry = entry?;
            let path = entry.path();
            let output = target.join(path.strip_prefix(source)?);
            let metadata = fs::symlink_metadata(path)?;
            ensure!(ordinary(&metadata), "目录包含特殊文件");
            if metadata.is_dir() {
                fs::create_dir(output)?;
            } else {
                copy_file(path, &output)?;
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(target);
    }
    result
}

fn remove(path: &FsPath) -> Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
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
    copy_tree(source, target)?;
    remove(source).context("文件已复制，但未能完全删除源文件")
}

fn transfer(engine: &Engine, source: &FsPath, target: &FsPath, moving: bool) -> Result<()> {
    ensure!(
        !contains_path(source, target)?,
        "不能将文件或目录复制或移动到自身内部"
    );
    absent(target)?;
    validate_tree(engine, source)?;
    if moving {
        protect_registered_roots(engine, source)?;
        move_new(source, target)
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
        } => {
            let result = (|| -> Result<()> {
                let target = destination(&directory(engine, id, &parent)?, &name)?;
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
                let source = selected(engine, id, &path)?;
                let target = destination(source.parent().context("没有上级目录")?, &name)?;
                if source == target {
                    return Ok(());
                }
                protect_registered_roots(engine, &source)?;
                validate_tree(engine, &source)?;
                let alias = match fs::symlink_metadata(&target) {
                    Ok(metadata) => {
                        ensure!(
                            ordinary(&metadata) && same_file::is_same_file(&source, &target)?,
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
                if alias {
                    fs::rename(source, target)?;
                    Ok(())
                } else {
                    move_new(&source, &target)
                }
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
                    let source = selected(engine, id, &path)?;
                    let filename = match &name {
                        Some(name) => name.as_str(),
                        None => source
                            .file_name()
                            .and_then(|name| name.to_str())
                            .context("文件名称无效")?,
                    };
                    let target = destination(&parent, filename)?;
                    report.changed.extend([source.clone(), target.clone()]);
                    transfer(engine, &source, &target, move_files)
                })();
                report.record(path, result);
            }
        }
        Operation::Delete { paths } => {
            ensure!(!paths.is_empty(), "请选择需要删除的文件");
            for path in paths {
                let result = (|| -> Result<()> {
                    let source = selected(engine, id, &path)?;
                    protect_registered_roots(engine, &source)?;
                    validate_tree(engine, &source)?;
                    report.changed.push(source.clone());
                    remove(&source)
                })();
                report.record(path, result);
            }
        }
    }
    Ok(report)
}

fn update_indexes(state: &AppState, report: &mut Report) -> Result<()> {
    let config = state.config.get();
    for root in state.engine.list_roots()? {
        let stored = PathBuf::from(&root.path);
        let paths: Vec<_> = report
            .changed
            .iter()
            .filter(|path| path.starts_with(&stored))
            .cloned()
            .collect();
        if paths.is_empty() {
            continue;
        }
        match state.engine.scan_paths(&root.id, &paths, &config) {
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
            let mut report = state
                .engine
                .with_file_operation(|| apply(&state.engine, &id, operation))?;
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
    let content = String::from_utf8(bytes).context("文本编辑器仅支持 UTF-8 文件")?;
    ensure!(
        !content
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t')),
        "该文件不是普通文本文件"
    );
    Ok(TextDocument { content, revision })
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
                .with_file_operation(|| load_text(&selected(&state.engine, &id, &request.path)?))
        })
        .await?,
    ))
}

struct Temporary(PathBuf);
impl Temporary {
    fn create(parent: &FsPath) -> Result<(Self, File)> {
        let path = parent.join(format!(".document-indexer-{}", uuid::Uuid::new_v4()));
        let file = File::create_new(&path)?;
        Ok((Self(path), file))
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn replace_file(path: &FsPath, write: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        ordinary(&metadata) && metadata.is_file() && !metadata.permissions().readonly(),
        "文件不可写"
    );
    let (temporary, mut file) = Temporary::create(path.parent().context("没有上级目录")?)?;
    write(&mut file)?;
    file.sync_all()?;
    file.set_permissions(metadata.permissions())?;
    drop(file);
    fs::rename(&temporary.0, path)?;
    Ok(())
}

pub(crate) async fn write_text(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(request): Json<TextUpdate>,
) -> ApiResult<Json<Report>> {
    Ok(Json(
        blocking(move || {
            let mut report = state.engine.with_file_operation(|| {
                let mut report = Report::default();
                let result = (|| -> Result<()> {
                    ensure!(
                        request.content.len() <= TEXT_LIMIT,
                        "文本编辑器支持最大 2 MiB 的文件"
                    );
                    let path = selected(&state.engine, &id, &request.path)?;
                    let current = load_text(&path)?;
                    ensure!(
                        current.revision == request.revision,
                        "文件已发生变化，请重新打开后再保存"
                    );
                    report.changed.push(path.clone());
                    replace_file(&path, |file| {
                        file.write_all(request.content.as_bytes())?;
                        Ok(())
                    })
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
    let (parent, name) = request.path.rsplit_once('/').unwrap_or(("", &request.path));
    let parent = parent.to_owned();
    let name = name.to_owned();
    let engine = state.engine.clone();
    let check_id = id.clone();
    let check_parent = parent.clone();
    let check_name = name.clone();
    let replace = request.replace;
    let (temporary, file) = blocking(move || {
        engine.with_file_operation(|| {
            let target = destination(&directory(&engine, &check_id, &check_parent)?, &check_name)?;
            if replace {
                let existing =
                    selected(&engine, &check_id, &format_path(&check_parent, &check_name))?;
                ensure!(existing.is_file(), "只能替换普通文件");
            } else {
                absent(&target)?;
            }
            Temporary::create(engine.data_directory())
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
                    let target = destination(&directory(&state.engine, &id, &parent)?, &name)?;
                    if replace {
                        let target = selected(&state.engine, &id, &request.path)?;
                        report.changed.push(target.clone());
                        replace_file(&target, |output| {
                            io::copy(&mut File::open(&temporary.0)?, output)?;
                            Ok(())
                        })
                    } else {
                        absent(&target)?;
                        report.changed.push(target.clone());
                        copy_file(&temporary.0, &target)
                    }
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
        validate_tree(engine, path)?;
        ensure!(
            names.insert(path.file_name().context("文件名称无效")?),
            "下载的文件名称重复"
        );
    }
    let (temporary, file) = Temporary::create(engine.data_directory())?;
    let mut archive = ZipWriter::new(file);
    let options = SimpleFileOptions::default().large_file(true);
    for path in paths {
        let parent = path.parent().context("没有上级目录")?;
        for entry in WalkDir::new(path).follow_links(false) {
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

fn attachment(name: &str) -> String {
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
        state.engine.with_file_operation(|| {
            let path = selected(&state.engine, &id, &request.path)?;
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .context("文件名称无效")?;
            let (file, temporary, name) = if path.is_dir() {
                let (temporary, file) = zip_paths(&state.engine, std::slice::from_ref(&path))?;
                (file, Some(temporary), format!("{name}.zip"))
            } else {
                (File::open(&path)?, None, name.to_owned())
            };
            let length = file.metadata()?.len();
            Ok((file, temporary, name, length))
        })
    })
    .await?;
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
        state.engine.with_file_operation(|| {
            let paths = request
                .paths
                .iter()
                .map(|path| selected(&state.engine, &id, path))
                .collect::<Result<Vec<_>>>()?;
            let (temporary, file) = zip_paths(&state.engine, &paths)?;
            let length = file.metadata()?.len();
            Ok((temporary, file, length))
        })
    })
    .await?;
    Ok(download_response(
        file,
        Some(temporary),
        "files.zip",
        length,
    ))
}

fn download_response(
    file: File,
    temporary: Option<Temporary>,
    name: &str,
    length: u64,
) -> Response {
    let file = tokio::fs::File::from_std(file);
    let stream = stream::try_unfold((file, temporary), |(mut file, temporary)| async move {
        let mut bytes = vec![0; 64 * 1024];
        let read = file.read(&mut bytes).await?;
        if read == 0 {
            drop(file);
            drop(temporary);
            return Ok::<_, io::Error>(None);
        }
        bytes.truncate(read);
        Ok(Some((bytes, (file, temporary))))
    });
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
