export type Mode = 'keyword' | 'vector' | 'hybrid';
export type ModelKind = 'llm' | 'embedding' | 'reranker';
export interface ModelConfig {
  id: string;
  name: string;
  kind: ModelKind;
  protocol: string;
  endpoint: string;
  model: string;
  api_key: string;
  has_api_key: boolean;
  clear_api_key: boolean;
  headers: Record<string, string>;
  parameters: Record<string, unknown>;
  request_template: Record<string, unknown> | null;
  response_path: string | null;
  timeout_secs: number;
}
export interface AppConfig {
  revision?: string | null;
  models: ModelConfig[];
  default_llm_id: string | null;
  rag: {
    default_mode: Mode;
    embedding_model_id: string | null;
    reranker_model_id: string | null;
    chunk_size: number;
    chunk_overlap: number;
    top_k: number;
    candidate_k: number;
    vector_weight: number;
    rrf_k: number;
    max_context_chars: number;
  };
  indexing: {
    watch_enabled: boolean;
    poll_interval_secs: number;
    debounce_ms: number;
    max_file_size_mb: number;
    exclude_patterns: string[];
    ocr: { enabled: boolean; languages: string; max_pages: number; pdf_all_pages: boolean };
    vision: { model_id: string | null; max_images: number };
  };
}
export interface Status {
  version: string;
  documents: number;
  chunks: number;
  embedded_chunks: number;
  roots: number;
  watcher_running: boolean;
  queue_depth: number;
  indexing: boolean;
  last_error: string | null;
  embedding_running?: boolean;
  embedding_pending?: number;
}
export interface SourceRoot {
  id: string;
  name: string;
  path: string;
  watch: boolean;
  read_only: boolean;
  status: string;
  last_scan: string | null;
  file_count: number;
  error: string | null;
}
export interface SynologyLocalConnection {
  id: string;
  host: string;
  port: number;
  session: string;
  restore_id: string;
  insecure_tls: boolean;
}
export interface SynologyShare {
  view_id: number;
  name: string;
  can_download: boolean;
  can_sync: boolean;
}
export interface SynologySource {
  id: string;
  name: string;
  host: string;
  port: number;
  share_name: string;
  view_id: number;
  remote_path: string;
  local_path: string;
  root_id: string;
  last_sync: string | null;
  requires_otp: boolean;
}
export interface DirectoryScope {
  root_id: string;
  path: string;
  recursive: boolean;
}
export interface DirectoryEntry {
  name: string;
  path: string;
  absolute_path: string;
  kind: 'directory' | 'file' | 'symlink';
  document_id: string | null;
  extension: string;
  size: number | null;
  modified_at: string | null;
}
export interface DirectoryEntries {
  root_id: string;
  path: string;
  parent: string | null;
  entries: DirectoryEntry[];
  total: number;
  offset: number;
  next_offset: number | null;
  snapshot_id?: string | null;
}
export interface DocumentReference {
  document_id: string;
  title: string;
  path: string;
  extension: string;
}
export type PreviewTarget =
  | { type: 'source'; hit: SearchHit }
  | { type: 'document'; document: DocumentReference }
  | { type: 'office'; file: import('./officeTypes').OfficeFile };
export interface IndexJob {
  id: string;
  root_id: string;
  status: string;
  scanned: number;
  indexed: number;
  removed: number;
  skipped: number;
  errors: string[];
  started_at: string;
  finished_at: string | null;
}
export interface SearchHit {
  chunk_id: string;
  document_id: string;
  root_id: string;
  title: string;
  path: string;
  extension: string;
  text: string;
  snippet: string;
  chunk_index: number;
  visual_source?: string | null;
  score: number;
  lexical_score: number | null;
  vector_score: number | null;
  rerank_score: number | null;
}
export interface SearchResponse {
  results: SearchHit[];
  mode: Mode;
  took_ms: number;
  warnings: string[];
}
export interface Document {
  id: string;
  root_id: string;
  title: string;
  path: string;
  extension: string;
  modified_at: string;
  content: string;
  offset?: number;
  total_characters?: number;
  next_offset?: number | null;
  revision?: string;
}
export interface Message {
  id: string;
  role: 'user' | 'assistant';
  content: string;
  reasoning: string;
  sources: SearchHit[];
  created_at: string;
  interrupted: boolean;
}
export interface Conversation {
  id: string;
  title: string;
  updated_at: string;
  messages: Message[];
  directory?: DirectoryScope | null;
  root_ids?: string[];
  has_older_messages?: boolean;
}
export function requiresEmbedding(mode: Mode, vectorWeight: number): boolean {
  return mode === 'vector' || (mode === 'hybrid' && vectorWeight > 0);
}
export function initialRetrievalMode(rag: AppConfig['rag']): Mode {
  return !rag.embedding_model_id && requiresEmbedding(rag.default_mode, rag.vector_weight)
    ? 'keyword'
    : rag.default_mode;
}
export const modeLabels: Record<Mode, string> = {
  keyword: '经典搜索',
  vector: '向量检索',
  hybrid: '混合检索',
};
export const modeDescriptions: Record<Mode, string> = {
  keyword: '按关键词检索，支持中文分词',
  vector: '通过语义寻找意思相近的内容',
  hybrid: '结合关键词与语义检索',
};
export const emptyConfig: AppConfig = {
  models: [],
  default_llm_id: null,
  rag: {
    default_mode: 'hybrid',
    embedding_model_id: null,
    reranker_model_id: null,
    chunk_size: 1000,
    chunk_overlap: 150,
    top_k: 8,
    candidate_k: 40,
    vector_weight: 0.5,
    rrf_k: 60,
    max_context_chars: 24000,
  },
  indexing: {
    watch_enabled: true,
    poll_interval_secs: 60,
    debounce_ms: 750,
    max_file_size_mb: 32,
    exclude_patterns: ['.git', 'node_modules', 'target', '.venv', '~$*'],
    ocr: { enabled: false, languages: 'chi_sim+eng', max_pages: 30, pdf_all_pages: false },
    vision: { model_id: null, max_images: 20 },
  },
};
export const emptyStatus: Status = {
  version: '',
  documents: 0,
  chunks: 0,
  embedded_chunks: 0,
  roots: 0,
  watcher_running: false,
  queue_depth: 0,
  indexing: false,
  last_error: null,
};

export interface FileClipboard {
  root_id: string;
  paths: string[];
  move: boolean;
}
export interface FileOperationReport {
  items: { path: string; error: string | null }[];
  index_errors: string[];
  history_errors?: string[];
}
