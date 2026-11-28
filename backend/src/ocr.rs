use crate::{extract::MAX_EXTRACTED_BYTES, types::OcrConfig};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const DOCUMENT_TIMEOUT: Duration = Duration::from_secs(120);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_RENDER_BYTES: u64 = 32 * 1024 * 1024;

pub(crate) fn is_image(extension: &str) -> bool {
    matches!(
        extension,
        "png" | "jpg" | "jpeg" | "tif" | "tiff" | "bmp" | "webp"
    )
}

fn valid_language(language: &str) -> bool {
    !language.is_empty()
        && language.len() <= 40
        && language
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

pub(crate) fn validate_config(config: &OcrConfig) -> Result<()> {
    ensure!(
        config.languages.len() <= 160
            && config.languages.split('+').count() <= 8
            && config.languages.split('+').all(valid_language),
        "OCR 语言代码无效，请使用 chi_sim+eng 等语言组合"
    );
    ensure!(
        (1..=100).contains(&config.max_pages),
        "单个 PDF 的 OCR 页数上限应在 1 至 100 之间"
    );
    Ok(())
}

#[derive(Serialize)]
pub(crate) struct Capabilities {
    pub image_ocr: bool,
    pub pdf_ocr: bool,
    pub languages: Vec<String>,
    pub error: Option<String>,
}

impl Capabilities {
    pub(crate) fn validate_languages(&self, languages: &str) -> Result<()> {
        ensure!(
            self.image_ocr,
            "{}",
            self.error.as_deref().unwrap_or("OCR 引擎不可用")
        );
        for language in languages.split('+') {
            ensure!(
                self.languages.iter().any(|installed| installed == language),
                "未安装 OCR 语言数据：{language}"
            );
        }
        Ok(())
    }
}

pub(crate) struct Output {
    pub text: String,
    pub warnings: Vec<String>,
    pub retry: bool,
    pub visual_offset: Option<usize>,
    pub visuals: Vec<(String, String)>,
}

impl Output {
    pub(crate) fn plain(text: String) -> Self {
        Self {
            text,
            warnings: Vec::new(),
            retry: false,
            visual_offset: None,
            visuals: Vec::new(),
        }
    }
}

pub(crate) struct OcrRuntime {
    tesseract: Option<PathBuf>,
    pdftoppm: Option<PathBuf>,
}

pub(crate) fn executable(variable: &str, name: &str) -> Option<PathBuf> {
    if let Some(value) = std::env::var_os(variable) {
        let path = PathBuf::from(value);
        return (path.is_absolute() && path.is_file()).then_some(path);
    }
    let name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    let paths = std::env::var_os("PATH").unwrap_or_default();
    if let Some(path) = std::env::split_paths(&paths)
        .filter(|path| path.is_absolute())
        .map(|path| path.join(&name))
        .find(|path| path.is_file())
    {
        return Some(path);
    }
    #[cfg(windows)]
    if name == "tesseract.exe"
        && let Some(programs) = std::env::var_os("ProgramFiles")
    {
        let path = PathBuf::from(programs).join("Tesseract-OCR").join(&name);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

pub(crate) fn workspace(data_dir: &Path) -> Result<tempfile::TempDir> {
    let directory = tempfile::Builder::new()
        .prefix("ocr-")
        .tempdir_in(data_dir)?;
    crate::config::private_directory(directory.path())?;
    Ok(directory)
}

pub(crate) fn run(
    executable: &Path,
    directory: &Path,
    arguments: &[&str],
    output_name: &str,
    output_limit: u64,
    deadline: Instant,
    shutdown: &CancellationToken,
) -> Result<()> {
    ensure!(!shutdown.is_cancelled(), "服务正在停止");
    let deadline = deadline.min(Instant::now() + COMMAND_TIMEOUT);
    ensure!(Instant::now() < deadline, "OCR 处理超时");
    let output = directory.join(output_name);
    let mut command = Command::new(executable);
    // The worker receives only fixed arguments and private copies of source documents.
    command
        .env_clear()
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::from(File::create(directory.join("stdout.txt"))?))
        .stderr(Stdio::null());
    for key in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TESSDATA_PREFIX",
        "FONTCONFIG_PATH",
        "FONTCONFIG_FILE",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    #[cfg(windows)]
    let windows_directory = reqwest::Url::from_directory_path(directory)
        .ok()
        .and_then(|url| url.to_file_path().ok())
        .context("无法构造 OCR 工作目录")?;
    #[cfg(windows)]
    let process_directory = windows_directory.as_path();
    #[cfg(not(windows))]
    let process_directory = directory;
    command
        .current_dir(process_directory)
        .env("TMP", process_directory)
        .env("TEMP", process_directory)
        .env("TMPDIR", process_directory)
        .env("OMP_THREAD_LIMIT", "2");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().context("无法启动本地 OCR 处理程序")?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                ensure!(status.success(), "OCR 处理程序失败：{status}");
                ensure!(
                    fs::metadata(&output)?.len() <= output_limit,
                    "OCR 输出超过大小限制"
                );
                return Ok(());
            }
            Ok(None) => {}
            Err(error) => {
                terminate(&mut child);
                return Err(error.into());
            }
        }
        if shutdown.is_cancelled()
            || Instant::now() >= deadline
            || fs::metadata(&output).is_ok_and(|m| m.len() > output_limit)
            || fs::metadata(directory.join("stdout.txt"))
                .is_ok_and(|m| m.len() > MAX_EXTRACTED_BYTES as u64)
        {
            terminate(&mut child);
            bail!("OCR 已取消、超时或输出超过大小限制");
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn terminate(child: &mut std::process::Child) {
    #[cfg(unix)]
    unsafe {
        // The worker was created in a separate process group.
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn read_text(path: &Path) -> Result<String> {
    let mut text = String::new();
    File::open(path)?
        .take(MAX_EXTRACTED_BYTES as u64 + 1)
        .read_to_string(&mut text)?;
    ensure!(text.len() <= MAX_EXTRACTED_BYTES, "OCR 文本超过 32 MiB");
    Ok(text
        .replace('\0', "")
        .replace("\r\n", "\n")
        .trim()
        .to_owned())
}

fn normalized_text(text: &str) -> String {
    text.chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn merge_page_text(native: &str, recognized: &str) -> String {
    if native.trim().is_empty() {
        return recognized.trim().to_owned();
    }
    let mut result = native.trim().to_owned();
    let mut normalized = normalized_text(&result);
    for line in recognized
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let key = normalized_text(line);
        if !key.is_empty() && !normalized.contains(&key) {
            result.push('\n');
            result.push_str(line);
            normalized.push_str(&key);
        }
    }
    result
}

fn page_targets(pages: &[String], all_pages: bool, max_pages: usize) -> (Vec<usize>, usize) {
    // Give image-only pages priority when OCR is enabled for every page.
    let mut targets: Vec<_> = pages
        .iter()
        .enumerate()
        .filter(|(_, page)| page.trim().is_empty())
        .map(|(index, _)| index)
        .collect();
    if all_pages {
        targets.extend(
            pages
                .iter()
                .enumerate()
                .filter(|(_, page)| !page.trim().is_empty())
                .map(|(index, _)| index),
        );
    }
    let skipped = targets.len().saturating_sub(max_pages);
    targets.truncate(max_pages);
    (targets, skipped)
}

impl OcrRuntime {
    pub(crate) fn discover() -> Self {
        Self {
            tesseract: executable("DOCUMENT_INDEXER_TESSERACT", "tesseract"),
            pdftoppm: executable("DOCUMENT_INDEXER_PDFTOPPM", "pdftoppm"),
        }
    }

    pub(crate) fn capabilities(
        &self,
        data_dir: &Path,
        shutdown: &CancellationToken,
    ) -> Capabilities {
        let probe = (|| -> Result<Vec<String>> {
            let program = self.tesseract.as_deref().context("未找到 Tesseract")?;
            let directory = workspace(data_dir)?;
            run(
                program,
                directory.path(),
                &["--list-langs"],
                "stdout.txt",
                128 * 1024,
                Instant::now() + Duration::from_secs(10),
                shutdown,
            )?;
            let text = read_text(&directory.path().join("stdout.txt"))?;
            let mut languages: Vec<_> = text
                .lines()
                .map(str::trim)
                .filter(|line| valid_language(line))
                .map(str::to_owned)
                .collect();
            languages.sort();
            languages.dedup();
            ensure!(!languages.is_empty(), "未安装 OCR 语言数据");
            Ok(languages)
        })();
        match probe {
            Ok(languages) => Capabilities {
                image_ocr: true,
                pdf_ocr: self.pdftoppm.as_deref().is_some_and(|program| {
                    workspace(data_dir).is_ok_and(|directory| {
                        run(
                            program,
                            directory.path(),
                            &["-v"],
                            "stdout.txt",
                            128 * 1024,
                            Instant::now() + Duration::from_secs(10),
                            shutdown,
                        )
                        .is_ok()
                    })
                }),
                languages,
                error: None,
            },
            Err(error) => Capabilities {
                image_ocr: false,
                pdf_ocr: false,
                languages: Vec::new(),
                error: Some(error.to_string()),
            },
        }
    }

    pub(crate) fn chunk_spec(base: &str, config: &OcrConfig) -> String {
        format!(
            "{base}:ocr2:{}:{}:{}",
            config.languages, config.max_pages, config.pdf_all_pages
        )
    }

    fn recognize(
        &self,
        directory: &Path,
        input: &str,
        languages: &str,
        deadline: Instant,
        shutdown: &CancellationToken,
    ) -> Result<String> {
        let program = self.tesseract.as_deref().context("未找到 Tesseract")?;
        let output = directory.join("recognized.txt");
        if output.exists() {
            fs::remove_file(&output)?;
        }
        run(
            program,
            directory,
            &[
                input,
                "recognized",
                "-l",
                languages,
                "--oem",
                "1",
                "--psm",
                "3",
            ],
            "recognized.txt",
            MAX_EXTRACTED_BYTES as u64,
            deadline,
            shutdown,
        )?;
        read_text(&output)
    }

    pub(crate) fn extract(
        &self,
        data_dir: &Path,
        extension: &str,
        bytes: &[u8],
        config: &OcrConfig,
        shutdown: &CancellationToken,
    ) -> Result<Output> {
        validate_config(config)?;
        let deadline = Instant::now() + DOCUMENT_TIMEOUT;
        if is_image(extension) {
            ensure!(bytes.len() <= MAX_IMAGE_BYTES, "OCR 图片超过 64 MiB");
            let directory = workspace(data_dir)?;
            let name = format!("input.{extension}");
            fs::write(directory.path().join(&name), bytes)?;
            return self
                .recognize(
                    directory.path(),
                    &name,
                    &config.languages,
                    deadline,
                    shutdown,
                )
                .map(Output::plain);
        }
        ensure!(extension == "pdf", "不支持此 OCR 文件格式");
        let mut pages =
            pdf_extract::extract_text_from_mem_by_pages(bytes).context("无法提取 PDF 文本")?;
        let (targets, limited) = page_targets(&pages, config.pdf_all_pages, config.max_pages);
        let mut output = Output::plain(String::new());
        let mut total: usize = pages.iter().map(String::len).sum();
        ensure!(total <= MAX_EXTRACTED_BYTES, "提取的文本超过 32 MiB 限制");
        if limited > 0 {
            output
                .warnings
                .push(format!("{limited} 页超过 OCR 页数上限"));
        }
        if !targets.is_empty() {
            if let (Some(renderer), Some(_)) = (&self.pdftoppm, &self.tesseract) {
                let temporary = workspace(data_dir)?;
                let directory = temporary.path();
                fs::write(directory.join("input.pdf"), bytes)?;
                for (position, index) in targets.iter().copied().enumerate() {
                    ensure!(!shutdown.is_cancelled(), "服务正在停止");
                    if Instant::now() >= deadline {
                        output.retry = true;
                        output.warnings.push(format!(
                            "{} 页因 OCR 处理超时未完成",
                            targets.len() - position
                        ));
                        break;
                    }
                    let number = (index + 1).to_string();
                    let image = directory.join("page.png");
                    if image.exists() {
                        fs::remove_file(&image)?;
                    }
                    let recognized = run(
                        renderer,
                        directory,
                        &[
                            "-f",
                            &number,
                            "-l",
                            &number,
                            "-singlefile",
                            "-scale-to",
                            "2400",
                            "-png",
                            "input.pdf",
                            "page",
                        ],
                        "page.png",
                        MAX_RENDER_BYTES,
                        deadline,
                        shutdown,
                    )
                    .and_then(|()| {
                        self.recognize(directory, "page.png", &config.languages, deadline, shutdown)
                    });
                    match recognized {
                        Ok(text) => {
                            let merged = merge_page_text(&pages[index], &text);
                            total = total - pages[index].len() + merged.len();
                            ensure!(total <= MAX_EXTRACTED_BYTES, "提取的文本超过 32 MiB 限制");
                            pages[index] = merged;
                        }
                        Err(error) => {
                            output.retry = true;
                            if output.warnings.len() < 10 {
                                output
                                    .warnings
                                    .push(format!("PDF 第 {} 页 OCR 失败：{error}", index + 1));
                            }
                        }
                    }
                }
            } else {
                output.retry = true;
                output.warnings.push("OCR 引擎或 PDF 渲染程序不可用".into());
            }
        }
        for (index, page) in pages.into_iter().enumerate() {
            if !page.trim().is_empty() {
                output.text.push_str(&format!("\n[Page {}]\n", index + 1));
                output.text.push_str(page.trim());
                ensure!(
                    output.text.len() <= MAX_EXTRACTED_BYTES,
                    "提取的文本超过 32 MiB 限制"
                );
            }
        }
        if output.text.trim().is_empty() && !output.warnings.is_empty() {
            bail!("{}", output.warnings.join("；"));
        }
        output.text = output
            .text
            .replace('\0', "")
            .replace("\r\n", "\n")
            .trim()
            .to_owned();
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_configuration_rejects_paths_and_options() {
        assert!(validate_config(&OcrConfig::default()).is_ok());
        for value in ["", "../eng", "eng+-x", "eng++chi_sim", "eng chi_sim"] {
            let config = OcrConfig {
                languages: value.into(),
                ..Default::default()
            };
            assert!(validate_config(&config).is_err());
        }
    }

    #[test]
    fn mixed_page_selection_and_deduplication() {
        let pages = vec![
            "Native text".into(),
            String::new(),
            " ".into(),
            "Other".into(),
        ];
        assert_eq!(page_targets(&pages, false, 1), (vec![1], 1));
        assert_eq!(page_targets(&pages, true, 3), (vec![1, 2, 0], 1));
        assert_eq!(
            merge_page_text(
                "Native text\n原有正文",
                "NATIVE  TEXT!\n原 有 正 文\nOCR ALPHA\nOCR ALPHA"
            ),
            "Native text\n原有正文\nOCR ALPHA"
        );
    }

    #[test]
    fn unavailable_renderer_preserves_native_pages_and_requests_retry() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let runtime = OcrRuntime {
            tesseract: None,
            pdftoppm: None,
        };
        let config = OcrConfig {
            enabled: true,
            ..Default::default()
        };
        let output = runtime.extract(
            directory.path(),
            "pdf",
            include_bytes!("../test-data/ocr-mixed.pdf"),
            &config,
            &CancellationToken::new(),
        )?;
        assert!(output.retry);
        assert!(output.text.contains("Original PDF text page"));
        assert!(!output.text.contains("OCR SAMPLE ALPHA"));
        assert!(!output.warnings.is_empty());
        Ok(())
    }

    #[test]
    fn native_ocr_recognizes_images_and_preserves_pdf_text_pages() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let shutdown = CancellationToken::new();
        let runtime = OcrRuntime::discover();
        let capabilities = runtime.capabilities(directory.path(), &shutdown);
        let required = std::env::var_os("DOCUMENT_INDEXER_TEST_OCR").is_some();
        if !capabilities.image_ocr || !capabilities.pdf_ocr {
            ensure!(!required, "OCR test dependencies are unavailable");
            return Ok(());
        }
        let chinese = capabilities.languages.iter().any(|lang| lang == "chi_sim");
        let config = OcrConfig {
            enabled: true,
            languages: if chinese { "chi_sim+eng" } else { "eng" }.into(),
            max_pages: 1,
            pdf_all_pages: false,
        };
        let image = runtime.extract(
            directory.path(),
            "png",
            include_bytes!("../test-data/ocr-sample.png"),
            &config,
            &shutdown,
        )?;
        assert!(image.text.contains("OCR SAMPLE ALPHA"), "{}", image.text);
        if chinese {
            assert!(image.text.contains("中文光学字符识别"), "{}", image.text);
        }
        let pdf = runtime.extract(
            directory.path(),
            "pdf",
            include_bytes!("../test-data/ocr-mixed.pdf"),
            &config,
            &shutdown,
        )?;
        assert!(pdf.text.contains("Original PDF text page"), "{}", pdf.text);
        assert!(pdf.text.contains("[Page 1]"));
        assert!(pdf.text.contains("[Page 2]"));
        assert!(pdf.text.contains("OCR SAMPLE ALPHA"), "{}", pdf.text);
        assert!(pdf.warnings.is_empty(), "{:?}", pdf.warnings);
        let mixed = include_bytes!("../test-data/ocr-same-page.pdf");
        let without_supplement =
            runtime.extract(directory.path(), "pdf", mixed, &config, &shutdown)?;
        assert!(without_supplement.text.contains("Original PDF text page"));
        assert!(!without_supplement.text.contains("OCR SAMPLE ALPHA"));
        let all_pages = OcrConfig {
            pdf_all_pages: true,
            ..config.clone()
        };
        let supplemented =
            runtime.extract(directory.path(), "pdf", mixed, &all_pages, &shutdown)?;
        assert!(
            supplemented.text.contains("OCR SAMPLE ALPHA"),
            "{}",
            supplemented.text
        );
        assert_eq!(
            supplemented.text.matches("Original PDF text page").count(),
            1
        );
        assert!(
            supplemented.warnings.is_empty(),
            "{:?}",
            supplemented.warnings
        );
        assert_eq!(fs::read_dir(directory.path())?.count(), 0);
        shutdown.cancel();
        assert!(
            runtime
                .extract(
                    directory.path(),
                    "png",
                    include_bytes!("../test-data/ocr-sample.png"),
                    &config,
                    &shutdown,
                )
                .is_err()
        );
        Ok(())
    }
}
