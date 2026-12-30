use crate::{
    app::{ApiError, ApiResult, AppState, blocking},
    core::Engine,
    file_manager::selected,
    types::{DirectoryScope, DocumentPage, SearchHit, SearchRequest, SourceRoot},
};
use anyhow::{Context, Result, ensure};
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};

const MAX_JSON: usize = 8 * 1024 * 1024;
const CLOUD_ID: &str = "cloud-";

#[derive(Default)]
pub(crate) struct CloudState {
    desktop: OnceLock<Arc<Desktop>>,
    export_root: OnceLock<String>,
    managed_server: OnceLock<Arc<ManagedServer>>,
    agent: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

struct ManagedServer {
    root_id: String,
    listen: String,
    running: AtomicBool,
    shared_memory: bool,
    pipe_stats: Arc<crate::cloud_pipe::PipeStats>,
}

struct Desktop {
    root: PathBuf,
    root_id: String,
    state: PathBuf,
    endpoint: String,
    token: String,
    client: reqwest::Client,
    running: AtomicBool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Version {
    pub path: String,
    pub modified: String,
    pub size: u64,
}

#[derive(Deserialize)]
struct SyncEntry {
    kind: String,
    hash: String,
    size: u64,
    modified: u64,
    #[serde(default)]
    file_key: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct CloudId {
    root_id: String,
    version: Version,
    local_modified: String,
    hash: String,
}

#[derive(Deserialize, Serialize)]
struct ExportHit {
    #[serde(flatten)]
    version: Version,
    hash: String,
    title: String,
    extension: String,
    text: String,
    snippet: String,
    chunk_index: usize,
    score: f32,
    #[serde(default)]
    visual_source: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Hits {
    hits: Vec<ExportHit>,
}

#[derive(Deserialize)]
pub(crate) struct ExportSearch {
    workspace: String,
    query: String,
    limit: usize,
    directory: Option<String>,
    #[serde(default)]
    recursive: bool,
    #[serde(default)]
    extensions: Vec<String>,
}

#[derive(Deserialize)]
pub(crate) struct ExportFile {
    pub workspace: String,
    pub path: String,
    pub modified: String,
    pub size: u64,
    offset: Option<usize>,
    limit: Option<usize>,
    revision: Option<String>,
}

impl ExportFile {
    pub(crate) fn version(&self) -> Version {
        Version {
            path: self.path.clone(),
            modified: self.modified.clone(),
            size: self.size,
        }
    }
}

pub(crate) fn modified(metadata: &fs::Metadata) -> Result<String> {
    Ok(metadata
        .modified()?
        .duration_since(UNIX_EPOCH)?
        .as_nanos()
        .min(u64::MAX as u128)
        .to_string())
}

pub(crate) fn version(path: &Path, relative: &str) -> Result<Version> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        crate::file_manager::ordinary(&metadata) && metadata.is_file(),
        "请选择普通文件"
    );
    Ok(Version {
        path: relative.into(),
        modified: modified(&metadata)?,
        size: metadata.len(),
    })
}

fn normalize_endpoint(raw: &str) -> Result<String> {
    let url = reqwest::Url::parse(raw)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "CloudSync 服务地址无效"
    );
    Ok(raw.trim_end_matches('/').to_owned())
}

fn register_root(state: &AppState, directory: &Path) -> Result<SourceRoot> {
    let path = directory.to_str().context("目录路径无效")?;
    let root = if let Some(root) = state
        .engine
        .list_roots()?
        .into_iter()
        .find(|root| Path::new(&root.path) == directory)
    {
        state.engine.set_root_watch(&root.id, true)?;
        SourceRoot {
            watch: true,
            ..root
        }
    } else {
        state.engine.add_root(path, None, true)?
    };
    state.monitor.request_scan(&root.id)?;
    Ok(root)
}

pub(crate) async fn configure(state: &Arc<AppState>) -> Result<()> {
    if let Some(directory) = std::env::var_os("DOCUMENT_INDEXER_CLOUD_EXPORT_ROOT") {
        ensure!(
            state.token.as_ref().is_some_and(|token| token.len() >= 24),
            "云端索引服务需要至少 24 个字符的 DOCUMENT_INDEXER_TOKEN"
        );
        let directory = fs::canonicalize(directory)?;
        ensure!(
            !state.engine.data_directory().starts_with(&directory),
            "索引数据目录必须位于同步工作区之外"
        );
        let root = register_root(state, &directory)?;
        state
            .cloud
            .export_root
            .set(root.id)
            .map_err(|_| anyhow::anyhow!("云端索引服务已配置"))?;
    }
    if let Some(listen) = std::env::var_os("DOCUMENT_INDEXER_CLOUDSYNC_SERVER_LISTEN") {
        ensure!(
            std::env::var_os("DOCUMENT_INDEXER_CLOUDSYNC_URL").is_none(),
            "桌面客户端与 CloudSync 服务端应分别运行"
        );
        return start_server(state, listen.to_str().context("CloudSync 监听地址无效")?).await;
    }
    let Some(endpoint) = std::env::var_os("DOCUMENT_INDEXER_CLOUDSYNC_URL") else {
        return Ok(());
    };
    ensure!(
        state.cloud.export_root.get().is_none(),
        "桌面客户端与云端索引服务应分别运行"
    );
    let endpoint = normalize_endpoint(endpoint.to_str().context("CloudSync 服务地址无效")?)?;
    let root = fs::canonicalize(
        std::env::var_os("DOCUMENT_INDEXER_CLOUDSYNC_ROOT")
            .context("缺少 DOCUMENT_INDEXER_CLOUDSYNC_ROOT")?,
    )?;
    ensure!(
        !state.engine.data_directory().starts_with(&root)
            && !root.starts_with(state.engine.data_directory()),
        "同步工作区和应用数据目录必须分开"
    );
    let executable = PathBuf::from(
        std::env::var_os("DOCUMENT_INDEXER_CLOUDSYNC_EXECUTABLE")
            .context("缺少 DOCUMENT_INDEXER_CLOUDSYNC_EXECUTABLE")?,
    );
    ensure!(
        executable.is_absolute() && executable.is_file(),
        "请指定 CloudSync 可执行文件的绝对路径"
    );
    let token = std::env::var("CLOUDSYNC_TOKEN").context("缺少 CLOUDSYNC_TOKEN")?;
    ensure!(token.len() >= 16, "CloudSync 令牌至少需要 16 个字符");
    let directory = state.engine.data_directory().join("cloudsync");
    fs::create_dir_all(&directory)?;
    crate::config::private_directory(&directory)?;
    let root_id = register_root(state, &root)?.id;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(8))
        .build()?;
    let desktop = Arc::new(Desktop {
        root,
        root_id,
        state: directory,
        endpoint,
        token,
        client,
        running: AtomicBool::new(true),
    });
    let mut command = tokio::process::Command::new(executable);
    command
        .arg("client")
        .arg("--root")
        .arg(&desktop.root)
        .arg("--state")
        .arg(&desktop.state)
        .arg("--server")
        .arg(&desktop.endpoint)
        .env("CLOUDSYNC_TOKEN", &desktop.token)
        .env("CLOUDSYNC_DOCUMENT_INDEXER_CLIENT", "1")
        .env_remove("DOCUMENT_INDEXER_TOKEN")
        .env_remove("CLOUDSYNC_DOCUMENT_INDEXER_TOKEN")
        .env_remove("CLOUDSYNC_DESKTOP_PROFILE")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().context("无法启动 CloudSync 同步客户端")?;
    state
        .cloud
        .desktop
        .set(desktop.clone())
        .map_err(|_| anyhow::anyhow!("CloudSync 客户端已配置"))?;
    let shutdown = state.shutdown.clone();
    let task = tokio::spawn(async move {
        tokio::select! {
            result = child.wait() => {
                tracing::info!("CloudSync 客户端已退出：{result:?}");
            }
            _ = shutdown.cancelled() => {
                if child.try_wait().ok().flatten().is_none() {
                    let stop = desktop.state.join("stop.request");
                    let _ = fs::write(&stop, b"");
                    if tokio::time::timeout(Duration::from_secs(10), child.wait()).await.is_err() {
                        let _ = child.kill().await;
                    }
                    let _ = fs::remove_file(stop);
                }
            }
        }
        desktop.running.store(false, Ordering::Release);
    });
    *state
        .cloud
        .agent
        .lock()
        .map_err(|_| anyhow::anyhow!("同步进程状态不可用"))? = Some(task);
    Ok(())
}

