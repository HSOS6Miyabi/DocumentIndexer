use crate::{
    app::{ApiError, ApiResult, AppState, blocking},
    cloud::{self, ExportFile, Version},
    file_manager::selected,
    file_metadata::read_preview_file,
    office_preview::indexed_path,
    thumbnail_cache::{Cache, Image as CachedImage, Key},
};
use anyhow::{Context, Result, ensure};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::{
    fs,
    io::{Cursor, Read},
    path::{Path as FsPath, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

pub(crate) const MAX_THUMBNAIL: usize = crate::thumbnail_cache::MAX_IMAGE;
const MAX_SOURCE: u64 = 64 * 1024 * 1024;
const EDGE: u32 = 256;
type Image = (Vec<u8>, &'static str);

pub(crate) struct ThumbnailStore {
    pub(crate) cache: Cache,
    pub(crate) slots: Arc<tokio::sync::Semaphore>,
    requests: [tokio::sync::Mutex<()>; 64],
}

impl ThumbnailStore {
    pub(crate) fn open(directory: &FsPath) -> Self {
        Self {
            cache: Cache::open(directory),
            slots: Arc::new(tokio::sync::Semaphore::new(2)),
            requests: std::array::from_fn(|_| tokio::sync::Mutex::new(())),
        }
    }

    async fn lock(&self, root: &str, path: &str) -> tokio::sync::MutexGuard<'_, ()> {
        let mut hash = blake3::Hasher::new();
        hash.update(root.as_bytes());
        hash.update(&[0]);
        hash.update(path.as_bytes());
        let index = usize::from(hash.finalize().as_bytes()[0]) % self.requests.len();
        self.requests[index].lock().await
    }
}

#[derive(Deserialize)]
pub(crate) struct Original {
    path: String,
    #[serde(default)]
    local_only: bool,
}

#[derive(Deserialize)]
pub(crate) struct Indexed {
    #[serde(default)]
    local_only: bool,
}

fn missing() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "缩略图不可用".into())
}

fn image_response(image: CachedImage, source: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, image.1),
            (header::CACHE_CONTROL, "private, no-store"),
            (
                header::HeaderName::from_static("x-thumbnail-source"),
                source,
            ),
        ],
        Body::from(image.0),
    )
        .into_response()
}

fn resize_png(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info()?;
    let info = reader.info();
    ensure!(
        info.width > 0
            && info.height > 0
            && u64::from(info.width) * u64::from(info.height) <= 16_000_000,
        "图片尺寸超出限制"
    );
    let mut pixels = vec![0; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut pixels)?;
    let channels = match frame.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::Rgb => 3,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => anyhow::bail!("不支持此 PNG 色彩格式"),
    };
    let longest = frame.width.max(frame.height).max(EDGE);
    let width = (frame.width * EDGE / longest).max(1);
    let height = (frame.height * EDGE / longest).max(1);
    let mut scaled = Vec::with_capacity((width * height) as usize * channels);
    for y in 0..height {
        let source_y = y * frame.height / height;
        for x in 0..width {
            let source_x = x * frame.width / width;
            let offset = source_y as usize * frame.line_size + source_x as usize * channels;
            scaled.extend_from_slice(&pixels[offset..offset + channels]);
        }
    }
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(frame.color_type);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(&scaled)?;
    }
    Ok(output)
}

