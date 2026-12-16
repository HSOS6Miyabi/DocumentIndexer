use crate::{
    config::ConfigStore,
    conversations::ConversationStore,
    core::Engine,
    monitor::{MonitorHandle, spawn_monitor},
    providers::{ProviderClient, embedding_input_rejected, embedding_namespace},
    types::*,
};
use anyhow::Result;
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::Path as FilePath,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio_util::sync::CancellationToken;

pub struct AppState {
    pub engine: Arc<Engine>,
    pub(crate) cloud: crate::cloud::CloudState,
    pub(crate) thumbnails: crate::thumbnail::ThumbnailStore,
    pub config: Arc<ConfigStore>,
    pub providers: ProviderClient,
    pub conversations: ConversationStore,
    pub monitor: Arc<MonitorHandle>,
    pub active_chats: Mutex<HashSet<String>>,
    pub embedding_running: AtomicBool,
    pub embedding_error: Mutex<Option<String>>,
    pub embedding_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) office_preview_slots: Arc<tokio::sync::Semaphore>,
    pub(crate) archive_slots: tokio::sync::Semaphore,
    pub(crate) synology_sync_lock: tokio::sync::Mutex<()>,
    pub(crate) layout_preview: crate::layout_preview::LayoutStore,
    pub(crate) downloads: crate::download::DownloadStore,
    embedding_rebuilds: AtomicUsize,
    pub shutdown: CancellationToken,
    pub token: Option<String>,
    pub allowed_hosts: Vec<String>,
    pub allowed_origins: Vec<String>,
}

impl AppState {
    pub fn open(
        directory: &FilePath,
        token: Option<String>,
        allowed_hosts: Vec<String>,
        allowed_origins: Vec<String>,
    ) -> Result<Arc<Self>> {
        let config = Arc::new(ConfigStore::open(directory)?);
        let engine = Arc::new(Engine::open(directory)?);
        let shutdown = engine.shutdown_token();
        let monitor = Arc::new(spawn_monitor(engine.clone(), config.current.clone())?);
        let thumbnails = crate::thumbnail::ThumbnailStore::open(engine.data_directory());
        Ok(Arc::new(Self {
            engine,
            cloud: Default::default(),
            thumbnails,
            config,
            providers: ProviderClient::new()?,
            conversations: ConversationStore::open(directory)?,
            monitor,
            active_chats: Mutex::new(HashSet::new()),
            embedding_running: AtomicBool::new(false),
            embedding_error: Mutex::new(None),
            embedding_lock: Arc::new(tokio::sync::Mutex::new(())),
            office_preview_slots: Arc::new(tokio::sync::Semaphore::new(2)),
            archive_slots: tokio::sync::Semaphore::new(2),
            synology_sync_lock: tokio::sync::Mutex::new(()),
            layout_preview: crate::layout_preview::LayoutStore::new(),
            downloads: crate::download::DownloadStore::default(),
            embedding_rebuilds: AtomicUsize::new(0),
            shutdown,
            token,
            allowed_hosts,
            allowed_origins,
        }))
    }

    pub async fn configure_cloud(self: &Arc<Self>) -> Result<()> {
        crate::cloud::configure(self).await
    }

    pub async fn stop_cloud(&self) {
        self.cloud.stop().await;
    }

