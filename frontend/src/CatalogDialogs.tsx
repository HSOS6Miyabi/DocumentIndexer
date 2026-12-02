import { useEffect, useState } from 'react';
import { errorText } from './api';
import { Button, Modal, TextInput } from './ui';
import { catalogMetadata, saveMetadata, getCollections, createCollection, changeMembers, type Metadata, type SearchQuery, type Collection } from './catalog';

export function MetadataDialog({ id, title, onClose, onSaved }: {
  id: string; title: string; onClose: () => void; onSaved: (value: Metadata) => void;
}) {
  const [value, setValue] = useState<Metadata | null>(null);
  const [tags, setTags] = useState('');
  const [properties, setProperties] = useState('{}');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    const request = new AbortController();
    setValue(null);
    setError('');
    catalogMetadata(id, request.signal).then((data) => {
      if (!request.signal.aborted) {
        setValue(data);
        setTags(data.tags.join('，'));
        setProperties(JSON.stringify(data.properties, null, 2));
      }
    }).catch((caught) => { if (!request.signal.aborted) setError(errorText(caught)); });
    return () => request.abort();
  }, [id, retry]);
  async function submit() {
    if (!value || busy) return;
    setError('');
    setBusy(true);
    try {
      const fields: unknown = JSON.parse(properties);
      if (!fields || typeof fields !== 'object' || Array.isArray(fields) ||
        Object.values(fields).some((field) => typeof field !== 'string'))
        throw new Error('自定义属性应为 JSON 对象，且属性值应为字符串。');
      const data = await saveMetadata(id, { ...value, tags: tags.split(/[,，\n]/).map((tag) => tag.trim()).filter(Boolean), properties: fields as Record<string, string> });
      onSaved(data);
    } catch (caught) {
      setError(errorText(caught));
    } finally { setBusy(false); }
  }
  return <Modal title="文档资料属性" description={title} onClose={() => { if (!busy) onClose(); }}>
    <form onSubmit={(event) => { event.preventDefault(); void submit(); }}>
      <div className="modal-body catalog-fields">
        {error && <p role="alert" className="inline-error">{error}</p>}
        {!value ? error ? <Button type="button" variant="secondary" onClick={() => setRetry((n) => n + 1)}>重新读取</Button> : <p role="status">正在读取资料属性…</p> :
          <>
            <label className="catalog-check"><input type="checkbox" checked={value.favorite} disabled={busy} onChange={(event) => setValue({ ...value, favorite: event.target.checked })} />收藏此文档</label>
            <label>标签<TextInput aria-label="文档标签" value={tags} disabled={busy} onChange={(event) => setTags(event.target.value)} placeholder="以逗号分隔，例如 科研，待阅读" /></label>
            <label>备注<textarea aria-label="文档备注" rows={4} value={value.note} disabled={busy} onChange={(event) => setValue({ ...value, note: event.target.value })} maxLength={16000} /></label>
            <label>自定义属性<textarea aria-label="自定义属性" rows={4} value={properties} disabled={busy} onChange={(event) => setProperties(event.target.value)} spellCheck={false} /><small>JSON 对象，例如 {"{\"作者\":\"张三\"}"}。</small></label>
          </>}
      </div>
      <div className="modal-actions"><Button type="button" variant="secondary" disabled={busy} onClick={onClose}>取消</Button><Button type="submit" disabled={!value} busy={busy}>保存属性</Button></div>
    </form>
  </Modal>;
}

export function CollectionDialog({ ids, search, onClose, onSaved }: {
  ids?: string[]; search?: SearchQuery; onClose: () => void; onSaved: (value: Collection) => void;
}) {
  const [name, setName] = useState(search?.query.slice(0, 100) || '');
  const [description, setDescription] = useState('');
  const [collections, setCollections] = useState<Collection[]>([]);
  const [existing, setExisting] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (search) return;
    const request = new AbortController();
    getCollections(request.signal).then((values) => {
      if (!request.signal.aborted) setCollections(values.filter((value) => !value.search));
    }).catch((caught) => { if (!request.signal.aborted) setError(errorText(caught)); });
    return () => request.abort();
  }, [search]);
  async function submit() {
    if (busy || (!existing && !name.trim())) return;
    setBusy(true);
    setError('');
    try {
      const value = existing
        ? await changeMembers(existing, { add: ids || [] })
        : await createCollection({ name: name.trim(), description: description.trim(), ...(search ? { search } : { document_ids: ids || [] }) });
      onSaved(value);
    } catch (caught) { setError(errorText(caught)); }
    finally { setBusy(false); }
  }
  return <Modal title={search ? '保存智能资料集' : '添加至资料集'} description={search ? '保存当前检索条件，下次打开时可以重新运行搜索。' : '在虚拟资料集中组织文件，原始文件的位置保持不变。'} onClose={() => { if (!busy) onClose(); }}>
    <form onSubmit={(event) => { event.preventDefault(); void submit(); }}>
      <div className="modal-body catalog-fields">
        {error && <p role="alert" className="inline-error">{error}</p>}
        {!search && <><span>{ids?.length || 0} 个已选文档</span>{collections.length > 0 && <label>添加至已有资料集<select aria-label="已有资料集" value={existing} onChange={(event) => setExisting(event.target.value)} disabled={busy}><option value="">新建资料集</option>{collections.map((value) => <option key={value.id} value={value.id}>{value.name}（{value.count}）</option>)}</select></label>}</>}
        {!existing && <><label>资料集名称<TextInput aria-label="资料集名称" value={name} onChange={(event) => setName(event.target.value)} maxLength={100} disabled={busy} /></label><label>说明<textarea aria-label="资料集说明" value={description} rows={3} maxLength={4000} disabled={busy} onChange={(event) => setDescription(event.target.value)} /></label></>}
      </div>
      <div className="modal-actions"><Button type="button" variant="secondary" disabled={busy} onClick={onClose}>取消</Button><Button type="submit" disabled={!existing && !name.trim()} busy={busy}>保存资料集</Button></div>
    </form>
  </Modal>;
}
