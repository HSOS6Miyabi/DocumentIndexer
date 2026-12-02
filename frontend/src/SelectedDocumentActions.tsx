import { useEffect, useState } from 'react';
import { ArrowDownToLine, ArrowLeft, ArrowRightLeft, ChevronRight, Folder, FolderOpen } from 'lucide-react';
import { api, authHeaders, errorText, post, saveDownload } from './api';
import { Button, Modal, Select } from './ui';
import type { DirectoryEntries, FileOperationReport, SourceRoot } from './types';
import type { Notify } from './App';

export default function SelectedDocumentActions({ documents, roots, onChanged, notify }: {
  documents: { id: string; title: string }[];
  roots: SourceRoot[];
  onChanged: () => void;
  notify: Notify;
}) {
  const [busy, setBusy] = useState(false);
  const [completed, setCompleted] = useState(false);
  const [transfer, setTransfer] = useState<{ ids: string[]; move: boolean } | null>(null);
  async function download() {
    if (!documents.length || busy) return;
    const payload = { document_ids: documents.map((doc) => doc.id) };
    setBusy(true);
    try {
      await saveDownload(documents.length === 1 ? documents[0].title : 'documents.zip',
        () => fetch('/api/catalog/download', { method: 'POST', headers: { ...authHeaders(), 'Content-Type': 'application/json' }, body: JSON.stringify(payload) }),
        () => post<{ id: string }>('/catalog/download-ticket',payload));
    } catch (error) { notify(errorText(error), 'error'); }
    finally { setBusy(false); }
  }
  return <>
    <Button variant="secondary" disabled={!documents.length || busy || !!transfer} onClick={() => void download()}><ArrowDownToLine size={15} />{busy ? '正在准备下载…' : '下载所选文档'}</Button>
    <Button variant="secondary" disabled={!documents.length || busy || !!transfer || !roots.length} onClick={() => setTransfer({ ids:documents.map((doc) => doc.id),move:true })}><ArrowRightLeft size={15} />移动所选文档</Button>
    <Button variant="ghost" disabled={!documents.length || busy || !!transfer || !roots.length} onClick={() => setTransfer({ ids:documents.map((doc) => doc.id),move:false })}>复制所选文档</Button>
    {transfer && <TransferDialog ids={transfer.ids} move={transfer.move} roots={roots} onClose={() => {setTransfer(null);if(completed){setCompleted(false);onChanged();}}} onFinished={(report) => {
      const failures = report.items.filter((item) => item.error).length;
      if (failures || report.index_errors.length) notify('部分文件操作或索引更新失败，请查看操作详情。','error');
      else notify(transfer.move ? '所选文档已移动' : '所选文档已复制');
      setCompleted(true);
    }} />}
  </>;
}

function TransferDialog({ ids, move, roots, onClose, onFinished }: {
  ids: string[];
  move: boolean;
  roots: SourceRoot[];
  onClose: () => void;
  onFinished: (report: FileOperationReport) => void;
}) {
  const [root, setRoot] = useState(roots[0]?.id || '');
  const [path, setPath] = useState('');
  const [listing, setListing] = useState<DirectoryEntries | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [report, setReport] = useState<FileOperationReport | null>(null);
  const [refresh, setRefresh] = useState(0);
  useEffect(() => {
    if (!root) return;
    const controller = new AbortController();
    setLoading(true); setListing(null); setError('');
    api<DirectoryEntries>('/roots/' + encodeURIComponent(root) + '/entries?' + new URLSearchParams({ path, offset:'0',limit:'200' }),{signal:controller.signal})
      .then((value) => { if (!controller.signal.aborted) setListing(value); })
      .catch((caught) => { if (!controller.signal.aborted) setError(errorText(caught)); })
      .finally(() => { if (!controller.signal.aborted) setLoading(false); });
    return () => controller.abort();
  }, [root,path,refresh]);
  async function loadMore() {
    if (!listing || listing.next_offset == null || loading || busy) return;
    setLoading(true); setError('');
    try {
      const value = await api<DirectoryEntries>('/roots/' + encodeURIComponent(root) + '/entries?' + new URLSearchParams({path,offset:String(listing.next_offset),limit:'200'}));
      setListing((previous) => previous?.root_id === value.root_id && previous.path === value.path ? {...value, entries:[...previous.entries,...value.entries]} : previous);
    } catch (caught) {setError(errorText(caught));}
    finally {setLoading(false);}
  }
  async function submit() {
    if (busy || report || !listing || loading || error) return;
    setBusy(true); setError('');
    try {
      const result = await post<FileOperationReport>('/catalog/transfer',{document_ids:ids,destination_root:root,directory:path,move_files:move});
      setReport(result);
      onFinished(result);
    } catch (caught) {setError(errorText(caught));}
    finally {setBusy(false);}
  }
  return <Modal title={move ? '移动所选文档' : '复制所选文档'} description={'共 ' + ids.length + ' 个文档；目标位置中同名文件将保留。'} onClose={() => {if (!busy) onClose();}}>
    <div className="modal-body catalog-fields">
      {report ? <div role="status">
        <p>已完成 {report.items.filter((item) => !item.error).length} / {report.items.length} 项</p>
        <ul className="catalog-transfer-report">{report.items.map((item,index) => <li key={index}>{item.path}：{item.error || '成功'}</li>)}{report.index_errors.map((message,index) => <li key={'index'+index}>{message}</li>)}</ul>
      </div> : <>
        <Select label="目标资料库" value={root} disabled={busy || loading} onChange={(value) => {setRoot(value);setPath('');}}>{roots.map((item) => <option key={item.id} value={item.id}>{item.name}</option>)}</Select>
        <p className="destination-path"><FolderOpen size={16} /> {roots.find((item) => item.id === root)?.name} / {path}</p>
        {path && <Button variant="ghost" disabled={busy || loading} onClick={() => setPath(path.split('/').slice(0,-1).join('/'))}><ArrowLeft size={14} />上一级</Button>}
        <div className="directory-list">{listing?.entries.filter((item) => item.kind === 'directory').map((item) => <button type="button" key={item.path} disabled={busy || loading} onClick={() => setPath(item.path)}><Folder size={17} /><span>{item.name}</span><ChevronRight size={15} /></button>)}
          {!loading && listing && !listing.entries.some((item) => item.kind === 'directory') && <p className="directory-empty">没有子目录</p>}
        </div>
        {listing?.next_offset != null && <Button variant="secondary" disabled={loading || busy} onClick={() => void loadMore()}>加载更多</Button>}
        {loading && <p role="status">正在读取目录…</p>}
      </>}
      {error && <><p className="inline-error" role="alert">{error}</p>{!listing && <Button variant="ghost" onClick={() => setRefresh((n) => n+1)}>重试</Button>}</>}
    </div>
    <div className="modal-actions"><Button variant="secondary" disabled={busy} onClick={onClose}>{report ? '关闭' : '取消'}</Button>{!report && <Button disabled={!listing || loading || !!error} busy={busy} onClick={() => void submit()}>{move ? '移动至此目录' : '复制至此目录'}</Button>}</div>
  </Modal>;
}