    pub fn start_layout_maintenance(self: &Arc<Self>) {
        let state = Arc::downgrade(self);
        let shutdown = self.shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                }
                let Some(state) = state.upgrade() else {
                    break;
                };
                state.layout_preview.prune_idle();
                state.downloads.prune();
                state.engine.prune_directory_snapshots();
            }
        });
    }

    pub fn start_embedding_worker(self: &Arc<Self>) {
        let state = self.clone();
        let mut changes = state.config.embedding_changes();
        tokio::spawn(async move {
            let mut retry_secs = 0;
            let mut cursor = 0;
            let mut batch_limit = 16;
            let mut retry_from = None;
            let mut revision = *changes.borrow_and_update();
            loop {
                state.embedding_running.store(false, Ordering::Relaxed);
                tokio::select! {
                    biased;
                    _ = state.shutdown.cancelled() => break,
                    change = changes.changed() => {
                        if change.is_err() { break; }
                        cursor = 0;
                        *state.embedding_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(retry_secs)) => {}
                }
                let current_revision = *changes.borrow_and_update();
                if current_revision != revision {
                    cursor = 0;
                    batch_limit = 16;
                    retry_from = None;
                    revision = current_revision;
                }
                if state.embedding_rebuilds.load(Ordering::Acquire) > 0 {
                    retry_secs = 2;
                    continue;
                }
                let config = state.config.get();
                let Some(model) = config
                    .rag
                    .embedding_model_id
                    .as_ref()
                    .and_then(|id| {
                        config
                            .models
                            .iter()
                            .find(|m| &m.id == id && m.kind == "embedding")
                    })
                    .cloned()
                else {
                    retry_secs = 2;
                    continue;
                };
                let _guard = tokio::select! {
                    biased;
                    _ = state.shutdown.cancelled() => break,
                    _ = changes.changed() => {
                        cursor = 0;
                        *state.embedding_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        retry_secs = 0;
                        continue;
                    }
                    guard = state.embedding_lock.lock() => guard
                };
                if state.embedding_rebuilds.load(Ordering::Acquire) > 0 {
                    retry_secs = 2;
                    continue;
                }
                let namespace = embedding_namespace(&model);
                let engine = state.engine.clone();
                let ns = namespace.clone();
                let pending = tokio::task::spawn_blocking(move || {
                    engine.pending_embeddings_after(&ns, cursor, batch_limit)
                })
                .await;
                let batch = match pending.unwrap_or_else(|error| Err(error.into())) {
                    Ok(pending) => pending,
                    Err(error) => {
                        *state
                            .embedding_error
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) =
                            Some(format!("读取待处理分段失败：{error:#}"));
                        retry_secs = 30;
                        continue;
                    }
                };
                if changes.has_changed().unwrap_or(false) {
                    retry_secs = 0;
                    continue;
                }
                if batch.rows.is_empty() {
                    if let Some(deferred) = retry_from.take() {
                        cursor = deferred;
                        batch_limit = 16;
                        retry_secs = 30;
                    } else {
                        cursor = batch.cursor;
                        retry_secs = 2;
                        *state
                            .embedding_error
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = None;
                    }
                    state.embedding_running.store(false, Ordering::Relaxed);
                    continue;
                }
                state.embedding_running.store(true, Ordering::Relaxed);
                let next_cursor = batch.cursor;
                let pending = batch.rows;
                let batch_len = pending.len();
                let texts = pending
                    .iter()
                    .map(|(_, text)| text.clone())
                    .collect::<Vec<_>>();
                let result = tokio::select! {
                    biased;
                    _ = state.shutdown.cancelled() => break,
                    _ = changes.changed() => {
                        cursor = 0;
                        *state.embedding_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        retry_secs = 0;
                        continue;
                    }
                    result = state.providers.embed(&model, &texts) => result
                };
                if changes.has_changed().unwrap_or(false) {
                    retry_secs = 0;
                    continue;
                }
                let result = match result {
                    Ok(vectors) => {
                        let rows = pending
                            .into_iter()
                            .zip(vectors)
                            .map(|((id, _), vector)| (id, vector))
                            .collect();
                        let engine = state.engine.clone();
                        tokio::task::spawn_blocking(move || {
                            engine.save_embeddings(&namespace, rows)
                        })
                        .await
                        .unwrap_or_else(|error| Err(error.into()))
                    }
                    Err(error) => Err(error),
                };
                state.embedding_running.store(false, Ordering::Relaxed);
                match result {
                    Ok(()) => {
                        cursor = next_cursor;
                        batch_limit = (batch_limit * 2).min(16);
                        retry_secs = 0;
                        if retry_from.is_none() {
                            *state
                                .embedding_error
                                .lock()
                                .unwrap_or_else(|e| e.into_inner()) = None;
                        }
                    }
                    Err(error) => {
                        *state
                            .embedding_error
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some(error.to_string());
                        if embedding_input_rejected(&error) {
                            if batch_len > 1 {
                                batch_limit = batch_len.div_ceil(2);
                                retry_secs = 0;
                            } else {
                                // Revisit rejected input after the remaining documents have been processed.
                                retry_from.get_or_insert(cursor);
                                cursor = next_cursor;
                                batch_limit = 1;
                                retry_secs = 2;
                            }
                        } else {
                            retry_secs = (retry_secs.max(2) * 2).min(60);
                        }
                    }
                }
            }
            state.embedding_running.store(false, Ordering::Relaxed);
        });
    }
}