fn rasterize(state: &AppState, bytes: &[u8], pdf: bool, extension: &str) -> Result<Image> {
    let directory = crate::ocr::workspace(state.engine.data_directory())?;
    let deadline = Instant::now() + Duration::from_secs(15);
    if pdf {
        let renderer = crate::ocr::executable("DOCUMENT_INDEXER_PDFTOPPM", "pdftoppm")
            .context("PDF 缩略图需要 Poppler")?;
        fs::write(directory.path().join("source.pdf"), bytes)?;
        crate::ocr::run(
            &renderer,
            directory.path(),
            &[
                "-f",
                "1",
                "-l",
                "1",
                "-singlefile",
                "-scale-to",
                "256",
                "-png",
                "source.pdf",
                "thumb",
            ],
            "thumb.png",
            MAX_THUMBNAIL as u64,
            deadline,
            &state.shutdown,
        )?;
    } else {
        let renderer = crate::ocr::executable("DOCUMENT_INDEXER_IMAGEMAGICK", "magick")
            .context("此图片格式需要 ImageMagick")?;
        let coder = match extension {
            "jpg" | "jpeg" => "jpeg",
            "gif" => "gif",
            "webp" => "webp",
            "bmp" => "bmp",
            "tif" | "tiff" => "tiff",
            "png" => "png",
            _ => anyhow::bail!("不支持此图片格式"),
        };
        fs::write(directory.path().join("source"), bytes)?;
        let input = format!("{coder}:source[0]");
        crate::ocr::run(
            &renderer,
            directory.path(),
            &[
                "-limit",
                "memory",
                "128MiB",
                "-limit",
                "map",
                "128MiB",
                "-limit",
                "disk",
                "0",
                "-limit",
                "time",
                "10",
                &input,
                "-auto-orient",
                "-thumbnail",
                "256x256>",
                "-strip",
                "PNG:thumb.png",
            ],
            "thumb.png",
            MAX_THUMBNAIL as u64,
            deadline,
            &state.shutdown,
        )?;
    }
    let output = read_preview_file(&directory.path().join("thumb.png"), MAX_THUMBNAIL as u64)?;
    Ok((resize_png(&output)?, "image/png"))
}

pub(crate) fn validate_thumbnail(bytes: &[u8], mime: &str) -> Result<()> {
    ensure!(
        bytes.len() <= MAX_THUMBNAIL && crate::vision::mime(bytes) == Some(mime),
        "缩略图格式或大小无效"
    );
    match mime {
        "image/png" => {
            let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info()?;
            let info = reader.info();
            ensure!(
                info.width > 0 && info.height > 0 && info.width <= EDGE && info.height <= EDGE,
                "PNG 缩略图尺寸无效"
            );
            let mut pixels = vec![0; reader.output_buffer_size()];
            reader.next_frame(&mut pixels)?;
            reader.finish()?;
        }
        "image/jpeg" => {
            let mut decoder = jpeg_decoder::Decoder::new(Cursor::new(bytes));
            decoder.set_max_decoding_buffer_size(64_000_000);
            decoder.read_info()?;
            let info = decoder.info().context("JPEG 缩略图信息无效")?;
            ensure!(
                info.width > 0
                    && info.height > 0
                    && u64::from(info.width) * u64::from(info.height) <= 16_000_000,
                "JPEG 缩略图尺寸无效"
            );
            let pixels = decoder.decode()?;
            ensure!(!pixels.is_empty(), "JPEG 缩略图没有像素");
        }
        _ => anyhow::bail!("不支持此缩略图格式"),
    }
    Ok(())
}

fn embedded_thumbnail(bytes: &[u8]) -> Result<Image> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    for name in [
        "docProps/thumbnail.jpeg",
        "docProps/thumbnail.jpg",
        "docProps/thumbnail.png",
        "Thumbnails/thumbnail.png",
    ] {
        let candidate = (|| -> Result<Image> {
            let entry = archive.by_name(name)?;
            ensure!(
                entry.size() <= MAX_THUMBNAIL as u64 && !entry.is_dir(),
                "缩略图资源无效"
            );
            let mut bytes = Vec::new();
            entry
                .take(MAX_THUMBNAIL as u64 + 1)
                .read_to_end(&mut bytes)?;
            ensure!(bytes.len() <= MAX_THUMBNAIL, "缩略图超过大小限制");
            match crate::vision::mime(&bytes) {
                Some("image/png") => Ok((resize_png(&bytes)?, "image/png")),
                Some("image/jpeg") => {
                    validate_thumbnail(&bytes, "image/jpeg")?;
                    Ok((bytes, "image/jpeg"))
                }
                _ => anyhow::bail!("不支持此缩略图格式"),
            }
        })();
        if let Ok(image) = candidate {
            return Ok(image);
        }
    }
    anyhow::bail!("文档没有可用的内嵌缩略图")
}

