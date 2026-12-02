use crate::{
    app::{ApiError, ApiResult, AppState, blocking},
    core::Engine,
    file_manager::{ordinary, root_path, selected},
};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use calamine::{Data, Range, Reader, SheetVisible};
use office_oxide::{
    Document, DocumentFormat,
    ir::Section,
    options::{OnIncomplete, ParseOptions},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Cursor, Read, Write},
    path::{Path as FsPath, PathBuf},
    sync::{Arc, atomic::Ordering},
};

const INPUT_LIMIT: usize = 64 * 1024 * 1024;
const RESPONSE_LIMIT: usize = 64 * 1024 * 1024;
const ROWS: u32 = 80;
const COLS: u32 = 24;
const MAX_CELL_CHARS: usize = 32_768;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Word,
    Workbook,
    Slides,
}

fn kind(extension: &str) -> Option<Kind> {
    match extension {
        "doc" | "dot" | "docx" | "docm" | "dotx" | "dotm" => Some(Kind::Word),
        "ppt" | "pps" | "pot" | "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" => {
            Some(Kind::Slides)
        }
        "xls" | "xlt" | "xlsx" | "xlsm" | "xltx" | "xltm" | "xlam" | "xlsb" | "ods" => {
            Some(Kind::Workbook)
        }
        _ => None,
    }
}

pub(crate) fn open_office(bytes: Vec<u8>, extension: &str, strict: bool) -> Result<Document> {
    let format = match extension {
        "doc" | "dot" => DocumentFormat::Doc,
        "ppt" | "pps" | "pot" => DocumentFormat::Ppt,
        "docx" | "docm" | "dotx" | "dotm" => DocumentFormat::Docx,
        "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" => DocumentFormat::Pptx,
        "xls" | "xlt" => DocumentFormat::Xls,
        "xlsx" | "xlsm" | "xltx" | "xltm" | "xlam" => DocumentFormat::Xlsx,
        _ => bail!("不支持此 Office 格式"),
    };
    let mut options = ParseOptions::strict();
    if !strict {
        options.on_incomplete = OnIncomplete::Report;
    }
    options.include_deleted_text = false;
    options.include_hidden_text = false;
    options.lazy_pictures = true;
    Document::from_reader_with(Cursor::new(bytes), format, &options).context("无法解析 Office 文档")
}

#[derive(Default, Deserialize)]
pub(crate) struct PreviewRequest {
    path: Option<String>,
    asset: Option<String>,
    chunk: Option<String>,
    sheet: Option<usize>,
    row: Option<u32>,
    column: Option<u32>,
    #[serde(default)]
    formatted: bool,
    revision: Option<String>,
}

#[derive(Serialize)]
struct SheetInfo {
    name: String,
    hidden: bool,
}

#[derive(Serialize)]
struct Cell {
    value: String,
    formula: Option<String>,
    kind: &'static str,
}

#[derive(Serialize)]
struct SheetPage {
    index: usize,
    row: u32,
    column: u32,
    rows: u32,
    columns: u32,
    total_rows: u32,
    total_columns: u32,
    cells: Vec<Vec<Cell>>,
}

#[derive(Serialize)]
struct Preview {
    kind: Kind,
    format: String,
    revision: String,
    title: String,
    author: Option<String>,
    warnings: Vec<String>,
    sections: Vec<Section>,
    sheets: Vec<SheetInfo>,
    sheet: Option<SheetPage>,
    formatted_available: bool,
    formatted_section: Option<Section>,
}