#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub String);
impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        let status = if error.is::<crate::config::ConfigConflict>()
            || error.is::<crate::core::DirectorySnapshotExpired>()
            || error.is::<crate::core::DocumentRevisionChanged>()
        {
            StatusCode::CONFLICT
        } else {
            StatusCode::BAD_REQUEST
        };
        Self(status, error.to_string())
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}
pub type ApiResult<T> = std::result::Result<T, ApiError>;

pub async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T> + Send + 'static,
) -> ApiResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|error| ApiError(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
        .map_err(Into::into)
}

pub fn router(state: Arc<AppState>) -> Router {
    let mcp_service = crate::mcp::http_service(state.clone());
    Router::new()
        .route("/api/status", get(status))
        .route("/api/cloud/status", get(crate::cloud::status))
        .route(
            "/api/synology/local-connections",
            get(crate::synology::local_connections),
        )
        .route("/api/synology/shares", post(crate::synology::shares))
        .route(
            "/api/synology/sources",
            get(crate::synology::list_sources).post(crate::synology::add_source),
        )
        .route(
            "/api/synology/sources/{id}/sync",
            post(crate::synology::sync_source),
        )
        .route(
            "/api/synology/sources/{id}",
            axum::routing::delete(crate::synology::delete_source),
        )
        .route("/api/cloud/sync", post(crate::cloud::sync_now))
        .route("/api/cloud/pause", post(crate::cloud::pause))
        .route(
            "/api/cloud-export/search",
            post(crate::cloud::export_search),
        )
        .route(
            "/api/cloud-export/document",
            get(crate::cloud::export_document),
        )
        .route("/api/cloud-export/thumbnail", get(crate::thumbnail::export))
        .route("/api/roots/{id}/thumbnail", get(crate::thumbnail::original))
        .route(
            "/api/roots/{id}/thumbnail-pdf",
            get(crate::thumbnail::original_pdf),
        )
        .route(
            "/api/documents/{id}/thumbnail-pdf",
            get(crate::thumbnail::indexed_pdf),
        )
        .route(
            "/api/documents/{id}/thumbnail",
            get(crate::thumbnail::indexed),
        )
        .route("/api/config", get(get_config).put(put_config))
        .route("/api/ocr/capabilities", get(ocr_capabilities))
        .route("/api/recovery", get(crate::recovery::list))
        .route("/api/recovery/{id}", get(crate::recovery::download))
        .route(
            "/api/recovery/{id}/download-ticket",
            post(crate::recovery::download_ticket),
        )
        .route(
            "/api/downloads/{id}",
            get(crate::download::redeem)
                .head(|| async { (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "GET")]) }),
        )
        .route(
            "/api/roots/{id}/download-ticket",
            post(crate::file_manager::download_ticket),
        )
        .route(
            "/api/layout/{id}/download-ticket",
            post(crate::layout_preview::download_ticket),
        )
        .route("/api/roots", get(roots).post(add_root))
        .route(
            "/api/roots/{id}",
            axum::routing::delete(delete_root).patch(update_root),
        )
        .route("/api/roots/{id}/scan", post(scan))
        .route("/api/roots/{id}/entries", get(directory_entries))
        .route(
            "/api/roots/{id}/operations",
            post(crate::file_manager::operate),
        )
        .route(
            "/api/roots/{id}/archive",
            post(crate::file_manager::archive),
        )
        .route(
            "/api/roots/{id}/file",
            get(crate::file_manager::download).put(crate::file_manager::upload),
        )
        .route(
            "/api/roots/{id}/text",
            get(crate::file_manager::read_text)
                .put(crate::file_manager::write_text)
                .layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route(
            "/api/roots/{id}/trash",
            get(crate::file_manager::list_trash),
        )
        .route(
            "/api/roots/{id}/properties",
            get(crate::file_manager::properties),
        )
        .route(
            "/api/roots/{id}/history",
            get(crate::file_manager::history).delete(crate::file_manager::delete_history),
        )
        .route(
            "/api/roots/{id}/history/content",
            get(crate::file_manager::history_content),
        )
        .route(
            "/api/roots/{id}/history/restore",
            post(crate::file_manager::restore_history),
        )
        .route("/api/jobs", get(jobs))
        .route("/api/browse", get(browse))
        .route("/api/search", post(search))
        .route("/api/documents/{id}", get(document))
        .route(
            "/api/documents/{id}/image",
            get(crate::office_preview::indexed_image),
        )
        .route(
            "/api/roots/{id}/image",
            get(crate::office_preview::original_image),
        )
        .route(
            "/api/documents/{id}/office",
            get(crate::office_preview::indexed),
        )
        .route(
            "/api/roots/{id}/office",
            get(crate::office_preview::original),
        )
        .route(
            "/api/preview/capabilities",
            get(crate::layout_preview::capabilities),
        )
        .route(
            "/api/roots/{id}/layout",
            post(crate::layout_preview::original),
        )
        .route(
            "/api/documents/{id}/layout",
            post(crate::layout_preview::indexed),
        )
        .route(
            "/api/layout/{id}",
            get(crate::layout_preview::pdf).delete(crate::layout_preview::release),
        )
        .route("/api/providers/test", post(test_provider))
        .route("/api/embeddings/rebuild", post(rebuild_embeddings))
        .route(
            "/api/conversations",
            get(list_conversations).post(create_conversation),
        )
        .route(
            "/api/conversations/{id}",
            get(get_conversation)
                .delete(delete_conversation)
                .patch(rename_conversation),
        )
        .route("/api/chat", post(crate::chat::chat))
        .nest_service("/mcp", mcp_service)
        .fallback(static_asset)
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(state.clone(), security))
        .with_state(state)
}

