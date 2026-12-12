use anyhow::{Context, Result, bail, ensure};
use calamine::Reader;
use quick_xml::{
    Reader as XmlReader,
    events::{BytesStart, Event},
};
use std::{
    io::{Cursor, Read},
    path::Path,
};

pub const MAX_EXTRACTED_BYTES: usize = 32 * 1024 * 1024;
const MAX_DOCUMENT_CHUNKS: usize = 100_000;
const MAX_CHUNK_BYTES: usize = 128 * 1024 * 1024;

pub fn supported_extension(extension: &str) -> bool {
    matches!(
        extension,
        "txt"
            | "md"
            | "markdown"
            | "rst"
            | "csv"
            | "tsv"
            | "json"
            | "jsonl"
            | "xml"
            | "yaml"
            | "yml"
            | "toml"
            | "ini"
            | "cfg"
            | "conf"
            | "log"
            | "html"
            | "htm"
            | "xhtml"
            | "rs"
            | "py"
            | "js"
            | "jsx"
            | "ts"
            | "tsx"
            | "c"
            | "cpp"
            | "cc"
            | "h"
            | "hpp"
            | "cs"
            | "java"
            | "go"
            | "swift"
            | "kt"
            | "kts"
            | "rb"
            | "php"
            | "sh"
            | "bash"
            | "ps1"
            | "sql"
            | "css"
            | "scss"
            | "less"
            | "vue"
            | "svelte"
            | "tex"
            | "bib"
            | "r"
            | "rmd"
            | "pdf"
            | "doc"
            | "dot"
            | "docx"
            | "docm"
            | "dotx"
            | "dotm"
            | "ppt"
            | "pps"
            | "pot"
            | "potx"
            | "potm"
            | "pptx"
            | "pptm"
            | "ppsx"
            | "ppsm"
            | "xlsx"
            | "xlsm"
            | "xltx"
            | "xltm"
            | "xls"
            | "xlt"
            | "xlam"
            | "xlsb"
            | "ods"
            | "odt"
            | "odp"
            | "epub"
            | ""
    )
}

pub fn extract(path: &Path, bytes: &[u8]) -> Result<String> {
    let ext = path
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let text = match ext.as_str() {
        "pdf" => {
            let pages =
                pdf_extract::extract_text_from_mem_by_pages(bytes).context("无法提取 PDF 文本")?;
            let mut text = String::new();
            for (index, page) in pages.into_iter().enumerate() {
                if page.trim().is_empty() {
                    continue;
                }
                text.push_str(&format!("\n[Page {}]\n", index + 1));
                text.push_str(&page);
                ensure_size(&text)?;
            }
            text
        }
        "doc" | "dot" | "docx" | "docm" | "dotx" | "dotm" | "ppt" | "pps" | "pot" | "pptx"
        | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" => extract_office(bytes, &ext)?,
        "odt" | "odp" | "epub" => extract_archive(bytes, &ext)?,
        "xlsx" | "xlsm" | "xltx" | "xltm" | "xlam" | "xls" | "xlt" | "xlsb" | "ods" => {
            extract_workbook(bytes)?
        }
        "html" | "htm" | "xhtml" => html_text(&decode_text(bytes)?),
        _ if supported_extension(&ext) => decode_text(bytes)?,
        _ => bail!("不支持此文件格式: {ext}"),
    };
    ensure_size(&text)?;
    Ok(text
        .replace('\0', "")
        .replace("\r\n", "\n")
        .trim()
        .to_owned())
}

fn ensure_size(text: &str) -> Result<()> {
    if text.len() > MAX_EXTRACTED_BYTES {
        bail!("提取的文本超过 32 MiB 限制");
    }
    Ok(())
}