struct LimitedBuffer(Vec<u8>);
impl Write for LimitedBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) > RESPONSE_LIMIT {
            return Err(io::Error::other("Office 预览数据超过 64 MiB"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn read_file(path: &FsPath) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(ordinary(&metadata) && metadata.is_file(), "请选择普通文件");
    ensure!(
        metadata.len() <= INPUT_LIMIT as u64,
        "原始文件预览支持最大 64 MiB 的文件"
    );
    let file = File::open(path)?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(INPUT_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    let after = fs::symlink_metadata(path)?;
    ensure!(
        bytes.len() <= INPUT_LIMIT
            && after.len() == metadata.len()
            && after.modified().ok() == metadata.modified().ok()
            && ordinary(&after),
        "文件在读取期间发生变化，请刷新预览"
    );
    Ok(bytes)
}

pub(crate) fn indexed_path(engine: &Engine, id: &str) -> Result<PathBuf> {
    let (root_id, path) = engine.document_location(id)?.context("索引文档不存在")?;
    let root = root_path(engine, &root_id)?;
    let path = FsPath::new(&path);
    let relative = path.strip_prefix(&root).context("原始文件不在资料库中")?;
    let relative = relative
        .components()
        .map(|component| component.as_os_str().to_str().context("文件路径无效"))
        .collect::<Result<Vec<_>>>()?
        .join("/");
    selected(engine, &root_id, &relative)
}

fn bounds<T: calamine::CellType>(range: &Range<T>) -> (u32, u32) {
    range
        .end()
        .map_or((0, 0), |(r, c)| (r.saturating_add(1), c.saturating_add(1)))
}

fn cell(value: Option<&Data>, formula: Option<&String>) -> Cell {
    let (value, kind) = match value {
        Some(Data::DateTime(value)) if value.is_datetime() => {
            let (y, m, d, h, min, s, ms) = value.to_ymd_hms_milli();
            let date = if h == 0 && min == 0 && s == 0 && ms == 0 {
                format!("{y:04}-{m:02}-{d:02}")
            } else {
                format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02}.{ms:03}")
            };
            (date, "date")
        }
        Some(Data::Int(value)) => (value.to_string(), "number"),
        Some(Data::Float(value)) => (value.to_string(), "number"),
        Some(Data::Bool(value)) => (value.to_string().to_uppercase(), "boolean"),
        Some(Data::Error(value)) => (value.to_string(), "error"),
        Some(value) => (value.to_string(), "text"),
        None => (String::new(), "text"),
    };
    Cell {
        value: value.chars().take(MAX_CELL_CHARS).collect(),
        formula: formula
            .filter(|f| !f.is_empty())
            .map(|f| f.chars().take(MAX_CELL_CHARS).collect()),
        kind,
    }
}

fn workbook_preview(
    bytes: Vec<u8>,
    extension: &str,
    request: &PreviewRequest,
    preview: &mut Preview,
) -> Result<()> {
    preview.formatted_available = !matches!(extension, "xlsb" | "ods");
    let mut workbook = calamine::open_workbook_auto_from_rs(Cursor::new(bytes.as_slice()))
        .context("无法打开电子表格")?;
    preview.sheets = workbook
        .sheets_metadata()
        .iter()
        .map(|sheet| SheetInfo {
            name: sheet.name.clone(),
            hidden: sheet.visible != SheetVisible::Visible,
        })
        .collect();
    if preview.sheets.is_empty() {
        return Ok(());
    }
    let index = request
        .sheet
        .unwrap_or_else(|| preview.sheets.iter().position(|s| !s.hidden).unwrap_or(0));
    let name = preview
        .sheets
        .get(index)
        .context("工作表不存在")?
        .name
        .clone();
    let range = workbook.worksheet_range(&name)?;
    let formulas = match workbook.worksheet_formula(&name) {
        Ok(value) => value,
        Err(error) => {
            preview
                .warnings
                .push(format!("无法读取工作表公式：{error}"));
            Range::empty()
        }
    };
    let (value_rows, value_columns) = bounds(&range);
    let (formula_rows, formula_columns) = bounds(&formulas);
    let total_rows = value_rows.max(formula_rows).max(1);
    let total_columns = value_columns.max(formula_columns).max(1);
    let row = request.row.unwrap_or(0).min(total_rows - 1);
    let column = request.column.unwrap_or(0).min(total_columns - 1);
    let rows = ROWS.min(total_rows - row);
    let columns = COLS.min(total_columns - column);
    let cells = (row..row + rows)
        .map(|r| {
            (column..column + columns)
                .map(|c| cell(range.get_value((r, c)), formulas.get_value((r, c))))
                .collect()
        })
        .collect();
    preview.sheet = Some(SheetPage {
        index,
        row,
        column,
        rows,
        columns,
        total_rows,
        total_columns,
        cells,
    });
    drop(workbook);
    if request.formatted && preview.formatted_available {
        match open_office(bytes, extension, false) {
            Ok(document) => {
                let mut ir = document.to_ir();
                preview.warnings.append(&mut ir.metadata.warnings);
                if ir.metadata.text_truncated {
                    preview
                        .warnings
                        .push("工作表格式预览因资源限制而截断".into());
                }
                preview.formatted_section = ir
                    .sections
                    .into_iter()
                    .find(|section| section.title.as_deref() == Some(name.as_str()));
                if preview.formatted_section.is_none() {
                    preview.warnings.push("当前工作表没有可用的格式预览".into());
                }
            }
            Err(error) => preview.warnings.push(format!("格式预览不可用：{error:#}")),
        }
    }
    Ok(())
}

fn parse(
    bytes: Vec<u8>,
    title: String,
    extension: String,
    request: &PreviewRequest,
) -> Result<Preview> {
    let kind = kind(&extension).context("当前文件不支持 Office 预览")?;
    let revision = blake3::hash(&bytes).to_hex().to_string();
    ensure!(
        request
            .revision
            .as_ref()
            .is_none_or(|value| value == &revision),
        "原始文件已发生变化，请刷新 Office 预览"
    );
    let mut preview = Preview {
        kind,
        format: extension.clone(),
        revision,
        title,
        author: None,
        warnings: Vec::new(),
        sections: Vec::new(),
        sheets: Vec::new(),
        sheet: None,
        formatted_available: false,
        formatted_section: None,
    };
    match kind {
        Kind::Workbook => workbook_preview(bytes, &extension, request, &mut preview)?,
        Kind::Word | Kind::Slides => {
            let document = open_office(bytes, &extension, false)?;
            let ir = document.to_ir();
            preview.author = ir.metadata.author;
            preview.warnings = ir.metadata.warnings;
            if ir.metadata.text_truncated {
                preview.warnings.push("文档预览因资源限制而截断".into());
            }
            preview.sections = ir.sections;
        }
    }
    Ok(preview)
}

async fn render(
    state: Arc<AppState>,
    root: Option<String>,
    id: String,
    request: PreviewRequest,
) -> ApiResult<Response> {
    let permit = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        state.office_preview_slots.clone().acquire_owned(),
    )
    .await
    .map_err(|_| {
        ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "Office 预览任务繁忙，请稍后重试".into(),
        )
    })?
    .map_err(|_| {
        ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "Office 预览服务不可用".into(),
        )
    })?;
    let body = blocking(move || {
        let _permit = permit;
        let (bytes, title, extension, access) = state.engine.with_file_read(|| {
            let (root_id, path) = if let Some(root) = root {
                let path = selected(
                    &state.engine,
                    &root,
                    request.path.as_deref().context("缺少原始文件路径")?,
                )?;
                (root, path)
            } else {
                let (root, _) = state
                    .engine
                    .document_location(&id)?
                    .context("索引文档不存在")?;
                (root, indexed_path(&state.engine, &id)?)
            };
            let extension = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            ensure!(kind(&extension).is_some(), "当前文件不支持 Office 预览");
            let title = path
                .file_name()
                .and_then(|s| s.to_str())
                .context("文件名称无效")?
                .to_owned();
            let access = state.engine.root_access_token(&root_id)?;
            Ok((read_file(&path)?, title, extension, access))
        })?;
        let preview = parse(bytes, title, extension, &request)?;
        let mut buffer = LimitedBuffer(Vec::new());
        serde_json::to_writer(&mut buffer, &preview).context("无法生成 Office 预览")?;
        state.engine.with_file_read(|| {
            ensure!(
                access.load(Ordering::Acquire),
                "资料库已移除，请重新打开文档"
            );
            Ok(buffer.0)
        })
    })
    .await?;
    Ok((
        [(header::CONTENT_TYPE, "application/json")],
        Body::from(body),
    )
        .into_response())
}

