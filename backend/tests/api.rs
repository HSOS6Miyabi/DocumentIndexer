use axum::{
    Json, Router, body::Body, extract::State, http::HeaderMap, response::IntoResponse,
    routing::post,
};
use document_indexer::app::{AppState, router};
use futures_util::StreamExt;
use reqwest::{Client, Response, StatusCode};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines},
    net::TcpListener,
    process::{ChildStdin, ChildStdout, Command},
    task::JoinHandle,
    time::Instant,
};

const TOKEN: &str = "integration-access-token";

struct Application {
    url: String,
    client: Client,
    state: Arc<AppState>,
    server: JoinHandle<()>,
    directory: TempDir,
}

impl Application {
    async fn start() -> Self {
        let directory = TempDir::new().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let url = format!("http://{address}");
        let state = AppState::open(
            &directory.path().join("data"),
            Some(TOKEN.into()),
            vec![address],
            vec![url.clone()],
        )
        .unwrap();
        state.start_embedding_worker();
        let app = router(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {TOKEN}").parse().unwrap(),
        );
        let client = Client::builder()
            .default_headers(headers)
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap();
        Self {
            url,
            client,
            state,
            server,
            directory,
        }
    }

    async fn get(&self, path: &str) -> Value {
        json_response(
            self.client
                .get(format!("{}{path}", self.url))
                .send()
                .await
                .unwrap(),
        )
        .await
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        json_response(
            self.client
                .post(format!("{}{path}", self.url))
                .json(&body)
                .send()
                .await
                .unwrap(),
        )
        .await
    }

    async fn configure(&self, models: &MockModels) {
        let mut config = self.get("/api/config").await;
        config["models"] = json!([
            {"id":"embedding", "name":"测试嵌入", "kind":"embedding", "protocol":"openai_embeddings", "endpoint":format!("{}/embeddings", models.url), "model":"embedding-model", "api_key":"provider-secret", "parameters":{"dimensions":3}},
            {"id":"reranker", "name":"测试重排", "kind":"reranker", "protocol":"cohere", "endpoint":format!("{}/rerank", models.url), "model":"rerank-model"},
            {"id":"llm", "name":"测试对话", "kind":"llm", "protocol":"openai_chat", "endpoint":format!("{}/chat", models.url), "model":"chat-model", "parameters":{"reasoning_effort":"high"}},
            {"id":"llm-alt", "name":"第二个对话模型", "kind":"llm", "protocol":"openai_chat", "endpoint":format!("{}/chat", models.url), "model":"alternate-model"},
            {"id":"llm-slow", "name":"流式对话模型", "kind":"llm", "protocol":"openai_chat", "endpoint":format!("{}/chat", models.url), "model":"slow-model"}
        ]);
        config["default_llm_id"] = json!("llm");
        config["rag"]["embedding_model_id"] = json!("embedding");
        config["rag"]["reranker_model_id"] = json!("reranker");
        config["rag"]["default_mode"] = json!("keyword");
        config["indexing"]["debounce_ms"] = json!(100);
        config["indexing"]["poll_interval_secs"] = json!(5);
        json_response(
            self.client
                .put(format!("{}/api/config", self.url))
                .json(&config)
                .send()
                .await
                .unwrap(),
        )
        .await;
    }

    async fn add_root(&self, name: &str, files: &[(&str, &str)]) -> (String, std::path::PathBuf) {
        let path = self.directory.path().join(name);
        fs::create_dir_all(&path).unwrap();
        for (name, content) in files {
            fs::write(path.join(name), content).unwrap();
        }
        let result = self
            .post(
                "/api/roots",
                json!({"path":path.to_str().unwrap(),"name":name,"watch":true}),
            )
            .await;
        let id = result["id"].as_str().unwrap().to_owned();
        self.wait_root(&id, files.len()).await;
        (id, path)
    }

