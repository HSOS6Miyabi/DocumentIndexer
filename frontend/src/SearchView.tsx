import { useEffect, useRef, useState } from 'react';
import {
  ArrowRight,
  ArrowUpRight,
  BookOpen,
  Database,
  FileSearch,
  Filter,
  Search,
  Sparkles,
} from 'lucide-react';
import type {
  AppConfig,
  DirectoryScope,
  Mode,
  SearchHit,
  SearchResponse,
  SourceRoot,
  Status,
} from './types';
import { initialRetrievalMode, modeDescriptions, modeLabels, requiresEmbedding } from './types';
import { api, errorText } from './api';
import type { Notify } from './App';
import DirectoryScopeControl from './DirectoryScopeControl';
import FileThumbnail from './FileThumbnail';
import { visualSourceLabel } from './officeTypes';
import {
  Button,
  EmptyState,
  ModeSelect,
  PageHeader,
  Select,
  Switch,
  TextInput,
} from './ui';
function Highlight({ text, query }: { text: string; query: string }) {
  const terms = query
    .trim()
    .split(/\s+/)
    .filter(Boolean)
    .map((value) => value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  if (!terms.length) return <>{text}</>;
  const pattern = new RegExp(`(${terms.join('|')})`, 'gi');
  return (
    <>
      {text
        .split(pattern)
        .map((part, index) => (index % 2 ? <mark key={index}>{part}</mark> : part))}
    </>
  );
}
export default function SearchView({
  config,
  roots,
  status,
  directory,
  onDirectoryChange,
  onBrowseDirectory,
  onPreview,
  onLibrary,
  onSettings,
  notify,
}: {
  config: AppConfig;
  roots: SourceRoot[];
  status: Status;
  directory: DirectoryScope | null;
  onDirectoryChange: (directory: DirectoryScope | null) => void;
  onBrowseDirectory: (directory: DirectoryScope) => void;
  onPreview: (hit: SearchHit) => void;
  onLibrary: () => void;
  onSettings: () => void;
  notify: Notify;
}) {
  const [query, setQuery] = useState('');
  const [submittedQuery, setSubmittedQuery] = useState('');
  const [mode, setMode] = useState<Mode>(initialRetrievalMode(config.rag));
  const [rootId, setRootId] = useState('');
  const [extensions, setExtensions] = useState('');
  const [topK, setTopK] = useState(String(config.rag.top_k));
  const [rerank, setRerank] = useState(false);
  const [result, setResult] = useState<SearchResponse | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const controller = useRef<AbortController | null>(null);
  const scopeRoot = directory?.root_id || rootId;
  const removedRoot = !!scopeRoot && !roots.some((root) => root.id === scopeRoot);
  const scopeKey = JSON.stringify(
    scopeRoot ? (removedRoot ? [] : [scopeRoot]) : roots.map((root) => root.id).sort(),
  );
  const embeddingKey = JSON.stringify(config.models.find((model) => model.id === config.rag.embedding_model_id));
  const rerankerKey = JSON.stringify(config.models.find((model) => model.id === config.rag.reranker_model_id));
  useEffect(() => () => controller.current?.abort(), []);
  useEffect(() => {
    if (directory) setRootId(directory.root_id);
    controller.current?.abort();
    setBusy(false);
    setResult(null);
    setError('');
  }, [directory?.root_id, directory?.path, directory?.recursive]);
  useEffect(() => {
    controller.current?.abort();
    setBusy(false);
    setResult(null);
    setError('');
  }, [mode, rootId, scopeKey, extensions, topK, rerank, embeddingKey, rerankerKey, config.rag.embedding_model_id, config.rag.reranker_model_id, config.rag.vector_weight, config.rag.rrf_k, config.rag.candidate_k]);
  useEffect(() => {
    if (!config.rag.embedding_model_id) {
      setMode((current) => requiresEmbedding(current, config.rag.vector_weight) ? 'keyword' : current);
    }
  }, [config.rag.embedding_model_id, config.rag.vector_weight]);
  function changeDirectory(next: DirectoryScope | null) {
    if (!next) setRootId('');
    onDirectoryChange(next);
  }
  async function search() {
    const normalizedQuery = query.trim();
    if (!normalizedQuery) return;
    if (Array.from(normalizedQuery).length > 8000) {
      notify('检索内容不能超过 8000 个字符。', 'error');
      return;
    }
    const normalizedExtensions = [
      ...new Set(
        extensions
          .split(/[,，\s]+/)
          .map((extension) => extension.replace(/^\.+/, '').toLowerCase())
          .filter(Boolean),
      ),
    ];
    if (normalizedExtensions.length > 100) {
      notify('最多筛选 100 种文件类型。', 'error');
      return;
    }
    if (removedRoot) {
      notify('所选资料库已被移除，请重新选择检索范围。', 'error');
      return;
    }
    if (requiresEmbedding(mode, config.rag.vector_weight) && !config.rag.embedding_model_id) {
      notify('请先配置嵌入模型，生成文档向量后即可使用语义检索。', 'error');
      return;
    }
    const top = Number(topK);
    if (!Number.isInteger(top) || top < 1 || top > 50) {
      notify('结果数量应为 1 至 50 之间的整数。', 'error');
      return;
    }
    controller.current?.abort();
    const request = new AbortController();
    controller.current = request;
    setBusy(true);
    setError('');
    setResult(null);
    setSubmittedQuery(normalizedQuery);
    try {
      const response = await api<SearchResponse>('/search', {
        method: 'POST',
        body: JSON.stringify({
          query: normalizedQuery,
          mode,
          top_k: top,
          root_ids: directory ? [directory.root_id] : rootId ? [rootId] : [],
          directory,
          extensions: normalizedExtensions,
          rerank: rerank && !!config.rag.reranker_model_id,
        }),
        signal: request.signal,
      });
      if (!request.signal.aborted && controller.current === request) setResult(response);
    } catch (error) {
      if (!request.signal.aborted) setError(errorText(error));
    } finally {
      if (!request.signal.aborted) setBusy(false);
    }
  }
  return (
    <div className="page-scroll">
      <div className="page-content search-page">
        <PageHeader
          eyebrow="EXPLORE YOUR KNOWLEDGE"
          title="找到想找的那份文件"
          description="从关键词出发，或用语义发现相关内容。"
        />
        <form
          className="search-box"
          onSubmit={(e) => {
            e.preventDefault();
            void search();
          }}
        >
          <Search size={22} />
          <input
            aria-label="搜索内容"
            placeholder="输入关键词，或描述你要寻找的内容…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            autoFocus
          />
          <Button type="submit" disabled={!query.trim()} busy={busy}>
            搜索
            <ArrowRight size={16} />
          </Button>
        </form>
        <div className="search-controls">
          <ModeSelect value={mode} onChange={setMode} />
          <label className="rerank-toggle">
            <Switch
              label="搜索结果重排"
              checked={rerank && !!config.rag.reranker_model_id}
              onChange={setRerank}
              disabled={!config.rag.reranker_model_id}
            />
            <span>Reranker 重排</span>
          </label>
        </div>
        <div className="search-filters">
          <span>
            <Filter size={14} />
            筛选
          </span>
          <Select
            label="资料库筛选"
            value={rootId}
            onChange={(value) => {
              setRootId(value);
              onDirectoryChange(null);
            }}
          >
            <option value="">全部资料库</option>
            {removedRoot && (
              <option value={rootId} disabled>
                已移除的资料库
              </option>
            )}
            {roots.map((root) => (
              <option key={root.id} value={root.id}>
                {root.name}
              </option>
            ))}
          </Select>
          <TextInput
            aria-label="文件类型筛选"
            placeholder="文件类型，如 pdf, md"
            value={extensions}
            onChange={(e) => setExtensions(e.target.value)}
          />
          <label className="count-filter">
            显示
            <TextInput
              aria-label="结果数量"
              type="number"
              min="1"
              max="50"
              value={topK}
              onChange={(e) => setTopK(e.target.value)}
            />
            条
          </label>
          {!directory && (
            <button className="text-button" onClick={onLibrary}>
              选择目录
            </button>
          )}
        </div>
        {directory && (
          <DirectoryScopeControl
            directory={directory}
            roots={roots}
            onChange={changeDirectory}
            onBrowse={onBrowseDirectory}
          />
        )}
        {requiresEmbedding(mode, config.rag.vector_weight) && !config.rag.embedding_model_id && (
          <div className="notice-card">
            <Sparkles size={18} />
            <span>配置嵌入模型后，即可按语义检索资料。</span>
            <button className="text-button" onClick={onSettings}>
              配置模型
              <ArrowUpRight size={14} />
            </button>
          </div>
        )}
        {error && (
          <div className="error-card" role="alert">
            {error}
          </div>
        )}
        {busy ? (
          <div className="search-loading" aria-label="正在搜索">
            <div className="skeleton" />
            <div className="skeleton" />
            <div className="skeleton" />
          </div>
        ) : result ? (
          <>
            <div className="result-summary">
              <span>
                找到 <strong>{result.results.length}</strong> 个相关片段
              </span>
              <span>
                {modeLabels[result.mode]} · {result.took_ms.toLocaleString()} 毫秒
              </span>
            </div>
            {result.warnings.map((warning, index) => (
              <div key={index} className="notice-card">
                {warning}
              </div>
            ))}
            {result.results.length === 0 ? (
              <EmptyState
                icon={<FileSearch size={30} />}
                title="暂时没有找到相关内容"
                action={
                  <Button
                    variant="secondary"
                    onClick={() => {
                      setRootId('');
                      setExtensions('');
                      onDirectoryChange(null);
                    }}
                  >
                    清除筛选
                  </Button>
                }
              >
                试试更简短的关键词，或扩大检索范围。
              </EmptyState>
            ) : (
              <div className="search-results">
                {result.results.map((hit, index) => (
                  <button
                    className="search-result"
                    key={`${hit.chunk_id}-${index}`}
                    onClick={() => onPreview(hit)}
                  >
                    <div className="result-top">
                      <FileThumbnail extension={hit.extension} documentId={hit.document_id} />
                      <div>
                        <h3>{hit.title}</h3>
                        <p>{hit.path}</p>
                      </div>
                      <ArrowUpRight size={18} />
                    </div>
                    <p className="result-snippet">
                      <Highlight
                        text={hit.snippet || hit.text.slice(0, 320)}
                        query={submittedQuery}
                      />
                    </p>
                    <div className="result-meta">
                      <span title={hit.visual_source || undefined}>
                        <BookOpen size={13} />
                        {hit.visual_source ? '图片语义 · ' + visualSourceLabel(hit.visual_source) : '片段 ' + (hit.chunk_index + 1)}
                      </span>
                      <span>{roots.find((root) => root.id === hit.root_id)?.name || '资料库'}</span>
                      <div>
                        {hit.lexical_score != null && (
                          <span>BM25 {hit.lexical_score.toFixed(2)}</span>
                        )}
                        {hit.vector_score != null && (
                          <span>向量 {hit.vector_score.toFixed(3)}</span>
                        )}
                        {hit.rerank_score != null && (
                          <span>重排 {hit.rerank_score.toFixed(3)}</span>
                        )}
                      </div>
                    </div>
                  </button>
                ))}
              </div>
            )}
          </>
        ) : (
          !error && (
            <div className="search-empty">
              <div className="search-orbit">
                <FileSearch size={39} strokeWidth={1.3} />
                <span />
                <i />
              </div>
              <h2>答案，就在你的资料里</h2>
              <p>
                {modeDescriptions[mode]}。
                {status.documents
                  ? `在 ${status.documents.toLocaleString()} 个文件中开始搜索。`
                  : '添加资料文件夹，开始第一次搜索。'}
              </p>
              {!roots.length && (
                <Button variant="secondary" onClick={onLibrary}>
                  <Database size={15} />
                  添加资料库
                </Button>
              )}
              <div className="search-mode-note">
                <span>中文分词</span>
                <span>原文预览</span>
                <span>来源定位</span>
              </div>
            </div>
          )
        )}
      </div>
    </div>
  );
}