fn decode_text(bytes: &[u8]) -> Result<String> {
    if bytes.starts_with(&[0xff, 0xfe]) {
        return encoding_rs::UTF_16LE
            .decode_without_bom_handling_and_without_replacement(&bytes[2..])
            .map(|text| text.into_owned())
            .context("UTF-16LE 文本无效");
    }
    if bytes.starts_with(&[0xfe, 0xff]) {
        return encoding_rs::UTF_16BE
            .decode_without_bom_handling_and_without_replacement(&bytes[2..])
            .map(|text| text.into_owned())
            .context("UTF-16BE 文本无效");
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    if bytes.contains(&0) {
        bail!("文件含有二进制数据");
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return Ok(s.to_owned());
    }
    let (text, _, errors) = encoding_rs::GB18030.decode(bytes);
    if errors {
        bail!("无法识别文本编码；请使用 UTF-8、UTF-16 或 GB18030");
    }
    Ok(text.into_owned())
}

fn extract_office(bytes: &[u8], extension: &str) -> Result<String> {
    let document = crate::office_preview::open_office(bytes.to_vec(), extension, true)?;
    let text = document.plain_text();
    ensure_size(&text)?;
    Ok(text)
}

fn archive_text(
    archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    name: &str,
    total: &mut u64,
) -> Result<String> {
    let file = archive.by_name(name)?;
    let remaining = (MAX_EXTRACTED_BYTES as u64).saturating_sub(*total);
    ensure!(
        file.size() <= remaining,
        "文档解压后的文本数据超过 32 MiB 限制"
    );
    let mut bytes = Vec::new();
    file.take(remaining + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= remaining,
        "文档解压后的文本数据超过 32 MiB 限制"
    );
    *total += bytes.len() as u64;
    let text = decode_text(&bytes)?;
    ensure_size(&text)?;
    Ok(text)
}

fn xml_attribute(
    node: &BytesStart<'_>,
    reader: &XmlReader<&[u8]>,
    name: &[u8],
) -> Result<Option<String>> {
    for attribute in node.attributes() {
        let attribute = attribute?;
        if attribute.key.as_ref() == name {
            return Ok(Some(
                attribute
                    .decode_and_unescape_value(reader.decoder())?
                    .into_owned(),
            ));
        }
    }
    Ok(None)
}

fn epub_chapter_path(package: &str, href: &str) -> Result<String> {
    let href = href.split(['?', '#']).next().unwrap_or("");
    let mut decoded = Vec::new();
    let mut bytes = href.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = bytes
                .next()
                .and_then(|byte| (byte as char).to_digit(16))
                .context("EPUB 资源路径编码无效")?;
            let low = bytes
                .next()
                .and_then(|byte| (byte as char).to_digit(16))
                .context("EPUB 资源路径编码无效")?;
            decoded.push((high * 16 + low) as u8);
        } else {
            decoded.push(byte);
        }
    }
    let href = String::from_utf8(decoded).context("EPUB 资源路径编码无效")?;
    ensure!(
        !href.is_empty() && !href.starts_with('/') && !href.contains(['\\', '\0', ':']),
        "EPUB 章节路径无效"
    );
    let mut parts: Vec<&str> = package.split('/').collect();
    parts.pop();
    for part in href.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                ensure!(parts.pop().is_some(), "EPUB 章节路径无效");
            }
            part => parts.push(part),
        }
    }
    ensure!(!parts.is_empty(), "EPUB 章节路径无效");
    Ok(parts.join("/"))
}

