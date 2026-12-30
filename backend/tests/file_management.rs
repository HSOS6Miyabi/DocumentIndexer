use axum::{
    body::{Body, Bytes},
    http::Request,
};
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
    // Root registration always schedules an initial reconciliation, even with
    // watch=false. Its jobs must finish before asserting operation-only jobs.
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let jobs = app.state.engine.list_jobs().unwrap();
            if [&app.source, &app.target].into_iter().all(|root| {
                jobs.iter().any(|job| {
                    &job.root_id == root && job.status == "completed" && job.finished_at.is_some()
                })
            }) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("initial reconciliation of both roots did not finish");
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
    let before_copy = app.state.engine.list_jobs().unwrap();
    succeeded(&app.operation(&app.source, json!({"action":"transfer","paths":["folder"],"destination_root":app.target,"directory":"","move_files":false})).await);
    let after_copy = app.state.engine.list_jobs().unwrap();
    let new_jobs: Vec<_> = after_copy
        .iter()
        .filter(|job| !before_copy.iter().any(|previous| previous.id == job.id))
        .collect();
    assert_eq!(new_jobs.len(), 1);
    assert_eq!(new_jobs[0].root_id, app.target);
    assert!(
        !app.state
            .engine
            .keyword_search(
                &SearchRequest {
                    query: "QuantumFileLifecycle".into(),
                    root_ids: vec![app.target.clone()],
                    ..Default::default()
                },
                20,
            )
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fs::read_to_string(app.directory.path().join("target/folder/renamed.md")).unwrap(),
        content
    );
    let conflict = app.operation(&app.source, json!({"action":"transfer","paths":["folder"],"destination_root":app.target,"directory":"","move_files":false})).await;
    assert!(conflict["items"][0]["error"].is_string());
    assert_eq!(
        app.state.engine.list_jobs().unwrap().len(),
        after_copy.len()
    );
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
    for path in ["%2Foutside.md", "%2Fnew.md", "%2F%2Fnew.md"] {
        let (status, _) = app
            .request(
                "PUT",
                &app.source,
                &format!("file?path={path}"),
                Body::from("upload"),
                false,
            )
            .await;
        assert_eq!(status, 400);
    }
    assert!(!source.join("outside.md").exists());
    assert!(!source.join("new.md").exists());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "protected");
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
        let (status, _) = app
            .json(
                "GET",
                &app.source,
                "properties?path=%2Flink.md",
                Value::Null,
            )
            .await;
        assert_eq!(status, 400);
        let report = app
            .operation(&app.source, json!({"action":"delete","paths":["/link.md"]}))
            .await;
        assert!(report["items"][0]["error"].is_string());
        assert!(fs::symlink_metadata(source.join("link.md")).is_ok());
        let report = app
            .operation(&app.source, json!({"action":"delete","paths":["link.md"]}))
            .await;
        succeeded(&report);
        assert!(!source.join("link.md").exists());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "protected");
    }
}