async fn security(
    State(state): State<Arc<AppState>>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if !state
        .allowed_hosts
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(host))
    {
        return ApiError(StatusCode::FORBIDDEN, "请求主机不在允许列表中".into()).into_response();
    }
    if let Some(origin) = request.headers().get(header::ORIGIN) {
        let valid = origin.to_str().ok().is_some_and(|origin| {
            state
                .allowed_origins
                .iter()
                .any(|allowed| allowed == origin)
        });
        if !valid {
            return ApiError(StatusCode::FORBIDDEN, "请求来源不在允许列表中".into())
                .into_response();
        }
    }
    let protected =
        request.uri().path().starts_with("/api/") || request.uri().path().starts_with("/mcp");
    let one_time_download = request.method() == Method::GET
        && request
            .uri()
            .path()
            .strip_prefix("/api/downloads/")
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok());
    if protected
        && !one_time_download
        && let Some(token) = &state.token
    {
        let candidate = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or_default();
        if !bool::from(candidate.as_bytes().ct_eq(token.as_bytes())) {
            return ApiError(
                StatusCode::UNAUTHORIZED,
                "请在连接设置中填写访问令牌".into(),
            )
            .into_response();
        }
    }
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
        .headers_mut()
        .insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data: blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'self'"));
    if protected {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

pub(crate) async fn status(State(state): State<Arc<AppState>>) -> ApiResult<Json<Value>> {
    let engine = state.engine.clone();
    let config = state.config.get();
    let namespace = config
        .rag
        .embedding_model_id
        .as_ref()
        .and_then(|id| config.models.iter().find(|m| &m.id == id))
        .map(embedding_namespace);
    let mut status = blocking(move || engine.status_for_embedding(namespace.as_deref())).await?;
    status.version = env!("CARGO_PKG_VERSION").into();
    if let Some(error) = state
        .embedding_error
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        status.last_error = Some(error);
    }
    let mut value = serde_json::to_value(&status).unwrap();
    value["embedding_running"] = json!(state.embedding_running.load(Ordering::Relaxed));
    value["embedding_pending"] = json!(status.chunks.saturating_sub(status.embedded_chunks));
    value["embedding_rebuilding"] = json!(state.embedding_rebuilds.load(Ordering::Acquire) > 0);
    Ok(Json(value))
}

