use axum::{Json, Router, extract::State, response::IntoResponse, routing::post};
use document_indexer::app::{AppState, router};
use reqwest::{Client, Response, StatusCode};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{net::TcpListener, task::JoinHandle, time::Instant};

const QUERY: &str = "目录检索";

#[derive(Default)]
struct ModelRequests {
    chats: Mutex<Vec<Value>>,
}

async fn embeddings(Json(body): Json<Value>) -> Json<Value> {
    let data = body["input"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let text = text.as_str().unwrap();
            let vector = if text == QUERY || text.contains("OUTSIDE_BOOST") {
                vec![1.0, 0.0]
            } else {
                vec![0.6, 0.8]
            };
            json!({"index":index,"embedding":vector})
        })
        .collect::<Vec<_>>();
    Json(json!({"data":data}))
}

async fn chat(
    State(requests): State<Arc<ModelRequests>>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    requests.chats.lock().unwrap().push(body);
    (
        [("content-type", "text/event-stream")],
        "data: {\"choices\":[{\"delta\":{\"content\":\"已检索当前范围 [1]。\"}}]}\n\ndata: [DONE]\n\n",
    )
}

struct Library {
    id: String,
    path: PathBuf,
    display_path: String,
}

struct Application {
    state: Arc<AppState>,
    client: Client,
    url: String,
    requests: Arc<ModelRequests>,
    app_task: JoinHandle<()>,
    model_task: JoinHandle<()>,
    directory: TempDir,
}

