use axum::{Json, Router, body::Body, extract::State, http::Request, routing::post};
use document_indexer::{
    app::{AppState, router},
    core::Engine,
    types::{AppConfig, ModelConfig, SearchRequest},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tower::ServiceExt;

#[derive(Default)]
struct Model {
    calls: AtomicUsize,
    fail: AtomicBool,
}

async fn describe(State(model): State<Arc<Model>>, Json(body): Json<Value>) -> Json<Value> {
    model.calls.fetch_add(1, Ordering::SeqCst);
    assert_eq!(body["stream"], false);
    assert!(
        body["messages"][0]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    if model.fail.load(Ordering::SeqCst) {
        Json(json!({"error":{"message":"unavailable"}}))
    } else {
        Json(
            json!({"choices":[{"message":{"content":"<think>图像分析标记</think>雪山旁边的蓝色湖泊和森林。"},"finish_reason":"stop"}]}),
        )
    }
}

async fn scan(engine: Arc<Engine>, id: String, config: AppConfig) {
    tokio::task::spawn_blocking(move || engine.scan(&id, &config).unwrap())
        .await
        .unwrap();
}

#[tokio::test]
async fn image_semantics_are_indexed_and_removed_with_configuration() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("documents");
    fs::create_dir(&folder).unwrap();
    let png = include_bytes!("../test-data/ocr-sample.png");
    fs::write(folder.join("photo.png"), png).unwrap();

    let embedded = folder.join("embedded.odt");
    let mut archive = zip::ZipWriter::new(fs::File::create(&embedded).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    archive.start_file("content.xml", options).unwrap();
    archive
        .write_all(b"<document><p>Native document text</p></document>")
        .unwrap();
    let asset = format!("Pictures/{}图 #+%.png", "nested-directory/".repeat(40));
    archive.start_file(&asset, options).unwrap();
    archive.write_all(png).unwrap();
    archive.finish().unwrap();

    let model = Arc::new(Model::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/vision", listener.local_addr().unwrap());
    let router = Router::new()
        .route("/vision", post(describe))
        .with_state(model.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let engine = Arc::new(Engine::open(&directory.path().join("index")).unwrap());
    let root = engine
        .add_root(folder.to_str().unwrap(), None, false)
        .unwrap();
    let mut config = AppConfig::default();
    config.models.push(ModelConfig {
        id: "vision".into(),
        name: "Vision".into(),
        endpoint,
        model: "test".into(),
        ..Default::default()
    });
    config.indexing.vision.model_id = Some("vision".into());
    scan(engine.clone(), root.id.clone(), config.clone()).await;
    let query = SearchRequest {
        query: "雪山".into(),
        ..Default::default()
    };
    let hits = engine.keyword_search(&query, 10).unwrap();
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert!(
        hits.iter()
            .any(|hit| { hit.visual_source.as_deref() == Some("原始图片") })
    );
    assert!(
        hits.iter()
            .any(|hit| { hit.visual_source.as_deref() == Some(asset.as_str()) })
    );
    assert_eq!(model.calls.load(Ordering::SeqCst), 2);

    let chunks = engine.pending_embeddings("vision-test", 100).unwrap();
    assert!(
        chunks
            .iter()
            .all(|(_, text)| !text.contains("图像分析标记") && !text.contains("<think>"))
    );
    engine
        .save_embeddings(
            "vision-test",
            chunks
                .iter()
                .map(|(id, text)| {
                    let vector = if text.contains("雪山") {
                        vec![1.0, 0.0]
                    } else {
                        vec![0.0, 1.0]
                    };
                    (id.clone(), vector)
                })
                .collect(),
        )
        .unwrap();
    let semantic = SearchRequest {
        query: "山地自然风景".into(),
        extensions: vec!["png".into()],
        ..Default::default()
    };
    let result = engine
        .vector_search(&semantic, "vision-test", &[1.0, 0.0], 10)
        .unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].visual_source.as_deref(), Some("原始图片"));

    scan(engine.clone(), root.id.clone(), config.clone()).await;
    assert_eq!(model.calls.load(Ordering::SeqCst), 2);

    // Changing the file invalidates its old semantic index. A subsequent scan
    // can recover a missing description when the provider becomes available.
    model.fail.store(true, Ordering::SeqCst);
    let mut changed = png.to_vec();
    changed.extend_from_slice(b"changed");
    fs::write(folder.join("photo.png"), &changed).unwrap();
    scan(engine.clone(), root.id.clone(), config.clone()).await;
    assert!(
        engine
            .keyword_search(&query, 10)
            .unwrap()
            .iter()
            .all(|hit| hit.extension != "png")
    );
    model.fail.store(false, Ordering::SeqCst);
    scan(engine.clone(), root.id.clone(), config.clone()).await;
    assert!(
        engine
            .keyword_search(&query, 10)
            .unwrap()
            .iter()
            .any(|hit| hit.extension == "png")
    );
    if std::env::var_os("DOCUMENT_INDEXER_TEST_OCR").is_some() {
        fs::write(
            folder.join("sample.pdf"),
            include_bytes!("../test-data/sample.pdf"),
        )
        .unwrap();
        config.indexing.vision.max_images = 1;
        scan(engine.clone(), root.id.clone(), config.clone()).await;
        let pdf = engine.keyword_search(&query, 10).unwrap();
        assert!(
            pdf.iter()
                .any(|hit| hit.visual_source.as_deref() == Some("PDF 第 1 页"))
        );
    }
    config.indexing.vision.model_id = None;
    scan(engine.clone(), root.id.clone(), config).await;
    assert!(engine.keyword_search(&query, 10).unwrap().is_empty());
    assert!(
        engine
            .vector_search(&semantic, "vision-test", &[1.0, 0.0], 10)
            .unwrap()
            .is_empty()
    );
    task.abort();
}

async fn image_response(state: &Arc<AppState>, uri: &str) -> (u16, Vec<u8>) {
    let response = router(state.clone())
        .oneshot(
            Request::builder()
                .uri(uri)
                .header("host", "localhost")
                .header("authorization", "Bearer test-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, bytes.to_vec())
}

#[tokio::test]
async fn image_chunk_preview_uses_the_full_asset_path_and_document_scope() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("documents");
    fs::create_dir(&folder).unwrap();
    let state = AppState::open(
        &temp.path().join("index"),
        Some("test-token".into()),
        vec!["localhost".into()],
        vec![],
    )
    .unwrap();
    let root = state
        .engine
        .add_root(folder.to_str().unwrap(), None, false)
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if state
                .engine
                .list_roots()
                .unwrap()
                .iter()
                .any(|r| r.id == root.id && r.last_scan.is_some() && r.status == "ready")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let png = include_bytes!("../test-data/ocr-sample.png");
    let asset = format!("Pictures/{}image.png", "nested-directory/".repeat(40));
    for name in ["first.odt", "second.odt"] {
        let mut archive = zip::ZipWriter::new(fs::File::create(folder.join(name)).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        archive.start_file("content.xml", options).unwrap();
        archive
            .write_all(b"<document><p>Native document text</p></document>")
            .unwrap();
        archive.start_file(&asset, options).unwrap();
        archive.write_all(png).unwrap();
        archive.finish().unwrap();
    }
    let model = Arc::new(Model::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/vision", listener.local_addr().unwrap());
    let service = Router::new()
        .route("/vision", post(describe))
        .with_state(model);
    let task = tokio::spawn(async move {
        axum::serve(listener, service).await.unwrap();
    });
    let mut config = AppConfig::default();
    config.models.push(ModelConfig {
        id: "vision".into(),
        name: "Vision".into(),
        endpoint,
        model: "test".into(),
        ..Default::default()
    });
    config.indexing.vision.model_id = Some("vision".into());
    scan(state.engine.clone(), root.id.clone(), config.clone()).await;
    let hits = state
        .engine
        .keyword_search(
            &SearchRequest {
                query: "雪山".into(),
                ..Default::default()
            },
            10,
        )
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert!(
        hits.iter()
            .all(|hit| hit.visual_source.as_deref() == Some(asset.as_str()))
    );
    let base = format!("/api/documents/{}/image", hits[0].document_id);
    let uri = format!("{base}?chunk={}", hits[0].chunk_id);
    assert_eq!(image_response(&state, &uri).await, (200, png.to_vec()));
    assert_eq!(
        image_response(&state, &format!("{base}?asset={asset}")).await,
        (200, png.to_vec())
    );
    assert_eq!(
        image_response(&state, &format!("{base}?chunk={}", hits[1].chunk_id))
            .await
            .0,
        400
    );
    assert_eq!(
        image_response(&state, &format!("{uri}&asset={asset}"))
            .await
            .0,
        400
    );
    config.indexing.vision.model_id = None;
    scan(state.engine.clone(), root.id.clone(), config).await;
    assert_eq!(image_response(&state, &uri).await.0, 400);
    task.abort();
}
