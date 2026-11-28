use axum::{body::Body, http::Request};
use document_indexer::{
    app::{AppState, router},
    types::SearchRequest,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::{fs, io::Read, sync::Arc};
use tempfile::TempDir;
use tower::ServiceExt;

struct App {
    directory: TempDir,
    state: Arc<AppState>,
    source: String,
    target: String,
}

impl App {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let source_path = directory.path().join("source");
        let target_path = directory.path().join("target");
        fs::create_dir_all(&source_path).unwrap();
        fs::create_dir_all(&target_path).unwrap();
        let state = AppState::open(
            &directory.path().join("data"),
            Some("test-token".into()),
            vec!["localhost".into()],
            vec![],
        )
        .unwrap();
        let source = state
            .engine
            .add_root(source_path.to_str().unwrap(), None, false)
            .unwrap()
            .id;
        let target = state
            .engine
            .add_root(target_path.to_str().unwrap(), None, false)
            .unwrap()
            .id;
        Self {
            directory,
            state,
            source,
            target,
        }
    }

    async fn request(
        &self,
        method: &str,
        root: &str,
        path: &str,
        body: Body,
        json: bool,
    ) -> (u16, Vec<u8>) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/roots/{root}/{path}"))
            .header("host", "localhost")
            .header("authorization", "Bearer test-token");
        if json {
            request = request.header("content-type", "application/json");
        }
        let response = router(self.state.clone())
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status().as_u16();
        let bytes = response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        (status, bytes)
    }

    async fn json(&self, method: &str, root: &str, path: &str, body: Value) -> (u16, Value) {
        let (status, bytes) = self
            .request(method, root, path, Body::from(body.to_string()), true)
            .await;
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn operation(&self, root: &str, body: Value) -> Value {
        let (status, value) = self.json("POST", root, "operations", body).await;
        assert_eq!(status, 200, "{value}");
        value
    }

    fn has_text(&self, query: &str) -> bool {
        !self
            .state
            .engine
            .keyword_search(
                &SearchRequest {
                    query: query.into(),
                    ..Default::default()
                },
                20,
            )
            .unwrap()
            .is_empty()
    }
}

fn succeeded(report: &Value) {
    let items = report["items"].as_array().unwrap();
    assert!(!items.is_empty());
    assert!(items.iter().all(|item| item["error"].is_null()), "{report}");
}

