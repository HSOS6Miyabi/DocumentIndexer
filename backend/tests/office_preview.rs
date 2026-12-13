use axum::{body::Body, http::Request};
use document_indexer::app::{AppState, router};
use http_body_util::BodyExt;
use serde_json::Value;
use std::{fs, path::Path, sync::Arc};
use tower::ServiceExt;

async fn get(state: &Arc<AppState>, path: &str, authorized: bool) -> (u16, Value) {
    let mut request = Request::builder().uri(path).header("host", "localhost");
    if authorized {
        request = request.header("authorization", "Bearer test-token");
    }
    let response = router(state.clone())
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

fn fixtures() -> [(&'static str, &'static str, &'static [u8]); 6] {
    [
        (
            "legacy.doc",
            "word",
            include_bytes!("../test-data/legacy.doc"),
        ),
        (
            "sample.docx",
            "word",
            include_bytes!("../test-data/sample.docx"),
        ),
        (
            "legacy.xls",
            "workbook",
            include_bytes!("../test-data/legacy.xls"),
        ),
        (
            "sample.xlsx",
            "workbook",
            include_bytes!("../test-data/sample.xlsx"),
        ),
        (
            "legacy.ppt",
            "slides",
            include_bytes!("../test-data/legacy.ppt"),
        ),
        (
            "sample.pptx",
            "slides",
            include_bytes!("../test-data/sample.pptx"),
        ),
    ]
}

#[tokio::test]
async fn six_office_formats_preview_before_and_after_indexing() {
    let temp = tempfile::tempdir().unwrap();
    let library = temp.path().join("documents");
    fs::create_dir(&library).unwrap();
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
    // Wait for the monitor's initial scan of the empty, non-watched library.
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
    for (name, kind, bytes) in fixtures() {
        fs::write(library.join(name), bytes).unwrap();
        let path = format!("/api/roots/{}/office?path={name}", root.id);
        let (status, preview) = get(&state, &path, true).await;
        assert_eq!(status, 200, "{name}: {preview}");
        assert_eq!(preview["kind"], kind);
        assert_eq!(
            preview["format"],
            Path::new(name).extension().unwrap().to_str().unwrap()
        );
        assert_eq!(preview["title"], name);
        if kind == "workbook" {
            assert!(!preview["sheets"].as_array().unwrap().is_empty());
            assert!(preview["sheet"]["cells"].is_array());
        } else {
            assert!(!preview["sections"].as_array().unwrap().is_empty());
        }
        assert_eq!(fs::read(library.join(name)).unwrap(), bytes);
    }
    assert_eq!(state.engine.status().unwrap().documents, 0);
    let job = state.engine.scan(&root.id, &state.config.get()).unwrap();
    assert!(job.errors.is_empty(), "{:?}", job.errors);
    assert_eq!(state.engine.status().unwrap().documents, 6);
    let entries = state.engine.list_directory(&root.id, "", 0, 100).unwrap();
    for entry in entries.entries {
        let id = entry.document_id.unwrap();
        let (status, preview) = get(&state, &format!("/api/documents/{id}/office"), true).await;
        assert_eq!(status, 200, "{}: {preview}", entry.name);
        assert_eq!(preview["title"], entry.name);
        let document = state.engine.get_document(&id).unwrap().unwrap();
        assert!(!document.content.is_empty(), "{}", entry.name);
    }
}

#[tokio::test]
async fn spreadsheet_formulas_sheet_switching_and_access_controls() {
    let temp = tempfile::tempdir().unwrap();
    let library = temp.path().join("documents");
    fs::create_dir(&library).unwrap();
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
    let base = format!("/api/roots/{}/office", root.id);
    fs::write(
        library.join("formula.xls"),
        include_bytes!("../test-data/legacy-formula.xls"),
    )
    .unwrap();
    fs::write(
        library.join("sample.xlsx"),
        include_bytes!("../test-data/sample.xlsx"),
    )
    .unwrap();
    fs::write(
        temp.path().join("outside.xls"),
        include_bytes!("../test-data/legacy.xls"),
    )
    .unwrap();
    let (status, _) = get(&state, &format!("{base}?path=formula.xls"), false).await;
    assert_eq!(status, 401);
    for path in [
        "../outside.xls",
        "%2e%2e%2foutside.xls",
        "%2Foutside.xls",
        "",
    ] {
        let (status, _) = get(&state, &format!("{base}?path={path}"), true).await;
        assert_eq!(status, 400);
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(temp.path().join("outside.xls"), library.join("link.xls"))
            .unwrap();
        let (status, _) = get(&state, &format!("{base}?path=link.xls"), true).await;
        assert_eq!(status, 400);
    }
    let (status, preview) = get(&state, &format!("{base}?path=formula.xls"), true).await;
    assert_eq!(status, 200, "{preview}");
    let sheet = preview["sheet"]["cells"].as_array().unwrap();
    assert!(
        sheet
            .iter()
            .flat_map(|row| row.as_array().unwrap())
            .any(|cell| cell["formula"]
                .as_str()
                .is_some_and(|value| !value.is_empty())),
        "{preview}"
    );
    let (status, preview) = get(&state, &format!("{base}?path=sample.xlsx"), true).await;
    assert_eq!(status, 200, "{preview}");
    assert_eq!(preview["sheets"][0]["name"], "中文工作表");
    let revision = preview["revision"].as_str().unwrap();
    let (status, preview) = get(
        &state,
        &format!("{base}?path=sample.xlsx&sheet=1&formatted=true&revision={revision}"),
        true,
    )
    .await;
    assert_eq!(status, 200, "{preview}");
    assert_eq!(preview["sheet"]["index"], 1);
    assert!(preview["formatted_section"].is_object());
    assert_eq!(preview["revision"], revision);
    let (status, _) = get(&state, &format!("{base}?path=sample.xlsx&sheet=99"), true).await;
    assert_eq!(status, 400);
    let (status, _) = get(
        &state,
        &format!("{base}?path=sample.xlsx&revision=old"),
        true,
    )
    .await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn thumbnail_uses_valid_embedded_image_when_other_candidates_are_damaged() {
    use std::io::Write;
    let directory = tempfile::tempdir().unwrap();
    let library = directory.path().join("documents");
    fs::create_dir(&library).unwrap();
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 64, 32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&vec![42; 64 * 32 * 3])
            .unwrap();
    }
    let mut archive = zip::ZipWriter::new(fs::File::create(library.join("preview.docx")).unwrap());
    for (name, contents) in [
        ("docProps/thumbnail.jpeg", &[0xff, 0xd8, 0xff, 0xd9][..]),
        ("docProps/thumbnail.png", &b"\x89PNG\r\n\x1a\n"[..]),
        ("Thumbnails/thumbnail.png", png.as_slice()),
    ] {
        archive
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(contents).unwrap();
    }
    archive.finish().unwrap();
    let data = directory.path().join("data");
    let state = AppState::open(
        &data,
        Some("test-token".into()),
        vec!["localhost".into()],
        vec![],
    )
    .unwrap();
    let root = state
        .engine
        .add_root(library.to_str().unwrap(), None, false)
        .unwrap();
    let path = format!("/api/roots/{}/thumbnail?path=preview.docx", root.id);
    for _ in 0..2 {
        let response = router(state.clone())
            .oneshot(
                Request::builder()
                    .uri(&path)
                    .header("host", "localhost")
                    .header("authorization", "Bearer test-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["content-type"], "image/png");
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((frame.width, frame.height), (64, 32));
        assert!(
            pixels[..frame.buffer_size()]
                .iter()
                .all(|pixel| *pixel == 42)
        );
    }
}
