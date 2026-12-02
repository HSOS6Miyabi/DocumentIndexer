use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelConfig {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub protocol: String,
    pub endpoint: String,
    pub model: String,
    pub api_key: String,
    pub has_api_key: bool,
    pub clear_api_key: bool,
    pub headers: BTreeMap<String, String>,
    pub parameters: Value,
    pub request_template: Option<Value>,
    pub response_path: Option<String>,
    pub timeout_secs: u64,
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kind: "llm".into(),
            protocol: "openai_chat".into(),
            endpoint: String::new(),
            model: String::new(),
            api_key: String::new(),
            has_api_key: false,
            clear_api_key: false,
            headers: BTreeMap::new(),
            parameters: json!({}),
            request_template: None,
            response_path: None,
            timeout_secs: 120,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RagConfig {
    pub default_mode: String,
    pub embedding_model_id: Option<String>,
    pub reranker_model_id: Option<String>,
    pub chunk_size: usize,
    pub chunk_overlap: usize,
    pub top_k: usize,
    pub candidate_k: usize,
    pub vector_weight: f32,
    pub rrf_k: f32,
    pub max_context_chars: usize,
}

impl Default for RagConfig {
    fn default() -> Self {
        Self {
            default_mode: "hybrid".into(),
            embedding_model_id: None,
            reranker_model_id: None,
            chunk_size: 1000,
            chunk_overlap: 150,
            top_k: 8,
            candidate_k: 40,
            vector_weight: 0.5,
            rrf_k: 60.0,
            max_context_chars: 24000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OcrConfig {
    pub enabled: bool,
    pub languages: String,
    pub max_pages: usize,
    pub pdf_all_pages: bool,
}

impl Default for OcrConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            languages: "chi_sim+eng".into(),
            max_pages: 30,
            pdf_all_pages: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VisionConfig {
    pub model_id: Option<String>,
    pub max_images: usize,
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self {
            model_id: None,
            max_images: 20,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct IndexingConfig {
    pub watch_enabled: bool,
    pub poll_interval_secs: u64,
    pub debounce_ms: u64,
    pub max_file_size_mb: u64,
    pub exclude_patterns: Vec<String>,
    pub ocr: OcrConfig,
    pub vision: VisionConfig,
}

impl Default for IndexingConfig {
    fn default() -> Self {
        Self {
            watch_enabled: true,
            poll_interval_secs: 60,
            debounce_ms: 750,
            max_file_size_mb: 32,
            ocr: OcrConfig::default(),
            vision: VisionConfig::default(),
            exclude_patterns: vec![
                ".git".into(),
                "node_modules".into(),
                "target".into(),
                ".venv".into(),
                "~$*".into(),
            ],
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub models: Vec<ModelConfig>,
    pub default_llm_id: Option<String>,
    pub rag: RagConfig,
    pub indexing: IndexingConfig,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchRequest {
    pub query: String,
    pub mode: String,
    pub top_k: usize,
    pub root_ids: Vec<String>,
    pub directory: Option<DirectoryScope>,
    pub document_ids: Option<Vec<String>>,
    pub filters: DocumentFilters,
    pub extensions: Vec<String>,
    pub rerank: bool,
    pub embedding_model_id: Option<String>,
    pub reranker_model_id: Option<String>,
}

impl Default for SearchRequest {
    fn default() -> Self {
        Self {
            query: String::new(),
            mode: "keyword".into(),
            top_k: 8,
            root_ids: vec![],
            directory: None,
            document_ids: None,
            filters: DocumentFilters::default(),
            extensions: vec![],
            rerank: false,
            embedding_model_id: None,
            reranker_model_id: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct DocumentFilters {
    pub favorite: bool,
    pub tags: Vec<String>,
    pub modified_from: Option<String>,
    pub modified_to: Option<String>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
}

impl DocumentFilters {
    pub fn validate(&self) -> anyhow::Result<()> {
        use anyhow::ensure;
        ensure!(
            self.tags.len() <= 20 && self.tags.iter().all(|tag| !tag.trim().is_empty() && tag.chars().count() <= 80),
            "标签筛选条件无效"
        );
        for date in [&self.modified_from, &self.modified_to].into_iter().flatten() {
            let parsed = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")?;
            ensure!(parsed.format("%Y-%m-%d").to_string() == *date, "日期格式无效");
        }
        if let (Some(start), Some(end)) = (&self.modified_from, &self.modified_to) {
            ensure!(start <= end, "开始日期不能晚于结束日期");
        }
        ensure!(
            self.min_size.unwrap_or(0) <= self.max_size.unwrap_or(u64::MAX),
            "文件大小范围无效"
        );
        ensure!(
            self.min_size.unwrap_or(0) <= i64::MAX as u64
                && self.max_size.unwrap_or(0) <= i64::MAX as u64,
            "文件大小超出范围"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DirectoryScope {
    #[schemars(description = "Source library ID returned by list_libraries")]
    pub root_id: String,
    #[serde(default)]
    #[schemars(
        description = "Relative directory path using / separators; empty for the library root"
    )]
    pub path: String,
    #[serde(default)]
    #[schemars(
        description = "Include descendant directories; default false searches direct files only"
    )]
    pub recursive: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirectoryEntry {
    pub name: String,
    pub path: String,
    pub absolute_path: String,
    pub kind: String,
    pub document_id: Option<String>,
    pub extension: String,
    pub size: Option<u64>,
    pub modified_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirectoryListing {
    pub root_id: String,
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<DirectoryEntry>,
    pub total: usize,
    pub offset: usize,
    pub next_offset: Option<usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SearchHit {
    pub chunk_id: String,
    pub document_id: String,
    pub root_id: String,
    pub title: String,
    pub path: String,
    pub extension: String,
    pub text: String,
    pub snippet: String,
    pub chunk_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_source: Option<String>,
    #[serde(default)]
    pub file_size: Option<u64>,
    #[serde(default)]
    pub modified_at: Option<String>,
    pub score: f32,
    pub lexical_score: Option<f32>,
    pub vector_score: Option<f32>,
    pub rerank_score: Option<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchResponse {
    pub results: Vec<SearchHit>,
    pub mode: String,
    pub took_ms: u128,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SourceRoot {
    pub id: String,
    pub name: String,
    #[serde(serialize_with = "serialize_display_path")]
    pub path: String,
    pub watch: bool,
    pub status: String,
    pub last_scan: Option<String>,
    pub file_count: usize,
    pub error: Option<String>,
}

fn serialize_display_path<S: serde::Serializer>(
    path: &str,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&display_path(path))
}

pub(crate) fn display_path(path: &str) -> String {
    #[cfg(windows)]
    {
        if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        if let Some(disk) = path.strip_prefix(r"\\?\")
            && disk.as_bytes().get(1) == Some(&b':')
        {
            return disk.into();
        }
    }
    path.into()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Document {
    pub id: String,
    pub root_id: String,
    pub title: String,
    pub path: String,
    pub extension: String,
    pub modified_at: String,
    pub content: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DocumentPage {
    #[serde(flatten)]
    pub document: Document,
    pub offset: usize,
    pub total_characters: usize,
    pub next_offset: Option<usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct IndexJob {
    pub id: String,
    pub root_id: String,
    pub status: String,
    pub scanned: usize,
    pub indexed: usize,
    pub removed: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    pub documents: usize,
    pub chunks: usize,
    pub embedded_chunks: usize,
    pub roots: usize,
    pub watcher_running: bool,
    pub queue_depth: usize,
    pub indexing: bool,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    pub sources: Vec<SearchHit>,
    pub created_at: String,
    #[serde(default)]
    pub interrupted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub updated_at: String,
    #[serde(default)]
    pub directory: Option<DirectoryScope>,
    #[serde(default)]
    pub document_ids: Option<Vec<String>>,
    #[serde(default)]
    pub messages: Vec<Message>,
}
