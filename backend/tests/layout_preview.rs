use axum::{
    body::Body,
    http::{Request, header},
};
use document_indexer::app::{AppState, router};
use http_body_util::BodyExt;
use serde_json::Value;
use std::{fs, sync::Arc};
use tower::ServiceExt;

async fn request(
    state: &Arc<AppState>,
    method: &str,
    path: &str,
    authorized: bool,
    range: Option<&str>,
) -> (u16, axum::http::HeaderMap, Vec<u8>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost");
    if authorized {
        builder = builder.header("authorization", "Bearer test-token");
    }
    if let Some(range) = range {
        builder = builder.header(header::RANGE, range);
    }
    let response = router(state.clone())
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, headers, bytes)
}

#[tokio::test]
async fn pdf_layout_authentication_ranges_revisions_and_library_removal() {
    let temp = tempfile::tempdir().unwrap();
    let library = temp.path().join("library");
    fs::create_dir(&library).unwrap();
    let source = include_bytes!("../test-data/sample.pdf");
    fs::write(library.join("report.pdf"), source).unwrap();
    fs::write(temp.path().join("outside.pdf"), source).unwrap();
    let state = AppState::open(
        &temp.path().join("data"),
        Some("test-token".into()),
        vec!["localhost".into()],
        vec![],
    )
    .unwrap();
    let root = state
        .engine
        .add_root(library.to_str().unwrap(), None, false)
        .unwrap();
    let base = format!("/api/roots/{}/layout", root.id);
    assert_eq!(
        request(&state, "GET", "/api/preview/capabilities", false, None)
            .await
            .0,
        401
    );
    let (status, _, capabilities) =
        request(&state, "GET", "/api/preview/capabilities", true, None).await;
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&capabilities).unwrap()["pdf"],
        true
    );
    for path in ["../outside.pdf", "%2e%2e%2foutside.pdf", "%2Foutside.pdf"] {
        assert_eq!(
            request(&state, "POST", &format!("{base}?path={path}"), true, None)
                .await
                .0,
            400
        );
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(temp.path().join("outside.pdf"), library.join("link.pdf"))
            .unwrap();
        assert_eq!(
            request(&state, "POST", &format!("{base}?path=link.pdf"), true, None)
                .await
                .0,
            400
        );
    }
    let thumbnail_pdf = format!("/api/roots/{}/thumbnail-pdf?path=report.pdf", root.id);
    assert_eq!(
        request(&state, "GET", &thumbnail_pdf, false, None).await.0,
        401
    );
    let (status, headers, body) = request(&state, "GET", &thumbnail_pdf, true, None).await;
    assert_eq!(status, 200);
    assert_eq!(headers[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(body, source);
    let url = format!("{base}?path=report.pdf");
    assert_eq!(request(&state, "POST", &url, false, None).await.0, 401);
    let (status, _, body) = request(&state, "POST", &url, true, None).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let ticket: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(ticket["length"], source.len());
    let pdf = format!("/api/layout/{}", ticket["id"].as_str().unwrap());
    let (status, headers, body) = request(&state, "GET", &pdf, true, None).await;
    assert_eq!(status, 200);
    assert_eq!(headers[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(body, source);
    assert_eq!(request(&state, "GET", &pdf, false, None).await.0, 401);
    let (status, headers, body) = request(&state, "GET", &pdf, true, Some("bytes=0-4")).await;
    assert_eq!(status, 206);
    assert_eq!(
        headers[header::CONTENT_RANGE],
        format!("bytes 0-4/{}", source.len())
    );
    assert_eq!(body, b"%PDF-");
    let (status, _, body) = request(&state, "GET", &pdf, true, Some("bytes=-16")).await;
    assert_eq!(status, 206);
    assert_eq!(body, source[source.len() - 16..]);
    assert_eq!(
        request(&state, "GET", &pdf, true, Some("bytes=9999999-"))
            .await
            .0,
        416
    );
    let (_, _, again) = request(&state, "POST", &url, true, None).await;
    let again: Value = serde_json::from_slice(&again).unwrap();
    assert_ne!(again["id"], ticket["id"]);
    assert_eq!(again["revision"], ticket["revision"]);
    let second_pdf = format!("/api/layout/{}", again["id"].as_str().unwrap());
    assert_eq!(request(&state, "DELETE", &pdf, true, None).await.0, 204);
    assert_eq!(request(&state, "DELETE", &pdf, true, None).await.0, 204);
    assert_eq!(request(&state, "GET", &pdf, true, None).await.0, 410);
    assert_eq!(request(&state, "GET", &second_pdf, true, None).await.0, 200);

    fs::write(
        library.join("report.pdf"),
        include_bytes!("../test-data/image-only.pdf"),
    )
    .unwrap();
    let (status, _, changed) = request(&state, "POST", &url, true, None).await;
    assert_eq!(status, 200);
    let changed: Value = serde_json::from_slice(&changed).unwrap();
    assert_ne!(changed["revision"], ticket["revision"]);
    assert_ne!(changed["id"], ticket["id"]);
    fs::write(library.join("broken.pdf"), b"not a PDF").unwrap();
    assert_eq!(
        request(
            &state,
            "POST",
            &format!("{base}?path=broken.pdf"),
            true,
            None
        )
        .await
        .0,
        400
    );
    let root_url = format!("/api/roots/{}", root.id);
    assert_eq!(
        request(&state, "DELETE", &root_url, true, None).await.0,
        204
    );
    assert_eq!(request(&state, "GET", &second_pdf, true, None).await.0, 410);
    state
        .engine
        .add_root(library.to_str().unwrap(), None, false)
        .unwrap();
    assert_eq!(request(&state, "GET", &second_pdf, true, None).await.0, 410);
}
