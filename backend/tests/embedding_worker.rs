use axum::{Json, Router, body::Body, extract::State, response::Response, routing::post};
use document_indexer::{
    app::{AppState, router},
    providers::embedding_namespace,
    types::{AppConfig, ModelConfig},
};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    fs,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tempfile::TempDir;
use tokio::{net::TcpListener, sync::Notify, task::JoinHandle};

#[derive(Default)]
struct ModelServer {
    slow_calls: AtomicUsize,
    fast_calls: AtomicUsize,
    active: Arc<AtomicUsize>,
    release: Notify,
    reject_input: AtomicBool,
}

struct ActiveRequest(Arc<AtomicUsize>);

impl Drop for ActiveRequest {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn embeddings(
    State(server): State<Arc<ModelServer>>,
    Json(request): Json<Value>,
) -> Response {
    let rejected = request["input"].as_array().unwrap().iter().any(|text| {
        text.as_str()
            .is_some_and(|text| text.contains("RejectedEmbeddingMarker"))
    });
    if server.reject_input.load(Ordering::SeqCst) && rejected {
        return Response::builder()
            .status(400)
            .body(Body::empty())
            .unwrap();
    }
    let slow = request["model"] == "slow";
    let first_slow = slow && server.slow_calls.fetch_add(1, Ordering::SeqCst) == 0;
    if !slow {
        server.fast_calls.fetch_add(1, Ordering::SeqCst);
    }
    let result = json!({"data": request["input"].as_array().unwrap().iter().enumerate().map(|(index, _)| {
        json!({"index":index,"embedding":if slow {vec![1.0,0.0]} else {vec![0.0,1.0]}})
    }).collect::<Vec<_>>()});
    let body = if first_slow {
        server.active.fetch_add(1, Ordering::SeqCst);
        let guard = ActiveRequest(server.active.clone());
        Body::from_stream(futures_util::stream::once(async move {
            let _guard = guard;
            server.release.notified().await;
            Ok::<_, Infallible>(result.to_string())
        }))
    } else {
        Body::from(result.to_string())
    };
    Response::builder()
        .header("Content-Type", "application/json")
        .body(body)
        .unwrap()
}

struct Application {
    state: Arc<AppState>,
    models: Arc<ModelServer>,
    client: reqwest::Client,
    url: String,
    config: AppConfig,
    model_task: JoinHandle<()>,
    app_task: JoinHandle<()>,
    _directory: TempDir,
}

impl Application {
    async fn start() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let model_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/embeddings", model_listener.local_addr().unwrap());
        let models = Arc::new(ModelServer::default());
        let model_router = Router::new()
            .route("/embeddings", post(embeddings))
            .with_state(models.clone());
        let model_task = tokio::spawn(async move {
            axum::serve(model_listener, model_router).await.unwrap();
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let url = format!("http://{address}");
        let state = AppState::open(
            &directory.path().join("data"),
            None,
            vec![address],
            vec![url.clone()],
        )
        .unwrap();
        let mut config = state.config.get();
        config.indexing.watch_enabled = false;
        config.rag.embedding_model_id = Some("slow".into());
        config.models = ["slow", "fast"]
            .into_iter()
            .map(|id| ModelConfig {
                id: id.into(),
                name: id.into(),
                kind: "embedding".into(),
                protocol: "openai_embeddings".into(),
                endpoint: endpoint.clone(),
                model: id.into(),
                timeout_secs: 60,
                ..Default::default()
            })
            .collect();
        let config = state.config.save(config).unwrap();
        let folder = directory.path().join("documents");
        fs::create_dir(&folder).unwrap();
        fs::write(
            folder.join("资料.md"),
            "中文文档嵌入索引，切换模型与重新生成向量。\n",
        )
        .unwrap();
        let root = state
            .engine
            .add_root(folder.to_str().unwrap(), None, false)
            .unwrap();
        state.engine.scan(&root.id, &config).unwrap();
        state.start_embedding_worker();
        let app_router = router(state.clone());
        let app_task = tokio::spawn(async move {
            axum::serve(listener, app_router).await.unwrap();
        });
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        Self {
            state,
            models,
            client,
            url,
            config,
            model_task,
            app_task,
            _directory: directory,
        }
    }

    async fn wait_for(&self, condition: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !condition() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("后台嵌入状态未按预期更新");
    }

    async fn wait_started(&self) {
        self.wait_for(|| self.models.active.load(Ordering::SeqCst) == 1)
            .await;
    }

    async fn status(&self) -> Value {
        self.client
            .get(format!("{}/api/status", self.url))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }
}

impl Drop for Application {
    fn drop(&mut self) {
        self.state.shutdown.cancel();
        self.models.release.notify_waiters();
        self.app_task.abort();
        self.model_task.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn changing_embedding_model_cancels_the_previous_request() {
    let mut app = Application::start().await;
    app.wait_started().await;
    app.config.rag.embedding_model_id = Some("fast".into());
    app.client
        .put(format!("{}/api/config", app.url))
        .json(&app.config)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let old_namespace = embedding_namespace(&app.config.models[0]);
    let current_namespace = embedding_namespace(&app.config.models[1]);
    app.wait_for(|| {
        app.state
            .engine
            .embedding_count(&current_namespace)
            .unwrap()
            == 1
            && app.models.active.load(Ordering::SeqCst) == 0
    })
    .await;
    app.models.release.notify_waiters();
    assert_eq!(app.state.engine.embedding_count(&old_namespace).unwrap(), 0);
    assert_eq!(app.models.slow_calls.load(Ordering::SeqCst), 1);
    let status = app.status().await;
    assert_eq!(status["embedded_chunks"], 1);
    assert_eq!(status["embedding_pending"], 0);
    assert!(status["last_error"].is_null());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rebuilding_embeddings_interrupts_a_stalled_request() {
    let app = Application::start().await;
    app.wait_started().await;
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        app.client
            .post(format!("{}/api/embeddings/rebuild", app.url))
            .json(&json!({}))
            .send(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result.status(), reqwest::StatusCode::OK);
    let namespace = embedding_namespace(&app.config.models[0]);
    app.wait_for(|| {
        app.state.engine.embedding_count(&namespace).unwrap() == 1
            && app.models.active.load(Ordering::SeqCst) == 0
    })
    .await;
    assert_eq!(app.models.slow_calls.load(Ordering::SeqCst), 2);
    assert_eq!(app.status().await["embedding_rebuilding"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rebuilding_embeddings_after_completion_resets_the_batch_cursor() {
    let app = Application::start().await;
    app.wait_started().await;
    app.models.release.notify_one();
    let namespace = embedding_namespace(&app.config.models[0]);
    app.wait_for(|| {
        app.state.engine.embedding_count(&namespace).unwrap() == 1
            && !app.state.embedding_running.load(Ordering::Relaxed)
    })
    .await;
    app.client
        .post(format!("{}/api/embeddings/rebuild", app.url))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    app.wait_for(|| {
        app.state.engine.embedding_count(&namespace).unwrap() == 1
            && app.models.slow_calls.load(Ordering::SeqCst) == 2
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_the_embedding_model_cancels_work_and_clears_status() {
    let mut app = Application::start().await;
    app.wait_started().await;
    app.config.rag.embedding_model_id = None;
    app.client
        .put(format!("{}/api/config", app.url))
        .json(&app.config)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    app.wait_for(|| {
        app.models.active.load(Ordering::SeqCst) == 0
            && !app.state.embedding_running.load(Ordering::Relaxed)
    })
    .await;
    assert_eq!(app.status().await["embedded_chunks"], 0);
    assert_eq!(app.models.slow_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unrelated_settings_preserve_an_embedding_request_and_shutdown_cancels_it() {
    let mut app = Application::start().await;
    app.wait_started().await;
    app.config.rag.top_k = 5;
    app.client
        .put(format!("{}/api/config", app.url))
        .json(&app.config)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(app.models.active.load(Ordering::SeqCst), 1);
    assert_eq!(app.models.slow_calls.load(Ordering::SeqCst), 1);
    app.state.shutdown.cancel();
    app.wait_for(|| {
        app.models.active.load(Ordering::SeqCst) == 0
            && !app.state.embedding_running.load(Ordering::Relaxed)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rejected_embedding_input_does_not_block_other_documents() {
    let mut app = Application::start().await;
    app.wait_started().await;
    let folder = app._directory.path().join("documents");
    let root = app.state.engine.list_roots().unwrap().remove(0);
    fs::write(folder.join("rejected.txt"), "RejectedEmbeddingMarker").unwrap();
    app.state.engine.scan(&root.id, &app.config).unwrap();
    fs::write(folder.join("other.txt"), "IndependentEmbeddingMarker").unwrap();
    app.state.engine.scan(&root.id, &app.config).unwrap();

    app.models.reject_input.store(true, Ordering::SeqCst);
    app.config.rag.embedding_model_id = Some("fast".into());
    app.state.config.save(app.config.clone()).unwrap();
    let namespace = embedding_namespace(&app.config.models[1]);
    tokio::time::timeout(Duration::from_secs(15), async {
        while app.state.engine.embedding_count(&namespace).unwrap() != 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("可正常生成向量的文件应继续处理");
    let status = app.status().await;
    assert_eq!(status["embedding_pending"], 1);
    assert!(status["last_error"].as_str().unwrap().contains("HTTP 400"));

    app.models.reject_input.store(false, Ordering::SeqCst);
    app.state.config.restart_embeddings();
    app.wait_for(|| app.state.engine.embedding_count(&namespace).unwrap() == 3)
        .await;
    assert_eq!(app.status().await["embedding_pending"], 0);
}