fn epub_chapters(
    archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    total: &mut u64,
) -> Result<Option<Vec<String>>> {
    if !archive
        .file_names()
        .any(|name| name == "META-INF/container.xml")
    {
        return Ok(None);
    }
    let container = archive_text(archive, "META-INF/container.xml", total)?;
    let mut reader = XmlReader::from_str(&container);
    let package = loop {
        match reader.read_event()? {
            Event::Start(node) | Event::Empty(node)
                if node.local_name().as_ref() == b"rootfile" =>
            {
                if let Some(path) = xml_attribute(&node, &reader, b"full-path")? {
                    break path;
                }
            }
            Event::Eof => bail!("EPUB 缺少 OPF 文件路径"),
            _ => {}
        }
    };
    let opf = archive_text(archive, &package, total)?;
    let mut reader = XmlReader::from_str(&opf);
    let mut manifest = std::collections::HashMap::new();
    let mut spine = Vec::new();
    loop {
        match reader.read_event()? {
            Event::Start(node) | Event::Empty(node) => match node.local_name().as_ref() {
                b"item" => {
                    let id = xml_attribute(&node, &reader, b"id")?.context("EPUB 资源缺少 ID")?;
                    let href =
                        xml_attribute(&node, &reader, b"href")?.context("EPUB 资源缺少路径")?;
                    let media = xml_attribute(&node, &reader, b"media-type")?.unwrap_or_default();
                    let text = matches!(media.as_str(), "application/xhtml+xml" | "text/html");
                    manifest.insert(id, (href, text));
                }
                b"itemref" => {
                    let id = xml_attribute(&node, &reader, b"idref")?
                        .context("EPUB 阅读顺序缺少资源 ID")?;
                    spine.push(id);
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    let mut chapters = Vec::new();
    for id in spine {
        let (href, text) = manifest.get(&id).context("EPUB 阅读顺序引用的资源不存在")?;
        if *text {
            chapters.push(epub_chapter_path(&package, href)?);
        }
    }
    Ok(Some(chapters))
}

fn extract_archive(bytes: &[u8], kind: &str) -> Result<String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).context("无法读取文档容器")?;
    let mut total = 0u64;
    let chapters = if kind == "epub" {
        epub_chapters(&mut archive, &mut total)?
    } else {
        None
    };
    let names = chapters.unwrap_or_else(|| {
        let mut names: Vec<String> = archive
            .file_names()
            .filter(|name| match kind {
                "odt" | "odp" => *name == "content.xml",
                "epub" => {
                    name.ends_with(".html") || name.ends_with(".xhtml") || name.ends_with(".htm")
                }
                _ => false,
            })
            .map(str::to_owned)
            .collect();
        names.sort_by_key(|name| {
            let digits: String = name.chars().filter(char::is_ascii_digit).collect();
            (digits.parse::<u32>().unwrap_or(0), name.clone())
        });
        names
    });
    let mut text = String::new();
    for name in names {
        let xml = archive_text(&mut archive, &name, &mut total)?;
        text.push_str(&if kind == "epub" {
            html_text(&xml)
        } else {
            xml_text(&xml)?
        });
        text.push('\n');
        ensure_size(&text)?;
    }
    Ok(text)
}

fn xml_text(xml: &str) -> Result<String> {
    let mut reader = XmlReader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut text = String::new();
    loop {
        match reader.read_event()? {
            Event::Text(t) => text.push_str(&quick_xml::escape::unescape(&t.decode()?)?),
            Event::GeneralRef(reference) => {
                if let Some(ch) = reference.resolve_char_ref()? {
                    text.push(ch);
                } else {
                    let entity = format!("&{};", reference.decode()?);
                    text.push_str(&quick_xml::escape::unescape(&entity)?);
                }
            }
            Event::CData(t) => text.push_str(&t.decode()?),
            Event::End(t) => {
                let local = t.local_name();
                if matches!(
                    local.as_ref(),
                    b"p" | b"h" | b"tr" | b"table-row" | b"section" | b"page"
                ) {
                    text.push('\n');
                } else if matches!(local.as_ref(), b"tc" | b"table-cell") {
                    text.push('\t');
                }
            }
            Event::Empty(t) => {
                if matches!(t.local_name().as_ref(), b"br" | b"line-break") {
                    text.push('\n');
                }
                if matches!(t.local_name().as_ref(), b"tab" | b"s") {
                    text.push(' ');
                }
            }
            Event::Eof => break,
            _ => {}
        }
        ensure_size(&text)?;
    }
    Ok(text)
}

fn extract_workbook(bytes: &[u8]) -> Result<String> {
    let mut workbook =
        calamine::open_workbook_auto_from_rs(Cursor::new(bytes)).context("无法解析电子表格")?;
    let mut output = String::new();
    for name in workbook.sheet_names().to_vec() {
        let range = workbook.worksheet_range(&name)?;
        output.push_str(&format!("\n[Sheet: {name}]\n"));
        for row in range.rows() {
            output.push_str(
                &row.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("\t"),
            );
            output.push('\n');
            ensure_size(&output)?;
        }
    }
    Ok(output)
}

fn html_text(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while !rest.is_empty() {
        if let Some(at) = rest.find('<') {
            out.push_str(&decode_entities(&rest[..at]));
            rest = &rest[at..];
            if rest.starts_with("<!--") {
                if let Some(end) = rest.find("-->") {
                    rest = &rest[end + 3..];
                    continue;
                }
                break;
            }
            let after_open = &rest.as_bytes()[1..];
            let is_tag = after_open.first().is_some_and(u8::is_ascii_alphabetic)
                || matches!(after_open.first(), Some(b'!' | b'?'))
                || after_open.first() == Some(&b'/')
                    && after_open.get(1).is_some_and(u8::is_ascii_alphabetic);
            if !is_tag {
                out.push('<');
                rest = &rest[1..];
                continue;
            }
            let Some(end) = html_tag_end(rest) else {
                out.push_str(&decode_entities(rest));
                break;
            };
            let tag = rest[1..end].trim().to_ascii_lowercase();
            let name = tag
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches('/');
            rest = &rest[end + 1..];
            if matches!(name, "script" | "style" | "noscript") {
                let closing = format!("</{name}");
                let Some(at) =
                    rest.as_bytes()
                        .windows(closing.len())
                        .enumerate()
                        .find_map(|(at, bytes)| {
                            (bytes.eq_ignore_ascii_case(closing.as_bytes())
                                && rest.as_bytes().get(at + closing.len()).is_some_and(|b| {
                                    b.is_ascii_whitespace() || matches!(b, b'>' | b'/')
                                }))
                            .then_some(at)
                        })
                else {
                    break;
                };
                rest = &rest[at..];
            } else if matches!(name, "/td" | "/th") {
                out.push('\t');
            } else if matches!(
                name,
                "br" | "hr"
                    | "/p"
                    | "/div"
                    | "/li"
                    | "/tr"
                    | "/h1"
                    | "/h2"
                    | "/h3"
                    | "/h4"
                    | "/h5"
                    | "/h6"
                    | "/section"
                    | "/article"
            ) {
                if name == "/tr" && out.ends_with('\t') {
                    out.pop();
                }
                out.push('\n');
            }
        } else {
            out.push_str(&decode_entities(rest));
            break;
        }
    }
    out
}

fn html_tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (index, byte) in tag.bytes().enumerate().skip(1) {
        if quote == Some(byte) {
            quote = None;
        } else if quote.is_none() {
            match byte {
                b'\'' | b'"' => quote = Some(byte),
                b'>' => return Some(index),
                _ => {}
            }
        }
    }
    None
}

fn decode_entities(text: &str) -> String {
    let mut result = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        result.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest
            .bytes()
            .enumerate()
            .skip(1)
            .take(16)
            .take_while(|(_, byte)| *byte != b'&' && !byte.is_ascii_whitespace())
            .find_map(|(index, byte)| (byte == b';').then_some(index))
        else {
            result.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            "ndash" => Some('–'),
            "mdash" => Some('—'),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|v| u32::from_str_radix(v, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|v| v.parse().ok()))
                .and_then(char::from_u32),
        };
        if let Some(c) = decoded {
            result.push(c);
        } else {
            result.push_str(&rest[..=end]);
        }
        rest = &rest[end + 1..];
    }
    result.push_str(rest);
    result
}

