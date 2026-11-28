use axum::{body::Body, http::Request};
use document_indexer::app::{AppState, router};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::{fs, path::Path, sync::Arc};
use tower::ServiceExt;

fn backup(data: &Path, id: &str, original: &Path, contents: &[u8]) {
    let folder = data.join(id);
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("original"), contents).unwrap();
    fs::write(
        folder.join("entry.json"),
        serde_json::to_vec(&json!({
            "path": original,
            "blake3": blake3::hash(contents).to_hex().as_str(),
        }))
        .unwrap(),
    )
    .unwrap();
}

async fn get(state: &Arc<AppState>, uri: &str, authorized: bool) -> (u16, Vec<u8>) {
    let mut request = Request::builder().uri(uri).header("host", "localhost");
    if authorized {
        request = request.header("authorization", "Bearer test-token");
    }
    let response = router(state.clone())
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, bytes.to_vec())
}

#[tokio::test]
async fn recovery_lists_and_exports_only_valid_backups_without_modifying_originals() {
    let temporary = tempfile::tempdir().unwrap();
    let data = temporary.path().join("data");
    let original = temporary.path().join("报告.txt");
    fs::write(&original, b"current file").unwrap();
    let state = AppState::open(
        &data,
        Some("test-token".into()),
        vec!["localhost".into()],
        vec![],
    )
    .unwrap();
    backup(
        &data,
        "hardlink-recovery-Valid1",
        &original,
        b"old contents",
    );
    backup(
        &data,
        "hardlink-recovery-Bad123",
        &original,
        b"old contents",
    );
    fs::write(data.join("hardlink-recovery-Bad123/original"), b"tampered").unwrap();
    fs::create_dir(data.join("hardlink-recovery-Incomplete")).unwrap();
    fs::create_dir(data.join("unrelated")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        data.join("hardlink-recovery-Valid1"),
        data.join("hardlink-recovery-Symlink"),
    )
    .unwrap();

    assert_eq!(get(&state, "/api/recovery", false).await.0, 401);
    assert_eq!(
        get(&state, "/api/recovery/hardlink-recovery-Valid1", false)
            .await
            .0,
        401
    );
    let (status, bytes) = get(&state, "/api/recovery", true).await;
    assert_eq!(status, 200);
    let report: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(report["entries"].as_array().unwrap().len(), 2);
    assert_eq!(report["unreadable"], if cfg!(unix) { 2 } else { 1 });
    let entry = report["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == "hardlink-recovery-Valid1")
        .unwrap();
    assert_eq!(entry["original_name"], "报告.txt");
    assert_eq!(entry["size"], 12);
    let (status, bytes) = get(&state, "/api/recovery/hardlink-recovery-Valid1", true).await;
    assert_eq!(status, 200);
    assert_eq!(bytes, b"old contents");
    for id in [
        "hardlink-recovery-Bad123",
        "hardlink-recovery-Incomplete",
        "unrelated",
        "config.json",
    ] {
        assert_eq!(
            get(&state, &format!("/api/recovery/{id}"), true).await.0,
            400
        );
    }
    #[cfg(unix)]
    assert_eq!(
        get(&state, "/api/recovery/hardlink-recovery-Symlink", true)
            .await
            .0,
        400
    );
    assert_eq!(fs::read(&original).unwrap(), b"current file");
    assert!(data.join("hardlink-recovery-Valid1/original").exists());
}