fn render(state: &AppState, path: &FsPath) -> Result<Image> {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let supported = matches!(
        extension.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "tif"
            | "tiff"
            | "pdf"
            | "doc"
            | "dot"
            | "docx"
            | "docm"
            | "dotx"
            | "dotm"
            | "xls"
            | "xlt"
            | "xlsx"
            | "xlsm"
            | "xltx"
            | "xltm"
            | "xlsb"
            | "ppt"
            | "pps"
            | "pot"
            | "pptx"
            | "pptm"
            | "ppsx"
            | "ppsm"
            | "potx"
            | "potm"
            | "odt"
            | "odp"
            | "ods"
            | "rtf"
    );
    ensure!(supported, "不支持此文件格式");
    #[cfg(windows)]
    if let Some(bytes) = crate::thumbnail_windows::cached(path)
        && let Ok(bytes) = resize_png(&bytes)
        && bytes.len() <= MAX_THUMBNAIL
    {
        return Ok((bytes, "image/png"));
    }
    let bytes = read_preview_file(path, MAX_SOURCE)?;
    match extension.as_str() {
        "png" => Ok((resize_png(&bytes)?, "image/png")),
        "pdf" => rasterize(state, &bytes, true, &extension),
        "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" => {
            rasterize(state, &bytes, false, &extension)
        }
        _ => {
            if let Ok(image) = embedded_thumbnail(&bytes) {
                return Ok(image);
            }
            ensure!(
                crate::ocr::executable("DOCUMENT_INDEXER_PDFTOPPM", "pdftoppm").is_some(),
                "Office 缩略图需要 Poppler"
            );
            let renderer = std::env::var_os("DOCUMENT_INDEXER_OFFICE_RENDERER")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute() && p.is_file())
                .context("Office 缩略图需要 LibreOffice")?;
            let pdf = crate::layout_preview::convert(
                &renderer,
                state.engine.data_directory(),
                &extension,
                &bytes,
                &state.shutdown,
            )?;
            rasterize(state, &pdf, true, "pdf")
        }
    }
}

fn local(state: &AppState, path: &FsPath, expected: &Version) -> Result<CachedImage> {
    ensure!(
        cloud::version(path, &expected.path)? == *expected,
        "文件版本已变化"
    );
    let identity = crate::file_metadata::source_identity(path)?;
    let key = Key::new(path, expected, &identity, None);
    if let Some(image) = state.thumbnails.cache.get(path, expected, key) {
        ensure!(
            cloud::version(path, &expected.path)? == *expected
                && crate::file_metadata::source_identity(path)? == identity,
            "文件版本已变化"
        );
        return Ok(image);
    }
    let (bytes, mime) = render(state, path)?;
    let image = (axum::body::Bytes::from(bytes), mime);
    ensure!(
        image.0.len() <= MAX_THUMBNAIL
            && cloud::version(path, &expected.path)? == *expected
            && crate::file_metadata::source_identity(path)? == identity,
        "文件版本已变化或缩略图超过大小限制"
    );
    state.thumbnails.cache.put(path, expected, key, &image);
    ensure!(
        cloud::version(path, &expected.path)? == *expected
            && crate::file_metadata::source_identity(path)? == identity,
        "文件版本已变化"
    );
    Ok(image)
}

async fn response(
    state: Arc<AppState>,
    root_id: String,
    relative: String,
    path: PathBuf,
    local_only: bool,
) -> ApiResult<Response> {
    let _request = state.thumbnails.lock(&root_id, &relative).await;
    let expected = cloud::version(&path, &relative)?;
    if !local_only
        && let Some(image) = cloud::remote_thumbnail(&state, &root_id, &path, &expected).await
        && cloud::version(&path, &relative).is_ok_and(|v| v == expected)
    {
        return Ok(image_response(image, "cloud"));
    }
    let permit = state
        .thumbnails
        .slots
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| missing())?;
    let worker = state.clone();
    let result = blocking(move || {
        let state = worker;
        let _permit = permit;
        state.engine.with_file_read(|| {
            let checked = selected(&state.engine, &root_id, &relative)?;
            local(&state, &checked, &cloud::version(&checked, &relative)?)
        })
    })
    .await
    .map_err(|_| missing())?;
    Ok(image_response(result, "local"))
}

pub(crate) async fn original(
    State(state): State<Arc<AppState>>,
    Path(root_id): Path<String>,
    Query(request): Query<Original>,
) -> ApiResult<Response> {
    let engine = state.engine.clone();
    let id = root_id.clone();
    let relative = request.path;
    let relative_clone = relative.clone();
    let path = blocking(move || selected(&engine, &id, &relative_clone)).await?;
    response(state, root_id, relative, path, request.local_only).await
}