    async fn wait_root(&self, id: &str, count: usize) {
        let started = Instant::now();
        loop {
            let roots = self.get("/api/roots").await;
            if roots.as_array().unwrap().iter().any(|root| {
                root["id"] == id && root["file_count"] == count && root["status"] == "ready"
            }) {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(15),
                "索引目录未完成：{roots}"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    async fn wait_embeddings(&self, count: u64) {
        let started = Instant::now();
        loop {
            let status = self.get("/api/status").await;
            if status["embedded_chunks"].as_u64().unwrap() >= count {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(15),
                "向量索引未完成：{status}"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    async fn wait_search(&self, query: &str, expected: usize) -> Value {
        let started = Instant::now();
        loop {
            let results = self
                .post("/api/search", json!({"query":query,"mode":"keyword"}))
                .await;
            if results["results"].as_array().unwrap().len() == expected {
                return results;
            }
            assert!(
                started.elapsed() < Duration::from_secs(15),
                "文件变更未反映到检索结果：{results}"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }
}

impl Drop for Application {
    fn drop(&mut self) {
        self.state.shutdown.cancel();
        self.server.abort();
    }
}

#[derive(Default)]
struct ModelRequests {
    embeddings: AtomicUsize,
    reranks: AtomicUsize,
    fail_embeddings: AtomicBool,
    fail_rerank: AtomicBool,
    chats: Mutex<Vec<Value>>,
    active_slow: AtomicUsize,
}

struct SlowGuard(Arc<ModelRequests>);
impl Drop for SlowGuard {
    fn drop(&mut self) {
        self.0.active_slow.fetch_sub(1, Ordering::SeqCst);
    }
}

struct MockModels {
    url: String,
    requests: Arc<ModelRequests>,
    server: JoinHandle<()>,
}

impl MockModels {
    async fn start() -> Self {
        let requests = Arc::new(ModelRequests::default());
        let app = Router::new()
            .route("/embeddings", post(mock_embeddings))
            .route("/rerank", post(mock_rerank))
            .route("/chat", post(mock_chat))
            .with_state(requests.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            url,
            requests,
            server,
        }
    }
}

impl Drop for MockModels {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn mock_embeddings(
    State(requests): State<Arc<ModelRequests>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> axum::response::Response {
    requests.embeddings.fetch_add(1, Ordering::SeqCst);
    assert_eq!(headers["authorization"], "Bearer provider-secret");
    if requests.fail_embeddings.load(Ordering::SeqCst) {
        return (StatusCode::SERVICE_UNAVAILABLE, "upstream-private-details").into_response();
    }
    let data = body["input"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .rev()
        .map(|(index, text)| {
            let text = text.as_str().unwrap();
            let vector = if text.contains("番茄") || text.contains("蔬菜") {
                vec![1.0, 0.0, 0.0]
            } else if text.contains("文档") || text.contains("数据库") || text.contains("检索")
            {
                vec![0.0, 1.0, 0.0]
            } else {
                vec![0.0, 0.0, 1.0]
            };
            json!({"index":index,"embedding":vector})
        })
        .collect::<Vec<_>>();
    Json(json!({"data":data})).into_response()
}

async fn mock_rerank(
    State(requests): State<Arc<ModelRequests>>,
    Json(body): Json<Value>,
) -> axum::response::Response {
    requests.reranks.fetch_add(1, Ordering::SeqCst);
    if requests.fail_rerank.load(Ordering::SeqCst) {
        return (StatusCode::SERVICE_UNAVAILABLE, "upstream-private-details").into_response();
    }
    let results = body["documents"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .rev()
        .map(|(index, text)| {
            let score = if text.as_str().unwrap().contains("数据库") {
                0.99
            } else {
                0.2
            };
            json!({"index":index,"relevance_score":score})
        })
        .collect::<Vec<_>>();
    Json(json!({"results":results})).into_response()
}

async fn mock_chat(
    State(requests): State<Arc<ModelRequests>>,
    Json(body): Json<Value>,
) -> axum::response::Response {
    requests.chats.lock().unwrap().push(body.clone());
    if body["model"] == "responses-model" {
        return (
            [("content-type", "text/event-stream")],
            "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"核对检索范围\"}\n\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"正式检索回答\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"reasoning\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"核对检索范围\"}]},{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"正式检索回答\"}]}]}}\n\n",
        )
            .into_response();
    }
    if body["model"] == "limited-model" {
        return (
            [("content-type", "text/event-stream")],
            "data: {\"choices\":[{\"delta\":{\"content\":\"已生成的部分回答\"},\"finish_reason\":\"length\"}]}\n\n",
        )
            .into_response();
    }
    if body["model"] == "slow-model" {
        requests.active_slow.fetch_add(1, Ordering::SeqCst);
        let stream =
            futures_util::stream::unfold((0, SlowGuard(requests)), |(step, guard)| async move {
                if step > 1 {
                    return None;
                }
                let bytes = if step == 0 {
                    b"data: {\"choices\":[{\"delta\":{\"content\":\"partial answer\"}}]}\n\n"
                        .to_vec()
                } else {
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    b"data: [DONE]\n\n".to_vec()
                };
                Some((Ok::<_, std::io::Error>(bytes), (step + 1, guard)))
            });
        return (
            [("content-type", "text/event-stream")],
            Body::from_stream(stream),
        )
            .into_response();
    }
    let content = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"检索已完成\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"已找到相关文档 [1]。\"}}]}\n\ndata: [DONE]\n\n";
    let parts = content
        .as_bytes()
        .chunks(3)
        .map(|chunk| Ok::<_, std::io::Error>(chunk.to_vec()))
        .collect::<Vec<_>>();
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(futures_util::stream::iter(parts)),
    )
        .into_response()
}

async fn json_response(response: Response) -> Value {
    let status = response.status();
    let body = response.text().await.unwrap();
    assert!(status.is_success(), "HTTP {status}: {body}");
    serde_json::from_str(&body).unwrap_or_else(|error| panic!("响应不是 JSON：{error}: {body}"))
}

fn sse_events(text: &str) -> Vec<(String, Value)> {
    text.split("\n\n")
        .filter_map(|block| {
            let name = block
                .lines()
                .find_map(|line| line.strip_prefix("event:"))
                .map(str::trim)?
                .to_owned();
            let data = block
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(str::trim_start)
                .collect::<Vec<_>>()
                .join("\n");
            Some((name, serde_json::from_str(&data).unwrap()))
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hybrid_weight_endpoints_exclude_disabled_retrievers() {
    let models = MockModels::start().await;
    let app = Application::start().await;
    app.configure(&models).await;
    app.add_root(
        "library",
        &[
            ("tomato.txt", "番茄栽培研究"),
            ("database.txt", "数据库文档检索"),
            ("apple.txt", "苹果种植记录"),
        ],
    )
    .await;
    app.wait_embeddings(3).await;

    let mut config = app.get("/api/config").await;
    config["rag"]["vector_weight"] = json!(0.0);
    json_response(
        app.client
            .put(format!("{}/api/config", app.url))
            .json(&config)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let embedding_calls = models.requests.embeddings.load(Ordering::SeqCst);
    let lexical = app
        .post(
            "/api/search",
            json!({"query":"番茄","mode":"hybrid","top_k":8}),
        )
        .await;
    let results = lexical["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{lexical}");
    assert_eq!(results[0]["title"], "tomato.txt");
    assert!(results[0]["vector_score"].is_null());
    let absent = app
        .post(
            "/api/search",
            json!({"query":"zqxvunknown","mode":"hybrid","top_k":8}),
        )
        .await;
    assert!(absent["results"].as_array().unwrap().is_empty());
    assert!(lexical["warnings"].as_array().unwrap().is_empty());
    assert_eq!(
        models.requests.embeddings.load(Ordering::SeqCst),
        embedding_calls
    );

    config = app.get("/api/config").await;
    config["rag"]["vector_weight"] = json!(1.0);
    json_response(
        app.client
            .put(format!("{}/api/config", app.url))
            .json(&config)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let semantic = app
        .post(
            "/api/search",
            json!({"query":"番茄","mode":"hybrid","top_k":8}),
        )
        .await;
    let results = semantic["results"].as_array().unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["title"], "tomato.txt");
    assert!(results.iter().all(|hit| hit["lexical_score"].is_null()));

    models
        .requests
        .fail_embeddings
        .store(true, Ordering::SeqCst);
    let fallback = app
        .post(
            "/api/search",
            json!({"query":"番茄","mode":"hybrid","top_k":8}),
        )
        .await;
    assert_eq!(fallback["results"].as_array().unwrap().len(), 1);
    assert_eq!(fallback["results"][0]["title"], "tomato.txt");
    assert!(!fallback["warnings"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn manual_scan_requires_a_registered_library() {
    let app = Application::start().await;
    let response = app
        .client
        .post(format!("{}/api/roots/nonexistent/scan", app.url))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let (id, _) = app.add_root("library", &[("sample.txt", "资料检索")]).await;
    assert_eq!(
        app.post(&format!("/api/roots/{id}/scan"), json!({})).await["accepted"],
        true
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn folders_chinese_search_three_modes_filters_and_file_changes() {
    let models = MockModels::start().await;
    let app = Application::start().await;
    app.configure(&models).await;
    let (root_a, path_a) = app
        .add_root(
            "本机资料",
            &[
                ("农业.md", "番茄栽培研究，大棚水肥管理技术。"),
                ("系统.txt", "文档索引研究，数据库检索服务，配置检查。"),
            ],
        )
        .await;
    let (root_b, _) = app
        .add_root("其他资料", &[("远程.md", "研究记录：苹果种植和气象观测。")])
        .await;
    app.wait_embeddings(3).await;

    let initial = app
        .post("/api/search", json!({"query":"数据库","mode":"keyword"}))
        .await;
    assert_eq!(initial["results"][0]["title"], "系统.txt");
    let document_id = initial["results"][0]["document_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let document = app.get(&format!("/api/documents/{document_id}")).await;
    assert!(document["content"].as_str().unwrap().contains("数据库"));

    let lexical = app
        .post(
            "/api/search",
            json!({"query":"蔬菜","mode":"keyword","root_ids":[root_a],"extensions":["md"]}),
        )
        .await;
    assert!(lexical["results"].as_array().unwrap().is_empty());
    let semantic = app
        .post(
            "/api/search",
            json!({"query":"蔬菜种植","mode":"vector","root_ids":[root_a],"extensions":["md"]}),
        )
        .await;
    assert_eq!(semantic["results"][0]["title"], "农业.md");
    assert!(semantic["results"][0]["vector_score"].is_number());

    for mode in ["keyword", "vector", "hybrid"] {
        let results=app.post("/api/search",json!({"query":"研究","mode":mode,"root_ids":[root_a],"extensions":["txt"],"top_k":5})).await;
        assert_eq!(
            results["results"].as_array().unwrap().len(),
            1,
            "{mode}: {results}"
        );
        assert_eq!(results["results"][0]["title"], "系统.txt");
        assert_eq!(results["results"][0]["root_id"], root_a);
        assert!(results["warnings"].as_array().unwrap().is_empty());
        let other = app
            .post(
                "/api/search",
                json!({"query":"研究","mode":mode,"root_ids":[root_b],"extensions":["md"]}),
            )
            .await;
        assert_eq!(
            other["results"].as_array().unwrap().len(),
            1,
            "{mode}: {other}"
        );
        assert_eq!(other["results"][0]["title"], "远程.md");
    }
    let reranks = models.requests.reranks.load(Ordering::SeqCst);
    app.post(
        "/api/search",
        json!({"query":"研究","mode":"hybrid","rerank":false}),
    )
    .await;
    assert_eq!(models.requests.reranks.load(Ordering::SeqCst), reranks);
    let ranked = app
        .post(
            "/api/search",
            json!({"query":"研究","mode":"hybrid","rerank":true}),
        )
        .await;
    assert_eq!(ranked["results"][0]["title"], "系统.txt");
    assert!(ranked["results"][0]["rerank_score"].as_f64().unwrap() > 0.9);
    assert_eq!(models.requests.reranks.load(Ordering::SeqCst), reranks + 1);

    let embed_calls = models.requests.embeddings.load(Ordering::SeqCst);
    app.post(&format!("/api/roots/{root_a}/scan"), json!({}))
        .await;
    app.wait_root(&root_a, 2).await;
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(
        models.requests.embeddings.load(Ordering::SeqCst),
        embed_calls
    );

    fs::write(
        path_a.join("系统.txt"),
        "文档索引研究，数据库检索服务，故障恢复。全新的索引内容。",
    )
    .unwrap();
    app.wait_search("故障恢复", 1).await;
    app.wait_search("配置检查", 0).await;
    fs::rename(path_a.join("系统.txt"), path_a.join("更新.txt")).unwrap();
    let started = Instant::now();
    loop {
        let hits = app.wait_search("故障恢复", 1).await;
        if hits["results"][0]["title"] == "更新.txt" {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(15));
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    fs::remove_file(path_a.join("更新.txt")).unwrap();
    app.wait_root(&root_a, 1).await;
    app.wait_search("故障恢复", 0).await;
    let removed = app
        .client
        .get(format!("{}/api/documents/{document_id}", app.url))
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), StatusCode::NOT_FOUND);
    let response = app
        .client
        .delete(format!("{}/api/roots/{root_a}", app.url))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = app
        .post(
            "/api/search",
            json!({"query":"蔬菜","mode":"vector","root_ids":[root_a]}),
        )
        .await;
    assert!(response["results"].as_array().unwrap().is_empty());
    assert_eq!(app.get("/api/status").await["documents"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn responses_reasoning_is_separate_in_events_history_and_followup() {
    let models = MockModels::start().await;
    let app = Application::start().await;
    app.configure(&models).await;
    let mut config = app.get("/api/config").await;
    config["models"].as_array_mut().unwrap().push(json!({
        "id":"llm-responses",
        "name":"Responses",
        "kind":"llm",
        "protocol":"openai_responses",
        "endpoint":format!("{}/chat", models.url),
        "model":"responses-model",
        "parameters":{"reasoning":{"effort":"low"}}
    }));
    json_response(
        app.client
            .put(format!("{}/api/config", app.url))
            .json(&config)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let response = app
        .client
        .post(format!("{}/api/chat", app.url))
        .json(&json!({"message":"检索","mode":"keyword","model_id":"llm-responses","parameters":{"reasoning_effort":"xhigh"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let events = sse_events(&response.text().await.unwrap());
    assert!(events.iter().all(|(event, _)| event != "error"));
    let id = events.iter().find(|(event, _)| event == "start").unwrap().1["conversation_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let reasoning: String = events
        .iter()
        .filter(|(event, _)| event == "reasoning")
        .filter_map(|(_, value)| value["content"].as_str())
        .collect();
    let content: String = events
        .iter()
        .filter(|(event, _)| event == "delta")
        .filter_map(|(_, value)| value["content"].as_str())
        .collect();
    assert_eq!(reasoning, "核对检索范围");
    assert_eq!(content, "正式检索回答");
    let history = app.get(&format!("/api/conversations/{id}")).await;
    assert_eq!(history["messages"][1]["reasoning"], reasoning);
    assert_eq!(history["messages"][1]["content"], content);
    let response = app
        .client
        .post(format!("{}/api/chat", app.url))
        .json(&json!({"conversation_id":id,"message":"继续检索","mode":"keyword","model_id":"llm-responses","parameters":{"reasoning_effort":"none"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let events = sse_events(&response.text().await.unwrap());
    assert!(events.iter().any(|(event, _)| event == "done"));
    assert!(events.iter().all(|(event, _)| event != "error"));
    let calls = models.requests.chats.lock().unwrap();
    assert_eq!(
        calls[0]["reasoning"],
        json!({"effort":"xhigh","summary":"auto"})
    );
    assert_eq!(calls[1]["reasoning"], json!({"effort":"none"}));
    assert_eq!(calls[1]["input"][2]["content"], "正式检索回答");
    assert!(!calls[1]["input"].to_string().contains("核对检索范围"));
}

#[tokio::test]
async fn invalid_chat_scope_does_not_create_or_modify_conversations() {
    let models = MockModels::start().await;
    let app = Application::start().await;
    app.configure(&models).await;
    let conversation = app
        .post(
            "/api/conversations",
            json!({"title": "Existing conversation"}),
        )
        .await;
    let id = conversation["id"].as_str().unwrap();
    let roots: Vec<String> = (0..101).map(|index| format!("root-{index}")).collect();
    for conversation_id in [None, Some(id)] {
        let response = app
            .client
            .post(format!("{}/api/chat", app.url))
            .json(&json!({
                "conversation_id": conversation_id,
                "message": "Question",
                "root_ids": roots,
                "mode": "keyword"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    let conversations = app.get("/api/conversations").await;
    assert_eq!(conversations.as_array().unwrap().len(), 1);
    let existing = app.get(&format!("/api/conversations/{id}")).await;
    assert!(existing["messages"].as_array().unwrap().is_empty());
    assert!(existing["root_ids"].as_array().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chat_stream_history_model_selection_and_abort_are_persisted() {
    let models = MockModels::start().await;
    let app = Application::start().await;
    app.configure(&models).await;
    app.add_root(
        "资料",
        &[("使用说明.md", "中文文档检索和数据库索引使用说明。")],
    )
    .await;

    let response = app
        .client
        .post(format!("{}/api/chat", app.url))
        .json(&json!({"message":"文档检索","mode":"keyword"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let events = sse_events(&response.text().await.unwrap());
    assert!(
        events.iter().all(|(event, _)| event != "error"),
        "{events:?}"
    );
    let id = events.iter().find(|(event, _)| event == "start").unwrap().1["conversation_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(events.iter().any(|(event, _)| event == "reasoning"));
    assert!(
        events
            .iter()
            .any(|(event, value)| event == "delta" && value["content"] == "已找到相关文档 [1]。")
    );
    let sources = &events
        .iter()
        .find(|(event, _)| event == "sources")
        .unwrap()
        .1["results"];
    assert_eq!(sources.as_array().unwrap().len(), 1);
    let done = &events.iter().find(|(event, _)| event == "done").unwrap().1["message"];
    assert_eq!(done["interrupted"], false);
    assert_eq!(done["reasoning"], "检索已完成");

    let response=app.client.post(format!("{}/api/chat",app.url)).json(&json!({"conversation_id":id,"message":"它有哪些限制？","model_id":"llm-alt","parameters":{"reasoning_effort":"low"}})).send().await.unwrap();
    let second = sse_events(&response.text().await.unwrap());
    assert!(
        second.iter().all(|(event, _)| event != "error"),
        "{second:?}"
    );
    let history = app.get(&format!("/api/conversations/{id}")).await;
    assert_eq!(history["messages"].as_array().unwrap().len(), 4);
    assert_eq!(history["messages"][1]["content"], "已找到相关文档 [1]。");
    assert_eq!(history["messages"][1]["sources"][0]["title"], "使用说明.md");
    {
        let calls = models.requests.chats.lock().unwrap();
        assert_eq!(calls[1]["model"], "alternate-model");
        assert_eq!(calls[1]["reasoning_effort"], "low");
        assert_eq!(calls[1]["messages"].as_array().unwrap().len(), 4);
        assert_eq!(calls[1]["messages"][2]["content"], "已找到相关文档 [1]。");
        assert!(
            calls[1]["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("使用说明.md")
        );
    }
    let long_message = format!("文档检索 {}", "a".repeat(9000));
    let response = app
        .client
        .post(format!("{}/api/chat", app.url))
        .json(&json!({"message":long_message,"mode":"keyword"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let events = sse_events(&response.text().await.unwrap());
    assert!(
        events.iter().all(|(event, _)| event != "error"),
        "长消息检索失败：{events:?}"
    );
    assert!(events.iter().any(|(event, _)| event == "done"));
    assert_eq!(
        models.requests.chats.lock().unwrap().last().unwrap()["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"],
        long_message
    );

    let slow = app
        .post("/api/conversations", json!({"title":"中断测试"}))
        .await;
    let slow_id = slow["id"].as_str().unwrap();
    let response=app.client.post(format!("{}/api/chat",app.url)).json(&json!({"conversation_id":slow_id,"message":"检索说明","model_id":"llm-slow","mode":"keyword"})).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.bytes_stream();
    let mut content = Vec::new();
    loop {
        let bytes = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        content.extend_from_slice(&bytes);
        if String::from_utf8_lossy(&content).contains("partial answer") {
            break;
        }
    }
    let conflict = app
        .client
        .post(format!("{}/api/chat", app.url))
        .json(&json!({"conversation_id":slow_id,"message":"另一条消息","model_id":"llm"}))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let deletion = app
        .client
        .delete(format!("{}/api/conversations/{slow_id}", app.url))
        .send()
        .await
        .unwrap();
    assert_eq!(deletion.status(), StatusCode::CONFLICT);
    drop(stream);
    let started = Instant::now();
    loop {
        let conversation = app.get(&format!("/api/conversations/{slow_id}")).await;
        if conversation["messages"].as_array().unwrap().len() == 2 {
            assert_eq!(conversation["messages"][1]["content"], "partial answer");
            assert_eq!(conversation["messages"][1]["interrupted"], true);
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "未保存中断回答：{conversation}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let deletion = app
        .client
        .delete(format!("{}/api/conversations/{slow_id}", app.url))
        .send()
        .await
        .unwrap();
    assert_eq!(deletion.status(), StatusCode::NO_CONTENT);
    let deleted = app
        .client
        .get(format!("{}/api/conversations/{slow_id}", app.url))
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::NOT_FOUND);
    let started = Instant::now();
    while models.requests.active_slow.load(Ordering::SeqCst) != 0 {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "上游生成请求未取消"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn completed_answer_releases_the_conversation_before_stream_cleanup() {
    let models = MockModels::start().await;
    let app = Application::start().await;
    app.configure(&models).await;
    let conversation = app
        .post("/api/conversations", json!({"title":"连续生成"}))
        .await;
    let id = conversation["id"].as_str().unwrap();
    let response = app
        .client
        .post(format!("{}/api/chat", app.url))
        .json(&json!({"conversation_id":id,"message":"检索资料","mode":"keyword"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut completed_stream = response.bytes_stream();
    let mut bytes = Vec::new();
    loop {
        let chunk = tokio::time::timeout(Duration::from_secs(5), completed_stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        bytes.extend_from_slice(&chunk);
        if let Ok(text) = std::str::from_utf8(&bytes)
            && let Some(end) = text.rfind("\n\n")
            && sse_events(&text[..end + 2])
                .iter()
                .any(|(name, _)| name == "done")
        {
            break;
        }
    }
    let response = app.client.post(format!("{}/api/chat", app.url))
        .json(&json!({"conversation_id":id,"message":"继续说明","model_id":"llm-slow","mode":"keyword"}))
        .send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut active_stream = response.bytes_stream();
    let mut bytes = Vec::new();
    loop {
        let chunk = tokio::time::timeout(Duration::from_secs(5), active_stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        bytes.extend_from_slice(&chunk);
        if String::from_utf8_lossy(&bytes).contains("partial answer") {
            break;
        }
    }
    drop(completed_stream);
    let overlapping = app
        .client
        .post(format!("{}/api/chat", app.url))
        .json(&json!({"conversation_id":id,"message":"再次生成","mode":"keyword"}))
        .send()
        .await
        .unwrap();
    assert_eq!(overlapping.status(), StatusCode::CONFLICT);
    let deletion = app
        .client
        .delete(format!("{}/api/conversations/{id}", app.url))
        .send()
        .await
        .unwrap();
    assert_eq!(deletion.status(), StatusCode::CONFLICT);
    drop(active_stream);
    let started = Instant::now();
    loop {
        let conversation = app.get(&format!("/api/conversations/{id}")).await;
        if conversation["messages"].as_array().unwrap().len() == 4 {
            assert_eq!(conversation["messages"][3]["content"], "partial answer");
            assert_eq!(conversation["messages"][3]["interrupted"], true);
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "中断回答未保存：{conversation}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let deletion = app
        .client
        .delete(format!("{}/api/conversations/{id}", app.url))
        .send()
        .await
        .unwrap();
    assert_eq!(deletion.status(), StatusCode::NO_CONTENT);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upstream_truncation_and_server_shutdown_preserve_partial_answers() {
    let models = MockModels::start().await;
    let app = Application::start().await;
    app.configure(&models).await;
    let mut config = app.get("/api/config").await;
    config["models"].as_array_mut().unwrap().push(json!({
        "id":"llm-limited", "name":"限额测试", "kind":"llm", "protocol":"openai_chat",
        "endpoint":format!("{}/chat",models.url), "model":"limited-model"
    }));
    json_response(
        app.client
            .put(format!("{}/api/config", app.url))
            .json(&config)
            .send()
            .await
            .unwrap(),
    )
    .await;

    let response = app
        .client
        .post(format!("{}/api/chat", app.url))
        .json(&json!({"message":"总结文档", "model_id":"llm-limited", "mode":"keyword"}))
        .send()
        .await
        .unwrap();
    let events = sse_events(&response.text().await.unwrap());
    assert!(events.iter().any(|(name, _)| name == "error"));
    let done = &events.iter().find(|(name, _)| name == "done").unwrap().1["message"];
    assert_eq!(done["content"], "已生成的部分回答");
    assert_eq!(done["interrupted"], true);
    let id = events.iter().find(|(name, _)| name == "start").unwrap().1["conversation_id"]
        .as_str()
        .unwrap();
    let saved = app.get(&format!("/api/conversations/{id}")).await;
    assert_eq!(saved["messages"][1]["content"], "已生成的部分回答");
    assert_eq!(saved["messages"][1]["interrupted"], true);

    let response = app.client.post(format!("{}/api/chat", app.url))
        .json(&json!({"conversation_id":id, "message":"继续说明", "model_id":"llm", "mode":"keyword"}))
        .send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let events = sse_events(&response.text().await.unwrap());
    assert!(events.iter().all(|(name, _)| name != "error"));
    assert_eq!(
        app.get(&format!("/api/conversations/{id}")).await["messages"]
            .as_array()
            .unwrap()
            .len(),
        4
    );

    let response = app
        .client
        .post(format!("{}/api/chat", app.url))
        .json(&json!({"message":"总结资料", "model_id":"llm-slow", "mode":"keyword"}))
        .send()
        .await
        .unwrap();
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    loop {
        let chunk = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        bytes.extend_from_slice(&chunk);
        if String::from_utf8_lossy(&bytes).contains("partial answer") {
            break;
        }
    }
    app.state.shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(chunk) = stream.next().await {
            bytes.extend_from_slice(&chunk.unwrap());
        }
    })
    .await
    .expect("关闭服务后对话流未结束");
    let events = sse_events(std::str::from_utf8(&bytes).unwrap());
    let done = &events.iter().find(|(name, _)| name == "done").unwrap().1["message"];
    assert_eq!(done["content"], "partial answer");
    assert_eq!(done["interrupted"], true);
    let id = events.iter().find(|(name, _)| name == "start").unwrap().1["conversation_id"]
        .as_str()
        .unwrap();
    let saved = app.get(&format!("/api/conversations/{id}")).await;
    assert_eq!(saved["messages"][1]["content"], "partial answer");
    assert_eq!(saved["messages"][1]["interrupted"], true);
    tokio::time::timeout(Duration::from_secs(5), async {
        while models.requests.active_slow.load(Ordering::SeqCst) != 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("关闭服务后上游流未取消");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hybrid_search_recovers_from_provider_failures_and_mcp_matches_api_status() {
    let models = MockModels::start().await;
    let app = Application::start().await;
    app.configure(&models).await;
    app.add_root(
        "检索资料",
        &[("文档.txt", "数据库文档的中文全文检索说明。")],
    )
    .await;
    app.wait_embeddings(1).await;
    models
        .requests
        .fail_embeddings
        .store(true, Ordering::SeqCst);
    models.requests.fail_rerank.store(true, Ordering::SeqCst);
    let result = app
        .post(
            "/api/search",
            json!({"query":"数据库文档", "mode":"hybrid", "rerank":true}),
        )
        .await;
    assert_eq!(result["results"].as_array().unwrap().len(), 1);
    assert_eq!(result["warnings"].as_array().unwrap().len(), 2);
    assert!(!result.to_string().contains("upstream-private-details"));
    assert!(!result.to_string().contains("provider-secret"));
    let vector = app
        .client
        .post(format!("{}/api/search", app.url))
        .json(&json!({"query":"数据库文档", "mode":"vector"}))
        .send()
        .await
        .unwrap();
    assert_eq!(vector.status(), StatusCode::BAD_REQUEST);

    models
        .requests
        .fail_embeddings
        .store(false, Ordering::SeqCst);
    models.requests.fail_rerank.store(false, Ordering::SeqCst);
    let result = app
        .post(
            "/api/search",
            json!({"query":"数据库文档", "mode":"hybrid", "rerank":true}),
        )
        .await;
    assert_eq!(result["results"].as_array().unwrap().len(), 1);
    assert!(result["warnings"].as_array().unwrap().is_empty());
    assert!(result["results"][0]["vector_score"].is_number());
    assert!(result["results"][0]["rerank_score"].is_number());

    let mut config = app.get("/api/config").await;
    config["rag"]["embedding_model_id"] = Value::Null;
    json_response(
        app.client
            .put(format!("{}/api/config", app.url))
            .json(&config)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let status = app.get("/api/status").await;
    let mcp = mcp_request(
        &app,
        1,
        "tools/call",
        json!({"name":"get_index_status", "arguments":{}}),
    )
    .await;
    assert_eq!(status["embedded_chunks"], 0);
    for field in [
        "version",
        "documents",
        "chunks",
        "embedded_chunks",
        "embedding_pending",
        "embedding_running",
        "embedding_rebuilding",
    ] {
        assert_eq!(mcp["structuredContent"][field], status[field], "{field}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn access_controls_config_secrets_and_missing_models() {
    let models = MockModels::start().await;
    let app = Application::start().await;
    let public = Client::new();
    assert_eq!(
        public
            .get(format!("{}/api/status", app.url))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.client
            .get(format!("{}/api/status", app.url))
            .header("Origin", "https://untrusted.example")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.client
            .get(format!("{}/api/status", app.url))
            .header("Host", "untrusted.example")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.client
            .get(format!("{}/api/status", app.url))
            .header("Origin", &app.url)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        public
            .post(format!("{}/mcp", app.url))
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let missing = app
        .client
        .post(format!("{}/api/chat", app.url))
        .json(&json!({"message":"查找文件"}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    assert!(
        missing.json::<Value>().await.unwrap()["error"]
            .as_str()
            .unwrap()
            .contains("模型")
    );
    assert!(
        app.get("/api/conversations")
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    let vector = app
        .client
        .post(format!("{}/api/search", app.url))
        .json(&json!({"query":"中文","mode":"vector"}))
        .send()
        .await
        .unwrap();
    assert_eq!(vector.status(), StatusCode::BAD_REQUEST);
    let hybrid = app
        .post("/api/search", json!({"query":"中文","mode":"hybrid"}))
        .await;
    assert!(!hybrid["warnings"].as_array().unwrap().is_empty());

    app.configure(&models).await;
    let mut config = app.get("/api/config").await;
    assert_eq!(config["models"][0]["api_key"], "");
    assert_eq!(config["models"][0]["has_api_key"], true);
    config["models"][0]["headers"] = json!({"X-Private-Token":"header-secret"});
    let saved = json_response(
        app.client
            .put(format!("{}/api/config", app.url))
            .json(&config)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        saved["models"][0]["headers"]["X-Private-Token"],
        "__SAVED_SECRET__"
    );
    assert!(!saved.to_string().contains("header-secret"));
    json_response(
        app.client
            .put(format!("{}/api/config", app.url))
            .json(&saved)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let success = app
        .post("/api/providers/test", json!({"id":"embedding"}))
        .await;
    assert_eq!(success["ok"], true);
    assert_eq!(app.state.config.get().models[0].api_key, "provider-secret");
    assert_eq!(
        app.state.config.get().models[0].headers["X-Private-Token"],
        "header-secret"
    );
    let mut invalid = app.get("/api/config").await;
    invalid["rag"]["chunk_overlap"] = invalid["rag"]["chunk_size"].clone();
    let rejected = app
        .client
        .put(format!("{}/api/config", app.url))
        .json(&invalid)
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    assert_eq!(app.get("/api/config").await["rag"]["chunk_overlap"], 150);
    let mut cleared = app.get("/api/config").await;
    cleared["models"][0]["clear_api_key"] = json!(true);
    let cleared = json_response(
        app.client
            .put(format!("{}/api/config", app.url))
            .json(&cleared)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(cleared["models"][0]["has_api_key"], false);
    assert!(app.state.config.get().models[0].api_key.is_empty());
}

async fn mcp_request(app: &Application, id: u64, method: &str, params: Value) -> Value {
    let response = app
        .client
        .post(format!("{}/mcp", app.url))
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", "2025-11-25")
        .json(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert!(status.is_success(), "MCP HTTP {status}: {text}");
    let body: Value = serde_json::from_str(&text).unwrap_or_else(|_| {
        text.lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .find_map(|line| serde_json::from_str(line.trim()).ok())
            .unwrap_or_else(|| panic!("MCP未返回JSON：{text}"))
    });
    assert!(body.get("error").is_none(), "MCP错误：{body}");
    assert_eq!(body["id"], id);
    body["result"].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_http_lists_searches_and_reads_indexed_documents() {
    let app = Application::start().await;
    let (root_id, _) = app
        .add_root(
            "MCP资料",
            &[(
                "中文资料.txt",
                "全文检索中文分词，文档检索返回文件路径和内容。",
            )],
        )
        .await;
    let initialized=mcp_request(&app,1,"initialize",json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"integration-tests","version":"1.0"}})).await;
    assert_eq!(initialized["protocolVersion"], "2025-11-25");
    let tools = mcp_request(&app, 2, "tools/list", json!({})).await;
    let names = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    for name in [
        "search_documents",
        "read_document",
        "list_libraries",
        "get_index_status",
    ] {
        assert!(names.contains(&name), "缺少{name}");
    }
    let libraries = mcp_request(
        &app,
        3,
        "tools/call",
        json!({"name":"list_libraries","arguments":{}}),
    )
    .await;
    assert_eq!(
        libraries["structuredContent"]["libraries"][0]["id"],
        root_id
    );
    let search=mcp_request(&app,4,"tools/call",json!({"name":"search_documents","arguments":{"query":"中文分词","mode":"keyword","root_ids":[root_id]}})).await;
    assert_ne!(search["isError"], true, "{search}");
    let hits = search["structuredContent"]["results"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    let read=mcp_request(&app,5,"tools/call",json!({"name":"read_document","arguments":{"document_id":hits[0]["document_id"],"offset":2,"limit":4}})).await;
    assert_eq!(read["structuredContent"]["content"], "检索中文");
    assert_eq!(read["structuredContent"]["offset"], 2);
    assert_eq!(
        read["structuredContent"]["total_characters"],
        "全文检索中文分词，文档检索返回文件路径和内容。"
            .chars()
            .count()
    );
    assert_eq!(read["structuredContent"]["next_offset"], 6);
    let status = mcp_request(
        &app,
        6,
        "tools/call",
        json!({"name":"get_index_status","arguments":{}}),
    )
    .await;
    assert_eq!(status["structuredContent"]["documents"], 1);
    let invalid = mcp_request(
        &app,
        7,
        "tools/call",
        json!({"name":"read_document","arguments":{"document_id":"missing-document"}}),
    )
    .await;
    assert_eq!(invalid["isError"], true);
    assert!(Path::new(hits[0]["path"].as_str().unwrap()).is_file());

    let metadata = json!({
        "io.modelcontextprotocol/protocolVersion":"2026-07-28",
        "io.modelcontextprotocol/clientInfo":{"name":"integration-tests","version":"1.0"},
        "io.modelcontextprotocol/clientCapabilities":{}
    });
    let modern = app.client.post(format!("{}/mcp",app.url))
        .header("Accept","application/json, text/event-stream")
        .header("MCP-Protocol-Version","2026-07-28")
        .header("Mcp-Method","tools/call")
        .header("Mcp-Name","search_documents")
        .json(&json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{
            "name":"search_documents", "arguments":{"query":"中文分词","mode":"keyword"}, "_meta":metadata
        }}))
        .send().await.unwrap();
    let modern = json_response(modern).await;
    assert!(modern.get("error").is_none(), "{modern}");
    assert_eq!(
        modern["result"]["structuredContent"]["results"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn official_mcp_client_searches_and_reads_with_both_protocol_versions() {
    use rmcp::{
        model::{
            CallToolRequestParams, ClientCapabilities, ClientConfig, Implementation,
            ProtocolVersion,
        },
        service::{ClientLifecycleMode, ClientServiceExt},
        transport::{
            StreamableHttpClientTransport,
            streamable_http_client::StreamableHttpClientTransportConfig,
        },
    };
    let app = Application::start().await;
    app.add_root("SDK资料", &[("说明.txt", "中文🙂文件检索与分页读取。")])
        .await;
    for version in [ProtocolVersion::V_2025_11_25, ProtocolVersion::V_2026_07_28] {
        let transport = StreamableHttpClientTransport::from_config(
            StreamableHttpClientTransportConfig::with_uri(format!("{}/mcp", app.url))
                .auth_header(TOKEN),
        );
        let lifecycle = if version == ProtocolVersion::V_2025_11_25 {
            ClientLifecycleMode::Initialize
        } else {
            ClientLifecycleMode::Discover {
                preferred_versions: vec![version.clone()],
            }
        };
        let client = tokio::time::timeout(
            Duration::from_secs(10),
            ClientConfig::new(
                ClientCapabilities::default(),
                Implementation::new("document-indexer-integration", "1.0"),
            )
            .with_protocol_version(version.clone())
            .serve_with_lifecycle(transport, lifecycle),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(client.peer_info().unwrap().protocol_version, version);
        let tools = client.list_all_tools().await.unwrap();
        assert_eq!(tools.len(), 4);
        assert!(tools.iter().any(|tool| tool.name == "search_documents"));
        let search = client
            .call_tool(
                CallToolRequestParams::new("search_documents").with_arguments(
                    json!({"query":"文件检索", "mode":"keyword"})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await
            .unwrap();
        assert_ne!(search.is_error, Some(true));
        let structured = search.structured_content.as_ref().unwrap();
        let hits = structured["results"].as_array().unwrap();
        assert_eq!(hits.len(), 1);
        let serialized = serde_json::to_value(&search).unwrap();
        let text_result: Value =
            serde_json::from_str(serialized["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(&text_result, structured);
        let read = client
            .call_tool(
                CallToolRequestParams::new("read_document").with_arguments(
                    json!({"document_id":hits[0]["document_id"], "offset":2, "limit":3})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await
            .unwrap();
        let document = read.structured_content.unwrap();
        assert_eq!(document["content"], "🙂文件");
        assert_eq!(document["offset"], 2);
        assert_eq!(document["next_offset"], 5);
        let missing = client
            .call_tool(
                CallToolRequestParams::new("read_document").with_arguments(
                    json!({"document_id":"missing-document"})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await
            .unwrap();
        assert_eq!(missing.is_error, Some(true));
        tokio::time::timeout(Duration::from_secs(5), client.cancel())
            .await
            .unwrap()
            .unwrap();
    }
}

async fn stdio_rpc(
    stdin: &mut ChildStdin,
    stdout: &mut Lines<BufReader<ChildStdout>>,
    id: u64,
    method: &str,
    params: Value,
) -> Value {
    let message = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
    stdin
        .write_all(format!("{message}\n").as_bytes())
        .await
        .unwrap();
    stdin.flush().await.unwrap();
    loop {
        let line = tokio::time::timeout(Duration::from_secs(10), stdout.next_line())
            .await
            .expect("MCP stdio 未及时返回响应")
            .unwrap()
            .expect("MCP 子进程提前退出");
        let response: Value = serde_json::from_str(&line)
            .unwrap_or_else(|error| panic!("stdout 包含协议以外的内容：{error}: {line}"));
        assert_eq!(response["jsonrpc"], "2.0");
        if response.get("id").is_none() {
            assert!(
                response["method"]
                    .as_str()
                    .is_some_and(|method| method.starts_with("notifications/")),
                "{response}"
            );
            continue;
        }
        assert_eq!(response["id"], id, "{response}");
        assert!(
            response.get("error").is_none(),
            "MCP stdio 错误：{response}"
        );
        return response["result"].clone();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_stdio_subprocess_uses_only_json_rpc_and_exits_on_eof() {
    let app = Application::start().await;
    app.add_root(
        "stdio资料",
        &[("资料.txt", "中文全文索引与跨应用文件检索。")],
    )
    .await;
    let mut child = Command::new(env!("CARGO_BIN_EXE_document-indexer"))
        .arg("mcp")
        .arg("--server-url")
        .arg(&app.url)
        .env("DOCUMENT_INDEXER_TOKEN", TOKEN)
        .env("RUST_LOG", "document_indexer=debug,rmcp=debug")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut stderr = child.stderr.take().unwrap();
    let diagnostics = tokio::spawn(async move {
        let mut text = String::new();
        stderr.read_to_string(&mut text).await.unwrap();
        text
    });

    let initialized = stdio_rpc(
        &mut stdin,
        &mut stdout,
        1,
        "initialize",
        json!({
            "protocolVersion":"2025-11-25","capabilities":{},
            "clientInfo":{"name":"stdio-integration-tests","version":"1.0"}
        }),
    )
    .await;
    assert_eq!(initialized["protocolVersion"], "2025-11-25");
    stdin
        .write_all(
            b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\",\"params\":{}}\n",
        )
        .await
        .unwrap();
    stdin.flush().await.unwrap();
    let tools = stdio_rpc(&mut stdin, &mut stdout, 2, "tools/list", json!({})).await;
    assert!(
        tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "search_documents")
    );
    let search = stdio_rpc(
        &mut stdin,
        &mut stdout,
        3,
        "tools/call",
        json!({
            "name":"search_documents","arguments":{"query":"中文全文索引","mode":"keyword"}
        }),
    )
    .await;
    assert_ne!(search["isError"], true, "{search}");
    let hits = search["structuredContent"]["results"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["title"], "资料.txt");
    let read = stdio_rpc(
        &mut stdin,
        &mut stdout,
        4,
        "tools/call",
        json!({
            "name":"read_document","arguments":{"document_id":hits[0]["document_id"],"limit":500}
        }),
    )
    .await;
    assert_eq!(
        read["structuredContent"]["content"],
        "中文全文索引与跨应用文件检索。"
    );
    assert_eq!(read["structuredContent"]["offset"], 0);
    assert_eq!(
        read["structuredContent"]["total_characters"],
        "中文全文索引与跨应用文件检索。".chars().count()
    );
    assert_eq!(read["structuredContent"]["next_offset"], Value::Null);
    let page=stdio_rpc(&mut stdin,&mut stdout,5,"tools/call",json!({
        "name":"read_document","arguments":{"document_id":hits[0]["document_id"],"offset":3,"limit":5}
    })).await;
    assert_eq!(page["structuredContent"]["content"], "文索引与跨");
    assert_eq!(page["structuredContent"]["offset"], 3);
    assert_eq!(page["structuredContent"]["next_offset"], 8);
    assert_eq!(
        page["structuredContent"]["total_characters"],
        read["structuredContent"]["total_characters"]
    );

    stdin.shutdown().await.unwrap();
    drop(stdin);
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(line) = stdout.next_line().await.unwrap() {
            let value: Value =
                serde_json::from_str(&line).expect("stdout 必须仅包含 JSON-RPC 消息");
            assert_eq!(value["jsonrpc"], "2.0");
        }
    })
    .await
    .expect("MCP 子进程在 stdin 关闭后未结束 stdout");
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("MCP 子进程未退出")
        .unwrap();
    let diagnostics = diagnostics.await.unwrap();
    assert!(
        status.success(),
        "MCP 子进程退出异常：{status}，stderr：{diagnostics}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn document_http_pagination_preserves_unicode_and_validates_bounds() {
    let app = Application::start().await;
    let content = format!("分页测试\n{}", "中文🙂资料🔎检索。".repeat(10_000));
    let total = content.chars().count();
    assert_eq!(total, 90_005);
    let (root_id, _) = app
        .add_root("分页资料", &[("分页资料.txt", content.as_str())])
        .await;
    let search = app
        .post(
            "/api/search",
            json!({"query":"分页测试","mode":"keyword","root_ids":[root_id]}),
        )
        .await;
    let id = search["results"][0]["document_id"].as_str().unwrap();
    let base = format!("/api/documents/{id}");
    let first = app.get(&base).await;
    assert_eq!(first["id"], id);
    assert_eq!(first["root_id"], root_id);
    assert_eq!(first["title"], "分页资料.txt");
    assert!(first.get("document").is_none());
    assert_eq!(first["offset"], 0);
    assert_eq!(first["total_characters"], total);
    assert_eq!(first["next_offset"], 50_000);
    assert_eq!(first["content"].as_str().unwrap().chars().count(), 50_000);
    assert_eq!(
        first["content"],
        content.chars().take(50_000).collect::<String>()
    );
    let emoji = app.get(&format!("{base}?offset=7&limit=1")).await;
    assert_eq!(emoji["content"], "🙂");
    assert_eq!(emoji["offset"], 7);
    assert_eq!(emoji["next_offset"], 8);

    let mut assembled = String::new();
    let mut offset = 0;
    loop {
        let page = app
            .get(&format!("{base}?offset={offset}&limit=12347"))
            .await;
        assert_eq!(page["id"], id);
        assert_eq!(page["offset"], offset);
        assert_eq!(page["total_characters"], total);
        let text = page["content"].as_str().unwrap();
        assert!(text.chars().count() <= 12347);
        assembled.push_str(text);
        match page["next_offset"].as_u64() {
            Some(next) => {
                assert_eq!(next as usize, offset + text.chars().count());
                offset = next as usize;
            }
            None => break,
        }
    }
    assert_eq!(assembled, content);
    let full = app.get(&format!("{base}?offset=0&limit=100000")).await;
    assert_eq!(full["content"], content);
    assert_eq!(full["next_offset"], Value::Null);
    let last = app
        .get(&format!("{base}?offset={}&limit=100", total - 1))
        .await;
    assert_eq!(last["content"], "。");
    assert_eq!(last["next_offset"], Value::Null);
    for offset in [total, total + 100, 32 * 1024 * 1024] {
        let page = app.get(&format!("{base}?offset={offset}&limit=10")).await;
        assert_eq!(page["content"], "");
        assert_eq!(page["offset"], offset);
        assert_eq!(page["total_characters"], total);
        assert_eq!(page["next_offset"], Value::Null);
    }
    for query in ["limit=0", "limit=100001", "offset=-1", "offset=33554433"] {
        let response = app
            .client
            .get(format!("{}{base}?{query}", app.url))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
    }
}

#[tokio::test]
async fn browse_directories_returns_sorted_pages_and_validates_limits() {
    let app = Application::start().await;
    let path = app.directory.path().join("browse");
    fs::create_dir(&path).unwrap();
    for name in ["zulu", "alpha", "middle", "beta", "gamma", ".hidden"] {
        fs::create_dir(path.join(name)).unwrap();
    }
    fs::write(path.join("file.txt"), "not a directory").unwrap();
    let path = path.to_str().unwrap();

    for (offset, names, next) in [
        ("0", json!(["alpha", "beta"]), json!(2)),
        ("2", json!(["gamma", "middle"]), json!(4)),
        ("4", json!(["zulu"]), Value::Null),
        ("6", json!([]), Value::Null),
    ] {
        let result = json_response(
            app.client
                .get(format!("{}/api/browse", app.url))
                .query(&[("path", path), ("offset", offset), ("limit", "2")])
                .send()
                .await
                .unwrap(),
        )
        .await;
        let listed: Vec<_> = result["directories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["name"].clone())
            .collect();
        assert_eq!(json!(listed), names);
        assert_eq!(result["total"], json!(5));
        assert_eq!(result["next_offset"], next);
    }

    for limit in ["0", "2001"] {
        let response = app
            .client
            .get(format!("{}/api/browse", app.url))
            .query(&[("path", path), ("limit", limit)])
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