async fn ocr_capabilities(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<crate::ocr::Capabilities>> {
    let engine = state.engine.clone();
    Ok(Json(blocking(move || Ok(engine.ocr_capabilities())).await?))
}

async fn get_config(State(state): State<Arc<AppState>>) -> Json<AppConfig> {
    Json(state.config.redacted())
}
async fn put_config(
    State(state): State<Arc<AppState>>,
    Json(config): Json<AppConfig>,
) -> ApiResult<Json<AppConfig>> {
    let saved = blocking(move || {
        let check = |previous: &AppConfig, current: &AppConfig| {
            if current.indexing.ocr.enabled
                && (!previous.indexing.ocr.enabled
                    || previous.indexing.ocr.languages != current.indexing.ocr.languages)
            {
                state
                    .engine
                    .ocr_capabilities()
                    .validate_languages(&current.indexing.ocr.languages)?;
            }
            let rescan = previous.rag.chunk_size != current.rag.chunk_size
                || previous.rag.chunk_overlap != current.rag.chunk_overlap
                || previous.indexing.exclude_patterns != current.indexing.exclude_patterns
                || previous.indexing.max_file_size_mb != current.indexing.max_file_size_mb
                || previous.indexing.ocr != current.indexing.ocr
                || crate::vision::settings_changed(previous, current);
            Ok(rescan)
        };
        let (saved, rescan) = state.config.save_with_validation(config, check)?;
        if rescan {
            for root in state.engine.list_root_registrations()? {
                state.monitor.request_scan(&root.id)?;
            }
        }
        Ok(saved)
    })
    .await?;
    Ok(Json(saved))
}
async fn roots(State(state): State<Arc<AppState>>) -> ApiResult<Json<Vec<SourceRoot>>> {
    let engine = state.engine.clone();
    Ok(Json(blocking(move || engine.list_roots()).await?))
}
#[derive(Deserialize)]
struct NewRoot {
    path: String,
    name: Option<String>,
    #[serde(default = "yes")]
    watch: bool,
}
fn yes() -> bool {
    true
}
async fn add_root(
    State(state): State<Arc<AppState>>,
    Json(request): Json<NewRoot>,
) -> ApiResult<Json<SourceRoot>> {
    let engine = state.engine.clone();
    let root =
        blocking(move || engine.add_root(&request.path, request.name.as_deref(), request.watch))
            .await?;
    state.monitor.request_scan(&root.id)?;
    Ok(Json(root))
}
async fn delete_root(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    blocking(move || {
        if state.engine.root_is_read_only(&id)? {
            return Err(anyhow::anyhow!(
                "请通过 Synology Drive 资料库管理操作移除此只读资料库"
            ));
        }
        state.engine.remove_root(&id)?;
        state.layout_preview.prune_idle();
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
#[derive(Deserialize)]
struct RootUpdate {
    watch: bool,
}
async fn update_root(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(request): Json<RootUpdate>,
) -> ApiResult<Json<SourceRoot>> {
    let engine = state.engine.clone();
    let root = blocking(move || {
        engine.set_root_watch(&id, request.watch)?;
        engine
            .list_roots()?
            .into_iter()
            .find(|root| root.id == id)
            .ok_or_else(|| anyhow::anyhow!("目录不存在"))
    })
    .await?;
    Ok(Json(root))
}
async fn scan(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let engine = state.engine.clone();
    let root_id = id.clone();
    if !blocking(move || engine.root_exists(&root_id)).await? {
        return Err(ApiError(StatusCode::NOT_FOUND, "资料库不存在".into()));
    }
    state.monitor.request_scan(&id)?;
    Ok(Json(json!({"accepted":true})))
}
async fn jobs(State(state): State<Arc<AppState>>) -> ApiResult<Json<Vec<IndexJob>>> {
    let engine = state.engine.clone();
    Ok(Json(blocking(move || engine.list_jobs()).await?))
}

#[derive(Default, Deserialize)]
struct DirectoryRequest {
    #[serde(default)]
    path: String,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
    snapshot_id: Option<String>,
}

async fn directory_entries(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(request): Query<DirectoryRequest>,
) -> ApiResult<Json<DirectoryListing>> {
    let engine = state.engine.clone();
    Ok(Json(
        blocking(move || {
            engine.list_directory_snapshot(
                &id,
                &request.path,
                request.offset,
                request.limit.unwrap_or(200),
                request.snapshot_id.as_deref(),
            )
        })
        .await?,
    ))
}

async fn search(
    State(state): State<Arc<AppState>>,
    Json(request): Json<SearchRequest>,
) -> ApiResult<Json<SearchResponse>> {
    Ok(Json(crate::retrieval::search(state, request).await?))
}
#[derive(Default, Deserialize)]
struct DocumentRequest {
    offset: Option<usize>,
    limit: Option<usize>,
    revision: Option<String>,
}

async fn document(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(request): Query<DocumentRequest>,
) -> ApiResult<Json<DocumentPage>> {
    let limit = request.limit.unwrap_or(50_000);
    let offset = request.offset.unwrap_or(0);
    if !(1..=100_000).contains(&limit) || offset > 32 * 1024 * 1024 {
        return Err(ApiError(StatusCode::BAD_REQUEST, "分页参数超出范围".into()));
    }
    if crate::cloud::is_cloud_id(&id) {
        return Ok(Json(
            crate::cloud::read_document(&state, &id, offset, limit, request.revision.as_deref())
                .await?,
        ));
    }
    let engine = state.engine.clone();
    Ok(Json(
        blocking(move || {
            engine.get_document_page_checked(&id, offset, limit, request.revision.as_deref())
        })
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "文件不存在或已移出索引".into()))?,
    ))
}
#[derive(Deserialize)]
struct ModelRequest {
    id: String,
    #[serde(default)]
    vision: bool,
    #[serde(default)]
    parameters: Value,
}
async fn test_provider(
    State(state): State<Arc<AppState>>,
    Json(request): Json<ModelRequest>,
) -> ApiResult<Json<Value>> {
    let config = state.config.get();
    let model = config
        .models
        .iter()
        .find(|m| m.id == request.id)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "模型不存在".into()))?;
    let parameters = if request.parameters.is_null() {
        json!({})
    } else if request.parameters.is_object() {
        request.parameters
    } else {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "模型参数必须为 JSON 对象".into(),
        ));
    };
    if request.vision {
        // A synthetic picture is used for the connection test; no library file is sent.
        const SAMPLE: &str = "iVBORw0KGgoAAAANSUhEUgAAAIAAAACACAIAAABMXPacAAAA40lEQVR42u3UMQ3AIBRF0dLgoyLAvwIQwczCzIQJGhJyrgCGd/IJfcxH53pNAACAAAAQAAACAEAAAAgAAAEAIAAABACAAAAQAAACAEAAAGhf8b+nW043LfWV6gJ8QQIAQAAACAAAAQAgAAAEAIAAABAAAAIAQAAACAAAAQAgAAAEAIAAABAAAAIAQAAACAAAAQAgAAAACAAAAQAgAAAEAIAAABAAAAIAQAAACAAAAQAgAAAEAIAAABCAOwp9TCu4AAACAEAAAAgAAAEAIAAABACAAAAQAAACAEAAAAgAAAEAoE0tHaMJq01gGX4AAAAASUVORK5CYII=";
        let (description, reasoning) = state
            .providers
            .describe_image_with_reasoning(model, "image/png", SAMPLE, &parameters)
            .await?;
        return Ok(Json(
            json!({"ok":true,"message":"视觉模型连接成功","description":description,"reasoning":reasoning}),
        ));
    }
    let result = state.providers.test_model(model, &parameters).await?;
    Ok(Json(
        json!({"ok":true,"message":"连接成功，接口响应有效", "details":result}),
    ))
}
#[derive(Default, Deserialize)]
struct RebuildRequest {
    model_id: Option<String>,
}

