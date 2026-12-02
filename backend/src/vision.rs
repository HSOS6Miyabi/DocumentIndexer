use crate::{
    extract::MAX_EXTRACTED_BYTES,
    ocr::{self, Output},
    providers::{ProviderClient, embedding_namespace},
    types::{AppConfig, ModelConfig},
};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::File,
    io::{Cursor, Read},
    path::Path,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const IMAGE_LIMIT: usize = 10 * 1024 * 1024;
const DOCUMENT_TIMEOUT: Duration = Duration::from_secs(300);

pub(crate) fn model(config: &AppConfig) -> Option<&ModelConfig> {
    config.indexing.vision.model_id.as_ref().and_then(|id| {
        config
            .models
            .iter()
            .find(|model| &model.id == id && model.kind == "llm")
    })
}

pub(crate) fn supports_model(model: &ModelConfig) -> bool {
    fn contains_messages(value: &Value) -> bool {
        match value {
            Value::String(value) => value == "{{messages}}",
            Value::Array(values) => values.iter().any(contains_messages),
            Value::Object(values) => values.values().any(contains_messages),
            _ => false,
        }
    }
    model.kind == "llm"
        && (matches!(
            model.protocol.as_str(),
            "openai_chat" | "openai_responses" | "anthropic" | "ollama"
        ) || (model.protocol == "custom"
            && model
                .request_template
                .as_ref()
                .is_some_and(contains_messages)))
}

pub(crate) fn validate_config(config: &AppConfig) -> Result<()> {
    ensure!(
        (1..=100).contains(&config.indexing.vision.max_images),
        "每份文档的视觉分析数量应在 1 至 100 之间"
    );
    if config.indexing.vision.model_id.is_some() {
        let model = model(config).context("视觉模型不存在")?;
        ensure!(supports_model(model), "此模型接口不支持图片分析");
    }
    Ok(())
}

pub(crate) fn settings_changed(previous: &AppConfig, current: &AppConfig) -> bool {
    previous.indexing.vision != current.indexing.vision || model(previous) != model(current)
}

pub(crate) fn chunk_spec(base: &str, model: &ModelConfig, max_images: usize) -> String {
    format!("{base}:vision2:{}:{max_images}", embedding_namespace(model))
}

pub(crate) fn is_image(extension: &str) -> bool {
    matches!(extension, "png" | "jpg" | "jpeg" | "webp" | "gif")
}

pub(crate) fn mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else {
        None
    }
}

pub(crate) fn package(extension: &str) -> bool {
    matches!(
        extension,
        "docx"
            | "docm"
            | "dotx"
            | "dotm"
            | "pptx"
            | "pptm"
            | "ppsx"
            | "ppsm"
            | "potx"
            | "potm"
            | "xlsx"
            | "xlsm"
            | "xltx"
            | "xltm"
            | "xlam"
            | "xlsb"
            | "odt"
            | "odp"
            | "ods"
            | "epub"
    )
}

fn media_path(extension: &str, name: &str) -> bool {
    let media = name.starts_with("word/media/")
        || name.starts_with("ppt/media/")
        || name.starts_with("xl/media/")
        || name.starts_with("Pictures/")
        || extension == "epub";
    let ext = Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    media && is_image(&ext)
}

pub(crate) fn embedded_image(extension: &str, bytes: &[u8], asset: &str) -> Result<Vec<u8>> {
    ensure!(
        package(extension) && media_path(extension, asset),
        "不支持此文档图片资源"
    );
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let entry = archive.by_name(asset)?;
    ensure!(
        !entry.is_dir() && entry.size() <= IMAGE_LIMIT as u64,
        "图片资源超过大小限制"
    );
    let mut image = Vec::new();
    entry.take(IMAGE_LIMIT as u64 + 1).read_to_end(&mut image)?;
    ensure!(
        image.len() <= IMAGE_LIMIT && mime(&image).is_some(),
        "图片资源无效"
    );
    Ok(image)
}

fn legacy(extension: &str) -> bool {
    matches!(
        extension,
        "doc" | "dot" | "ppt" | "pps" | "pot" | "xls" | "xlt"
    )
}