#[tokio::test]
async fn recycle_restore_purge_and_collision() {
    let app = App::new();
    let source = app.directory.path().join("source");
    fs::write(source.join("recover.md"), "RecycleRecoveryKeyword").unwrap();
    let config = app.state.config.get();
    app.state.engine.scan(&app.source, &config).unwrap();
    assert!(app.has_text("RecycleRecoveryKeyword"));
    let result = app
        .operation(
            &app.source,
            json!({"action":"recycle","paths":["recover.md"]}),
        )
        .await;
    succeeded(&result);
    assert!(!source.join("recover.md").exists());
    assert!(!app.has_text("RecycleRecoveryKeyword"));
    let (status, entries) = app.json("GET", &app.source, "trash", Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(entries.as_array().unwrap().len(), 1);
    let id = entries[0]["id"].as_str().unwrap();
    assert_eq!(entries[0]["original_path"], "recover.md");
    let (_, other) = app.json("GET", &app.target, "trash", Value::Null).await;
    assert!(other.as_array().unwrap().is_empty());
    let forbidden = app
        .operation(&app.target, json!({"action":"restore","ids":[id]}))
        .await;
    assert!(forbidden["items"][0]["error"].is_string());
    fs::write(source.join("recover.md"), "collision").unwrap();
    let conflict = app
        .operation(&app.source, json!({"action":"restore","ids":[id]}))
        .await;
    assert!(conflict["items"][0]["error"].is_string());
    assert_eq!(
        fs::read_to_string(source.join("recover.md")).unwrap(),
        "collision"
    );
    fs::create_dir(source.join("restored")).unwrap();
    succeeded(
        &app.operation(
            &app.source,
            json!({"action":"restore","ids":[id],"directory":"restored"}),
        )
        .await,
    );
    assert_eq!(
        fs::read_to_string(source.join("restored/recover.md")).unwrap(),
        "RecycleRecoveryKeyword"
    );
    assert!(app.has_text("RecycleRecoveryKeyword"));
    succeeded(
        &app.operation(
            &app.source,
            json!({"action":"recycle","paths":["restored"]}),
        )
        .await,
    );
    let (_, entries) = app.json("GET", &app.source, "trash", Value::Null).await;
    let id = entries[0]["id"].as_str().unwrap();
    succeeded(
        &app.operation(&app.source, json!({"action":"purge","ids":[id]}))
            .await,
    );
    let (_, entries) = app.json("GET", &app.source, "trash", Value::Null).await;
    assert!(entries.as_array().unwrap().is_empty());
    assert!(!app.has_text("RecycleRecoveryKeyword"));
}

#[tokio::test]
async fn hard_links_properties_and_readonly_permissions() {
    let app = App::new();
    let source = app.directory.path().join("source");
    let path = source.join("original.txt");
    fs::write(&path, "hard link").unwrap();
    succeeded(&app.operation(&app.source, json!({"action":"link","directory":"","name":"hard.txt","target":"original.txt","hard":true})).await);
    assert!(same_file::is_same_file(&path, source.join("hard.txt")).unwrap());
    let (status, properties) = app
        .json(
            "GET",
            &app.source,
            "properties?path=original.txt",
            Value::Null,
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(properties["kind"], "file");
    assert_eq!(properties["size"], 9);
    succeeded(
        &app.operation(
            &app.source,
            json!({"action":"permissions","path":"original.txt","readonly":true}),
        )
        .await,
    );
    assert!(fs::metadata(&path).unwrap().permissions().readonly());
    succeeded(
        &app.operation(
            &app.source,
            json!({"action":"permissions","path":"original.txt","readonly":false}),
        )
        .await,
    );
    assert!(!fs::metadata(&path).unwrap().permissions().readonly());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(properties["hard_links"], 2);
        succeeded(
            &app.operation(
                &app.source,
                json!({"action":"permissions","path":"original.txt","mode":384}),
            )
            .await,
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    // Round-trip the filesystem's ACL using the platform-native representation.
    let (_, properties) = app
        .json(
            "GET",
            &app.source,
            "properties?path=original.txt",
            Value::Null,
        )
        .await;
    if let Some(acl) = properties["acl"].as_str() {
        succeeded(
            &app.operation(
                &app.source,
                json!({"action":"permissions","path":"original.txt","acl":acl}),
            )
            .await,
        );
        let (_, after) = app
            .json(
                "GET",
                &app.source,
                "properties?path=original.txt",
                Value::Null,
            )
            .await;
        assert_eq!(after["acl"], acl);
        #[cfg(windows)]
        {
            // Protect the existing access entries without changing their grants.
            let (flags, entries) = acl.split_once('(').unwrap();
            if !flags.contains('P') {
                let protected = format!("D:P({entries}");
                succeeded(
                    &app.operation(
                        &app.source,
                        json!({"action":"permissions","path":"original.txt","acl":protected}),
                    )
                    .await,
                );
                let (_, changed) = app
                    .json(
                        "GET",
                        &app.source,
                        "properties?path=original.txt",
                        Value::Null,
                    )
                    .await;
                let updated = changed["acl"].as_str().unwrap();
                assert!(updated.split_once('(').unwrap().0.contains('P'));
                assert_eq!(fs::read_to_string(&path).unwrap(), "hard link");
            }
        }
    } else {
        assert!(properties["acl_error"].is_string());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn symbolic_links_are_managed_without_following_targets() {
    let app = App::new();
    let source = app.directory.path().join("source");
    let target = app.directory.path().join("target");
    fs::write(source.join("original.txt"), "target content").unwrap();
    succeeded(&app.operation(&app.source, json!({"action":"link","directory":"","name":"link.txt","target":"original.txt","hard":false})).await);
    assert!(
        fs::symlink_metadata(source.join("link.txt"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let (status, properties) = app
        .json("GET", &app.source, "properties?path=link.txt", Value::Null)
        .await;
    assert_eq!(status, 200);
    assert_eq!(properties["kind"], "symlink");
    assert!(
        properties["link_target"]
            .as_str()
            .unwrap()
            .ends_with("original.txt")
    );
    let (status, _) = app
        .request(
            "GET",
            &app.source,
            "file?path=link.txt",
            Body::empty(),
            false,
        )
        .await;
    assert_eq!(status, 400);
    succeeded(&app.operation(&app.source, json!({"action":"transfer","paths":["link.txt"],"destination_root":app.target,"directory":"","move_files":false})).await);
    assert!(
        fs::symlink_metadata(target.join("link.txt"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    succeeded(
        &app.operation(
            &app.target,
            json!({"action":"recycle","paths":["link.txt"]}),
        )
        .await,
    );
    let (_, entries) = app.json("GET", &app.target, "trash", Value::Null).await;
    succeeded(
        &app.operation(
            &app.target,
            json!({"action":"restore","ids":[entries[0]["id"]]}),
        )
        .await,
    );
    assert!(
        fs::symlink_metadata(target.join("link.txt"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    succeeded(
        &app.operation(&app.target, json!({"action":"delete","paths":["link.txt"]}))
            .await,
    );
    assert_eq!(
        fs::read_to_string(source.join("original.txt")).unwrap(),
        "target content"
    );
    fs::create_dir(source.join("folder")).unwrap();
    std::os::unix::fs::symlink(&target, source.join("folder/external")).unwrap();
    succeeded(
        &app.operation(&app.source, json!({"action":"delete","paths":["folder"]}))
            .await,
    );
    assert!(target.is_dir());
}

#[tokio::test]
async fn text_editor_preserves_unicode_bom_and_line_endings() {
    let app = App::new();
    let path = app.directory.path().join("source/utf16.txt");
    let mut bytes = vec![0xff, 0xfe];
    for unit in "中文\r\n第一行\r\n".encode_utf16() {
        bytes.extend(unit.to_le_bytes());
    }
    fs::write(&path, bytes).unwrap();
    let (_, document) = app
        .json("GET", &app.source, "text?path=utf16.txt", Value::Null)
        .await;
    assert_eq!(document["encoding"], "UTF-16LE");
    assert_eq!(document["content"], "中文\r\n第一行\r\n");
    let (_, report) = app.json("PUT", &app.source, "text", json!({"path":"utf16.txt","revision":document["revision"],"content":"新文本\n第二行\n"})).await;
    succeeded(&report);
    let mut expected = vec![0xff, 0xfe];
    for unit in "新文本\r\n第二行\r\n".encode_utf16() {
        expected.extend(unit.to_le_bytes());
    }
    assert_eq!(fs::read(&path).unwrap(), expected);
    let gb = app.directory.path().join("source/gb.txt");
    fs::write(&gb, encoding_rs::GB18030.encode("原始文本").0.as_ref()).unwrap();
    let (_, document) = app
        .json("GET", &app.source, "text?path=gb.txt", Value::Null)
        .await;
    assert_eq!(document["encoding"], "GB18030");
    let (_, report) = app
        .json(
            "PUT",
            &app.source,
            "text",
            json!({"path":"gb.txt","revision":document["revision"],"content":"更新内容"}),
        )
        .await;
    succeeded(&report);
    assert_eq!(
        fs::read(gb).unwrap(),
        encoding_rs::GB18030.encode("更新内容").0.as_ref()
    );
}

#[tokio::test]
async fn batch_rename_uses_only_original_sources() {
    let app = App::new();
    let folder = app.directory.path().join("source");
    fs::write(folder.join("first.txt"), "original").unwrap();
    let report = app
        .operation(
            &app.source,
            json!({
                "action": "batch_rename",
                "entries": [
                    {"path": "first.txt", "name": "second.txt"},
                    {"path": "second.txt", "name": "third.txt"}
                ]
            }),
        )
        .await;
    assert!(report["items"][0]["error"].is_null(), "{report}");
    assert!(report["items"][1]["error"].is_string(), "{report}");
    assert_eq!(
        fs::read_to_string(folder.join("second.txt")).unwrap(),
        "original"
    );
    assert!(!folder.join("first.txt").exists());
    assert!(!folder.join("third.txt").exists());
}

#[tokio::test]
async fn batch_rename_does_not_rename_children_of_a_replacement_directory() {
    let app = App::new();
    let folder = app.directory.path().join("source");
    fs::create_dir(folder.join("original")).unwrap();
    fs::create_dir(folder.join("replacement")).unwrap();
    fs::write(folder.join("original/child.txt"), "original").unwrap();
    fs::write(folder.join("replacement/child.txt"), "replacement").unwrap();
    let report = app
        .operation(
            &app.source,
            json!({
                "action": "batch_rename",
                "entries": [
                    {"path": "original", "name": "moved"},
                    {"path": "replacement", "name": "original"},
                    {"path": "original/child.txt", "name": "renamed.txt"}
                ]
            }),
        )
        .await;
    assert!(report["items"][0]["error"].is_null(), "{report}");
    assert!(report["items"][1]["error"].is_null(), "{report}");
    assert!(report["items"][2]["error"].is_string(), "{report}");
    assert_eq!(
        fs::read_to_string(folder.join("moved/child.txt")).unwrap(),
        "original"
    );
    assert_eq!(
        fs::read_to_string(folder.join("original/child.txt")).unwrap(),
        "replacement"
    );
    assert!(!folder.join("original/renamed.txt").exists());
}

#[tokio::test]
async fn zip_creation_extraction_and_batch_rename() {
    let app = App::new();
    let folder = app.directory.path().join("source");
    fs::write(folder.join("first.txt"), "first").unwrap();
    fs::create_dir(folder.join("nested")).unwrap();
    fs::write(folder.join("nested/second.txt"), "second").unwrap();
    succeeded(&app.operation(&app.source, json!({"action":"compress","paths":["first.txt","nested"],"directory":"","name":"archive.zip"})).await);
    assert!(folder.join("archive.zip").is_file());
    succeeded(
        &app.operation(
            &app.source,
            json!({"action":"extract_archive","path":"archive.zip","directory":"","name":"output"}),
        )
        .await,
    );
    assert_eq!(
        fs::read_to_string(folder.join("output/first.txt")).unwrap(),
        "first"
    );
    assert_eq!(
        fs::read_to_string(folder.join("output/nested/second.txt")).unwrap(),
        "second"
    );
    succeeded(&app.operation(&app.source, json!({"action":"batch_rename","entries":[{"path":"first.txt","name":"renamed.txt"},{"path":"nested","name":"renamed-folder"}]})).await);
    assert!(folder.join("renamed.txt").is_file());
    assert!(folder.join("renamed-folder/second.txt").is_file());
    use std::io::Write;
    let mut archive = zip::ZipWriter::new(fs::File::create(folder.join("malicious.zip")).unwrap());
    archive
        .start_file("../outside.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    archive.write_all(b"escape").unwrap();
    archive.finish().unwrap();
    let report = app.operation(&app.source, json!({"action":"extract_archive","path":"malicious.zip","directory":"","name":"unsafe"})).await;
    assert!(report["items"][0]["error"].is_string());
    assert!(!folder.join("outside.txt").exists());
    assert!(!folder.join("unsafe").exists());
}

#[tokio::test]
async fn pending_upload_cannot_write_into_a_new_library_registration() {
    for replace in [false, true] {
        let app = App::new();
        let source = app.directory.path().join("source");
        let target = source.join("pending.txt");
        if replace {
            fs::write(&target, "original").unwrap();
        }
        let (started, receiving) = tokio::sync::oneshot::channel();
        let (resume, resumed) = tokio::sync::oneshot::channel();
        let stream = futures_util::stream::once(async move {
            started.send(()).unwrap();
            resumed.await.unwrap();
            Ok::<_, std::io::Error>(Bytes::from_static(b"stale upload"))
        });
        let request = Request::builder()
            .method("PUT")
            .uri(format!(
                "/api/roots/{}/file?path=pending.txt&replace={replace}",
                app.source
            ))
            .header("host", "localhost")
            .header("authorization", "Bearer test-token")
            .body(Body::from_stream(stream))
            .unwrap();
        let state = app.state.clone();
        let upload = tokio::spawn(async move { router(state).oneshot(request).await.unwrap() });

        tokio::time::timeout(std::time::Duration::from_secs(10), receiving)
            .await
            .unwrap()
            .unwrap();
        app.state.engine.remove_root(&app.source).unwrap();
        let added = app
            .state
            .engine
            .add_root(source.to_str().unwrap(), None, false)
            .unwrap();
        assert_eq!(added.id, app.source);
        resume.send(()).unwrap();
        let response = tokio::time::timeout(std::time::Duration::from_secs(10), upload)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.status(), 200);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let report: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(report["items"][0]["error"].is_string(), "{report}");
        if replace {
            assert_eq!(fs::read(&target).unwrap(), b"original");
        } else {
            assert!(!target.exists());
        }
        assert!(
            fs::read_dir(app.directory.path().join("data"))
                .unwrap()
                .all(|entry| !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".document-indexer-"))
        );
    }
}

#[tokio::test]
async fn removed_library_cannot_purge_recycle_bin_entries() {
    let app = App::new();
    let source = app.directory.path().join("source");
    fs::write(source.join("recover.txt"), "recoverable").unwrap();
    succeeded(
        &app.operation(
            &app.source,
            json!({"action":"recycle","paths":["recover.txt"]}),
        )
        .await,
    );
    let (_, entries) = app.json("GET", &app.source, "trash", Value::Null).await;
    let id = entries[0]["id"].as_str().unwrap();
    app.state.engine.remove_root(&app.source).unwrap();
    let (status, _) = app
        .json(
            "POST",
            &app.source,
            "operations",
            json!({"action":"purge","ids":[id]}),
        )
        .await;
    assert_eq!(status, 400);
    let added = app
        .state
        .engine
        .add_root(source.to_str().unwrap(), None, false)
        .unwrap();
    succeeded(
        &app.operation(&added.id, json!({"action":"restore","ids":[id]}))
            .await,
    );
    assert_eq!(
        fs::read(source.join("recover.txt")).unwrap(),
        b"recoverable"
    );
}

#[tokio::test]
async fn text_editor_handles_large_utf16_and_preserves_unmodified_files() {
    let app = App::new();
    let source = app.directory.path().join("source");
    let path = source.join("unicode.txt");
    let text = format!("\u{feff}{}", "汉".repeat(750_000));
    let mut bytes = vec![0xff, 0xfe];
    for unit in text.encode_utf16() {
        bytes.extend(unit.to_le_bytes());
    }
    fs::write(&path, &bytes).unwrap();
    let identity = same_file::Handle::from_path(&path).unwrap();
    let (status, document) = app
        .json("GET", &app.source, "text?path=unicode.txt", Value::Null)
        .await;
    assert_eq!(status, 200);
    assert_eq!(document["content"].as_str().unwrap(), text);
    assert!(text.len() > 2 * 1024 * 1024);
    let (_, report) = app
        .json(
            "PUT",
            &app.source,
            "text",
            json!({"path":"unicode.txt","revision":document["revision"],"content":text}),
        )
        .await;
    succeeded(&report);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(same_file::Handle::from_path(&path).unwrap(), identity);
    drop(identity);

    let changed = format!("{text}新");
    let (_, report) = app
        .json(
            "PUT",
            &app.source,
            "text",
            json!({"path":"unicode.txt","revision":document["revision"],"content":changed}),
        )
        .await;
    succeeded(&report);
    bytes.extend(('新' as u16).to_le_bytes());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let (_, document) = app
        .json("GET", &app.source, "text?path=unicode.txt", Value::Null)
        .await;
    let (_, report) = app
        .json(
            "PUT",
            &app.source,
            "text",
            json!({"path":"unicode.txt","revision":document["revision"],"content":"invalid\0text"}),
        )
        .await;
    assert!(report["items"][0]["error"].is_string());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let (_, report) = app
        .json(
            "PUT",
            &app.source,
            "text",
            json!({"path":"unicode.txt","revision":document["revision"],"content":"汉".repeat(1_100_000)}),
        )
        .await;
    assert!(report["items"][0]["error"].is_string());
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[tokio::test]
async fn replacement_upload_detects_changes_with_equal_size_and_timestamp() {
    let app = App::new();
    let target = app.directory.path().join("source/pending.bin");
    fs::write(&target, b"original").unwrap();
    let modified = fs::metadata(&target).unwrap().modified().unwrap();
    let (started, receiving) = tokio::sync::oneshot::channel();
    let (resume, resumed) = tokio::sync::oneshot::channel();
    let stream = futures_util::stream::once(async move {
        started.send(()).unwrap();
        resumed.await.unwrap();
        Ok::<_, std::io::Error>(Bytes::from_static(b"replacement"))
    });
    let request = Request::builder()
        .method("PUT")
        .uri(format!(
            "/api/roots/{}/file?path=pending.bin&replace=true",
            app.source
        ))
        .header("host", "localhost")
        .header("authorization", "Bearer test-token")
        .body(Body::from_stream(stream))
        .unwrap();
    let state = app.state.clone();
    let upload = tokio::spawn(async move { router(state).oneshot(request).await.unwrap() });
    tokio::time::timeout(std::time::Duration::from_secs(10), receiving)
        .await
        .unwrap()
        .unwrap();
    fs::write(&target, b"external").unwrap();
    fs::File::options()
        .write(true)
        .open(&target)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    resume.send(()).unwrap();
    let response = tokio::time::timeout(std::time::Duration::from_secs(10), upload)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), 200);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let report: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(report["items"][0]["error"].is_string(), "{report}");
    assert_eq!(fs::read(&target).unwrap(), b"external");
    let (status, bytes) = app
        .request(
            "PUT",
            &app.source,
            "file?path=pending.bin&replace=true",
            Body::from("replacement"),
            false,
        )
        .await;
    assert_eq!(status, 200);
    succeeded(&serde_json::from_slice(&bytes).unwrap());
    assert_eq!(fs::read(&target).unwrap(), b"replacement");
}

#[tokio::test]
async fn folder_upload_reuses_existing_directories_without_overwriting_files() {
    let app = App::new();
    let source = app.directory.path().join("source");
    fs::create_dir(source.join("folder")).unwrap();
    fs::write(source.join("folder/old.txt"), "original").unwrap();
    let create = json!({"action":"create","directory":"","name":"folder","folder":true});
    let report = app.operation(&app.source, create.clone()).await;
    assert!(report["items"][0]["error"].is_string());
    let mut create = create;
    create["exist_ok"] = json!(true);
    succeeded(&app.operation(&app.source, create.clone()).await);
    succeeded(&app.operation(&app.source, create).await);
    let report = app
        .operation(
            &app.source,
            json!({"action":"create","directory":"folder","name":"old.txt","folder":true,"exist_ok":true}),
        )
        .await;
    assert!(report["items"][0]["error"].is_string());
    assert_eq!(
        fs::read(source.join("folder/old.txt")).unwrap(),
        b"original"
    );
    let (status, bytes) = app
        .request(
            "PUT",
            &app.source,
            "file?path=folder%2Fnew.txt",
            Body::from("new"),
            false,
        )
        .await;
    assert_eq!(status, 200);
    succeeded(&serde_json::from_slice(&bytes).unwrap());
    assert_eq!(fs::read(source.join("folder/new.txt")).unwrap(), b"new");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&source, source.join("link")).unwrap();
        let report = app
            .operation(
                &app.source,
                json!({"action":"create","directory":"","name":"link","folder":true,"exist_ok":true}),
            )
            .await;
        assert!(report["items"][0]["error"].is_string());
    }
}

#[tokio::test]
async fn replacing_hard_linked_files_preserves_identity_and_updates_all_indexes() {
    let app = App::new();
    let original = app.directory.path().join("source/linked.txt");
    let alias = app.directory.path().join("target/alias.txt");
    fs::write(&original, "OriginalLinkedMarker").unwrap();
    fs::hard_link(&original, &alias).unwrap();
    let config = app.state.config.get();
    app.state.engine.scan(&app.source, &config).unwrap();
    app.state.engine.scan(&app.target, &config).unwrap();
    let (_, document) = app
        .json("GET", &app.source, "text?path=linked.txt", Value::Null)
        .await;
    let (_, report) = app
        .json(
            "PUT",
            &app.source,
            "text",
            json!({"path":"linked.txt","revision":document["revision"],"content":"EditedLinkedMarker"}),
        )
        .await;
    succeeded(&report);
    assert_eq!(report["index_errors"], json!([]), "{report}");
    assert!(same_file::is_same_file(&original, &alias).unwrap());
    assert_eq!(fs::read(&alias).unwrap(), b"EditedLinkedMarker");
    assert!(!app.has_text("OriginalLinkedMarker"));
    assert!(app.has_text("EditedLinkedMarker"));
    let (status, bytes) = app
        .request(
            "PUT",
            &app.target,
            "file?path=alias.txt&replace=true",
            Body::from("ReplacedLinkedMarker"),
            false,
        )
        .await;
    assert_eq!(status, 200);
    let report: Value = serde_json::from_slice(&bytes).unwrap();
    succeeded(&report);
    assert_eq!(report["index_errors"], json!([]), "{report}");
    assert!(same_file::is_same_file(&original, &alias).unwrap());
    assert_eq!(fs::read(&original).unwrap(), b"ReplacedLinkedMarker");
    assert!(!app.has_text("EditedLinkedMarker"));
    assert!(app.has_text("ReplacedLinkedMarker"));
    let hits = app
        .state
        .engine
        .keyword_search(
            &SearchRequest {
                query: "ReplacedLinkedMarker".into(),
                ..Default::default()
            },
            10,
        )
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert!(
        fs::read_dir(app.directory.path().join("data"))
            .unwrap()
            .all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("hardlink-recovery-"))
    );
}

#[tokio::test]
async fn atomic_replacement_preserves_file_metadata() {
    let app = App::new();
    let path = app.directory.path().join("source/metadata.txt");
    fs::write(&path, "original").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let file = fs::File::open(&path).unwrap();
        let value = b"custom metadata";
        assert_eq!(
            unsafe {
                libc::fsetxattr(
                    file.as_raw_fd(),
                    c"user.document_indexer_test".as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                )
            },
            0
        );
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        let file = fs::File::open(&path).unwrap();
        let value = b"custom metadata";
        assert_eq!(
            unsafe {
                libc::fsetxattr(
                    file.as_raw_fd(),
                    c"com.documentindexer.test".as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                    0,
                )
            },
            0
        );
    }
    #[cfg(windows)]
    let stream = {
        let stream = format!("{}:document_indexer_test", path.display());
        fs::write(&stream, b"custom metadata").unwrap();
        stream
    };
    #[cfg(target_os = "linux")]
    if std::path::Path::new("/usr/bin/setfacl").is_file() {
        let acl = "user::rw-\nuser:65534:r--\ngroup::r--\nmask::r--\nother::---";
        succeeded(
            &app.operation(
                &app.source,
                json!({"action":"permissions","path":"metadata.txt","acl":acl}),
            )
            .await,
        );
    }
    #[cfg(target_os = "macos")]
    assert!(
        std::process::Command::new("/bin/chmod")
            .args(["+a", "everyone allow read"])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    #[cfg(windows)]
    {
        let (_, properties) = app
            .json(
                "GET",
                &app.source,
                "properties?path=metadata.txt",
                Value::Null,
            )
            .await;
        let acl = properties["acl"].as_str().unwrap();
        let (flags, entries) = acl.split_once('(').unwrap();
        if !flags.contains('P') {
            succeeded(
                &app.operation(
                    &app.source,
                    json!({"action":"permissions","path":"metadata.txt","acl":format!("D:P({entries}")}),
                )
                .await,
            );
        }
    }
    let (_, before) = app
        .json(
            "GET",
            &app.source,
            "properties?path=metadata.txt",
            Value::Null,
        )
        .await;
    let (status, bytes) = app
        .request(
            "PUT",
            &app.source,
            "file?path=metadata.txt&replace=true",
            Body::from("replacement"),
            false,
        )
        .await;
    assert_eq!(status, 200);
    succeeded(&serde_json::from_slice(&bytes).unwrap());
    let (_, after) = app
        .json(
            "GET",
            &app.source,
            "properties?path=metadata.txt",
            Value::Null,
        )
        .await;
    assert_eq!(fs::read(&path).unwrap(), b"replacement");
    assert_eq!(before["mode"], after["mode"]);
    assert_eq!(before["acl"], after["acl"]);
    #[cfg(unix)]
    {
        assert_eq!(before["uid"], after["uid"]);
        assert_eq!(before["gid"], after["gid"]);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let file = fs::File::open(&path).unwrap();
        let mut value = [0u8; 32];
        let count = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                c"user.document_indexer_test".as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
            )
        };
        assert_eq!(count, 15);
        assert_eq!(&value[..count as usize], b"custom metadata");
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        let file = fs::File::open(&path).unwrap();
        let mut value = [0u8; 32];
        let count = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                c"com.documentindexer.test".as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
                0,
                0,
            )
        };
        assert_eq!(count, 15);
        assert_eq!(&value[..count as usize], b"custom metadata");
    }
    #[cfg(windows)]
    {
        assert_eq!(fs::read(stream).unwrap(), b"custom metadata");
        assert_eq!(before["created_at"], after["created_at"]);
    }
}

#[tokio::test]
async fn copies_preserve_modes_and_program_staging_entries_are_private() {
    let app = App::new();
    let source = app.directory.path().join("source");
    let target = app.directory.path().join("target");
    let private = source.join("private");
    fs::create_dir(&private).unwrap();
    fs::write(private.join("secret.txt"), "private file").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(
            private.join("secret.txt"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }
    let report = app.operation(&app.source, json!({"action":"transfer","paths":["private"],"destination_root":app.target,"directory":"","move_files":false})).await;
    succeeded(&report);
    assert_eq!(
        fs::read(target.join("private/secret.txt")).unwrap(),
        b"private file"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(target.join("private"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(target.join("private/secret.txt"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let stage = source.join(".document-indexer-stage-test");
    fs::create_dir(&stage).unwrap();
    fs::write(stage.join("secret.txt"), "UnpublishedStagingMarker").unwrap();
    let (status, entries) = app.json("GET", &app.source, "entries", Value::Null).await;
    assert_eq!(status, 200);
    assert!(
        entries["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["name"] != ".document-indexer-stage-test")
    );
    assert_eq!(
        app.request(
            "GET",
            &app.source,
            "file?path=.document-indexer-stage-test%2Fsecret.txt",
            Body::empty(),
            false
        )
        .await
        .0,
        400
    );
    assert_eq!(
        app.request(
            "GET",
            &app.source,
            "entries?path=.document-indexer-stage-test",
            Body::empty(),
            false
        )
        .await
        .0,
        400
    );
    assert!(
        app.state
            .engine
            .add_root(stage.to_str().unwrap(), None, false)
            .is_err()
    );
    let result = app.operation(&app.source, json!({"action":"create","directory":"","name":".document-indexer-stage-created","folder":true})).await;
    assert!(result["items"][0]["error"].is_string());
    app.state
        .engine
        .scan(&app.source, &app.state.config.get())
        .unwrap();
    assert!(!app.has_text("UnpublishedStagingMarker"));
}

#[tokio::test]
async fn library_download_preserves_nested_and_empty_directories() {
    let app = App::new();
    let source = app.directory.path().join("source");
    fs::create_dir_all(source.join("资料/空目录")).unwrap();
    fs::write(source.join("资料/说明.txt"), "中文内容").unwrap();
    let (status, bytes) = app
        .request("GET", &app.source, "file?path=", Body::empty(), false)
        .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    assert!(archive.by_name("source/资料/空目录/").unwrap().is_dir());
    let mut content = String::new();
    archive
        .by_name("source/资料/说明.txt")
        .unwrap()
        .read_to_string(&mut content)
        .unwrap();
    assert_eq!(content, "中文内容");
    let (status, ticket) = app
        .json(
            "POST",
            &app.source,
            "download-ticket",
            json!({"paths":[""]}),
        )
        .await;
    assert_eq!(status, 200);
    assert!(ticket["id"].is_string());
    let result = app
        .operation(&app.source, json!({"action":"delete","paths":[""]}))
        .await;
    assert!(result["items"][0]["error"].is_string());
    assert!(source.is_dir());
}

#[tokio::test]
async fn library_download_rejects_application_data() {
    let app = App::new();
    let parent = app
        .state
        .engine
        .add_root(app.directory.path().to_str().unwrap(), None, false)
        .unwrap();
    let (status, _) = app
        .request("GET", &parent.id, "file?path=", Body::empty(), false)
        .await;
    assert_eq!(status, 400);
    let (status, _) = app
        .json("POST", &parent.id, "download-ticket", json!({"paths":[""]}))
        .await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn download_tickets_are_not_consumed_by_head_requests() {
    let app = App::new();
    fs::write(app.directory.path().join("source/notes.txt"), "内容").unwrap();
    let (status, ticket) = app
        .json(
            "POST",
            &app.source,
            "download-ticket",
            json!({"paths":["notes.txt"]}),
        )
        .await;
    assert_eq!(status, 200);
    let uri = format!("/api/downloads/{}", ticket["id"].as_str().unwrap());
    let head = router(app.state.clone())
        .oneshot(
            Request::builder()
                .method("HEAD")
                .uri(uri.as_str())
                .header("host", "localhost")
                .header("authorization", "Bearer test-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(head.status(), 405);
    let get = || {
        Request::builder()
            .uri(uri.as_str())
            .header("host", "localhost")
            .body(Body::empty())
            .unwrap()
    };
    let response = router(app.state.clone()).oneshot(get()).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.into_body().collect().await.unwrap().to_bytes(),
        "内容".as_bytes()
    );
    let response = router(app.state.clone()).oneshot(get()).await.unwrap();
    assert_eq!(response.status(), 410);
}