struct EmbeddingRebuildGuard(Arc<AppState>);

impl Drop for EmbeddingRebuildGuard {
    fn drop(&mut self) {
        self.0.embedding_rebuilds.fetch_sub(1, Ordering::AcqRel);
        self.0.config.restart_embeddings();
    }
}

async fn rebuild_embeddings(
    State(state): State<Arc<AppState>>,
    Json(request): Json<RebuildRequest>,
) -> ApiResult<Json<Value>> {
    let config = state.config.get();
    let id = request
        .model_id
        .or(config.rag.embedding_model_id.clone())
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "请先选择 Embedding 模型".into()))?;
    if config.rag.embedding_model_id.as_ref() != Some(&id) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "请先将该模型设为默认 Embedding 模型".into(),
        ));
    }
    let model = config
        .models
        .iter()
        .find(|m| m.id == id && m.kind == "embedding")
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Embedding 模型不存在".into()))?;
    let namespace = embedding_namespace(model);
    state.embedding_rebuilds.fetch_add(1, Ordering::AcqRel);
    let rebuild = EmbeddingRebuildGuard(state.clone());
    state.config.restart_embeddings();
    let guard = state.embedding_lock.clone().lock_owned().await;
    let engine = state.engine.clone();
    blocking(move || {
        let _guard = guard;
        let _rebuild = rebuild;
        engine.clear_embeddings(&namespace)
    })
    .await?;
    Ok(Json(json!({"accepted":true})))
}