pub(crate) async fn indexed(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(request): Query<Indexed>,
) -> ApiResult<Response> {
    let engine = state.engine.clone();
    let (root_id, relative, path) = blocking(move || {
        let path = indexed_path(&engine, &id)?;
        let root_id = if cloud::is_cloud_id(&id) {
            cloud::document_root_id(&id)?
        } else {
            engine.document_location(&id)?.context("文档不存在")?.0
        };
        let root = engine.registered_root_path(&root_id)?;
        let relative = path
            .strip_prefix(&root)?
            .components()
            .map(|p| p.as_os_str().to_str().context("文件路径无效"))
            .collect::<Result<Vec<_>>>()?
            .join("/");
        Ok((root_id, relative, path))
    })
    .await?;
    response(state, root_id, relative, path, request.local_only).await
}

async fn pdf_source(
    state: Arc<AppState>,
    root_id: Option<String>,
    id_or_path: String,
) -> ApiResult<Response> {
    let permit = state
        .thumbnails
        .slots
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| missing())?;
    let bytes = blocking(move || {
        let _permit = permit;
        let (extension, bytes) = state.engine.with_file_read(|| {
            let path = match root_id {
                Some(id) => selected(&state.engine, &id, &id_or_path)?,
                None => indexed_path(&state.engine, &id_or_path)?,
            };
            let extension = path
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            Ok((extension, read_preview_file(&path, MAX_SOURCE)?))
        })?;
        let pdf = if extension == "pdf" {
            bytes
        } else {
            let renderer = std::env::var_os("DOCUMENT_INDEXER_OFFICE_RENDERER")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute() && path.is_file())
                .context("Office 缩略图需要 LibreOffice")?;
            crate::layout_preview::convert(
                &renderer,
                state.engine.data_directory(),
                &extension,
                &bytes,
                &state.shutdown,
            )?
        };
        ensure!(
            pdf.len() as u64 <= MAX_SOURCE && crate::layout_preview::is_pdf(&pdf),
            "无效的缩略图 PDF 或文件超过大小限制"
        );
        Ok(pdf)
    })
    .await
    .map_err(|_| missing())?;
    Ok((
        [(header::CONTENT_TYPE, "application/pdf")],
        Body::from(bytes),
    )
        .into_response())
}

pub(crate) async fn original_pdf(
    State(state): State<Arc<AppState>>,
    Path(root_id): Path<String>,
    Query(request): Query<Original>,
) -> ApiResult<Response> {
    pdf_source(state, Some(root_id), request.path).await
}

pub(crate) async fn indexed_pdf(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    pdf_source(state, None, id).await
}

pub(crate) async fn export(
    State(state): State<Arc<AppState>>,
    Query(request): Query<ExportFile>,
) -> ApiResult<Response> {
    let root_id = cloud::export_root(&state, &request.workspace)?;
    let expected = request.version();
    let _request = state.thumbnails.lock(&root_id, &expected.path).await;
    let permit = state
        .thumbnails
        .slots
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| missing())?;
    let worker = state.clone();
    let image = blocking(move || {
        let state = worker;
        let _permit = permit;
        state.engine.with_file_read(|| {
            let path = selected(&state.engine, &root_id, &expected.path)?;
            if cloud::version(&path, &expected.path)? != expected {
                return Ok(None);
            }
            let image = local(&state, &path, &expected)?;
            Ok(Some(image))
        })
    })
    .await
    .map_err(|_| missing())?;
    Ok(image_response(
        image.ok_or_else(|| ApiError(StatusCode::CONFLICT, "文件版本已变化".into()))?,
        "cloud",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_jpeg_and_rejects_undecodable_images() -> Result<()> {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let jpeg = STANDARD.decode(concat!(
            "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/",
            "wAALCAACAAIBAREA/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0Kx",
            "wRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKzt",
            "LW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/9oACAEBAAA/AEr/2Q=="
        ))?;
        validate_thumbnail(&jpeg, "image/jpeg")?;
        assert!(validate_thumbnail(&[0xff, 0xd8, 0xff, 0xd9], "image/jpeg").is_err());
        assert!(validate_thumbnail(b"\x89PNG\r\n\x1a\n", "image/png").is_err());
        Ok(())
    }

    #[test]
    fn png_thumbnail_preserves_aspect_ratio_and_bounds() -> Result<()> {
        let mut image = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut image, 512, 128);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()?
                .write_image_data(&vec![128; 512 * 128 * 3])?;
        }
        let thumbnail = resize_png(&image)?;
        let reader = png::Decoder::new(Cursor::new(thumbnail)).read_info()?;
        assert_eq!((reader.info().width, reader.info().height), (256, 64));
        Ok(())
    }
}
