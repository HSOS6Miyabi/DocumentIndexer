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
  Bookmark,
  Star,
  MessageSquare,
  ChevronDown,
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
import { modeDescriptions, modeLabels } from './types';
import { api, errorText } from './api';
import { MetadataDialog, CollectionDialog } from './CatalogDialogs';
import SelectedDocumentActions from './SelectedDocumentActions';
import { ResultThumbnail } from './ResultThumbnail';
import { fileSize, type DocumentFilters, type SearchQuery, documentPrompts } from './catalog';
import { formatDate } from './ui';
import type { Notify } from './App';
import DirectoryScopeControl from './DirectoryScopeControl';
import { visualSourceLabel } from './officeTypes';
import {
  Button,
  EmptyState,
  FileBadge,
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
  initialQuery,
  onChatDocuments,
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
  initialQuery: SearchQuery | null;
  onChatDocuments: (ids: string[], prompt?: string) => void;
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
  const [query, setQuery] = useState(initialQuery?.query || '');
  const [submittedQuery, setSubmittedQuery] = useState('');
  const [mode, setMode] = useState<Mode>(config.rag.embedding_model_id ? initialQuery?.mode || config.rag.default_mode : 'keyword');
  const [rootId, setRootId] = useState(initialQuery?.root_ids[0] || '');
  const [extraRootIds, setExtraRootIds] = useState(initialQuery?.root_ids.slice(1) || []);
  const [documentIds, setDocumentIds] = useState(initialQuery?.document_ids ?? null);
  const [extensions, setExtensions] = useState(initialQuery?.extensions.join(', ') || '');
  const [topK, setTopK] = useState(String(initialQuery?.top_k || config.rag.top_k));
  const [rerank, setRerank] = useState(initialQuery?.rerank ?? false);
  const [filterOpen, setFilterOpen] = useState(!!initialQuery?.filters && Object.values(initialQuery.filters).some(Boolean));
  const [favoriteOnly, setFavoriteOnly] = useState(initialQuery?.filters?.favorite ?? false);
  const [tags, setTags] = useState(initialQuery?.filters?.tags?.join('，') || '');
  const [from, setFrom] = useState(initialQuery?.filters?.modified_from || '');
  const [to, setTo] = useState(initialQuery?.filters?.modified_to || '');
  const [minSize, setMinSize] = useState(initialQuery?.filters?.min_size == null ? '' : String(initialQuery.filters.min_size));
  const [maxSize, setMaxSize] = useState(initialQuery?.filters?.max_size == null ? '' : String(initialQuery.filters.max_size));
  const [presentation, setPresentation] = useState<'chunks' | 'documents' | 'table' | 'grid'>('chunks');
  const [sort, setSort] = useState('score');
  const [expanded, setExpanded] = useState<string[]>([]);
  const [selected, setSelected] = useState<string[]>([]);
  const [editing, setEditing] = useState<SearchHit | null>(null);
  const [adding, setAdding] = useState(false);
  const [saving, setSaving] = useState<SearchQuery | null>(null);
  const [history, setHistory] = useState<string[]>(() => {
    try {
      const data: unknown = JSON.parse(sessionStorage.getItem('document-indexer-search-history') || '[]');
      return Array.isArray(data) ? data.filter((item): item is string => typeof item === 'string').slice(0, 20) : [];
    } catch { return []; }
  });
  const [result, setResult] = useState<SearchResponse | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const controller = useRef<AbortController | null>(null);
  const removedRoot = [rootId, ...extraRootIds].filter(Boolean).some((id) => !roots.some((root) => root.id === id));
  useEffect(() => () => controller.current?.abort(), []);
  useEffect(() => {
    if (directory) setRootId(directory.root_id);
    controller.current?.abort();
    setBusy(false);
    setResult(null);
    setSelected([]);
    setExpanded([]);
    setError('');
  }, [directory?.root_id, directory?.path, directory?.recursive]);
  useEffect(() => {
    controller.current?.abort();
    setBusy(false);
    setResult(null);
    setSelected([]);
    setExpanded([]);
    setError('');
  }, [mode, rootId, extraRootIds, documentIds, extensions, topK, rerank, favoriteOnly, tags, from, to, minSize, maxSize, config.rag.embedding_model_id, config.rag.reranker_model_id]);
  useEffect(() => {
    if (!config.rag.embedding_model_id) setMode('keyword');
  }, [config.rag.embedding_model_id]);
  function changeDirectory(next: DirectoryScope | null) {
    if (!next) setRootId('');
    setExtraRootIds([]);
    onDirectoryChange(next);
  }
  function buildRequest(): SearchQuery | null {
    const filters: DocumentFilters = { favorite: favoriteOnly, tags: tags.split(/[,，\n]/).map((tag) => tag.trim()).filter(Boolean), modified_from: from || null, modified_to: to || null, min_size: minSize === '' ? null : Number(minSize), max_size: maxSize === '' ? null : Number(maxSize) };
    if ((from && to && from > to) || [filters.min_size, filters.max_size].some((n) => n != null && (!Number.isSafeInteger(n) || n < 0)) || (filters.min_size != null && filters.max_size != null && filters.min_size > filters.max_size)) { notify('请输入有效的日期和文件大小范围。', 'error'); return null; }
    return { query: query.trim(), mode, top_k: Number(topK), root_ids: directory ? [directory.root_id] : rootId ? [rootId, ...extraRootIds] : [], directory, ...(documentIds !== null ? { document_ids: documentIds } : {}), ...(favoriteOnly || filters.tags?.length || from || to || minSize !== '' || maxSize !== '' ? { filters } : {}), extensions: extensions.split(/[,，\s]+/).map((ext) => ext.replace(/^\./, '').toLowerCase()).filter(Boolean), rerank: rerank && !!config.rag.reranker_model_id };
  }
  async function search() {
    if (!query.trim()) return;
    if (removedRoot) {
      notify('所选资料库已被移除，请重新选择检索范围。', 'error');
      return;
    }
    if (mode !== 'keyword' && !config.rag.embedding_model_id) {
      notify('请先配置嵌入模型，生成文档向量后即可使用语义检索。', 'error');
      return;
    }
    const top = Number(topK);
    if (!Number.isInteger(top) || top < 1 || top > 50) {
      notify('结果数量应为 1 至 50 之间的整数。', 'error');
      return;
    }
    const body = buildRequest();
    if (!body) return;
    controller.current?.abort();
    const request = new AbortController();
    controller.current = request;
    setBusy(true);
    setError('');
    setResult(null);
    setSubmittedQuery(query.trim());
    setSelected([]);
    setExpanded([]);
    setHistory((previous) => {
      const next = [body.query, ...previous.filter((item) => item !== body.query)].slice(0, 20);
      try { sessionStorage.setItem('document-indexer-search-history', JSON.stringify(next)); } catch { /* session storage unavailable */ }
      return next;
    });
    try {
      const response = await api<SearchResponse>('/search', {
        method: 'POST',
        body: JSON.stringify(body),
        signal: request.signal,
      });
      if (!request.signal.aborted && controller.current === request) setResult(response);
    } catch (error) {
      if (!request.signal.aborted) setError(errorText(error));
    } finally {
      if (!request.signal.aborted) setBusy(false);
    }
  }
  const hits = [...(result?.results || [])];
  if (sort !== 'score') hits.sort((a,b) => sort === 'name' ? a.title.localeCompare(b.title, 'zh-CN') : sort === 'size' ? (b.file_size ?? -1) - (a.file_size ?? -1) : (b.modified_at || '').localeCompare(a.modified_at || ''));
  const grouped = new Map<string, SearchHit[]>();
  for (const hit of hits) {
    const values = grouped.get(hit.document_id) || [];
    values.push(hit);
    grouped.set(hit.document_id, values);
  }
  const allIds = [...grouped.keys()];
  function toggle(id: string, checked: boolean) {
    setSelected((items) => checked ? [...new Set([...items,id])] : items.filter((item) => item !== id));
  }
  function resultCard(hit: SearchHit, index: number) {
    return <div className="search-result-wrap" key={hit.chunk_id + '-' + index}>
      <button className="search-result" onClick={() => onPreview(hit)}>
        <div className="result-top"><FileBadge extension={hit.extension} /><div><h3>{hit.title}</h3><p>{hit.path}</p></div><ArrowUpRight size={18} /></div>
        <p className="result-snippet"><Highlight text={hit.snippet || hit.text.slice(0,320)} query={submittedQuery} /></p>
        <div className="result-meta"><span title={hit.visual_source || undefined}><BookOpen size={13} />{hit.visual_source ? '图片语义 · ' + visualSourceLabel(hit.visual_source) : '片段 ' + (hit.chunk_index + 1)}</span>
          <span>{roots.find((root) => root.id === hit.root_id)?.name || '资料库'}</span>
          <div>{hit.lexical_score != null && <span>BM25 {hit.lexical_score.toFixed(2)}</span>}{hit.vector_score != null && <span>向量 {hit.vector_score.toFixed(3)}</span>}{hit.rerank_score != null && <span>重排 {hit.rerank_score.toFixed(3)}</span>}</div></div>
      </button>
      <div className="search-hit-actions">
        <label className="catalog-check"><input type="checkbox" aria-label={'选择搜索文档 ' + hit.title + ' 片段 ' + (hit.chunk_index + 1)} checked={selected.includes(hit.document_id)} onChange={(event) => toggle(hit.document_id,event.target.checked)} />选择文档</label>
        <Button variant="ghost" aria-label={'编辑资料属性 ' + hit.title} onClick={() => setEditing(hit)}><Star size={15} />资料属性</Button>
        <Button variant="ghost" onClick={() => onChatDocuments([hit.document_id])}><MessageSquare size={15} />文档问答</Button>
      </div>
    </div>;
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
            list="search-history-suggestions"
            placeholder="输入关键词，或描述你要寻找的内容…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            autoFocus
          />
          <datalist id="search-history-suggestions">{history.map((item) => <option key={item} value={item} />)}</datalist>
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
              setExtraRootIds([]);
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
        <div className="catalog-filter-row search-advanced-row">
          <Button variant="secondary" aria-expanded={filterOpen} onClick={() => setFilterOpen((open) => !open)}><Filter size={15} />高级筛选<ChevronDown size={14} /></Button>
          {extraRootIds.length > 0 && <span>{extraRootIds.length + 1} 个资料库</span>}
          {documentIds !== null && <Button variant="secondary" onClick={() => setDocumentIds(null)}>限定 {documentIds.length} 个文档 · 清除</Button>}
          <Button variant="ghost" disabled={!query.trim()} onClick={() => { const body = buildRequest(); if (body) setSaving(body); }}><Bookmark size={15} />保存搜索条件</Button>
          {history.length > 0 && <Button variant="ghost" onClick={() => { setHistory([]); try { sessionStorage.removeItem('document-indexer-search-history'); } catch { /* storage unavailable */ } }}>清除本次会话搜索历史</Button>}
        </div>
        {filterOpen && <div className="catalog-advanced">
          <label className="catalog-check"><input type="checkbox" checked={favoriteOnly} onChange={(event) => setFavoriteOnly(event.target.checked)} />仅搜索收藏</label>
          <label>标签（全部匹配）<TextInput aria-label="搜索标签" value={tags} onChange={(event) => setTags(event.target.value)} placeholder="以逗号分隔" /></label>
          <label>修改日期起（UTC）<TextInput aria-label="修改日期起" type="date" value={from} onChange={(event) => setFrom(event.target.value)} /></label>
          <label>修改日期止（UTC）<TextInput aria-label="修改日期止" type="date" value={to} onChange={(event) => setTo(event.target.value)} /></label>
          <label>最小文件大小（字节）<TextInput aria-label="最小文件大小" type="number" min="0" step="1" value={minSize} onChange={(event) => setMinSize(event.target.value)} /></label>
          <label>最大文件大小（字节）<TextInput aria-label="最大文件大小" type="number" min="0" step="1" value={maxSize} onChange={(event) => setMaxSize(event.target.value)} /></label>
        </div>}
        {directory && (
          <DirectoryScopeControl
            directory={directory}
            roots={roots}
            onChange={changeDirectory}
            onBrowse={onBrowseDirectory}
          />
        )}
        {mode !== 'keyword' && !config.rag.embedding_model_id && (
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
                      setRootId(''); setExtraRootIds([]); setDocumentIds(null);
                      setExtensions(''); setFavoriteOnly(false); setTags(''); setFrom(''); setTo(''); setMinSize(''); setMaxSize('');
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
              <>
                <div className="catalog-filter-row search-result-tools">
                  <label className="catalog-check"><input type="checkbox" aria-label="选择全部搜索文档" checked={allIds.length > 0 && selected.length === allIds.length} onChange={(event) => setSelected(event.target.checked ? allIds : [])} />已选 {selected.length} / {allIds.length} 个文档</label>
                  <select aria-label="搜索结果显示方式" value={presentation} onChange={(event) => setPresentation(event.target.value as typeof presentation)}><option value="chunks">相关片段</option><option value="documents">按文件聚合</option><option value="table">文档表格</option><option value="grid">缩略图</option></select>
                  <select aria-label="搜索结果排序" value={sort} onChange={(event) => setSort(event.target.value)}><option value="score">检索相关性</option><option value="name">文件名</option><option value="date">最近修改</option><option value="size">文件大小</option></select>
                  <SelectedDocumentActions documents={allIds.filter((id) => selected.includes(id)).map((id) => ({id,title:grouped.get(id)![0].title}))} roots={roots} notify={notify} onChanged={() => {setSelected([]); void search();}} />
                  <Button variant="secondary" disabled={!selected.length} onClick={() => setAdding(true)}><Bookmark size={15} />加入资料集</Button>
                  <Button variant="secondary" disabled={!selected.length} onClick={() => onChatDocuments(selected)}><MessageSquare size={15} />所选文档问答</Button>
                  {!!selected.length && <select aria-label="搜索文档 AI 分析" value="" onChange={(event) => { if (event.target.value) onChatDocuments(selected,event.target.value); }}><option value="">AI 阅读与分析…</option>{documentPrompts.slice(1).map(([label,prompt]) => <option key={label} value={prompt}>{label}</option>)}</select>}
                </div>
                {presentation === 'chunks' ? <div className="search-results">{hits.map(resultCard)}</div> : presentation === 'documents' ?
                  <div className="search-results">{[...grouped].map(([id,values]) => <div className="search-group" key={id}>
                    {resultCard(values[0],0)}
                    {values.length > 1 && <Button variant="ghost" aria-expanded={expanded.includes(id)} onClick={() => setExpanded((items) => items.includes(id) ? items.filter((item) => item !== id) : [...items,id])}>{expanded.includes(id) ? '收起' : '展开'}其余 {values.length - 1} 个匹配片段</Button>}
                    {expanded.includes(id) && values.slice(1).map((hit,i) => resultCard(hit,i+1))}
                  </div>)}</div> :
                  presentation === 'grid' ? <div className="catalog-thumbnail-grid">{[...grouped].map(([id,values]) => {const hit = values[0]; return <article className="catalog-grid-card" key={id}><button className="catalog-grid-preview" onClick={() => onPreview(hit)}><ResultThumbnail hit={hit} /><strong title={hit.title}>{hit.title}</strong><small>{values.length} 个匹配片段 · {fileSize(hit.file_size)}</small></button><label className="catalog-check"><input type="checkbox" aria-label={'选择搜索文档 ' + hit.title} checked={selected.includes(id)} onChange={(event) => toggle(id,event.target.checked)} />选择</label><Button variant="ghost" onClick={() => onChatDocuments([id])}>文档问答</Button></article>;})}</div> :
                  <div className="catalog-table-wrap"><table className="catalog-table"><thead><tr><th scope="col">选择</th><th scope="col">文件</th><th scope="col">匹配片段</th><th scope="col">修改时间</th><th scope="col">大小</th><th scope="col">操作</th></tr></thead><tbody>{[...grouped].map(([id,values]) => {
                    const hit = values[0];
                    return <tr key={id}><td><input type="checkbox" aria-label={'选择搜索文档 ' + hit.title} checked={selected.includes(id)} onChange={(event) => toggle(id,event.target.checked)} /></td><td><button className="catalog-table-title" onClick={() => onPreview(hit)}><FileBadge extension={hit.extension} /><span><strong>{hit.title}</strong><small>{hit.path}</small></span></button></td><td>{values.length}</td><td>{hit.modified_at ? formatDate(hit.modified_at) : '—'}</td><td>{fileSize(hit.file_size)}</td><td><Button variant="ghost" aria-label={'编辑资料属性 ' + hit.title} onClick={() => setEditing(hit)}><Star size={15} /></Button><Button variant="ghost" aria-label={'与文档对话 ' + hit.title} onClick={() => onChatDocuments([id])}><MessageSquare size={15} /></Button></td></tr>;
                  })}</tbody></table></div>}
              </>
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
        {editing && <MetadataDialog id={editing.document_id} title={editing.title} onClose={() => setEditing(null)} onSaved={() => { setEditing(null); notify('资料属性已保存'); }} />}
        {adding && <CollectionDialog ids={selected} onClose={() => setAdding(false)} onSaved={() => { setAdding(false); notify('资料集已保存'); }} />}
        {saving && <CollectionDialog search={saving} onClose={() => setSaving(null)} onSaved={() => { setSaving(null); notify('搜索条件已保存'); }} />}
      </div>
    </div>
  );
}