#[derive(Default)]
pub(crate) struct ChunkBudget {
    count: usize,
    bytes: usize,
}

impl ChunkBudget {
    pub(crate) fn split(&mut self, text: &str, size: usize, overlap: usize) -> Result<Vec<String>> {
        chunk_text_with_budget(text, size, overlap, self)
    }
}

pub fn chunk_text(text: &str, size: usize, overlap: usize) -> Result<Vec<String>> {
    ChunkBudget::default().split(text, size, overlap)
}

fn chunk_text_with_budget(
    text: &str,
    size: usize,
    overlap: usize,
    budget: &mut ChunkBudget,
) -> Result<Vec<String>> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let size = size.clamp(32, 32_000);
    let overlap = overlap.min(size.saturating_sub(1));
    let mut chunks = Vec::new();
    let mut offsets = Vec::with_capacity(size + 1);
    let mut start = 0;
    while start < text.len() {
        offsets.clear();
        offsets.extend(
            text[start..]
                .char_indices()
                .take(size + 1)
                .map(|(offset, _)| start + offset),
        );
        let has_more = offsets.len() > size;
        let mut end_index = offsets.len().min(size);
        let mut end = if has_more { offsets[size] } else { text.len() };
        if has_more {
            let lower = (size / 2).max(overlap + 1);
            if let Some(boundary) = (lower..size).rev().find(|&index| {
                matches!(
                    text[offsets[index]..].chars().next(),
                    Some('\n' | '。' | '！' | '？' | '.' | '!' | '?')
                )
            }) {
                end_index = boundary + 1;
                end = offsets[end_index];
            }
        }
        ensure!(
            budget.count < MAX_DOCUMENT_CHUNKS,
            "单份文档分段数量超过 100000，请增大分段长度或减少重叠长度"
        );
        let chunk = &text[start..end];
        ensure!(
            budget.bytes.saturating_add(chunk.len()) <= MAX_CHUNK_BYTES,
            "单份文档分段文本超过 128 MiB，请减少重叠长度"
        );
        budget.count += 1;
        budget.bytes += chunk.len();
        let trimmed = chunk.trim();
        if !trimmed.is_empty() {
            chunks.push(trimmed.to_owned());
        }
        if end == text.len() {
            break;
        }
        start = offsets[end_index.saturating_sub(overlap).max(1)];
    }
    Ok(chunks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_chunks_cover_content() {
        let text = "中文分词与全文索引。🦀Rust programming language。".repeat(80);
        let chunks = chunk_text(&text, 64, 12).unwrap();
        assert!(chunks.len() > 10);
        assert!(chunks.iter().all(|s| s.chars().count() <= 64));
        assert!(chunks.last().unwrap().ends_with("language。"));
        assert!(chunk_text("", 100, 10).unwrap().is_empty());
    }

    #[test]
    fn chunk_boundaries_preserve_unicode_and_overlap() -> Result<()> {
        let text = format!(
            "{}。{}🦀{}？{}",
            "甲".repeat(23),
            "乙".repeat(15),
            "丙".repeat(10),
            "丁".repeat(30)
        );
        let chunks = chunk_text(&text, 32, 4)?;
        assert_eq!(chunks[0], format!("{}。", "甲".repeat(23)));
        assert_eq!(
            chunks[1],
            format!("甲甲甲。{}🦀{}？", "乙".repeat(15), "丙".repeat(10))
        );
        assert_eq!(chunks[2], format!("丙丙丙？{}", "丁".repeat(28)));
        assert_eq!(chunks[3], "丁".repeat(6));
        let text = "🦀".repeat(100_001);
        let chunks = chunk_text(&text, 100, 0)?;
        assert_eq!(chunks.len(), 1001);
        assert_eq!(chunks.concat(), text);
        Ok(())
    }

    #[test]
    fn chunk_budget_limits_count_and_total_bytes_across_fragments() {
        let mut budget = ChunkBudget {
            count: MAX_DOCUMENT_CHUNKS - 1,
            bytes: 0,
        };
        assert_eq!(budget.split("中文", 100, 99).unwrap(), vec!["中文"]);
        assert!(budget.split("另一段", 100, 99).is_err());
        let mut budget = ChunkBudget {
            count: 0,
            bytes: MAX_CHUNK_BYTES - 3,
        };
        assert_eq!(budget.split("汉", 100, 99).unwrap(), vec!["汉"]);
        assert!(budget.split("字", 100, 99).is_err());
        let mut budget = ChunkBudget {
            count: MAX_DOCUMENT_CHUNKS - 1,
            bytes: 0,
        };
        assert!(budget.split("   ", 100, 99).unwrap().is_empty());
        assert!(budget.split("   ", 100, 99).is_err());
    }

    #[test]
    fn html_excludes_scripts_and_decodes_entities() {
        let text = html_text(
            "<h1>检索 &amp; 引用</h1><script>password=123</script><style>.x{}</style><p>正文&#x4e2d;文&nbsp;A</p>",
        );
        assert!(text.contains("检索 & 引用"));
        assert!(text.contains("正文中文 A"));
        assert!(!text.contains("password"));
        assert!(!text.contains(".x"));
    }

    #[test]
    fn html_handles_quoted_attributes_and_raw_text_elements() {
        let text = html_text(
            "<div title=\"a > b\" data-note='x > y'>第一段</div><script>if (value < 3) { doWork(); }</ScRiPt><style>.x::before { content: '<'; }</style><p>第二段 &amp; 结束</p>",
        );
        assert_eq!(text, "第一段\n第二段 & 结束\n");
        assert_eq!(html_text("<p>甲 < 3，乙 &lt; 4</p>"), "甲 < 3，乙 < 4\n");
    }

    #[test]
    fn html_preserves_table_cells_and_heading_boundaries() {
        assert_eq!(
            html_text(
                "<h5>预算</h5><h6>明细</h6><table><tr><th>名称</th><th>金额</th></tr><tr><td>设备</td><td>100</td></tr></table>"
            ),
            "预算\n明细\n名称\t金额\n设备\t100\n"
        );
    }

    #[test]
    fn html_preserves_long_runs_of_literal_ampersands() {
        assert_eq!(decode_entities("&& &amp; 中文"), "&& & 中文");
        let literal = "&".repeat(100_000);
        let result = html_text(&format!("<p>{literal} &amp; 中文</p>"));
        let expected = format!("{literal} & 中文\n");
        assert_eq!(result.len(), expected.len());
        assert!(result == expected);
    }

    #[test]
    fn utf16_decoding_preserves_content_and_rejects_malformed_input() {
        assert_eq!(
            decode_text(&[0xff, 0xfe, 0xff, 0xfe, 0x41, 0]).unwrap(),
            "\u{feff}A"
        );
        assert_eq!(
            decode_text(&[0xfe, 0xff, 0xfe, 0xff, 0, 0x41]).unwrap(),
            "\u{feff}A"
        );
        assert!(decode_text(&[0xff, 0xfe, 0x41]).is_err());
        assert!(decode_text(&[0xfe, 0xff, 0xd8, 0x00]).is_err());
    }

    #[test]
    fn docx_paragraphs_and_encoding() {
        let bytes = include_bytes!("../test-data/sample.docx");
        let text = extract(Path::new("文档.docx"), bytes).unwrap();
        assert!(text.contains("中文文档"));
        assert_eq!(extract(Path::new("文档.docm"), bytes).unwrap(), text);
        let encoded = encoding_rs::GBK.encode("中文编码").0.into_owned();
        assert_eq!(decode_text(&encoded).unwrap(), "中文编码");
        assert!(decode_text(&[0, 1, 2]).is_err());
    }

    #[test]
    fn epub_extraction_follows_spine_and_resolves_encoded_relative_paths() -> Result<()> {
        use std::io::Write;
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, content) in [
            (
                "META-INF/container.xml",
                r#"<container><rootfiles><rootfile full-path="OPS/package.opf"/></rootfiles></container>"#,
            ),
            (
                "OPS/package.opf",
                r#"<package><manifest>
                <item id="second" href="text/001.xhtml" media-type="application/xhtml+xml"/>
                <item id="first" href="../chapters/Opening%20chapter.xhtml" media-type="application/xhtml+xml"/>
                <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml"/>
                </manifest><spine><itemref idref="first"/><itemref idref="second"/></spine></package>"#,
            ),
            ("OPS/text/001.xhtml", "<p>第二章</p>"),
            ("chapters/Opening chapter.xhtml", "<p>第一章</p>"),
            ("OPS/nav.xhtml", "<p>目录内容</p>"),
        ] {
            archive.start_file(name, options)?;
            archive.write_all(content.as_bytes())?;
        }
        let bytes = archive.finish()?.into_inner();
        let text = extract(Path::new("book.epub"), &bytes)?;
        assert!(text.find("第一章").unwrap() < text.find("第二章").unwrap());
        assert!(!text.contains("目录内容"));
        Ok(())
    }

    #[test]
    fn office_documents_preserve_entities_and_order() -> Result<()> {
        let doc = extract(
            Path::new("sample.docx"),
            include_bytes!("../test-data/sample.docx"),
        )?;
        assert!(doc.contains("中文文档 & RAG"));
        assert!(doc.contains("<内容>"));
        assert!(doc.find("第一段").unwrap() < doc.find("第二段").unwrap());
        let book = extract(
            Path::new("sample.xlsx"),
            include_bytes!("../test-data/sample.xlsx"),
        )?;
        assert!(book.contains("[Sheet: 中文工作表]"));
        assert!(book.contains("研究 & 开发\t42"));
        assert!(book.find("中文工作表").unwrap() < book.find("第二张表").unwrap());
        let slides = extract(
            Path::new("sample.pptx"),
            include_bytes!("../test-data/sample.pptx"),
        )?;
        assert!(slides.contains("中文 & 检索"));
        assert!(slides.find("第一张").unwrap() < slides.find("第二张").unwrap());
        assert_eq!(
            xml_text("<p>A &amp; B &lt; C &#x4e2d;&#25991;</p>")?,
            "A & B < C 中文\n"
        );
        Ok(())
    }

    #[test]
    fn legacy_office_binary_formats() -> Result<()> {
        let doc = extract(
            Path::new("legacy.doc"),
            include_bytes!("../test-data/legacy.doc"),
        )?;
        let ppt = extract(
            Path::new("legacy.ppt"),
            include_bytes!("../test-data/legacy.ppt"),
        )?;
        assert!(!doc.trim().is_empty());
        assert!(!ppt.trim().is_empty());
        let xls = extract(
            Path::new("legacy.xls"),
            include_bytes!("../test-data/legacy.xls"),
        )?;
        assert!(xls.contains(|c: char| ('\u{4e00}'..='\u{9fff}').contains(&c)));
        assert_eq!(
            extract(
                Path::new("legacy.dot"),
                include_bytes!("../test-data/legacy.doc")
            )?,
            doc
        );
        assert_eq!(
            extract(
                Path::new("legacy.pps"),
                include_bytes!("../test-data/legacy.ppt")
            )?,
            ppt
        );
        assert_eq!(
            extract(
                Path::new("legacy.xlt"),
                include_bytes!("../test-data/legacy.xls")
            )?,
            xls
        );
        Ok(())
    }

    #[test]
    fn pdf_pages_and_image_only_documents() -> Result<()> {
        let pdf = extract(
            Path::new("sample.pdf"),
            include_bytes!("../test-data/sample.pdf"),
        )?;
        assert!(pdf.contains("DocumentIndexer PDF extraction"));
        assert!(pdf.contains("[Page 1]"));
        assert!(pdf.contains("[Page 3]"));
        assert!(!pdf.contains("[Page 2]"));
        assert!(
            extract(
                Path::new("image-only.pdf"),
                include_bytes!("../test-data/image-only.pdf")
            )?
            .is_empty()
        );
        Ok(())
    }
}
