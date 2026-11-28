use crate::{
    app::{ApiError, ApiResult, AppState, blocking},
    file_manager::{ordinary, selected},
    office_preview::indexed_path,
};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json,
    body::{Body, Bytes},
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    fs::{self, File},
    io::{Read, Write},
    path::{Path as FsPath, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const MAX_INPUT: u64 = 256 * 1024 * 1024;
const MAX_PDF: u64 = 256 * 1024 * 1024;
const MAX_CACHED: usize = 384 * 1024 * 1024;
const MAX_SESSIONS: usize = 8;
const MAX_LEASES: usize = 64;
const IDLE_LIMIT: Duration = Duration::from_secs(900);
const CONVERSION_LIMIT: Duration = Duration::from_secs(90);

#[derive(Clone, Serialize)]
pub(crate) struct LayoutTicket {
    id: String,
    length: usize,
    revision: String,
}

struct Session {
    revision: String,
    root: String,
    access: Arc<AtomicBool>,
    extension: String,
    data: Bytes,
    accessed: Instant,
    leases: HashMap<String, Instant>,
}

impl Session {
    fn issue(&mut self) -> Result<LayoutTicket> {
        ensure!(
            self.leases.len() < MAX_LEASES,
            "此文档已打开过多预览窗口，请关闭其他窗口"
        );
        let id = uuid::Uuid::new_v4().to_string();
        let now = Instant::now();
        self.leases.insert(id.clone(), now);
        self.accessed = now;
        Ok(LayoutTicket {
            id,
            length: self.data.len(),
            revision: self.revision.clone(),
        })
    }
}

pub(crate) struct LayoutStore {
    renderer: Option<PathBuf>,
    sessions: Mutex<VecDeque<Session>>,
    gate: Arc<tokio::sync::Semaphore>,
}

impl LayoutStore {
    pub(crate) fn new() -> Self {
        let renderer = std::env::var_os("DOCUMENT_INDEXER_OFFICE_RENDERER")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_file());
        Self {
            renderer,
            sessions: Mutex::new(VecDeque::new()),
            gate: Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }

    fn prune(sessions: &mut VecDeque<Session>) {
        for session in sessions.iter_mut() {
            session
                .leases
                .retain(|_, accessed| accessed.elapsed() < IDLE_LIMIT);
        }
        sessions.retain(|session| {
            session.access.load(Ordering::Acquire) && session.accessed.elapsed() < IDLE_LIMIT
        });
    }

    pub(crate) fn prune_idle(&self) {
        if let Ok(mut sessions) = self.sessions.lock() {
            Self::prune(&mut sessions);
        }
    }

    fn find(&self, root: &str, extension: &str, revision: &str) -> Result<Option<LayoutTicket>> {
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| anyhow::anyhow!("预览缓存不可用"))?;
        Self::prune(&mut sessions);
        if let Some(index) = sessions
            .iter()
            .position(|s| s.root == root && s.extension == extension && s.revision == revision)
        {
            let ticket = sessions[index].issue()?;
            let session = sessions.remove(index).expect("session index is valid");
            sessions.push_back(session);
            return Ok(Some(ticket));
        }
        Ok(None)
    }

    fn insert(
        &self,
        root: String,
        extension: String,
        revision: String,
        data: Vec<u8>,
        access: Arc<AtomicBool>,
    ) -> Result<LayoutTicket> {
        ensure!(
            access.load(Ordering::Acquire),
            "资料库已移除，请重新打开文档"
        );
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| anyhow::anyhow!("预览缓存不可用"))?;
        Self::prune(&mut sessions);
        while sessions.len() >= MAX_SESSIONS
            || sessions
                .iter()
                .map(|s| s.data.len())
                .sum::<usize>()
                .saturating_add(data.len())
                > MAX_CACHED
        {
            let index = sessions
                .iter()
                .position(|session| session.leases.is_empty())
                .context("版式预览缓存已满，请关闭其他预览窗口")?;
            sessions.remove(index);
        }
        let mut session = Session {
            revision,
            root,
            access,
            extension,
            data: Bytes::from(data),
            accessed: Instant::now(),
            leases: HashMap::new(),
        };
        let ticket = session.issue()?;
        sessions.push_back(session);
        Ok(ticket)
    }

    fn read(&self, id: &str) -> Result<Option<Bytes>> {
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| anyhow::anyhow!("预览缓存不可用"))?;
        Self::prune(&mut sessions);
        let Some(index) = sessions.iter().position(|s| s.leases.contains_key(id)) else {
            return Ok(None);
        };
        let mut session = sessions.remove(index).expect("session index is valid");
        let now = Instant::now();
        session.accessed = now;
        if let Some(accessed) = session.leases.get_mut(id) {
            *accessed = now;
        }
        let result = session.data.clone();
        sessions.push_back(session);
        Ok(Some(result))
    }

    fn access_for_lease(&self, id: &str) -> Result<Arc<AtomicBool>> {
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| anyhow::anyhow!("预览缓存不可用"))?;
        Self::prune(&mut sessions);
        sessions
            .iter()
            .find(|session| session.leases.contains_key(id))
            .map(|session| session.access.clone())
            .context("版式预览已失效，请重新打开文件")
    }

    fn release(&self, id: &str) -> Result<()> {
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| anyhow::anyhow!("预览缓存不可用"))?;
        Self::prune(&mut sessions);
        if let Some(session) = sessions.iter_mut().find(|s| s.leases.contains_key(id)) {
            session.leases.remove(id);
            session.accessed = Instant::now();
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub(crate) struct Capabilities {
    office_layout: bool,
    pdf: bool,
    max_file_size_mb: u64,
}

pub(crate) async fn capabilities(State(state): State<Arc<AppState>>) -> Json<Capabilities> {
    Json(Capabilities {
        office_layout: state.layout_preview.renderer.is_some(),
        pdf: true,
        max_file_size_mb: MAX_INPUT / (1024 * 1024),
    })
}

#[derive(Default, Deserialize)]
pub(crate) struct LayoutRequest {
    path: Option<String>,
}

fn filter(extension: &str) -> Option<&'static str> {
    match extension {
        "doc" | "dot" | "docx" | "docm" | "dotx" | "dotm" | "odt" | "ott" | "rtf" => {
            Some("writer_pdf_Export")
        }
        "xls" | "xlt" | "xlsx" | "xlsm" | "xltx" | "xltm" | "xlam" | "xlsb" | "ods" | "ots" => {
            Some("calc_pdf_Export")
        }
        "ppt" | "pps" | "pot" | "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" | "odp"
        | "otp" => Some("impress_pdf_Export"),
        _ => None,
    }
}