#[tokio::test]
async fn full_file_lifecycle_and_index_updates_without_watcher() {
    let app = App::new();
    succeeded(
        &app.operation(
            &app.source,
            json!({"action":"create","directory":"","name":"folder","folder":true}),
        )
        .await,
    );
    succeeded(
        &app.operation(
            &app.source,
            json!({"action":"create","directory":"folder","name":"notes.md","folder":false}),
        )
        .await,
    );
    let (_, initial) = app
        .json(
            "GET",
            &app.source,
            "text?path=folder%2Fnotes.md",
            Value::Null,
        )
        .await;
    let content = "星河测试词 QuantumFileLifecycle";
    let (_, report) = app
        .json(
            "PUT",
            &app.source,
            "text",
            json!({"path":"folder/notes.md","revision":initial["revision"],"content":content}),
        )
        .await;
    succeeded(&report);
    assert!(app.has_text("QuantumFileLifecycle"));
    let (_, stale) = app
        .json(
            "PUT",
            &app.source,
            "text",
            json!({"path":"folder/notes.md","revision":initial["revision"],"content":"stale"}),
        )
        .await;
    assert!(stale["items"][0]["error"].is_string());
    let (status, data) = app
        .request(
            "GET",
            &app.source,
            "file?path=folder%2Fnotes.md",
            Body::empty(),
            false,
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(data, content.as_bytes());

    succeeded(
        &app.operation(
            &app.source,
            json!({"action":"rename","path":"folder/notes.md","name":"renamed.md"}),
        )
        .await,
    );
    assert!(
        app.directory
            .path()
            .join("source/folder/renamed.md")
            .is_file()
    );
    succeeded(&app.operation(&app.source, json!({"action":"transfer","paths":["folder"],"destination_root":app.target,"directory":"","move_files":false})).await);
    assert_eq!(
        fs::read_to_string(app.directory.path().join("target/folder/renamed.md")).unwrap(),
        content
    );
    let conflict = app.operation(&app.source, json!({"action":"transfer","paths":["folder"],"destination_root":app.target,"directory":"","move_files":false})).await;
    assert!(conflict["items"][0]["error"].is_string());
    let (status, data) = app
        .request("GET", &app.target, "file?path=folder", Body::empty(), false)
        .await;
    assert_eq!(status, 200);
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
    let mut extracted = String::new();
    archive
        .by_name("folder/renamed.md")
        .unwrap()
        .read_to_string(&mut extracted)
        .unwrap();
    assert_eq!(extracted, content);

    succeeded(&app.operation(&app.source, json!({"action":"transfer","paths":["folder/renamed.md"],"destination_root":app.target,"directory":"","move_files":true})).await);
    assert!(
        !app.directory
            .path()
            .join("source/folder/renamed.md")
            .exists()
    );
    assert!(app.directory.path().join("target/renamed.md").exists());
    succeeded(
        &app.operation(
            &app.target,
            json!({"action":"delete","paths":["folder","renamed.md"]}),
        )
        .await,
    );
    assert!(!app.has_text("QuantumFileLifecycle"));
    assert!(!app.directory.path().join("target/folder").exists());
    assert!(!app.directory.path().join("target/renamed.md").exists());
}

#[tokio::test]
async fn binary_upload_download_replacement_and_batch_archive() {
    let app = App::new();
    let binary = vec![0xA7; 3 * 1024 * 1024];
    let (status, bytes) = app
        .request(
            "PUT",
            &app.source,
            "file?path=large.bin",
            Body::from(binary.clone()),
            false,
        )
        .await;
    assert_eq!(status, 200, "{:?}", String::from_utf8_lossy(&bytes));
    succeeded(&serde_json::from_slice(&bytes).unwrap());
    let (status, bytes) = app
        .request(
            "GET",
            &app.source,
            "file?path=large.bin",
            Body::empty(),
            false,
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(bytes, binary);
    let (status, _) = app
        .request(
            "PUT",
            &app.source,
            "file?path=large.bin",
            Body::from("new"),
            false,
        )
        .await;
    assert_eq!(status, 400);
    let (status, bytes) = app
        .request(
            "PUT",
            &app.source,
            "file?path=large.bin&replace=true",
            Body::from("new"),
            false,
        )
        .await;
    assert_eq!(status, 200);
    succeeded(&serde_json::from_slice(&bytes).unwrap());
    assert_eq!(
        fs::read(app.directory.path().join("source/large.bin")).unwrap(),
        b"new"
    );
    succeeded(
        &app.operation(
            &app.source,
            json!({"action":"create","directory":"","name":"empty","folder":true}),
        )
        .await,
    );
    let (status, data) = app
        .request(
            "POST",
            &app.source,
            "archive",
            Body::from(json!({"paths":["large.bin","empty"]}).to_string()),
            true,
        )
        .await;
    assert_eq!(status, 200);
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
    assert!(archive.by_name("empty/").unwrap().is_dir());
    let mut bytes = Vec::new();
    archive
        .by_name("large.bin")
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes, b"new");
}

#[tokio::test]
async fn invalid_paths_collisions_and_root_protection() {
    let app = App::new();
    let outside = app.directory.path().join("outside.md");
    fs::write(&outside, "protected").unwrap();
    for path in [
        "../outside.md",
        "",
        "/outside.md",
        "folder/../../outside.md",
    ] {
        let result = app
            .operation(&app.source, json!({"action":"delete","paths":[path]}))
            .await;
        assert!(result["items"][0]["error"].is_string(), "{result}");
    }
    assert_eq!(fs::read_to_string(&outside).unwrap(), "protected");
    let source = app.directory.path().join("source");
    fs::create_dir(source.join("folder")).unwrap();
    fs::create_dir(source.join("folder/child")).unwrap();
    let report = app.operation(&app.source, json!({"action":"transfer","paths":["folder"],"destination_root":app.source,"directory":"folder/child","move_files":false})).await;
    assert!(report["items"][0]["error"].is_string());
    app.state
        .engine
        .add_root(source.join("folder/child").to_str().unwrap(), None, false)
        .unwrap();
    let result = app
        .operation(&app.source, json!({"action":"delete","paths":["folder"]}))
        .await;
    assert!(result["items"][0]["error"].is_string());
    assert!(source.join("folder/child").is_dir());

    let parent = app
        .state
        .engine
        .add_root(app.directory.path().to_str().unwrap(), None, false)
        .unwrap();
    let result = app
        .operation(&parent.id, json!({"action":"delete","paths":["data"]}))
        .await;
    assert!(result["items"][0]["error"].is_string());

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, source.join("link.md")).unwrap();
        let (status, _) = app
            .request(
                "GET",
                &app.source,
                "file?path=link.md",
                Body::empty(),
                false,
            )
            .await;
        assert_eq!(status, 400);
        let report = app
            .operation(&app.source, json!({"action":"delete","paths":["link.md"]}))
            .await;
        succeeded(&report);
        assert!(!source.join("link.md").exists());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "protected");
    }
}