pub(crate) fn supports(extension: &str) -> bool {
    is_image(extension) || extension == "pdf" || package(extension) || legacy(extension)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PagePixels {
    White,
    FaintEdge,
    Content,
}

fn pdf_page_pixels(bytes: &[u8]) -> Result<PagePixels> {
    let mut image = png::Decoder::new(Cursor::new(bytes)).read_info()?;
    let info = image.info();
    let height = info.height;
    ensure!(
        info.width <= 1600 && height <= 1600,
        "PDF 页面图像尺寸超出限制"
    );
    if !matches!(
        image.output_color_type(),
        (
            png::ColorType::Rgb | png::ColorType::Grayscale,
            png::BitDepth::Eight
        )
    ) || info.interlaced
    {
        return Ok(PagePixels::Content);
    }
    let mut result = PagePixels::White;
    let mut y = 0;
    while let Some(row) = image.next_row()? {
        let samples = row.data();
        if samples.iter().any(|v| *v != 255) {
            // Poppler can round a full-width edge of a white bitmap to 254 when scaling it.
            if result == PagePixels::White
                && (y < 2 || y + 2 >= height)
                && samples.iter().all(|v| *v == 254)
            {
                result = PagePixels::FaintEdge;
            } else {
                return Ok(PagePixels::Content);
            }
        }
        y += 1;
    }
    Ok(result)
}

struct Analyzer<'a> {
    client: ProviderClient,
    model: &'a ModelConfig,
    shutdown: &'a CancellationToken,
    deadline: Instant,
    remaining: usize,
    descriptions: HashMap<String, String>,
    output: Output,
}