impl Application {
    async fn start() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let requests = Arc::new(ModelRequests::default());
        let model_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model_url = format!("http://{}", model_listener.local_addr().unwrap());
        let models = Router::new()
            .route("/embeddings", post(embeddings))
            .route("/chat", post(chat))
            .with_state(requests.clone());
        let model_task = tokio::spawn(async move {
            axum::serve(model_listener, models).await.unwrap();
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
        state.start_embedding_worker();
        let app = router(state.clone());
        let app_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap();
        let application = Self {
            state,
            client,
            url,
            requests,
            app_task,
            model_task,
            directory,
        };
        let mut config = application.get("/api/config").await;
        config["models"] = json!([
            {"id":"embedding","name":"目录测试嵌入","kind":"embedding","protocol":"openai_embeddings","model":"embedding","endpoint":format!("{model_url}/embeddings")},
            {"id":"llm","name":"目录测试对话","kind":"llm","protocol":"openai_chat","model":"chat","endpoint":format!("{model_url}/chat")}
        ]);
        config["default_llm_id"] = json!("llm");
        config["rag"]["embedding_model_id"] = json!("embedding");
        config["rag"]["default_mode"] = json!("keyword");
        config["rag"]["chunk_size"] = json!(4096);
        config["rag"]["chunk_overlap"] = json!(0);
        config["indexing"]["debounce_ms"] = json!(100);
        config["indexing"]["poll_interval_secs"] = json!(5);
        json_response(
            application
                .client
                .put(format!("{}/api/config", application.url))
                .json(&config)
                .send()
                .await
                .unwrap(),
        )
        .await;
        application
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

    async fn add_library(&self, name: &str, outside_files: usize) -> Library {
        let path = self.directory.path().join(name);
        for (relative, marker) in [
            ("a.md", "ROOT_FILE"),
            ("sub/a.md", "SUB_FILE"),
            ("sub/deep/a.md", "DEEP_FILE"),
            ("submarine/a.md", "PREFIX_FILE"),
        ] {
            write_file(
                &path.join(relative),
                &format!(
                    "{QUERY} {marker} 中文🙂资料。 {}",
                    "普通资料内容。".repeat(100)
                ),
            );
        }
        for index in 0..outside_files {
            write_file(
                &path.join(format!("outside/high-{index:03}.txt")),
                &format!("OUTSIDE_BOOST {}", format!("{QUERY} ").repeat(12)),
            );
        }
        let result = self
            .post("/api/roots", json!({"path":path,"name":name,"watch":true}))
            .await;
        let library = Library {
            id: result["id"].as_str().unwrap().into(),
            path,
            display_path: result["path"].as_str().unwrap().replace('\\', "/"),
        };
        let started = Instant::now();
        loop {
            let roots = self.get("/api/roots").await;
            if roots.as_array().unwrap().iter().any(|root| {
                root["id"] == library.id
                    && root["status"] == "ready"
                    && root["file_count"] == outside_files + 4
            }) {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "目录索引未完成：{roots}"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        library
    }

    async fn wait_embeddings(&self, count: u64) {
        let started = Instant::now();
        loop {
            let status = self.get("/api/status").await;
            if status["embedded_chunks"].as_u64().unwrap() >= count {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "向量索引未完成：{status}"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    async fn entries(&self, id: &str, path: &str, offset: usize, limit: usize) -> Value {
        json_response(
            self.client
                .get(format!("{}/api/roots/{id}/entries", self.url))
                .query(&[
                    ("path", path.to_string()),
                    ("offset", offset.to_string()),
                    ("limit", limit.to_string()),
                ])
                .send()
                .await
                .unwrap(),
        )
        .await
    }

    async fn search(&self, mode: &str, scope: Value, extra: Value) -> Value {
        let mut request = json!({"query":QUERY,"mode":mode,"directory":scope,"top_k":50});
        request
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let response = self.post("/api/search", request).await;
        assert!(
            response["warnings"].as_array().unwrap().is_empty(),
            "{mode}: {response}"
        );
        response
    }

    async fn mcp(&self, name: &str, arguments: Value) -> Value {
        let value = json_response(self.client.post(format!("{}/mcp", self.url))
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2025-11-25")
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}))
            .send().await.unwrap()).await;
        assert!(value.get("error").is_none(), "{value}");
        value["result"].clone()
    }
}

impl Drop for Application {
    fn drop(&mut self) {
        self.state.shutdown.cancel();
        self.app_task.abort();
        self.model_task.abort();
    }
}

fn write_file(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

async fn json_response(response: Response) -> Value {
    let status = response.status();
    let text = response.text().await.unwrap();
    assert!(status.is_success(), "HTTP {status}: {text}");
    serde_json::from_str(&text).unwrap()
}

fn relative_hits(result: &Value, library: &Library) -> BTreeSet<String> {
    let prefix = format!("{}/", library.display_path.trim_end_matches('/'));
    result["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| {
            assert_eq!(hit["root_id"], library.id);
            hit["path"]
                .as_str()
                .unwrap()
                .replace('\\', "/")
                .strip_prefix(&prefix)
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn expected_paths(paths: &[&str]) -> BTreeSet<String> {
    paths.iter().map(|path| (*path).into()).collect()
}

fn sse_events(text: &str) -> Vec<(String, Value)> {
    text.split("\n\n")
        .filter_map(|block| {
            let event = block
                .lines()
                .find_map(|line| line.strip_prefix("event:"))?
                .trim()
                .to_owned();
            let data = block
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(str::trim_start)
                .collect::<Vec<_>>()
                .join("\n");
            Some((event, serde_json::from_str(&data).unwrap()))
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn directory_filters_apply_before_ranking_in_all_search_modes() {
    let app = Application::start().await;
    let library = app.add_library("library", 125).await;
    let other = app.add_library("other-library", 0).await;
    app.wait_embeddings(133).await;
    for mode in ["keyword", "vector", "hybrid"] {
        let global = app
            .search(
                mode,
                Value::Null,
                json!({"top_k":1,"root_ids":[library.id]}),
            )
            .await;
        assert!(
            global["results"][0]["text"]
                .as_str()
                .unwrap()
                .contains("OUTSIDE_BOOST"),
            "{mode}: {global}"
        );
        let direct = app
            .search(
                mode,
                json!({"root_id":library.id,"path":"sub"}),
                json!({"top_k":1}),
            )
            .await;
        assert_eq!(
            relative_hits(&direct, &library),
            expected_paths(&["sub/a.md"]),
            "{mode}"
        );
        let recursive = app
            .search(
                mode,
                json!({"root_id":library.id,"path":"sub/","recursive":true}),
                json!({}),
            )
            .await;
        assert_eq!(
            relative_hits(&recursive, &library),
            expected_paths(&["sub/a.md", "sub/deep/a.md"]),
            "{mode}"
        );
        let root = app
            .search(mode, json!({"root_id":library.id,"path":""}), json!({}))
            .await;
        assert_eq!(
            relative_hits(&root, &library),
            expected_paths(&["a.md"]),
            "{mode}"
        );
        let prefix = app
            .search(
                mode,
                json!({"root_id":library.id,"path":"submarine","recursive":true}),
                json!({}),
            )
            .await;
        assert_eq!(
            relative_hits(&prefix, &library),
            expected_paths(&["submarine/a.md"]),
            "{mode}"
        );
        let all_markdown = app
            .search(
                mode,
                json!({"root_id":library.id,"path":"","recursive":true}),
                json!({"extensions":["md"]}),
            )
            .await;
        assert_eq!(
            relative_hits(&all_markdown, &library),
            expected_paths(&["a.md", "sub/a.md", "sub/deep/a.md", "submarine/a.md"]),
            "{mode}"
        );
        let intersection = app
            .search(
                mode,
                json!({"root_id":library.id,"path":"sub","recursive":true}),
                json!({"root_ids":[other.id]}),
            )
            .await;
        assert!(
            intersection["results"].as_array().unwrap().is_empty(),
            "{mode}: {intersection}"
        );
        let extension = app
            .search(
                mode,
                json!({"root_id":library.id,"path":"sub","recursive":true}),
                json!({"extensions":["txt"]}),
            )
            .await;
        assert!(
            extension["results"].as_array().unwrap().is_empty(),
            "{mode}: {extension}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn directory_listing_paginates_and_opens_indexed_files() {
    let app = Application::start().await;
    let library = app.add_library("library", 0).await;
    fs::write(library.path.join("unindexed.bin"), [0_u8, 1, 2]).unwrap();
    fs::create_dir(library.path.join("空目录")).unwrap();
    for index in 0..205 {
        write_file(
            &library.path.join(format!("many/file-{index:03}.bin")),
            "binary",
        );
    }
    let listing = app.entries(&library.id, "", 0, 1000).await;
    assert_eq!(listing["root_id"], library.id);
    assert_eq!(listing["path"], "");
    assert!(listing["parent"].is_null());
    assert_eq!(listing["total"], 6);
    assert!(listing["next_offset"].is_null());
    let entries = listing["entries"].as_array().unwrap();
    let file = entries
        .iter()
        .find(|entry| entry["name"] == "a.md")
        .unwrap();
    assert_eq!(file["kind"], "file");
    assert_eq!(file["path"], "a.md");
    assert_eq!(file["extension"], "md");
    assert_eq!(
        file["size"].as_u64().unwrap(),
        fs::metadata(library.path.join("a.md")).unwrap().len()
    );
    assert!(Path::new(file["absolute_path"].as_str().unwrap()).is_file());
    chrono::DateTime::parse_from_rfc3339(file["modified_at"].as_str().unwrap()).unwrap();
    let document = app
        .get(&format!(
            "/api/documents/{}",
            file["document_id"].as_str().unwrap()
        ))
        .await;
    assert!(
        document["content"]
            .as_str()
            .unwrap()
            .contains("ROOT_FILE 中文🙂资料")
    );
    let unindexed = entries
        .iter()
        .find(|entry| entry["name"] == "unindexed.bin")
        .unwrap();
    assert!(unindexed["document_id"].is_null());
    assert_eq!(unindexed["size"], 3);
    let empty = entries
        .iter()
        .find(|entry| entry["name"] == "空目录")
        .unwrap();
    assert_eq!(empty["kind"], "directory");
    assert!(empty["document_id"].is_null());
    assert!(empty["size"].is_null());
    let sub = app.entries(&library.id, "sub/", 0, 1).await;
    assert_eq!(sub["path"], "sub");
    assert_eq!(sub["parent"], "");
    assert_eq!(sub["total"], 2);
    assert_eq!(sub["entries"][0]["kind"], "directory");
    assert_eq!(sub["next_offset"], 1);
    let second = app.entries(&library.id, "sub", 1, 1).await;
    assert_eq!(second["entries"][0]["path"], "sub/a.md");
    assert!(second["entries"][0]["document_id"].is_string());
    assert!(second["next_offset"].is_null());
    assert_eq!(
        app.entries(&library.id, "sub/deep", 0, 200).await["parent"],
        "sub"
    );
    let first = json_response(
        app.client
            .get(format!("{}/api/roots/{}/entries", app.url, library.id))
            .query(&[("path", "many")])
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(first["entries"].as_array().unwrap().len(), 200);
    assert_eq!(first["total"], 205);
    assert_eq!(first["next_offset"], 200);
    let last = app.entries(&library.id, "many", 200, 200).await;
    assert_eq!(last["entries"].as_array().unwrap().len(), 5);
    assert!(last["next_offset"].is_null());
    let names = first["entries"]
        .as_array()
        .unwrap()
        .iter()
        .chain(last["entries"].as_array().unwrap())
        .map(|entry| entry["path"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(names.len(), 205);
    assert!(
        app.entries(&library.id, "many", 500, 200).await["entries"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let parent = app
        .post(
            "/api/roots",
            json!({"path":app.directory.path(),"watch":false}),
        )
        .await;
    let parent = app
        .entries(parent["id"].as_str().unwrap(), "", 0, 1000)
        .await;
    assert!(
        parent["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["name"] != "data")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chat_history_and_mcp_keep_the_selected_directory_scope() {
    let app = Application::start().await;
    let library = app.add_library("library", 0).await;
    app.wait_embeddings(4).await;
    for mode in ["keyword", "vector", "hybrid"] {
        let result = app
            .mcp(
                "search_documents",
                json!({"query":QUERY,"mode":mode,"directory":{"root_id":library.id,"path":"sub"}}),
            )
            .await;
        assert_ne!(result["isError"], true, "{result}");
        assert_eq!(
            relative_hits(&result["structuredContent"], &library),
            expected_paths(&["sub/a.md"])
        );
        let result = app.mcp("search_documents", json!({"query":QUERY,"mode":mode,"directory":{"root_id":library.id,"path":"sub","recursive":true}})).await;
        assert_eq!(
            relative_hits(&result["structuredContent"], &library),
            expected_paths(&["sub/a.md", "sub/deep/a.md"])
        );
    }
    let scope = json!({"root_id":library.id,"path":"sub","recursive":false});
    let response = app
        .client
        .post(format!("{}/api/chat", app.url))
        .json(&json!({"message":QUERY,"mode":"hybrid","directory":scope}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let events = sse_events(&response.text().await.unwrap());
    assert!(events.iter().all(|(name, _)| name != "error"), "{events:?}");
    let id = events.iter().find(|(name, _)| name == "start").unwrap().1["conversation_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let sources = &events.iter().find(|(name, _)| name == "sources").unwrap().1;
    assert_eq!(
        relative_hits(sources, &library),
        expected_paths(&["sub/a.md"])
    );
    assert_eq!(
        app.get(&format!("/api/conversations/{id}")).await["directory"],
        scope
    );
    let conversations = app.get("/api/conversations").await;
    assert_eq!(
        conversations
            .as_array()
            .unwrap()
            .iter()
            .find(|conversation| conversation["id"] == id)
            .unwrap()["directory"],
        scope
    );
    let response = app
        .client
        .post(format!("{}/api/chat", app.url))
        .json(&json!({"conversation_id":id,"message":"继续说明","mode":"keyword"}))
        .send()
        .await
        .unwrap();
    let events = sse_events(&response.text().await.unwrap());
    assert!(events.iter().all(|(name, _)| name != "error"), "{events:?}");
    let sources = &events.iter().find(|(name, _)| name == "sources").unwrap().1;
    assert_eq!(
        relative_hits(sources, &library),
        expected_paths(&["sub/a.md"])
    );
    assert_eq!(
        app.get(&format!("/api/conversations/{id}")).await["directory"],
        scope
    );
    {
        let requests = app.requests.chats.lock().unwrap();
        for request in requests.iter() {
            let prompt = request["messages"][0]["content"].as_str().unwrap();
            assert!(prompt.contains("SUB_FILE"));
            for excluded in ["ROOT_FILE", "DEEP_FILE", "PREFIX_FILE"] {
                assert!(!prompt.contains(excluded));
            }
        }
    }
    let response = app
        .client
        .post(format!("{}/api/chat", app.url))
        .json(&json!({"conversation_id":id,"message":QUERY,"mode":"keyword","directory":null}))
        .send()
        .await
        .unwrap();
    let events = sse_events(&response.text().await.unwrap());
    assert!(events.iter().all(|(name, _)| name != "error"), "{events:?}");
    let sources = &events.iter().find(|(name, _)| name == "sources").unwrap().1;
    assert_eq!(
        relative_hits(sources, &library),
        expected_paths(&["a.md", "sub/a.md", "sub/deep/a.md", "submarine/a.md"])
    );
    assert!(app.get(&format!("/api/conversations/{id}")).await["directory"].is_null());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn directory_validation_and_renames_preserve_scope_boundaries() {
    let app = Application::start().await;
    let library = app.add_library("library", 0).await;
    app.wait_embeddings(4).await;
    for path in [
        "/tmp",
        "..",
        "sub/../submarine",
        "sub//deep",
        ".",
        "sub/./deep",
        "sub\\deep",
        "sub\0deep",
    ] {
        let browse = app
            .client
            .get(format!("{}/api/roots/{}/entries", app.url, library.id))
            .query(&[("path", path)])
            .send()
            .await
            .unwrap();
        assert_eq!(browse.status(), StatusCode::BAD_REQUEST, "{path:?}");
        let search = app
            .client
            .post(format!("{}/api/search", app.url))
            .json(&json!({"query":QUERY,"directory":{"root_id":library.id,"path":path}}))
            .send()
            .await
            .unwrap();
        assert_eq!(search.status(), StatusCode::BAD_REQUEST, "{path:?}");
    }
    for query in [
        json!({"path":"a.md"}),
        json!({"path":"missing"}),
        json!({"limit":0}),
        json!({"limit":1001}),
        json!({"offset":-1}),
    ] {
        let response = app
            .client
            .get(format!("{}/api/roots/{}/entries", app.url, library.id))
            .query(&query)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
    }
    let missing = app
        .client
        .get(format!("{}/api/roots/missing-root/entries", app.url))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    let missing = app
        .client
        .post(format!("{}/api/search", app.url))
        .json(&json!({"query":QUERY,"directory":{"root_id":"missing-root","path":""}}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    let invalid_chat = app
        .client
        .post(format!("{}/api/chat", app.url))
        .json(&json!({"message":QUERY,"directory":{"root_id":library.id,"path":".."}}))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid_chat.status(), StatusCode::BAD_REQUEST);
    assert!(
        app.get("/api/conversations")
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    let invalid_mcp = app
        .mcp(
            "search_documents",
            json!({"query":QUERY,"directory":{"root_id":library.id,"path":".."}}),
        )
        .await;
    assert_eq!(invalid_mcp["isError"], true);
    #[cfg(unix)]
    {
        let outside = app.directory.path().join("outside-root");
        write_file(&outside.join("secret.md"), "目录外部资料");
        std::os::unix::fs::symlink(&outside, library.path.join("escape")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.md"), library.path.join("alias.md"))
            .unwrap();
        let entries = app.entries(&library.id, "", 0, 1000).await;
        assert!(
            entries["entries"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|entry| entry["name"] == "escape" || entry["name"] == "alias.md")
                .all(|entry| entry["kind"] == "symlink" && entry["document_id"].is_null())
        );
        let response = app
            .client
            .get(format!("{}/api/roots/{}/entries", app.url, library.id))
            .query(&[("path", "escape")])
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    let before = app
        .search(
            "keyword",
            json!({"root_id":library.id,"path":"sub"}),
            json!({}),
        )
        .await;
    let old_document = before["results"][0]["document_id"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::rename(
        library.path.join("sub/a.md"),
        library.path.join("sub/renamed.md"),
    )
    .unwrap();
    let started = Instant::now();
    loop {
        let result = app
            .search(
                "keyword",
                json!({"root_id":library.id,"path":"sub"}),
                json!({}),
            )
            .await;
        if relative_hits(&result, &library) == expected_paths(&["sub/renamed.md"]) {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "文件重命名未更新：{result}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let removed = app
        .client
        .get(format!("{}/api/documents/{old_document}", app.url))
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), StatusCode::NOT_FOUND);
    fs::rename(library.path.join("sub"), library.path.join("renamed")).unwrap();
    let started = Instant::now();
    loop {
        let result = app
            .search(
                "keyword",
                json!({"root_id":library.id,"path":"renamed","recursive":true}),
                json!({}),
            )
            .await;
        if relative_hits(&result, &library)
            == expected_paths(&["renamed/renamed.md", "renamed/deep/a.md"])
        {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "目录重命名未更新：{result}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    app.wait_embeddings(4).await;
    for mode in ["keyword", "vector", "hybrid"] {
        let old = app
            .search(
                mode,
                json!({"root_id":library.id,"path":"sub","recursive":true}),
                json!({}),
            )
            .await;
        assert!(old["results"].as_array().unwrap().is_empty());
        let current = app
            .search(
                mode,
                json!({"root_id":library.id,"path":"renamed"}),
                json!({}),
            )
            .await;
        assert_eq!(
            relative_hits(&current, &library),
            expected_paths(&["renamed/renamed.md"])
        );
        let prefix = app
            .search(
                mode,
                json!({"root_id":library.id,"path":"submarine"}),
                json!({}),
            )
            .await;
        assert_eq!(
            relative_hits(&prefix, &library),
            expected_paths(&["submarine/a.md"])
        );
    }
    let entries = app.entries(&library.id, "renamed", 0, 1000).await;
    assert!(
        entries["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["path"] == "renamed/renamed.md" && entry["document_id"].is_string())
    );
    fs::rename(&library.path, app.directory.path().join("offline-library")).unwrap();
    for mode in ["keyword", "vector", "hybrid"] {
        let saved = app
            .search(
                mode,
                json!({"root_id":library.id,"path":"renamed","recursive":true}),
                json!({}),
            )
            .await;
        assert_eq!(
            relative_hits(&saved, &library),
            expected_paths(&["renamed/renamed.md", "renamed/deep/a.md"])
        );
    }
    let offline = app
        .client
        .get(format!("{}/api/roots/{}/entries", app.url, library.id))
        .send()
        .await
        .unwrap();
    assert_eq!(offline.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn catalog_metadata_collections_and_document_scope() {
    let app = Application::start().await;
    let library = app.add_library("catalog-library", 30).await;
    app.wait_embeddings(34).await;
    let page = app.get("/api/catalog/documents?limit=100").await;
    let documents = page["documents"].as_array().unwrap();
    assert_eq!(page["total"], 34);
    let doc = documents.iter().find(|d| d["path"].as_str().unwrap().replace('\\', "/").ends_with("/sub/a.md")).unwrap();
    let id = doc["id"].as_str().unwrap().to_owned();
    let other = documents.iter().find(|d| d["id"] != id).unwrap()["id"].as_str().unwrap().to_owned();
    let metadata = json!({"favorite":true,"tags":["科研","科研","论文"],"note":"阅读计划","properties":{"作者":"测试"}});
    let saved = json_response(app.client.put(format!("{}/api/catalog/documents/{id}",app.url)).json(&metadata).send().await.unwrap()).await;
    assert_eq!(saved["tags"], json!(["科研","论文"]));
    assert_eq!(app.get(&format!("/api/catalog/documents/{id}")).await, saved);
    let filtered = app.get("/api/catalog/documents?favorite=true").await;
    assert_eq!(filtered["total"], 1);
    for mode in ["keyword", "vector", "hybrid"] {
        let result = app.search(mode, Value::Null, json!({"top_k":1,"document_ids":[id],"filters":{"favorite":true,"tags":["科研"],"min_size":1}})).await;
        assert_eq!(relative_hits(&result, &library), expected_paths(&["sub/a.md"]));
        assert!(result["results"][0]["file_size"].as_u64().unwrap()>0);
        let empty = app.search(mode, Value::Null, json!({"document_ids":[]})).await;
        assert!(empty["results"].as_array().unwrap().is_empty());
        let wrong = app.search(mode, Value::Null, json!({"document_ids":[other],"filters":{"favorite":true}})).await;
        assert!(wrong["results"].as_array().unwrap().is_empty());
    }
    let set = app.post("/api/catalog/collections",json!({"name":"研究计划","document_ids":[id,id]})).await;
    assert_eq!(set["count"],1);
    let cid = set["id"].as_str().unwrap();
    let members = app.get(&format!("/api/catalog/documents?collection_id={cid}")).await;
    assert_eq!(members["total"],1);
    let updated = json_response(app.client.patch(format!("{}/api/catalog/collections/{cid}",app.url)).json(&json!({"add":[other],"remove":[id]})).send().await.unwrap()).await;
    assert_eq!(updated["document_ids"],json!([other]));
    let smart = app.post("/api/catalog/collections",json!({"name":"收藏搜索","search":{"query":QUERY,"mode":"keyword","top_k":20,"filters":{"favorite":true}}})).await;
    assert_eq!(smart["search"]["filters"]["favorite"],true);
    assert_eq!(app.get("/api/catalog/collections").await.as_array().unwrap().len(),2);
}


#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn catalog_metadata_follows_managed_file_operations() {
    let app = Application::start().await;
    let source = app.add_library("catalog-source", 0).await;
    let target = app.add_library("catalog-target", 0).await;
    let entries = app.entries(&source.id, "sub", 0, 100).await;
    let id = entries["entries"].as_array().unwrap().iter()
        .find(|e| e["name"] == "a.md").unwrap()["document_id"].as_str().unwrap().to_owned();
    let value = json!({"favorite":true,"tags":["重要"],"note":"实验记录","properties":{"作者":"测试"}});
    let saved = json_response(app.client.put(format!("{}/api/catalog/documents/{id}",app.url))
        .json(&value).send().await.unwrap()).await;
    let collection = app.post("/api/catalog/collections",json!({"name":"实验资料","document_ids":[id]})).await;
    let cid = collection["id"].as_str().unwrap();
    let source_ops = format!("/api/roots/{}/operations",source.id);
    let report = app.post(&source_ops,json!({"action":"rename","path":"sub/a.md","name":"renamed.md"})).await;
    assert!(report["items"][0]["error"].is_null(), "{report}");
    assert!(report["index_errors"].as_array().unwrap().is_empty(), "{report}");
    let page = app.get("/api/catalog/documents?query=renamed.md").await;
    assert_eq!(page["total"],1);
    assert_eq!(page["documents"][0]["metadata"],saved);
    let moved_id = page["documents"][0]["id"].as_str().unwrap();
    assert_eq!(app.get(&format!("/api/catalog/collections/{cid}")).await["document_ids"],json!([moved_id]));
    let report = app.post(&source_ops,json!({"action":"transfer","paths":["sub/renamed.md"],"destination_root":target.id,"directory":"","move_files":true})).await;
    assert!(report["items"][0]["error"].is_null(), "{report}");
    assert!(report["index_errors"].as_array().unwrap().is_empty(), "{report}");
    let page = app.get("/api/catalog/documents?query=renamed.md").await;
    assert_eq!(page["documents"][0]["root_id"],target.id);
    assert_eq!(page["documents"][0]["metadata"],saved);
    let target_id = page["documents"][0]["id"].as_str().unwrap();
    assert_eq!(app.get(&format!("/api/catalog/collections/{cid}")).await["document_ids"],json!([target_id]));
    let target_ops = format!("/api/roots/{}/operations",target.id);
    let report = app.post(&target_ops,json!({"action":"recycle","paths":["renamed.md"]})).await;
    assert!(report["items"][0]["error"].is_null(), "{report}");
    assert!(report["index_errors"].as_array().unwrap().is_empty(), "{report}");
    assert_eq!(app.get("/api/catalog/documents?query=renamed.md").await["total"],0);
    let trash = app.get(&format!("/api/roots/{}/trash",target.id)).await;
    let trash_id = trash[0]["id"].as_str().unwrap();
    let report = app.post(&target_ops,json!({"action":"restore","ids":[trash_id]})).await;
    assert!(report["items"][0]["error"].is_null(), "{report}");
    assert!(report["index_errors"].as_array().unwrap().is_empty(), "{report}");
    let page = app.get("/api/catalog/documents?query=renamed.md").await;
    assert_eq!(page["total"],1);
    assert_eq!(page["documents"][0]["metadata"],saved);
    assert_eq!(app.get(&format!("/api/catalog/collections/{cid}")).await["document_ids"],json!([page["documents"][0]["id"]]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn selected_document_chat_scope_persists_and_is_shared_with_mcp() {
    let app = Application::start().await;
    let library = app.add_library("selected-library", 0).await;
    app.wait_embeddings(4).await;
    let page = app.entries(&library.id, "sub", 0, 100).await;
    let document_id = page["entries"].as_array().unwrap().iter().find(|e| e["name"] == "a.md").unwrap()["document_id"].as_str().unwrap().to_owned();
    let ids = json!([document_id]);
    let result = app.mcp("search_documents",json!({"query":QUERY,"mode":"hybrid","document_ids":ids})).await;
    assert_eq!(relative_hits(&result["structuredContent"], &library), expected_paths(&["sub/a.md"]));
    let response = app.client.post(format!("{}/api/chat",app.url)).json(&json!({"message":QUERY,"mode":"hybrid","document_ids":ids})).send().await.unwrap();
    assert_eq!(response.status(),StatusCode::OK);
    let events = sse_events(&response.text().await.unwrap());
    assert!(events.iter().all(|(name,_)| name != "error"),"{events:?}");
    let id = events.iter().find(|(name,_)| name == "start").unwrap().1["conversation_id"].as_str().unwrap();
    assert_eq!(app.get(&format!("/api/conversations/{id}")).await["document_ids"],ids);
    let sources = &events.iter().find(|(name,_)| name == "sources").unwrap().1;
    assert_eq!(relative_hits(sources,&library),expected_paths(&["sub/a.md"]));
    let response = app.client.post(format!("{}/api/chat",app.url)).json(&json!({"conversation_id":id,"message":QUERY,"mode":"keyword"})).send().await.unwrap();
    let events = sse_events(&response.text().await.unwrap());
    assert!(events.iter().all(|(name,_)| name != "error"),"{events:?}");
    let sources = &events.iter().find(|(name,_)| name == "sources").unwrap().1;
    assert_eq!(relative_hits(sources,&library),expected_paths(&["sub/a.md"]));
    assert_eq!(app.get(&format!("/api/conversations/{id}")).await["document_ids"],ids);
    let response = app.client.post(format!("{}/api/chat",app.url)).json(&json!({"conversation_id":id,"message":QUERY,"mode":"keyword","document_ids":null})).send().await.unwrap();
    let events = sse_events(&response.text().await.unwrap());
    assert!(events.iter().all(|(name,_)| name != "error"),"{events:?}");
    assert!(app.get(&format!("/api/conversations/{id}")).await["document_ids"].is_null());
}