fn read_limited(path: &FsPath, max: u64) -> Result<Vec<u8>> {
    let before = fs::symlink_metadata(path)?;
    ensure!(ordinary(&before) && before.is_file(), "只能预览普通文件");
    ensure!(
        before.len() <= max,
        "文件超过 {} MiB 预览大小限制",
        max / (1024 * 1024)
    );
    let file = File::open(path)?;
    let mut bytes = Vec::with_capacity(before.len() as usize);
    file.take(max + 1).read_to_end(&mut bytes)?;
    let after = fs::symlink_metadata(path)?;
    ensure!(
        bytes.len() as u64 <= max
            && before.len() == after.len()
            && before.modified().ok() == after.modified().ok()
            && ordinary(&after),
        "文件读取期间发生变化，请重新打开预览"
    );
    Ok(bytes)
}

fn is_pdf(bytes: &[u8]) -> bool {
    bytes
        .get(..bytes.len().min(1024))
        .is_some_and(|prefix| prefix.windows(5).any(|window| window == b"%PDF-"))
}

// Use a fresh profile for each conversion. Never inherit the server's normal
// Office profile, trusted macro locations, API keys, or proxy credentials.
const PROFILE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry">
  <item oor:path="/org.openoffice.Office.Common/Security/Scripting">
    <prop oor:name="MacroSecurityLevel" oor:op="fuse"><value>3</value></prop>
    <prop oor:name="DisableMacrosExecution" oor:op="fuse"><value>true</value></prop>
    <prop oor:name="DisableActiveContent" oor:op="fuse"><value>true</value></prop>
    <prop oor:name="BlockUntrustedRefererLinks" oor:op="fuse"><value>true</value></prop>
  </item>
  <item oor:path="/org.openoffice.Office.Writer/Content/Update">
    <prop oor:name="Link" oor:op="fuse"><value>2</value></prop>
    <prop oor:name="Field" oor:op="fuse"><value>false</value></prop>
    <prop oor:name="Chart" oor:op="fuse"><value>false</value></prop>
  </item>
  <item oor:path="/org.openoffice.Office.Calc/Content/Update">
    <prop oor:name="Link" oor:op="fuse"><value>1</value></prop>
  </item>
