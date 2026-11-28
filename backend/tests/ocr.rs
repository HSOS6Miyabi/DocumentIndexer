use axum::{body::Body, http::Request};
use document_indexer::{
    app::{AppState, router},
    types::SearchRequest,
};
use http_body_util::BodyExt;
use serde_json::Value;
use std::fs;
use tower::ServiceExt;

#[tokio::test]
async fn ocr_configuration_indexes_images_and_mixed_pdf_and_removes_disabled_content() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("资料");
    fs::create_dir(&source).unwrap();
    fs::write(
        source.join("扫描.png"),
        include_bytes!("../test-data/ocr-sample.png"),
    )
    .unwrap();
    fs::write(
        source.join("混合.pdf"),
        include_bytes!("../test-data/ocr-mixed.pdf"),
    )
    .unwrap();
    let state = AppState::open(
        &directory.path().join("data"),
        Some("test-token".into()),
        vec!["localhost".into()],
        vec![],
    )
    .unwrap();
    let request = Request::builder()
        .uri("/api/ocr/capabilities")
        .header("host", "localhost")
        .header("authorization", "Bearer test-token")
        .body(Body::empty())
        .unwrap();
    let response = router(state.clone()).oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let capabilities: Value = serde_json::from_slice(&body).unwrap();
    if capabilities["image_ocr"] != true || capabilities["pdf_ocr"] != true {
        assert!(std::env::var_os("DOCUMENT_INDEXER_TEST_OCR").is_none());
        return;
    }
    let root = state
        .engine
        .add_root(source.to_str().unwrap(), None, false)
        .unwrap();
    let mut config = state.config.get();
    config.indexing.ocr.enabled = true;
    config.indexing.ocr.languages = if capabilities["languages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|value| value == "chi_sim")
    {
        "chi_sim+eng".into()
    } else {
        "eng".into()
    };
    config.indexing.ocr.max_pages = 1;
    state.engine.scan(&root.id, &config).unwrap();
    let query = SearchRequest {
        query: "OCR SAMPLE ALPHA".into(),
        ..Default::default()
    };
    let hits = state.engine.keyword_search(&query, 10).unwrap();
    assert_eq!(hits.len(), 2, "{hits:?}");
    if config.indexing.ocr.languages.contains("chi_sim") {
        let query = SearchRequest {
            query: "光学字符识别".into(),
            extensions: vec!["png".into()],
            ..Default::default()
        };
        assert!(!state.engine.keyword_search(&query, 10).unwrap().is_empty());
    }
    let chunks = state.engine.pending_embeddings("ocr-test", 10).unwrap();
    state
        .engine
        .save_embeddings(
            "ocr-test",
            chunks
                .iter()
                .map(|(id, _)| (id.clone(), vec![1.0, 0.0]))
                .collect(),
        )
        .unwrap();
    assert_eq!(
        state
            .engine
            .vector_search(&query, "ocr-test", &[1.0, 0.0], 10)
            .unwrap()
            .len(),
        2
    );
    config.indexing.ocr.enabled = false;
    state.engine.scan(&root.id, &config).unwrap();
    assert!(state.engine.keyword_search(&query, 10).unwrap().is_empty());
    assert_eq!(state.engine.embedding_count("ocr-test").unwrap(), 0);
    let original = SearchRequest {
        query: "Original PDF text page".into(),
        ..Default::default()
    };
    assert_eq!(state.engine.keyword_search(&original, 10).unwrap().len(), 1);
}