pub(crate) async fn original(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(request): Query<PreviewRequest>,
) -> ApiResult<Response> {
    render(state, Some(id), String::new(), request).await
}

pub(crate) async fn indexed(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(request): Query<PreviewRequest>,
) -> ApiResult<Response> {
    render(state, None, id, request).await
}

async fn image_response(
    state: Arc<AppState>,
    root: Option<String>,
    id: String,
    request: PreviewRequest,
) -> ApiResult<Response> {
    let (bytes, mime) = blocking(move || {
        state.engine.with_file_read(|| {
            let asset = if let Some(chunk) = &request.chunk {
                ensure!(
                    root.is_none() && request.asset.is_none(),
                    "图片片段仅适用于已索引文档"
                );
                Some(
                    state
                        .engine
                        .visual_source(&id, chunk)?
                        .context("图片片段已失效，请重新搜索")?,
                )
            } else {
                request.asset
            };
            let path = if let Some(root) = root {
                selected(
                    &state.engine,
                    &root,
                    request.path.as_deref().context("缺少原始文件路径")?,
                )?
            } else {
                indexed_path(&state.engine, &id)?
            };
            let extension = path
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let bytes = read_file(&path)?;
            let bytes = if let Some(asset) = &asset {
                crate::vision::embedded_image(&extension, &bytes, asset)?
            } else {
                ensure!(crate::vision::is_image(&extension), "不支持此图片格式");
                bytes
            };
            let mime = crate::vision::mime(&bytes).context("图片格式无效")?;
            Ok((bytes, mime))
        })
    })
    .await?;
    Ok(([(header::CONTENT_TYPE, mime)], Body::from(bytes)).into_response())
}