async fn start_server(state: &Arc<AppState>, listen: &str) -> Result<()> {
    let root_id = state
        .cloud
        .export_root
        .get()
        .context("请设置 DOCUMENT_INDEXER_CLOUD_EXPORT_ROOT")?
        .clone();
    let listen: std::net::SocketAddr = listen.parse().context("CloudSync 监听地址无效")?;
    ensure!(listen.port() != 0, "CloudSync 监听端口不能为 0");
    let root = state.engine.registered_root_path(&root_id)?;
    let executable = PathBuf::from(
        std::env::var_os("DOCUMENT_INDEXER_CLOUDSYNC_EXECUTABLE")
            .context("缺少 DOCUMENT_INDEXER_CLOUDSYNC_EXECUTABLE")?,
    );
    ensure!(
        executable.is_absolute() && executable.is_file(),
        "请指定 CloudSync 可执行文件的绝对路径"
    );
    let token = std::env::var("CLOUDSYNC_TOKEN").context("缺少 CLOUDSYNC_TOKEN")?;
    ensure!(token.len() >= 16, "CloudSync 令牌至少需要 16 个字符");
    let directory = state.engine.data_directory().join("cloudsync-server");
    fs::create_dir_all(&directory)?;
    crate::config::private_directory(&directory)?;
    let mapping = if std::env::var_os("DOCUMENT_INDEXER_CLOUDSYNC_SHARED_MEMORY").as_deref()
        == Some(std::ffi::OsStr::new("0"))
    {
        None
    } else {
        match crate::cloud_shared_memory::Writer::create() {
            Ok(mapping) => Some(mapping),
            Err(error) => {
                tracing::warn!("共享内存不可用，使用匿名管道：{error:#}");
                None
            }
        }
    };
    let mut command = tokio::process::Command::new(executable);
    command
        .arg("server")
        .arg("--root")
        .arg(&root)
        .arg("--state")
        .arg(&directory)
        .arg("--listen")
        .arg(listen.to_string())
        .env("CLOUDSYNC_TOKEN", token)
        .env("CLOUDSYNC_DOCUMENT_INDEXER_PIPE", "1")
        .env_remove(crate::cloud_shared_memory::ENV)
        .env_remove("CLOUDSYNC_DOCUMENT_INDEXER_URL")
        .env_remove("CLOUDSYNC_DOCUMENT_INDEXER_TOKEN")
        .env_remove("CLOUDSYNC_DESKTOP_PROFILE")
        .env_remove("DOCUMENT_INDEXER_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    if let Some(mapping) = &mapping {
        command.env(crate::cloud_shared_memory::ENV, mapping.name());
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().context("无法启动 CloudSync 服务端")?;
    let input = child.stdout.take().context("CloudSync 输出管道不可用")?;
    let output = child.stdin.take().context("CloudSync 输入管道不可用")?;
    let server = Arc::new(ManagedServer {
        root_id,
        listen: listen.to_string(),
        running: AtomicBool::new(true),
        shared_memory: mapping.is_some(),
        pipe_stats: Arc::new(crate::cloud_pipe::PipeStats::default()),
    });
    state
        .cloud
        .managed_server
        .set(server.clone())
        .map_err(|_| anyhow::anyhow!("CloudSync 服务端已配置"))?;
    let state_clone = state.clone();
    let stats = server.pipe_stats.clone();
    let task = tokio::spawn(async move {
        tokio::select! {
            result = child.wait() => {
                tracing::info!("CloudSync 服务端已退出：{result:?}");
            }
            result = crate::cloud_pipe::run(state_clone, input, output, mapping, stats) => {
                if let Err(error) = result {
                    tracing::warn!("CloudSync 管道连接已关闭：{error}");
                }
                if tokio::time::timeout(Duration::from_secs(12), child.wait()).await.is_err() {
                    let _ = child.kill().await;
                }
            }
        }
        server.running.store(false, Ordering::Release);
    });
    *state
        .cloud
        .agent
        .lock()
        .map_err(|_| anyhow::anyhow!("同步进程状态不可用"))? = Some(task);
    Ok(())
}

impl CloudState {
    pub(crate) async fn stop(&self) {
        let task = self.agent.lock().ok().and_then(|mut task| task.take());
        if let Some(task) = task {
            let _ = task.await;
        }
    }
}

pub(crate) async fn status(State(state): State<Arc<AppState>>) -> Json<Value> {
    if let Some(server) = state.cloud.managed_server.get() {
        return Json(json!({
            "configured": true,
            "mode": "server",
            "transport": "pipe",
            "shared_memory": server.shared_memory,
            "ipc": server.pipe_stats.snapshot(),
            "running": server.running.load(Ordering::Acquire),
            "root_id": server.root_id,
            "server": server.listen,
        }));
    }
    Json(match state.cloud.desktop.get() {
        Some(desktop) => json!({
            "configured": true,
            "mode": "client",
            "running": desktop.running.load(Ordering::Acquire),
            "paused": desktop.state.join("pause.request").exists(),
            "root_id": desktop.root_id,
            "server": desktop.endpoint,
        }),
        None => json!({"configured": false, "running": false}),
    })
}

pub(crate) async fn sync_now(State(state): State<Arc<AppState>>) -> ApiResult<Json<Value>> {
    let desktop = state
        .cloud
        .desktop
        .get()
        .context("尚未配置 CloudSync 客户端")?;
    if !desktop.running.load(Ordering::Acquire) {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "CloudSync 客户端未运行".into(),
        ));
    }
    fs::write(desktop.state.join("sync.request"), b"").map_err(anyhow::Error::from)?;
    Ok(Json(json!({"accepted": true})))
}

