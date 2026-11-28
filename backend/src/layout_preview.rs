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
    collections::VecDeque,
    fs::{self, File},
    io::{Read, Write},
    path::{Path as FsPath, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const MAX_INPUT: u64 = 256 * 1024 * 1024;
const MAX_PDF: u64 = 256 * 1024 * 1024;
const MAX_CACHED: usize = 384 * 1024 * 1024;
const MAX_SESSIONS: usize = 8;
const IDLE_LIMIT: Duration = Duration::from_secs(900);
const CONVERSION_LIMIT: Duration = Duration::from_secs(90);

#[derive(Clone, Serialize)]
pub(crate) struct LayoutTicket {
    id: String,
    length: usize,
    revision: String,
}

struct Session {
    ticket: LayoutTicket,
    root: String,
    extension: String,
    data: Bytes,
    accessed: Instant,
    clients: usize,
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
        sessions.retain(|session| session.accessed.elapsed() < IDLE_LIMIT);
    }

    fn find(&self, root: &str, extension: &str, revision: &str) -> Result<Option<LayoutTicket>> {
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| anyhow::anyhow!("预览缓存不可用"))?;
        Self::prune(&mut sessions);
        if let Some(index) = sessions.iter().position(|s| {
            s.root == root && s.extension == extension && s.ticket.revision == revision
        }) {
            let mut session = sessions.remove(index).expect("session index is valid");
            session.accessed = Instant::now();
            session.clients = session.clients.saturating_add(1);
            let ticket = session.ticket.clone();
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
    ) -> Result<LayoutTicket> {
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
                .position(|session| session.clients == 0)
                .context("版式预览缓存已满，请关闭其他预览窗口")?;
            sessions.remove(index);
        }
        let ticket = LayoutTicket {
            id: uuid::Uuid::new_v4().to_string(),
            length: data.len(),
            revision,
        };
        sessions.push_back(Session {
            ticket: ticket.clone(),
            root,
            extension,
            data: Bytes::from(data),
            accessed: Instant::now(),
            clients: 1,
        });
        Ok(ticket)
    }

    fn read(&self, id: &str) -> Result<Option<(String, Bytes)>> {
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| anyhow::anyhow!("预览缓存不可用"))?;
        Self::prune(&mut sessions);
        let Some(index) = sessions.iter().position(|s| s.ticket.id == id) else {
            return Ok(None);
        };
        let mut session = sessions.remove(index).expect("session index is valid");
        session.accessed = Instant::now();
        let result = (session.root.clone(), session.data.clone());
        sessions.push_back(session);
        Ok(Some(result))
    }

    fn release(&self, id: &str) -> Result<()> {
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| anyhow::anyhow!("预览缓存不可用"))?;
        Self::prune(&mut sessions);
        if let Some(session) = sessions.iter_mut().find(|s| s.ticket.id == id) {
            session.clients = session.clients.saturating_sub(1);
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

fn convert(
    renderer: &FsPath,
    data_directory: &FsPath,
    extension: &str,
    bytes: &[u8],
) -> Result<Vec<u8>> {
    let filter = filter(extension).context("此文件格式不支持版式预览")?;
    let temporary = tempfile::Builder::new()
        .prefix("office-layout-")
        .tempdir_in(data_directory)?;
    let dir = temporary.path();
    crate::config::private_directory(dir)?;
    let profile = dir.join("profile");
    fs::create_dir_all(profile.join("user"))?;
    fs::write(profile.join("user/registrymodifications.xcu"), PROFILE)?;
    let input = dir.join(format!("source.{extension}"));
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
        .arg(dir)
        .arg(&input)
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
    command.env("TMP", dir).env("TEMP", dir).env("TMPDIR", dir);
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
        let (root_id, extension, bytes) = state.engine.with_file_read(|| {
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
            Ok((root_id, extension, read_limited(&path, MAX_INPUT)?))
        })?;
        let revision = blake3::hash(&bytes).to_hex().to_string();
        if let Some(ticket) = state.layout_preview.find(&root_id, &extension, &revision)? {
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
            )?
        };
        state
            .layout_preview
            .insert(root_id, extension, revision, pdf)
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
        let Some((root, data)) = state.layout_preview.read(&id)? else {
            return Ok(None);
        };
        if !state.engine.list_roots()?.iter().any(|r| r.id == root) {
            return Ok(None);
        }
        Ok(Some(data))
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
        )?;
        let again = store.find("root", "pdf", "hash")?.unwrap();
        assert_eq!(first.id, again.id);
        assert_eq!(
            store.read(&first.id)?.unwrap().1,
            Bytes::from_static(b"%PDF-test")
        );
        assert!(store.find("other", "pdf", "hash")?.is_none());
        store.release(&first.id)?;
        store.release(&again.id)?;
        store.sessions.lock().unwrap()[0].accessed = Instant::now() - IDLE_LIMIT;
        assert!(store.read(&first.id)?.is_none());
        Ok(())
    }

    #[test]
    fn configured_libreoffice_converts_real_office_formats() -> Result<()> {
        let Some(renderer) = LayoutStore::new().renderer else {
            return Ok(());
        };
        let temporary = tempfile::tempdir()?;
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
            let result = convert(&renderer, temporary.path(), extension, bytes)?;
            assert!(is_pdf(&result), "{extension}");
            assert!(result.len() > 500, "{extension}");
        }
        assert_eq!(fs::read_dir(temporary.path())?.count(), 0);
        Ok(())
    }
}