pub(crate) async fn original_image(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(request): Query<PreviewRequest>,
) -> ApiResult<Response> {
    image_response(state, Some(id), String::new(), request).await
}

pub(crate) async fn indexed_image(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(request): Query<PreviewRequest>,
) -> ApiResult<Response> {
    image_response(state, None, id, request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn office_binary_and_ooxml_previews() -> Result<()> {
        for (name, extension, bytes) in [
            (
                "legacy.doc",
                "doc",
                include_bytes!("../test-data/legacy.doc").as_slice(),
            ),
            (
                "sample.docx",
                "docx",
                include_bytes!("../test-data/sample.docx").as_slice(),
            ),
            (
                "legacy.ppt",
                "ppt",
                include_bytes!("../test-data/legacy.ppt").as_slice(),
            ),
            (
                "sample.pptx",
                "pptx",
                include_bytes!("../test-data/sample.pptx").as_slice(),
            ),
        ] {
            let preview = parse(
                bytes.to_vec(),
                name.into(),
                extension.into(),
                &PreviewRequest::default(),
            )?;
            assert!(!preview.sections.is_empty(), "{name}");
            assert!(
                preview
                    .sections
                    .iter()
                    .any(|section| !section.elements.is_empty()),
                "{name}"
            );
            let json = serde_json::to_value(preview)?;
            assert_eq!(json["format"], extension);
            assert_eq!(
                json["kind"],
                if extension.starts_with("doc") {
                    "word"
                } else {
                    "slides"
                }
            );
        }
        Ok(())
    }

    #[test]
    fn workbook_grid_preserves_coordinates_and_sheet_switching() -> Result<()> {
        let bytes = include_bytes!("../test-data/sample.xlsx").to_vec();
        let preview = parse(
            bytes.clone(),
            "sample.xlsx".into(),
            "xlsx".into(),
            &PreviewRequest::default(),
        )?;
        assert_eq!(preview.sheets[0].name, "中文工作表");
        let sheet = preview.sheet.context("缺少工作表")?;
        assert_eq!(sheet.index, 0);
        assert!(
            sheet
                .cells
                .iter()
                .flatten()
                .any(|c| c.value == "研究 & 开发")
        );
        let next = parse(
            bytes,
            "sample.xlsx".into(),
            "xlsx".into(),
            &PreviewRequest {
                sheet: Some(1),
                formatted: true,
                ..Default::default()
            },
        )?;
        assert_eq!(next.sheet.context("缺少工作表")?.index, 1);
        assert!(next.formatted_section.is_some());
        Ok(())
    }
}