#[derive(Deserialize)]
pub(crate) struct Pause {
    paused: bool,
}

pub(crate) async fn pause(
    State(state): State<Arc<AppState>>,
    Json(request): Json<Pause>,
) -> ApiResult<Json<Value>> {
    let desktop = state
        .cloud
        .desktop
        .get()
        .context("尚未配置 CloudSync 客户端")?;
    if !desktop.running.load(Ordering::Acquire) {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "CloudSync 客户端未运行".into(),
        ));
    }
    let path = desktop.state.join("pause.request");
    if request.paused {
        fs::write(&path, b"").map_err(anyhow::Error::from)?;
    } else if let Err(error) = fs::remove_file(&path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(anyhow::Error::from(error).into());
    }
    Ok(Json(json!({"paused": request.paused})))
}

impl Desktop {
    fn request(&self, method: reqwest::Method, route: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{}{route}", self.endpoint))
            .bearer_auth(&self.token)
    }

    fn observed_version(&self, local: &Version, identity: &str) -> Result<(Version, String)> {
        let db = Connection::open_with_flags(
            self.state.join("index.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        db.busy_timeout(Duration::from_millis(200))?;
        let snapshot = db.unchecked_transaction()?;
        let endpoint: String =
            snapshot.query_row("SELECT value FROM meta WHERE key='endpoint'", [], |row| {
                row.get(0)
            })?;
        let root: String =
            snapshot.query_row("SELECT value FROM meta WHERE key='root'", [], |row| {
                row.get(0)
            })?;
        ensure!(
            endpoint == self.endpoint && Path::new(&root) == self.root,
            "同步状态与当前工作区不匹配"
        );
        let (observed, remote): (String, String) = snapshot.query_row(
            "SELECT l.entry,r.entry FROM client_entries l JOIN client_entries r
             ON r.path=l.path AND r.scope=1 WHERE l.scope=2 AND l.path=?1",
            params![local.path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let observed: SyncEntry = serde_json::from_str(&observed)?;
        let remote: SyncEntry = serde_json::from_str(&remote)?;
        ensure!(
            observed.kind == "file"
                && remote.kind == "file"
                && observed.file_key == identity
                && !identity.is_empty()
                && observed.size == local.size
                && observed.modified.to_string() == local.modified
                && remote.size == local.size
                && observed.hash == remote.hash,
            "本地文件尚未同步"
        );
        Ok((
            Version {
                path: local.path.clone(),
                modified: remote.modified.to_string(),
                size: remote.size,
            },
            remote.hash,
        ))
    }
}

pub(crate) async fn bounded(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    ensure!(
        response.content_length().is_none_or(|n| n <= limit as u64),
        "云端响应超过大小限制"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= limit.saturating_sub(bytes.len()),
            "云端响应超过大小限制"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn json_response<T: DeserializeOwned>(response: reqwest::Response) -> Result<T> {
    Ok(serde_json::from_slice(
        &bounded(response.error_for_status()?, MAX_JSON).await?,
    )?)
}

pub(crate) fn export_root(state: &AppState, workspace: &str) -> ApiResult<String> {
    let id =
        state.cloud.export_root.get().ok_or_else(|| {
            ApiError(StatusCode::SERVICE_UNAVAILABLE, "云端索引服务未配置".into())
        })?;
    let root = state.engine.registered_root_path(id)?;
    if Path::new(workspace) != root {
        return Err(ApiError(StatusCode::FORBIDDEN, "工作区不匹配".into()));
    }
    Ok(id.clone())
}

fn relative_path(root: &Path, path: &Path) -> Result<String> {
    path.strip_prefix(root)?
        .components()
        .map(|part| part.as_os_str().to_str().context("文件路径无效"))
        .collect::<Result<Vec<_>>>()
        .map(|parts| parts.join("/"))
}

pub(crate) async fn export_search(
    State(state): State<Arc<AppState>>,
    Json(request): Json<ExportSearch>,
) -> ApiResult<Json<Value>> {
    let root_id = export_root(&state, &request.workspace)?;
    if request.query.trim().is_empty()
        || request.query.chars().count() > 8000
        || !(1..=50).contains(&request.limit)
        || request.extensions.len() > 100
    {
        return Err(ApiError(StatusCode::BAD_REQUEST, "检索参数无效".into()));
    }
    let result = blocking(move || {
        let engine = &state.engine;
        let root = engine.registered_root_path(&root_id)?;
        let request = SearchRequest {
            query: request.query,
            root_ids: vec![root_id.clone()],
            directory: request.directory.map(|path| DirectoryScope {
                root_id: root_id.clone(),
                path,
                recursive: request.recursive,
            }),
            extensions: request.extensions,
            top_k: request.limit,
            ..Default::default()
        };
        let hits = engine.keyword_search(&request, request.top_k)?;
        let mut exported = Vec::new();
        for hit in hits {
            let result = (|| -> Result<ExportHit> {
                let (id, absolute) = engine
                    .document_location(&hit.document_id)?
                    .context("文件不存在")?;
                ensure!(id == root_id, "工作区不匹配");
                let path = relative_path(&root, Path::new(&absolute))?;
                let file = selected(engine, &root_id, &path)?;
                Ok(ExportHit {
                    version: version(&file, &path)?,
                    hash: engine
                        .document_hash(&hit.document_id)?
                        .context("索引不存在")?,
                    title: hit.title,
                    extension: hit.extension,
                    text: hit.text.chars().take(16_000).collect(),
                    snippet: hit.snippet,
                    chunk_index: hit.chunk_index,
                    score: hit.score,
                    visual_source: hit.visual_source,
                })
            })();
            if let Ok(hit) = result {
                exported.push(hit);
            }
        }
        Ok(serde_json::to_value(Hits { hits: exported })?)
    })
    .await?;
    Ok(Json(result))
}

fn stale() -> ApiError {
    ApiError(StatusCode::CONFLICT, "文件版本已变化，请重新检索".into())
}

pub(crate) async fn export_document(
    State(state): State<Arc<AppState>>,
    Query(request): Query<ExportFile>,
) -> ApiResult<Json<Value>> {
    let root_id = export_root(&state, &request.workspace)?;
    let offset = request.offset.unwrap_or(0);
    let limit = request.limit.unwrap_or(50_000);
    if !(1..=100_000).contains(&limit) || offset > 32 * 1024 * 1024 {
        return Err(ApiError(StatusCode::BAD_REQUEST, "分页参数超出范围".into()));
    }
    let expected = request.version();
    let page = blocking(move || {
        let engine = &state.engine;
        let path = selected(engine, &root_id, &expected.path)?;
        if version(&path, &expected.path)? != expected {
            return Ok(None);
        }
        let id = document_id(&root_id, &path)?;
        let hash = engine.document_hash(&id)?.context("索引不存在")?;
        let Some(mut page) =
            engine.get_document_page_checked(&id, offset, limit, request.revision.as_deref())?
        else {
            return Ok(None);
        };
        if engine.document_hash(&id)?.as_deref() != Some(hash.as_str())
            || version(&path, &expected.path)? != expected
        {
            return Ok(None);
        }
        page.document.path = expected.path;
        page.document.root_id.clear();
        Ok(Some(json!({"hash": hash, "page": page})))
    })
    .await?;
    Ok(Json(page.ok_or_else(stale)?))
}

fn document_id(root_id: &str, path: &Path) -> Result<String> {
    Ok(
        blake3::hash(format!("{root_id}\0{}", path.to_str().context("文件路径无效")?).as_bytes())
            .to_hex()
            .to_string(),
    )
}

pub(crate) fn is_cloud_id(id: &str) -> bool {
    id.starts_with(CLOUD_ID)
}

fn decode_id(id: &str) -> Result<Option<CloudId>> {
    let Some(encoded) = id.strip_prefix(CLOUD_ID) else {
        return Ok(None);
    };
    ensure!(encoded.len() <= 32_768, "云端文档标识过长");
    Ok(Some(serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(encoded)?,
    )?))
}

fn encode_id(reference: &CloudId) -> Result<String> {
    Ok(format!(
        "{CLOUD_ID}{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(reference)?)
    ))
}

pub(crate) fn document_root_id(id: &str) -> Result<String> {
    Ok(decode_id(id)?.context("云端文档标识无效")?.root_id)
}

pub(crate) fn local_document_path(engine: &Engine, id: &str) -> Result<Option<PathBuf>> {
    let Some(reference) = decode_id(id)? else {
        return Ok(None);
    };
    let path = selected(engine, &reference.root_id, &reference.version.path)?;
    let local = version(&path, &reference.version.path)?;
    ensure!(
        local.modified == reference.local_modified && local.size == reference.version.size,
        "本地文件版本已变化，请重新检索"
    );
    Ok(Some(path))
}

pub(crate) async fn augment_keyword(
    state: &Arc<AppState>,
    request: &SearchRequest,
    local: &mut Vec<SearchHit>,
    candidate_k: usize,
    warnings: &mut Vec<String>,
) {
    let Some(desktop) = state.cloud.desktop.get() else {
        return;
    };
    if !request.root_ids.is_empty() && !request.root_ids.contains(&desktop.root_id)
        || request
            .directory
            .as_ref()
            .is_some_and(|d| d.root_id != desktop.root_id)
    {
        return;
    }
    let remote = async {
        let response = desktop
            .request(reqwest::Method::POST, "/v1/index/search")
            .json(&json!({
                "query": request.query, "limit": candidate_k.min(50),
                "directory": request.directory.as_ref().map(|d| &d.path),
                "recursive": request.directory.as_ref().is_some_and(|d| d.recursive),
                "extensions": request.extensions,
            }))
            .send()
            .await?;
        json_response::<Hits>(response).await
    }
    .await;
    let Ok(remote) = remote else {
        warnings.push("CloudSync 云端索引暂不可用，已使用本地索引".into());
        return;
    };
    let desktop = desktop.clone();
    let engine = state.engine.clone();
    let mapped = tokio::task::spawn_blocking(move || {
        let mut mapped = Vec::new();
        for hit in remote.hits {
            let result = (|| -> Result<SearchHit> {
                let path = selected(&engine, &desktop.root_id, &hit.version.path)?;
                let local = version(&path, &hit.version.path)?;
                let identity = crate::file_metadata::source_identity(&path)?;
                let (_, hash) = desktop.observed_version(&local, &identity)?;
                ensure!(
                    hash == hit.hash && local.size == hit.version.size,
                    "文件版本已变化"
                );
                let reference = CloudId {
                    root_id: desktop.root_id.clone(),
                    version: hit.version,
                    local_modified: local.modified,
                    hash,
                };
                let id = encode_id(&reference)?;
                let chunk_id = blake3::hash(format!("{id}\0{}", hit.chunk_index).as_bytes())
                    .to_hex()
                    .to_string();
                Ok(SearchHit {
                    document_id: id,
                    root_id: desktop.root_id.clone(),
                    path: crate::types::display_path(path.to_str().context("文件路径无效")?),
                    title: hit.title,
                    extension: hit.extension,
                    text: hit.text,
                    snippet: hit.snippet,
                    chunk_id,
                    chunk_index: hit.chunk_index,
                    visual_source: hit.visual_source,
                    score: hit.score,
                    lexical_score: Some(hit.score),
                    ..Default::default()
                })
            })();
            if let Ok(hit) = result {
                mapped.push(hit);
            }
        }
        mapped
    })
    .await;
    let Ok(mapped) = mapped else {
        return;
    };
    merge_keyword(local, mapped, candidate_k);
}

fn merge_keyword(local: &mut Vec<SearchHit>, mut remote: Vec<SearchHit>, limit: usize) {
    for hit in &mut remote {
        if let Some(existing) = local.iter().find(|existing| {
            existing.root_id == hit.root_id
                && existing.path == hit.path
                && existing.chunk_index == hit.chunk_index
                && existing.text == hit.text
        }) {
            hit.document_id.clone_from(&existing.document_id);
            hit.chunk_id.clone_from(&existing.chunk_id);
        }
    }
    let mut local_hits = std::mem::take(local).into_iter().peekable();
    let mut remote_hits = remote.into_iter().peekable();
    let mut seen = HashSet::new();
    while local.len() < limit && (local_hits.peek().is_some() || remote_hits.peek().is_some()) {
        for hit in [remote_hits.next(), local_hits.next()]
            .into_iter()
            .flatten()
        {
            if local.len() == limit {
                break;
            }
            if seen.insert((hit.root_id.clone(), hit.path.clone(), hit.chunk_index)) {
                local.push(hit);
            }
        }
    }
}

pub(crate) async fn read_document(
    state: &Arc<AppState>,
    id: &str,
    offset: usize,
    limit: usize,
    revision: Option<&str>,
) -> ApiResult<DocumentPage> {
    let reference = decode_id(id)?.context("云端文档标识无效")?;
    let desktop = state
        .cloud
        .desktop
        .get()
        .context("CloudSync 客户端未配置")?;
    if reference.root_id != desktop.root_id {
        return Err(stale());
    }
    let desktop_clone = desktop.clone();
    let engine = state.engine.clone();
    let owned_id = id.to_owned();
    let path = blocking(move || {
        let path = local_document_path(&engine, &owned_id)?.context("文件不存在")?;
        let local = version(&path, &reference.version.path)?;
        let identity = crate::file_metadata::source_identity(&path)?;
        let (_, hash) = desktop_clone.observed_version(&local, &identity)?;
        ensure!(hash == reference.hash, "文件版本已变化");
        Ok(path)
    })
    .await?;
    let reference = decode_id(id)?.context("云端文档标识无效")?;
    let response = desktop
        .request(reqwest::Method::GET, "/v1/index/document")
        .query(&reference.version)
        .query(&[("hash", &reference.hash)])
        .query(&[("offset", offset), ("limit", limit)])
        .query(&revision.map(|r| vec![("revision", r)]).unwrap_or_default())
        .send()
        .await
        .map_err(anyhow::Error::from)?;
    if response.status() == StatusCode::CONFLICT {
        return Err(stale());
    }
    let mut page: DocumentPage = json_response(response).await?;
    page.document.id = id.into();
    page.document.root_id = desktop.root_id.clone();
    page.document.path = crate::types::display_path(path.to_str().context("文件路径无效")?);
    Ok(page)
}

pub(crate) async fn remote_thumbnail(
    state: &Arc<AppState>,
    root_id: &str,
    path: &Path,
    local: &Version,
) -> Option<crate::thumbnail_cache::Image> {
    let desktop = state.cloud.desktop.get()?.clone();
    if desktop.root_id != root_id {
        return None;
    }
    let local = local.clone();
    let path = path.to_owned();
    let lookup = desktop.clone();
    let worker = state.clone();
    let local_version = local.clone();
    let local_path = path.clone();
    let (remote, hash, key, file_identity, cached) =
        tokio::task::spawn_blocking(move || -> Result<_> {
            let file_identity = crate::file_metadata::source_identity(&local_path)?;
            let (remote, hash) = lookup.observed_version(&local_version, &file_identity)?;
            let identity = serde_json::to_vec(&(
                &lookup.endpoint,
                &lookup.root_id,
                &remote.modified,
                remote.size,
                &hash,
            ))?;
            let key = crate::thumbnail_cache::Key::new(
                &local_path,
                &local_version,
                &file_identity,
                Some(&identity),
            );
            let cached = worker.engine.with_file_read(|| {
                let checked = selected(&worker.engine, &lookup.root_id, &local_version.path)?;
                ensure!(
                    checked == local_path
                        && version(&checked, &local_version.path)? == local_version
                        && crate::file_metadata::source_identity(&checked)? == file_identity,
                    "文件版本已变化"
                );
                let image = worker.thumbnails.cache.get(&checked, &local_version, key);
                ensure!(
                    version(&checked, &local_version.path)? == local_version
                        && crate::file_metadata::source_identity(&checked)? == file_identity,
                    "文件版本已变化"
                );
                Ok(image)
            })?;
            Ok((remote, hash, key, file_identity, cached))
        })
        .await
        .ok()?
        .ok()?;
    if let Some(image) = cached {
        return Some(image);
    }
    let response = desktop
        .request(reqwest::Method::GET, "/v1/thumbnail")
        .query(&remote)
        .query(&[("hash", &hash)])
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let mime = match response.headers().get("content-type")?.to_str().ok()? {
        "image/png" => "image/png",
        "image/jpeg" => "image/jpeg",
        _ => return None,
    };
    let bytes = bounded(response, crate::thumbnail::MAX_THUMBNAIL)
        .await
        .ok()?;
    if crate::vision::mime(&bytes) != Some(mime) {
        return None;
    }
    let image = (axum::body::Bytes::from(bytes), mime);
    let permit = state.thumbnails.slots.clone().acquire_owned().await.ok()?;
    let worker = state.clone();
    let root_id = root_id.to_owned();
    tokio::task::spawn_blocking(move || -> Result<_> {
        let _permit = permit;
        crate::thumbnail::validate_thumbnail(&image.0, image.1)?;
        worker.engine.with_file_read(|| {
            let checked = selected(&worker.engine, &root_id, &local.path)?;
            ensure!(
                checked == path
                    && version(&checked, &local.path)? == local
                    && crate::file_metadata::source_identity(&checked)? == file_identity,
                "文件版本已变化"
            );
            worker.thumbnails.cache.put(&checked, &local, key, &image);
            ensure!(
                version(&checked, &local.path)? == local
                    && crate::file_metadata::source_identity(&checked)? == file_identity,
                "文件版本已变化"
            );
            Ok(image)
        })
    })
    .await
    .ok()?
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_mapping_uses_observed_modification_time() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("root");
        fs::create_dir(&root)?;
        let db = Connection::open(directory.path().join("index.db"))?;
        db.execute_batch("CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT); CREATE TABLE client_entries(scope INTEGER,path TEXT,entry TEXT,PRIMARY KEY(scope,path));")?;
        db.execute(
            "INSERT INTO meta VALUES('root',?1),('endpoint','http://localhost:8080')",
            [root.to_str().unwrap()],
        )?;
        for (scope, modified) in [(1, 10), (2, 20)] {
            db.execute(
                "INSERT INTO client_entries VALUES(?1,'a.png',?2)",
                params![
                    scope,
                    json!({"kind":"file","hash":"same","size":12,"modified":modified,"file_key":"test-file"}).to_string()
                ],
            )?;
        }
        let desktop = Desktop {
            root,
            root_id: "root".into(),
            state: directory.path().into(),
            endpoint: "http://localhost:8080".into(),
            token: "test".into(),
            client: reqwest::Client::new(),
            running: AtomicBool::new(true),
        };
        let mut local = Version {
            path: "a.png".into(),
            modified: "20".into(),
            size: 12,
        };
        assert_eq!(
            desktop.observed_version(&local, "test-file")?.0.modified,
            "10"
        );
        assert!(desktop.observed_version(&local, "replacement").is_err());
        assert!(desktop.observed_version(&local, "").is_err());
        local.modified = "21".into();
        assert!(desktop.observed_version(&local, "test-file").is_err());
        Ok(())
    }
}
