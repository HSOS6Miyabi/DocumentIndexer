import { useEffect, useState } from 'react';
import { ArrowRight, FolderOpen, Search, Star, Tag, BookOpen, Plus, Trash2, MessageSquare, Pencil, RefreshCw } from 'lucide-react';
import { api, errorText } from './api';
import { Button, EmptyState, FileBadge, PageHeader, TextInput, Modal, formatDate } from './ui';
import { CollectionDialog, MetadataDialog } from './CatalogDialogs';
import SelectedDocumentActions from './SelectedDocumentActions';
import { getCollections, getCollection, changeMembers, fileSize, type Collection, type CatalogDocument, type CatalogPage, type SearchQuery, documentPrompts } from './catalog';
import type { DocumentReference, SourceRoot } from './types';
import type { Notify } from './App';

export default function CatalogView({ roots, onDocument, onSearch, onChat, notify }: {
  roots: SourceRoot[];
  onDocument: (reference: DocumentReference) => void;
  onSearch: (query: SearchQuery) => void;
  onChat: (ids: string[], prompt?: string) => void;
  notify: Notify;
}) {
  const [collections, setCollections] = useState<Collection[]>([]);
  const [view, setView] = useState('all');
  const [query, setQuery] = useState('');
  const [tag, setTag] = useState('');
  const [submitted, setSubmitted] = useState({ query: '', tag: '' });
  const [offset, setOffset] = useState(0);
  const [data, setData] = useState<CatalogPage | null>(null);
  const [selected, setSelected] = useState<string[]>([]);
  const [editing, setEditing] = useState<CatalogDocument | null>(null);
  const [adding, setAdding] = useState(false);
  const [deleting, setDeleting] = useState<Collection | null>(null);
  const [busy, setBusy] = useState(false);
  const [actionBusy, setActionBusy] = useState(false);
  const [error, setError] = useState('');
  const [collectionError, setCollectionError] = useState('');
  const [refresh, setRefresh] = useState(0);
  const active = collections.find((item) => item.id === view);
  useEffect(() => {
    const request = new AbortController();
    setCollectionError('');
    getCollections(request.signal).then((values) => {
      if (!request.signal.aborted) setCollections(values);
    }).catch((caught) => { if (!request.signal.aborted) setCollectionError(errorText(caught)); });
    return () => request.abort();
  }, [refresh]);
  useEffect(() => {
    const request = new AbortController();
    setData(null);
    setSelected([]);
    setError('');
    setBusy(true);
    const params = new URLSearchParams({ query: submitted.query, offset: String(offset), limit: '100' });
    if (submitted.tag.trim()) params.set('tag', submitted.tag.trim());
    if (view === 'favorite') params.set('favorite', 'true');
    if (view !== 'all' && view !== 'favorite') params.set('collection_id', view);
    api<CatalogPage>('/catalog/documents?' + params, { signal: request.signal }).then((value) => {
      if (!request.signal.aborted) setData(value);
    }).catch((caught) => { if (!request.signal.aborted) setError(errorText(caught)); })
      .finally(() => { if (!request.signal.aborted) setBusy(false); });
    return () => request.abort();
  }, [view, submitted, offset, refresh]);
  function selectView(id: string) { setView(id); setOffset(0); setSelected([]); }
  function reload() { setRefresh((n) => n + 1); }
  async function deleteCollection() {
    if (!deleting || actionBusy) return;
    setActionBusy(true);
    try {
      await api('/catalog/collections/' + encodeURIComponent(deleting.id), { method: 'DELETE' });
      if (view === deleting.id) selectView('all');
      setDeleting(null);
      reload();
      notify('资料集已删除');
    } catch (caught) { notify(errorText(caught), 'error'); }
    finally { setActionBusy(false); }
  }
  async function removeMembers() {
    if (!active || !selected.length || actionBusy) return;
    setActionBusy(true);
    try { await changeMembers(active.id, { remove: selected }); reload(); notify('已移出资料集'); }
    catch (caught) { notify(errorText(caught), 'error'); } finally { setActionBusy(false); }
  }
  async function chatCollection(item: Collection) {
    if (actionBusy) return;
    setActionBusy(true);
    try {
      const full = await getCollection(item.id);
      if (!full.document_ids?.length) throw new Error('资料集中没有已索引文档。');
      onChat(full.document_ids);
    } catch (caught) { notify(errorText(caught), 'error'); }
    finally { setActionBusy(false); }
  }
  function runCollection(item: Collection) {
    if (item.search) onSearch(item.search);
    else selectView(item.id);
  }
  return <div className="page-scroll"><div className="page-content catalog-page">
    <PageHeader eyebrow="ORGANIZE YOUR KNOWLEDGE" title="资料集" description="收藏、标记和组织已索引文件，或保存可以重复运行的检索条件。" />
    <div className="catalog-layout">
      <aside className="catalog-sidebar" aria-label="资料集列表">
        <div className="catalog-section-title"><strong>我的资料</strong><Button variant="ghost" aria-label="刷新资料集" onClick={reload}><RefreshCw size={15} /></Button></div>
        <button className={view === 'all' ? 'catalog-nav active' : 'catalog-nav'} onClick={() => selectView('all')}><BookOpen size={17} />全部已索引文件</button>
        <button className={view === 'favorite' ? 'catalog-nav active' : 'catalog-nav'} onClick={() => selectView('favorite')}><Star size={17} />我的收藏</button>
        <div className="catalog-section-title"><strong>虚拟资料集</strong><Button variant="ghost" aria-label="新建资料集" onClick={() => setAdding(true)}><Plus size={17} /></Button></div>
        {collectionError && <p className="inline-error" role="alert">{collectionError}</p>}
        {collections.map((item) => <div key={item.id} className="catalog-nav-row">
          <button className={view === item.id ? 'catalog-nav active' : 'catalog-nav'} title={item.description || item.name} onClick={() => runCollection(item)}>{item.search ? <Search size={16} /> : <FolderOpen size={16} />}<span>{item.name}</span><small>{item.search ? '智能' : item.count}</small></button>
          <Button variant="ghost" aria-label={'删除资料集 ' + item.name} onClick={() => setDeleting(item)}><Trash2 size={14} /></Button>
        </div>)}
        {!collections.length && !collectionError && <p className="field-hint">选择文件后创建资料集，也可在搜索页保存智能资料集。</p>}
      </aside>
      <section className="catalog-main" aria-label="资料集文档">
        <div className="catalog-section-title"><strong>{active?.name || (view === 'favorite' ? '我的收藏' : '全部已索引文件')}</strong>{active && !active.search && <Button variant="secondary" disabled={!active.count || actionBusy} onClick={() => void chatCollection(active)}><MessageSquare size={15} />与整个资料集对话</Button>}</div>
        {active?.description && <p className="field-hint">{active.description}</p>}
        <form className="catalog-filter-row" onSubmit={(event) => { event.preventDefault(); setOffset(0); setSubmitted({ query, tag }); }}>
          <TextInput aria-label="筛选文件名或路径" placeholder="文件名或路径" value={query} onChange={(event) => setQuery(event.target.value)} />
          <TextInput aria-label="筛选标签" placeholder="标签（精确匹配）" value={tag} onChange={(event) => setTag(event.target.value)} />
          <Button type="submit" disabled={busy}><Search size={15} />筛选</Button>
        </form>
        {error && <p role="alert" className="error-card">{error}</p>}
        {busy && <div role="status" className="directory-loading">正在读取文档…</div>}
        {data && <>
          <div className="catalog-filter-row">
            <label className="catalog-check"><input type="checkbox" aria-label="选择本页文档" checked={data.documents.length > 0 && selected.length === data.documents.length} disabled={!data.documents.length} onChange={(event) => setSelected(event.target.checked ? data.documents.map((doc) => doc.id) : [])} />已选 {selected.length} / {data.total}</label>
            <SelectedDocumentActions documents={data.documents.filter((doc) => selected.includes(doc.id)).map((doc) => ({id:doc.id,title:doc.title}))} roots={roots} notify={notify} onChanged={reload} />
            <Button variant="secondary" disabled={!selected.length} onClick={() => setAdding(true)}><Plus size={15} />添加至资料集</Button>
            <Button variant="secondary" disabled={!selected.length} onClick={() => onChat(selected)}><MessageSquare size={15} />所选文档问答</Button>
            {selected.length > 0 && <select aria-label="所选文档 AI 操作" value="" onChange={(event) => { if (event.target.value) onChat(selected, event.target.value); }}><option value="">AI 阅读与分析…</option>{documentPrompts.slice(1).map(([name,prompt]) => <option key={name} value={prompt}>{name}</option>)}</select>}
            {active && <Button variant="secondary" disabled={!selected.length || actionBusy} onClick={() => void removeMembers()}>移出资料集</Button>}
          </div>
          {data.documents.length ? <div className="catalog-documents">{data.documents.map((doc) => <article className="catalog-document" key={doc.id}>
            <input type="checkbox" aria-label={'选择文档 ' + doc.title} checked={selected.includes(doc.id)} onChange={(event) => setSelected((values) => event.target.checked ? [...values, doc.id] : values.filter((id) => id !== doc.id))} />
            <button className="catalog-document-name" onClick={() => onDocument({ document_id: doc.id, title: doc.title, path: doc.path, extension: doc.extension })}><FileBadge extension={doc.extension} /><span><strong>{doc.title}</strong><small title={doc.path}>{doc.path}</small><small>{roots.find((root) => root.id === doc.root_id)?.name || '资料库'} · {fileSize(doc.size)} · {formatDate(doc.modified_at)}</small></span><ArrowRight size={15} /></button>
            <div className="catalog-document-tags">{doc.metadata.favorite && <Star size={15} fill="currentColor" aria-label="已收藏" />}{doc.metadata.tags.map((value) => <button title={value} key={value} onClick={() => { setTag(value); setOffset(0); setSubmitted({ query, tag: value }); }}><Tag size={12} />{value}</button>)}</div>
            <Button variant="ghost" aria-label={'编辑资料属性 ' + doc.title} onClick={() => setEditing(doc)}><Pencil size={15} /></Button>
          </article>)}</div> : <EmptyState icon={<FolderOpen size={30} />} title="没有符合条件的文档">请选择其他资料集或修改筛选条件。</EmptyState>}
          <div className="catalog-pagination"><span>{data.total ? offset + 1 : 0}–{offset + data.documents.length} / {data.total}</span><Button variant="secondary" disabled={offset === 0 || busy} onClick={() => setOffset(Math.max(0, offset - 100))}>上一页</Button><Button variant="secondary" disabled={data.next_offset == null || busy} onClick={() => setOffset(data.next_offset!)}>下一页</Button></div>
        </>}
      </section>
    </div>
    {editing && <MetadataDialog id={editing.id} title={editing.title} onClose={() => setEditing(null)} onSaved={() => { setEditing(null); reload(); notify('资料属性已保存'); }} />}
    {adding && <CollectionDialog ids={selected} onClose={() => setAdding(false)} onSaved={() => { setAdding(false); reload(); notify('资料集已保存'); }} />}
    {deleting && <Modal title="删除资料集" description={'删除“' + deleting.name + '”？原始文件和索引不会被删除。'} onClose={() => { if (!actionBusy) setDeleting(null); }}><div className="modal-actions"><Button variant="secondary" disabled={actionBusy} onClick={() => setDeleting(null)}>取消</Button><Button variant="danger" busy={actionBusy} onClick={() => void deleteCollection()}>删除资料集</Button></div></Modal>}
  </div></div>;
}