impl Analyzer<'_> {
    fn warning(&mut self, warning: String, retry: bool) {
        self.output.warnings.push(warning);
        self.output.retry |= retry;
    }

    async fn image(&mut self, label: &str, bytes: &[u8]) -> Result<()> {
        ensure!(!self.shutdown.is_cancelled(), "服务正在停止");
        ensure!(Instant::now() < self.deadline, "视觉分析超时");
        if self.remaining == 0 {
            return Ok(());
        }
        self.remaining -= 1;
        let Some(mime) = mime(bytes) else {
            self.warning(format!("{label}：不支持此图片编码"), false);
            return Ok(());
        };
        if bytes.len() > IMAGE_LIMIT {
            self.warning(format!("{label}：图片超过 10 MiB"), false);
            return Ok(());
        }
        let key = blake3::hash(bytes).to_hex().to_string();
        let text = if let Some(text) = self.descriptions.get(&key) {
            text.clone()
        } else {
            let encoded = STANDARD.encode(bytes);
            let result = tokio::select! {
                _ = self.shutdown.cancelled() => return Err(anyhow::anyhow!("服务正在停止")),
                result = tokio::time::timeout(
                    self.deadline.saturating_duration_since(Instant::now()),
                    self.client.describe_image(self.model, mime, &encoded),
                ) => result,
            };
            match result {
                Ok(Ok(text)) => {
                    self.descriptions.insert(key, text.clone());
                    text
                }
                Ok(Err(error)) => {
                    self.warning(format!("{label}：视觉分析失败：{error}"), true);
                    return Ok(());
                }
                Err(_) => {
                    self.warning("视觉分析超时".into(), true);
                    return Ok(());
                }
            }
        };
        let display_label: String = label
            .chars()
            .filter(|ch| !ch.is_control())
            .take(500)
            .collect();
        let fragment = format!("\n\n[图片语义：{display_label}]\n{text}");
        ensure!(
            self.output.text.len() + fragment.len() <= MAX_EXTRACTED_BYTES,
            "图片描述超过文档文本大小限制"
        );
        self.output.text.push_str(&fragment);
        self.output.visuals.push((label.to_owned(), text));
        Ok(())
    }

    async fn package_images(&mut self, extension: &str, bytes: &[u8]) -> Result<()> {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            let name = entry.name().to_owned();
            if !media_path(extension, &name) || entry.is_dir() {
                continue;
            }
            if self.remaining == 0 {
                self.warning("已达到文档视觉分析数量上限".into(), false);
                break;
            }
            if entry.size() > IMAGE_LIMIT as u64 {
                self.warning(format!("{name}：图片超过 10 MiB"), false);
                continue;
            }
            let mut bytes = Vec::new();
            (&mut entry)
                .take(IMAGE_LIMIT as u64 + 1)
                .read_to_end(&mut bytes)?;
            self.image(&name, &bytes).await?;
        }
        Ok(())
    }

    async fn pdf_pages(&mut self, data_dir: &Path, bytes: &[u8]) -> Result<()> {
        let renderer = ocr::executable("DOCUMENT_INDEXER_PDFTOPPM", "pdftoppm")
            .context("PDF 图片语义分析需要安装 Poppler")?;
        let count = lopdf::Document::load_mem(bytes)?.get_pages().len();
        let workspace = ocr::workspace(data_dir)?;
        let directory = workspace.path();
        std::fs::write(directory.join("input.pdf"), bytes)?;
        let limit = count.min(self.remaining);
        for index in 1..=limit {
            let page = index.to_string();
            let render = |scale: &str| -> Result<Vec<u8>> {
                let image = directory.join("page.png");
                if image.exists() {
                    std::fs::remove_file(&image)?;
                }
                ocr::run(
                    &renderer,
                    directory,
                    &[
                        "-f",
                        &page,
                        "-l",
                        &page,
                        "-singlefile",
                        "-scale-to",
                        scale,
                        "-png",
                        "input.pdf",
                        "page",
                    ],
                    "page.png",
                    IMAGE_LIMIT as u64,
                    self.deadline,
                    self.shutdown,
                )?;
                let mut bytes = Vec::new();
                File::open(image)?
                    .take(IMAGE_LIMIT as u64 + 1)
                    .read_to_end(&mut bytes)?;
                Ok(bytes)
            };
            let bytes = render("1600")?;
            let blank = match pdf_page_pixels(&bytes)? {
                PagePixels::White => true,
                PagePixels::Content => false,
                PagePixels::FaintEdge => pdf_page_pixels(&render("1599")?)? == PagePixels::White,
            };
            if !blank {
                self.image(&format!("PDF 第 {index} 页"), &bytes).await?;
            }
        }
        if count > limit {
            self.warning(format!("{} 页超过视觉分析页数上限", count - limit), false);
        }
        Ok(())
    }

    async fn legacy_images(&mut self, extension: &str, bytes: &[u8]) -> Result<()> {
        let document = crate::office_preview::open_office(bytes.to_vec(), extension, false)?;
        let ir = document.to_ir();
        for (index, section) in ir.sections.iter().enumerate() {
            let value = serde_json::to_value(section)?;
            let mut stack = vec![&value];
            let mut number = 0;
            while let Some(item) = stack.pop() {
                if self.remaining == 0 {
                    self.warning("已达到文档视觉分析数量上限".into(), false);
                    return Ok(());
                }
                if item.get("type").and_then(Value::as_str) == Some("image") {
                    number += 1;
                    let label = format!("文档第 {} 部分 · 图片 {number}", index + 1);
                    if let Some(data) = item.get("data").and_then(Value::as_str)
                        && data.len() <= IMAGE_LIMIT.div_ceil(3) * 4
                        && let Ok(bytes) = STANDARD.decode(data)
                    {
                        self.image(&label, &bytes).await?;
                    } else {
                        self.warning(format!("{label}：无法提取图片数据"), false);
                    }
                } else if let Some(array) = item.as_array() {
                    stack.extend(array.iter().rev());
                } else if let Some(object) = item.as_object() {
                    stack.extend(object.values());
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn augment(
    native: Result<Output>,
    data_dir: &Path,
    extension: &str,
    bytes: &[u8],
    model: &ModelConfig,
    max_images: usize,
    shutdown: &CancellationToken,
) -> Result<Output> {
    let mut output = match native {
        Ok(output) => output,
        Err(error) => Output {
            text: String::new(),
            warnings: vec![format!("正文提取失败：{error}")],
            retry: true,
            visual_offset: None,
            visuals: Vec::new(),
        },
    };
    // The scanner is synchronous. Own the async runtime on a separate thread
    // so calls from async application tests do not nest Tokio runtimes.
    let analyzed = std::thread::scope(|scope| {
        scope
            .spawn(|| -> Result<Output> {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                runtime.block_on(async {
                    let mut analyzer = Analyzer {
                        client: ProviderClient::new()?,
                        model,
                        shutdown,
                        deadline: Instant::now() + DOCUMENT_TIMEOUT,
                        remaining: max_images,
                        descriptions: HashMap::new(),
                        output: Output::plain(String::new()),
                    };
                    let result = if is_image(extension) {
                        analyzer.image("原始图片", bytes).await
                    } else if extension == "pdf" {
                        analyzer.pdf_pages(data_dir, bytes).await
                    } else if package(extension) {
                        analyzer.package_images(extension, bytes).await
                    } else {
                        analyzer.legacy_images(extension, bytes).await
                    };
                    if let Err(error) = result {
                        analyzer.warning(format!("图片提取或分析失败：{error}"), true);
                    }
                    Ok(analyzer.output)
                })
            })
            .join()
            .map_err(|_| anyhow::anyhow!("视觉分析线程异常结束"))?
    });
    match analyzed {
        Ok(analyzed) => {
            output.retry |= analyzed.retry;
            output.warnings.extend(analyzed.warnings);
            ensure!(
                output.text.len() + analyzed.text.len() <= MAX_EXTRACTED_BYTES,
                "文档及图片描述超过文本大小限制"
            );
            output.visual_offset = Some(output.text.len());
            output.text.push_str(&analyzed.text);
            output.visuals = analyzed.visuals;
        }
        Err(error) => {
            output.retry = true;
            output.warnings.push(format!("视觉分析失败：{error}"));
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendered_pdf_pages_preserve_even_one_faint_pixel() {
        for (color, channels) in [(png::ColorType::Rgb, 3), (png::ColorType::Grayscale, 1)] {
            for last in [255, 254, 0] {
                let mut pixels = vec![255; 7 * 4 * channels];
                *pixels.last_mut().unwrap() = last;
                let mut data = Vec::new();
                let mut encoder = png::Encoder::new(&mut data, 7, 4);
                encoder.set_color(color);
                encoder.set_depth(png::BitDepth::Eight);
                encoder
                    .write_header()
                    .unwrap()
                    .write_image_data(&pixels)
                    .unwrap();
                assert_eq!(
                    pdf_page_pixels(&data).unwrap(),
                    if last == 255 {
                        PagePixels::White
                    } else {
                        PagePixels::Content
                    }
                );
            }
        }
        assert!(pdf_page_pixels(b"not a PNG").is_err());
    }

    #[test]
    fn only_a_single_faint_edge_row_needs_a_second_render() {
        for (ys, expected) in [
            (vec![1], PagePixels::FaintEdge),
            (vec![4], PagePixels::Content),
            (vec![1, 4], PagePixels::Content),
        ] {
            let mut pixels = vec![255; 8 * 8];
            for y in ys {
                pixels[y * 8..(y + 1) * 8].fill(254);
            }
            let mut data = Vec::new();
            let mut encoder = png::Encoder::new(&mut data, 8, 8);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&pixels)
                .unwrap();
            assert_eq!(pdf_page_pixels(&data).unwrap(), expected);
        }
    }

    #[test]
    fn image_signature_and_model_configuration() {
        assert_eq!(mime(b"\x89PNG\r\n\x1a\n"), Some("image/png"));
        assert_eq!(mime(b"\xff\xd8\xff"), Some("image/jpeg"));
        assert_eq!(mime(b"not an image"), None);
        assert!(supports("pptx"));
        assert!(supports("pdf"));
        assert!(!supports("md"));
        let mut config = AppConfig::default();
        assert!(validate_config(&config).is_ok());
        config.indexing.vision.model_id = Some("missing".into());
        assert!(validate_config(&config).is_err());
    }
}