#[derive(Default, Deserialize)]
struct ConversationListRequest {
    #[serde(default)]
    q: String,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

async fn list_conversations(
    State(state): State<Arc<AppState>>,
    Query(request): Query<ConversationListRequest>,
) -> ApiResult<Json<Vec<Conversation>>> {
    let limit = request.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) || request.q.chars().count() > 200 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "历史列表查询参数无效".into(),
        ));
    }
    Ok(Json(
        blocking(move || {
            state
                .conversations
                .list_page(request.q.trim(), request.offset, limit)
        })
        .await?,
    ))
}
#[derive(Deserialize)]
struct TitleRequest {
    title: Option<String>,
}
async fn create_conversation(
    State(state): State<Arc<AppState>>,
    Json(request): Json<TitleRequest>,
) -> ApiResult<Json<Conversation>> {
    Ok(Json(
        blocking(move || {
            state
                .conversations
                .create(request.title.as_deref().unwrap_or("新对话"))
        })
        .await?,
    ))
}
#[derive(Default, Deserialize)]
struct ConversationMessagesRequest {
    limit: Option<usize>,
    before: Option<String>,
}

async fn get_conversation(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(request): Query<ConversationMessagesRequest>,
) -> ApiResult<Json<Conversation>> {
    let limit = request.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "历史消息分页参数无效".into(),
        ));
    }
    Ok(Json(
        blocking(move || {
            state
                .conversations
                .get_page(&id, limit, request.before.as_deref())
        })
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "对话不存在".into()))?,
    ))
}
async fn delete_conversation(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let guard = crate::chat::reserve_chat(&state, &id)
        .ok_or_else(|| ApiError(StatusCode::CONFLICT, "请先停止生成，再删除对话".into()))?;
    blocking(move || {
        let _guard = guard;
        state.conversations.delete(&id)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn rename_conversation(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(request): Json<TitleRequest>,
) -> ApiResult<Json<Conversation>> {
    Ok(Json(
        blocking(move || {
            state
                .conversations
                .rename(&id, request.title.as_deref().unwrap_or("新对话"))?;
            state
                .conversations
                .get_recent(&id, 50)?
                .ok_or_else(|| anyhow::anyhow!("对话不存在"))
        })
        .await?,
    ))
}

#[derive(Default, Deserialize)]
struct BrowseRequest {
    path: Option<String>,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

async fn browse(Query(request): Query<BrowseRequest>) -> ApiResult<Json<Value>> {
    let limit = request.limit.unwrap_or(2000);
    if !(1..=2000).contains(&limit) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "子目录分页长度应在 1 至 2000 之间".into(),
        ));
    }
    Ok(Json(
        blocking(move || {
            let path = request
                .path
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| {
                    std::env::var_os("USERPROFILE")
                        .or_else(|| std::env::var_os("HOME"))
                        .map(std::path::PathBuf::from)
                        .unwrap_or_else(|| std::path::PathBuf::from("."))
                })
                .canonicalize()?;
            let mut directories = Vec::new();
            for entry in std::fs::read_dir(&path)? {
                let entry = entry?;
                if entry.file_type()?.is_dir()
                    && !entry.file_name().to_string_lossy().starts_with('.')
                {
                    directories.push((
                        entry.file_name().to_string_lossy().into_owned(),
                        entry.path().to_string_lossy().into_owned(),
                    ));
                }
            }
            directories.sort_unstable();
            let total = directories.len();
            let next = request.offset.saturating_add(limit);
            let directories: Vec<_> = directories
                .into_iter()
                .skip(request.offset)
                .take(limit)
                .map(|(name, path)| json!({"name":name,"path":path}))
                .collect();
            Ok(json!({
                "path":path.to_string_lossy(),
                "parent":path.parent().map(|p|p.to_string_lossy()),
                "directories":directories,
                "total":total,
                "offset":request.offset,
                "next_offset":(next < total).then_some(next)
            }))
        })
        .await?,
    ))
}