</oor:items>"#;

fn terminate(child: &mut Child) {
    #[cfg(unix)]
    {
        // A separate process group includes the soffice.bin child.
        unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let system = std::env::var_os("SystemRoot").map(PathBuf::from);
        if let Some(system) = system {
            let _ = Command::new(system.join("System32/taskkill.exe"))
                .args(["/T", "/F", "/PID", &child.id().to_string()])
                .creation_flags(0x0800_0000)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(target_os = "macos")]
fn configure_macos_fonts(
    command: &mut Command,
    renderer: &FsPath,
    directory: &FsPath,
) -> Result<()> {
    if std::env::var_os("FONTCONFIG_FILE").is_some() {
        return Ok(());
    }
    let config_directory = directory.join("fontconfig");
    let cache = config_directory.join("cache");
    fs::create_dir_all(&cache)?;
    let mut directories = vec![
        PathBuf::from("/System/Library/Fonts"),
        PathBuf::from("/System/Library/Assets"),
        PathBuf::from("/System/Library/AssetsV2"),
        PathBuf::from("/Library/Fonts"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        directories.push(PathBuf::from(home).join("Library/Fonts"));
    }
    if let Some(contents) = renderer.parent().and_then(FsPath::parent) {
        directories.push(contents.join("Resources/fonts"));
    }
    let mut config = String::from(
        "<?xml version=\"1.0\"?><!DOCTYPE fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\"><fontconfig>",
    );
    for path in directories.iter().filter(|path| path.is_dir()) {
        config.push_str("<dir>");
        config.push_str(&quick_xml::escape::escape(path.to_string_lossy()));
        config.push_str("</dir>");
    }
    config.push_str("<cachedir>");
    config.push_str(&quick_xml::escape::escape(cache.to_string_lossy()));
    config.push_str("</cachedir>");
    config.push_str(
        "<alias><family>sans-serif</family><prefer><family>Liberation Sans</family><family>Noto Sans CJK SC</family><family>PingFang SC</family></prefer></alias>",
    );
    config.push_str(
        "<alias><family>serif</family><prefer><family>Liberation Serif</family><family>Noto Serif CJK SC</family><family>Songti SC</family></prefer></alias></fontconfig>",
    );
    let config_file = config_directory.join("fonts.conf");
    fs::write(&config_file, config)?;
    command
        .env("FONTCONFIG_FILE", config_file)
        .env("FONTCONFIG_PATH", config_directory);
    Ok(())
}

fn convert(
    renderer: &FsPath,
    data_directory: &FsPath,
    extension: &str,
    bytes: &[u8],
    shutdown: &tokio_util::sync::CancellationToken,
) -> Result<Vec<u8>> {
    ensure!(!shutdown.is_cancelled(), "服务正在停止");
    let filter = filter(extension).context("此文件格式不支持版式预览")?;
    let temporary = tempfile::Builder::new()
        .prefix("office-layout-")
        .tempdir_in(data_directory)?;
    let dir = temporary.path();
    crate::config::private_directory(dir)?;
    let profile = dir.join("profile");
    fs::create_dir_all(profile.join("user"))?;
    fs::write(profile.join("user/registrymodifications.xcu"), PROFILE)?;
    let input_name = format!("source.{extension}");
    let input = dir.join(&input_name);
    let mut file = File::create_new(&input)?;
    file.write_all(bytes)?;
    drop(file);
    let profile_url = reqwest::Url::from_directory_path(&profile)
        .map_err(|_| anyhow::anyhow!("无法构造 LibreOffice 配置目录地址"))?;
    let mut command = Command::new(renderer);
    command
        .env_clear()
        .current_dir(dir)
        .arg(format!("-env:UserInstallation={profile_url}"))
        .args([
            "--headless",
            "--nologo",
            "--nodefault",
            "--norestore",
            "--convert-to",
        ])
        .arg(format!("pdf:{filter}"))
        .arg("--outdir")
        .arg(".")
        .arg(&input_name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for key in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "FONTCONFIG_PATH",
        "FONTCONFIG_FILE",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    #[cfg(target_os = "macos")]
    configure_macos_fonts(&mut command, renderer, dir)?;
    #[cfg(windows)]
    let windows_directory = reqwest::Url::from_directory_path(dir)
        .ok()
        .and_then(|url| url.to_file_path().ok())
        .context("无法构造 LibreOffice 工作目录")?;
    #[cfg(windows)]
    let process_directory = windows_directory.as_path();
    #[cfg(not(windows))]
    let process_directory = dir;
    command
        .current_dir(process_directory)
        .env("TMP", process_directory)
        .env("TEMP", process_directory)
        .env("TMPDIR", process_directory);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command
        .spawn()
        .context("无法启动本地 LibreOffice 版式转换程序")?;
    let start = Instant::now();
    let output = dir.join("source.pdf");
    loop {
        if shutdown.is_cancelled() {
            terminate(&mut child);
            bail!("服务正在停止，已取消版式转换");
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                ensure!(status.success(), "LibreOffice 转换失败：{status}");
                break;
            }
            Ok(None) => {}
            Err(error) => {
                terminate(&mut child);
                return Err(error.into());
            }
        }
        if start.elapsed() >= CONVERSION_LIMIT
            || fs::metadata(&output).is_ok_and(|metadata| metadata.len() > MAX_PDF)
        {
            terminate(&mut child);
            bail!("版式转换超时或输出 PDF 超过 256 MiB");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let pdf = read_limited(&output, MAX_PDF).context("转换程序没有生成可读取的 PDF")?;
    ensure!(is_pdf(&pdf), "转换结果不是有效的 PDF 文件");
    Ok(pdf)
}

async fn prepare(
    state: Arc<AppState>,
    root: Option<String>,
    id: String,
    request: LayoutRequest,
) -> ApiResult<Json<LayoutTicket>> {
    let permit = tokio::time::timeout(
        Duration::from_secs(15),
        state.layout_preview.gate.clone().acquire_owned(),
    )
    .await
    .map_err(|_| {
        ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "版式预览繁忙，请稍后重试".into(),
        )
    })?
    .map_err(|_| ApiError(StatusCode::SERVICE_UNAVAILABLE, "版式预览服务不可用".into()))?;
    let ticket = blocking(move || {
        let _permit = permit;
        let (root_id, extension, bytes, access) = state.engine.with_file_read(|| {
            let (root_id, path) = if let Some(root_id) = root {
                let path = selected(
                    &state.engine,
                    &root_id,
                    request.path.as_deref().context("缺少文件路径")?,
                )?;
                (root_id, path)
            } else {
                let (root_id, _) = state
                    .engine
                    .document_location(&id)?
                    .context("索引文档不存在")?;
                (root_id, indexed_path(&state.engine, &id)?)
            };
            let extension = path
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            ensure!(
                extension == "pdf" || filter(&extension).is_some(),
                "此文件格式不支持版式预览"
            );
            ensure!(
                extension == "pdf" || state.layout_preview.renderer.is_some(),
                "服务器尚未启用 LibreOffice 版式预览"
            );
            let access = state.engine.root_access_token(&root_id)?;
            Ok((root_id, extension, read_limited(&path, MAX_INPUT)?, access))
        })?;
        let revision = blake3::hash(&bytes).to_hex().to_string();
        let cached = state.engine.with_file_read(|| {
            ensure!(
                access.load(Ordering::Acquire),
                "资料库已移除，请重新打开文档"
            );
            state.layout_preview.find(&root_id, &extension, &revision)
        })?;
        if let Some(ticket) = cached {
            return Ok(ticket);
        }
        let pdf = if extension == "pdf" {
            ensure!(is_pdf(&bytes), "原始文件不是有效的 PDF");
            bytes
        } else {
            convert(
                state
                    .layout_preview
                    .renderer
                    .as_deref()
                    .context("版式转换程序未配置")?,
                state.engine.data_directory(),
                &extension,
                &bytes,
                &state.shutdown,
            )?
        };
        state.engine.with_file_read(|| {
            state
                .layout_preview
                .insert(root_id, extension, revision, pdf, access)
        })
    })
    .await?;
    Ok(Json(ticket))
}

pub(crate) async fn original(
    State(state): State<Arc<AppState>>,
    Path(root): Path<String>,
    Query(request): Query<LayoutRequest>,
) -> ApiResult<Json<LayoutTicket>> {
    prepare(state, Some(root), String::new(), request).await
}

pub(crate) async fn indexed(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<LayoutTicket>> {
    prepare(state, None, id, LayoutRequest::default()).await
}

// Single byte range, including open-ended and suffix ranges, per RFC 9110.
// Return an exclusive end so an empty or overflowing interval is impossible.
fn byte_range(value: &str, len: usize) -> Option<(usize, usize)> {
    let range = value.strip_prefix("bytes=")?;
    let (start, end) = range.split_once('-')?;
    if len == 0
        || !start.bytes().all(|b| b.is_ascii_digit())
        || !end.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    if start.is_empty() {
        let suffix: usize = end.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        return Some((len.saturating_sub(suffix), len));
    }
    let start: usize = start.parse().ok()?;
    if start >= len {
        return None;
    }
    let end = if end.is_empty() {
        len
    } else {
        end.parse::<usize>().ok()?.saturating_add(1).min(len)
    };
    (start < end).then_some((start, end))
}

pub(crate) async fn pdf(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let data = blocking(move || {
        state
            .engine
            .with_file_read(|| state.layout_preview.read(&id))
    })
    .await?
    .ok_or_else(|| ApiError(StatusCode::GONE, "版式预览已失效，请重新打开文件".into()))?;
    let len = data.len();
    let mut response = if let Some(range) = headers.get(header::RANGE) {
        let Some((start, end)) = range.to_str().ok().and_then(|value| byte_range(value, len))
        else {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{len}"))],
                Body::empty(),
            )
                .into_response());
        };
        (
            StatusCode::PARTIAL_CONTENT,
            [
                (
                    header::CONTENT_RANGE,
                    format!("bytes {start}-{}/{len}", end - 1),
                ),
                (header::CONTENT_LENGTH, (end - start).to_string()),
            ],
            Body::from(data.slice(start..end)),
        )
            .into_response()
    } else {
        (
            [(header::CONTENT_LENGTH, len.to_string())],
            Body::from(data),
        )
            .into_response()
    };
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/pdf"),
    );
    response.headers_mut().insert(
        header::ACCEPT_RANGES,
        header::HeaderValue::from_static("bytes"),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        header::HeaderValue::from_static("attachment; filename=\"preview.pdf\""),
    );
    Ok(response)
}

#[derive(Deserialize)]
pub(crate) struct DownloadName {
    name: String,
}

pub(crate) async fn download_ticket(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(request): Json<DownloadName>,
) -> ApiResult<Json<crate::download::Ticket>> {
    let access = state.layout_preview.access_for_lease(&id)?;
    let mut response = pdf(State(state.clone()), Path(id), HeaderMap::new()).await?;
    let name = crate::file_manager::attachment(&request.name.chars().take(255).collect::<String>());
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        axum::http::HeaderValue::from_str(&name).map_err(anyhow::Error::from)?,
    );
    Ok(Json(state.downloads.issue(response, Some(access))?))
}

pub(crate) async fn release(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    blocking(move || state.layout_preview.release(&id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_checked_and_bounded() {
        assert_eq!(byte_range("bytes=1-3", 10), Some((1, 4)));
        assert_eq!(byte_range("bytes=8-", 10), Some((8, 10)));
        assert_eq!(byte_range("bytes=-5", 10), Some((5, 10)));
        assert_eq!(byte_range("bytes=0-99", 10), Some((0, 10)));
        for invalid in [
            "bytes=10-",
            "bytes=3-2",
            "bytes=-0",
            "bytes=0-1,2-3",
            "other=0-1",
            "bytes=+1-2",
        ] {
            assert!(byte_range(invalid, 10).is_none(), "{invalid}");
        }
    }

    #[test]
    fn cached_sessions_are_reused_and_expire() -> Result<()> {
        let store = LayoutStore::new();
        let first = store.insert(
            "root".into(),
            "pdf".into(),
            "hash".into(),
            b"%PDF-test".to_vec(),
            Arc::new(AtomicBool::new(true)),
        )?;
        let again = store.find("root", "pdf", "hash")?.unwrap();
        assert_ne!(first.id, again.id);
        assert_eq!(first.revision, again.revision);
        assert_eq!(store.sessions.lock().unwrap().len(), 1);
        assert_eq!(
            store.read(&first.id)?.unwrap(),
            Bytes::from_static(b"%PDF-test")
        );
        assert!(store.find("other", "pdf", "hash")?.is_none());
        store.release(&first.id)?;
        store.release(&first.id)?;
        assert!(store.read(&first.id)?.is_none());
        assert!(store.read(&again.id)?.is_some());
        store.release(&again.id)?;
        let reopened = store.find("root", "pdf", "hash")?.unwrap();
        assert_ne!(reopened.id, again.id);
        store.sessions.lock().unwrap()[0].accessed = Instant::now() - IDLE_LIMIT;
        store.prune_idle();
        assert!(store.sessions.lock().unwrap().is_empty());
        assert!(store.read(&reopened.id)?.is_none());
        Ok(())
    }

    #[test]
    fn active_leases_are_independent_and_expire() -> Result<()> {
        let store = LayoutStore::new();
        let access = Arc::new(AtomicBool::new(true));
        let mut tickets = Vec::new();
        for i in 0..MAX_SESSIONS {
            tickets.push(store.insert(
                "root".into(),
                "pdf".into(),
                i.to_string(),
                b"%PDF-test".to_vec(),
                access.clone(),
            )?);
        }
        let first = &tickets[0];
        let another = store.find("root", "pdf", "0")?.unwrap();
        store.release(&first.id)?;
        store.release(&first.id)?;
        assert!(
            store
                .insert(
                    "root".into(),
                    "pdf".into(),
                    "new".into(),
                    vec![1],
                    access.clone(),
                )
                .is_err()
        );
        store.release(&another.id)?;
        assert!(
            store
                .insert(
                    "root".into(),
                    "pdf".into(),
                    "new".into(),
                    vec![1],
                    access.clone(),
                )
                .is_ok()
        );
        assert!(store.read(&tickets[1].id)?.is_some());
        access.store(false, Ordering::Release);
        store.prune_idle();
        assert!(store.sessions.lock().unwrap().is_empty());
        Ok(())
    }

    #[test]
    fn removed_registration_cannot_publish_a_late_preview() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let library = temporary.path().join("library");
        fs::create_dir(&library)?;
        let engine = crate::core::Engine::open(&temporary.path().join("data"))?;
        let path = library.to_str().context("invalid test path")?;
        let root = engine.add_root(path, None, false)?;
        let old = engine.with_file_read(|| engine.root_access_token(&root.id))?;
        let store = LayoutStore::new();
        let ticket = store.insert(
            root.id.clone(),
            "pdf".into(),
            "original".into(),
            b"%PDF-test".to_vec(),
            old.clone(),
        )?;

        // A conversion can still be running after the source registration is removed.
        engine.remove_root(&root.id)?;
        let added = engine.add_root(path, None, false)?;
        assert_eq!(added.id, root.id);
        let current = engine.with_file_read(|| engine.root_access_token(&added.id))?;
        assert!(!Arc::ptr_eq(&old, &current));
        assert!(store.read(&ticket.id)?.is_none());
        assert!(
            store
                .insert(
                    root.id.clone(),
                    "docx".into(),
                    "late".into(),
                    b"%PDF-old".to_vec(),
                    old,
                )
                .is_err()
        );
        let ticket = store.insert(
            added.id,
            "docx".into(),
            "late".into(),
            b"%PDF-new".to_vec(),
            current,
        )?;
        assert_eq!(
            store.read(&ticket.id)?.unwrap(),
            Bytes::from_static(b"%PDF-new")
        );
        Ok(())
    }

    #[test]
    fn configured_libreoffice_converts_real_office_formats() -> Result<()> {
        let Some(renderer) = LayoutStore::new().renderer else {
            ensure!(
                std::env::var_os("DOCUMENT_INDEXER_OFFICE_RENDERER").is_none(),
                "Configured LibreOffice executable is missing or is not an absolute file path"
            );
            return Ok(());
        };
        let temporary = tempfile::tempdir()?;
        let directory = temporary.path().join("中文 版式");
        fs::create_dir(&directory)?;
        let directory = directory.canonicalize()?;
        let shutdown = tokio_util::sync::CancellationToken::new();
        for (extension, bytes) in [
            ("doc", include_bytes!("../test-data/legacy.doc").as_slice()),
            ("xls", include_bytes!("../test-data/legacy.xls").as_slice()),
            ("ppt", include_bytes!("../test-data/legacy.ppt").as_slice()),
            (
                "docx",
                include_bytes!("../test-data/sample.docx").as_slice(),
            ),
            (
                "xlsx",
                include_bytes!("../test-data/sample.xlsx").as_slice(),
            ),
            (
                "pptx",
                include_bytes!("../test-data/sample.pptx").as_slice(),
            ),
        ] {
            let result = convert(&renderer, &directory, extension, bytes, &shutdown)?;
            assert!(is_pdf(&result), "{extension}");
            assert!(result.len() > 500, "{extension}");
            let expected = match extension {
                "docx" => Some("中文文档"),
                "xlsx" => Some("研究&开发"),
                "pptx" => Some("中文&检索"),
                _ => None,
            };
            if let Some(expected) = expected {
                let text = pdf_extract::extract_text_from_mem(&result)?;
                let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
                assert!(
                    compact.contains(expected),
                    "{extension}: converted PDF must retain {expected}: {text:?}"
                );
            }
        }
        assert_eq!(fs::read_dir(&directory)?.count(), 0);
        shutdown.cancel();
        assert!(convert(&renderer, &directory, "doc", b"", &shutdown).is_err());
        Ok(())
    }
}