include!(concat!(env!("OUT_DIR"), "/web_assets.rs"));
async fn static_asset(method: Method, uri: axum::http::Uri) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if uri.path().starts_with("/api/") {
        return ApiError(StatusCode::NOT_FOUND, "接口不存在".into()).into_response();
    }
    let path = uri.path().trim_start_matches('/');
    let Some((name, content)) = WEB_ASSETS
        .iter()
        .find(|(name, _)| *name == path)
        .or_else(|| {
            if path.contains('.') {
                None
            } else {
                WEB_ASSETS.iter().find(|(name, _)| *name == "index.html")
            }
        })
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut response = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(*content)
    }
    .into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime_guess::from_path(name).first_or_octet_stream().as_ref())
            .unwrap(),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        if *name == "index.html" {
            HeaderValue::from_static("no-cache")
        } else {
            HeaderValue::from_static("public,max-age=31536000,immutable")
        },
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_config_request_still_rescans_unwatched_libraries() -> Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()?;
        runtime.block_on(async {
            let data = tempfile::tempdir()?;
            let folder = tempfile::tempdir()?;
            let content = "indexed document ".repeat(30);
            std::fs::write(folder.path().join("notes.txt"), content)?;
            let state = AppState::open(data.path(), None, vec![], vec![])?;
            state
                .engine
                .add_root(folder.path().to_str().unwrap(), None, false)?;
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if state.engine.list_roots()?[0].status == "ready" {
                        return Ok::<(), anyhow::Error>(());
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await??;
            assert_eq!(state.engine.status()?.chunks, 1);

            let (started, ready) = tokio::sync::oneshot::channel();
            let (release, blocked) = tokio::sync::oneshot::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                let _ = started.send(());
                let _ = blocked.blocking_recv();
            });
            ready.await?;
            let mut config = state.config.get();
            config.rag.chunk_size = 100;
            config.rag.chunk_overlap = 0;
            let mut request = Box::pin(put_config(State(state.clone()), Json(config)));
            tokio::select! {
                biased;
                _ = &mut request => panic!("configuration saved while the blocking worker was occupied"),
                () = tokio::task::yield_now() => {}
            }
            drop(request);
            let _ = release.send(());
            blocker.await?;

            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if state.config.get().rag.chunk_size == 100
                        && state.engine.status()?.chunks > 1
                        && state.engine.list_roots()?[0].status == "ready"
                    {
                        return Ok::<(), anyhow::Error>(());
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await??;
            Ok(())
        })
    }

    #[tokio::test]
    async fn cancelling_rebuild_keeps_the_lock_until_database_cleanup_finishes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let state = AppState::open(directory.path(), None, vec![], vec![])?;
        let mut config = state.config.get();
        config.rag.embedding_model_id = Some("embedding".into());
        config.models.push(ModelConfig {
            id: "embedding".into(),
            name: "Embedding".into(),
            kind: "embedding".into(),
            protocol: "openai_embeddings".into(),
            endpoint: "http://localhost:1234/v1/embeddings".into(),
            model: "test".into(),
            ..Default::default()
        });
        let namespace = embedding_namespace(&config.models[0]);
        state.config.save(config)?;
        let database = rusqlite::Connection::open(
            state
                .engine
                .data_directory()
                .join("document-indexer.sqlite"),
        )?;
        database.execute(
            "INSERT INTO vector_namespaces(namespace, dimensions) VALUES (?1, 2)",
            [&namespace],
        )?;
        database.execute_batch("BEGIN IMMEDIATE")?;
        let mut request = Box::pin(rebuild_embeddings(
            State(state.clone()),
            Json(RebuildRequest::default()),
        ));
        tokio::select! {
            biased;
            _ = &mut request => panic!("rebuild completed while the database was locked"),
            () = tokio::task::yield_now() => {}
        }
        drop(request);
        assert!(state.embedding_lock.try_lock().is_err());
        assert_eq!(state.embedding_rebuilds.load(Ordering::Acquire), 1);
        database.execute_batch("ROLLBACK")?;
        let _guard =
            tokio::time::timeout(Duration::from_secs(5), state.embedding_lock.lock()).await?;
        assert_eq!(state.embedding_rebuilds.load(Ordering::Acquire), 0);
        let exists: bool = database.query_row(
            "SELECT EXISTS(SELECT 1 FROM vector_namespaces WHERE namespace=?1)",
            [&namespace],
            |row| row.get(0),
        )?;
        assert!(!exists);
        Ok(())
    }
}
