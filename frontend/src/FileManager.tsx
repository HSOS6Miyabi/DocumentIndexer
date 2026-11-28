import { useEffect, useRef, useState } from 'react';
import {
  ArrowDownToLine, ClipboardPaste, Copy, FilePlus2, FolderPlus, FolderOpen,
  Pencil, Scissors, Trash2, Upload, FilePenLine, ArrowRightLeft, FileUp, X, ArchiveRestore, Link2, Info, RotateCcw, FileArchive, FolderArchive,
} from 'lucide-react';
import type { DirectoryEntry, DirectoryEntries, FileClipboard, FileOperationReport, SourceRoot } from './types';
import { api, authHeaders, errorText, post, requireOk } from './api';
import { Button, Field, Modal, Select, TextInput, CopyButton } from './ui';

type Dialog = 'file' | 'folder' | 'rename' | 'duplicate' | 'delete' | 'copy' | 'move' | 'edit' | 'replace' | 'recycle' | 'trash' | 'link' | 'properties' | 'compress' | 'extract' | 'batchRename';
type TextDocument = { content: string; revision: string; encoding?: string };
type TrashEntry = { id: string; original_path: string; original_name: string; kind: string; deleted_at: string };
type Properties = {
  kind: string; size: number; readonly: boolean; created_at: string | null; modified_at: string | null;
  accessed_at: string | null; link_target: string | null; mode: number | null; uid: number | null;
  gid: number | null; hard_links: number | null; acl_format: string | null; acl: string | null;
  acl_error: string | null;
};
type Props = {
  root: SourceRoot;
  roots: SourceRoot[];
  path: string;
  entries: DirectoryEntry[];
  selection: string[];
  onSelection: (paths: string[]) => void;
  clipboard: FileClipboard | null;
  onClipboard: (clipboard: FileClipboard | null) => void;
  disabled: boolean;
  onBusy: (busy: boolean) => void;
  onChanged: () => Promise<void>;
};

function endpoint(id: string, suffix: string) {
  return '/roots/' + encodeURIComponent(id) + '/' + suffix;
}
function join(parent: string, name: string) {
  return parent ? parent + '/' + name : name;
}
function duplicateName(entry: DirectoryEntry) {
  const dot = entry.name.lastIndexOf('.');
  return entry.kind === 'file' && dot > 0
    ? entry.name.slice(0, dot) + ' 副本' + entry.name.slice(dot)
    : entry.name + ' 副本';
}
function fileUrl(id: string, path: string, replace = false) {
  return endpoint(id, 'file?' + new URLSearchParams({ path, replace: String(replace) }));
}
function textUrl(id: string, path: string) {
  return endpoint(id, 'text?' + new URLSearchParams({ path }));
}
function errors(report: FileOperationReport) {
  return [
    ...report.items.filter((item) => item.error).map((item) => item.path + '：' + item.error),
    ...report.index_errors.map((error) => '索引更新：' + error),
  ];
}

type SavePicker = (options: { suggestedName: string }) => Promise<{
  createWritable: () => Promise<WritableStream<Uint8Array>>;
}>;

async function saveDownload(name: string, fetchResponse: () => Promise<Response>) {
  const picker = (window as Window & { showSaveFilePicker?: SavePicker }).showSaveFilePicker;
  if (picker) {
    try {
      const target = await picker.call(window, { suggestedName: name });
      const response = await fetchResponse();
      await requireOk(response);
      if (!response.body) throw new Error('下载内容不可用');
      await response.body.pipeTo(await target.createWritable());
      return;
    } catch (error) {
      if (error instanceof DOMException && error.name === 'AbortError') return;
      if (!(error instanceof DOMException && error.name === 'SecurityError')) throw error;
    }
  }
  const response = await fetchResponse();
  await requireOk(response);
  const object = URL.createObjectURL(await response.blob());
  const anchor = document.createElement('a');
  anchor.href = object;
  anchor.download = name;
  document.body.append(anchor);
  anchor.click();
  anchor.remove();
  window.setTimeout(() => URL.revokeObjectURL(object), 60_000);
}

export default function FileManager(props: Props) {
  const { root, roots, path, entries, selection, onSelection, clipboard, onClipboard, disabled, onBusy, onChanged } = props;
  const selected = entries.filter((entry) => selection.includes(entry.path));
  const single = selected.length === 1 ? selected[0] : null;
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [name, setName] = useState('');
  const [destinationRoot, setDestinationRoot] = useState(root.id);
  const [destinationPath, setDestinationPath] = useState(path);
  const [destinationEntries, setDestinationEntries] = useState<DirectoryEntries | null>(null);
  const [destinationError, setDestinationError] = useState('');
  const [destinationBusy, setDestinationBusy] = useState(false);
  const [text, setText] = useState<TextDocument | null>(null);
  const [originalText, setOriginalText] = useState('');
  const [trash, setTrash] = useState<TrashEntry[] | null>(null);
  const [trashSelection, setTrashSelection] = useState<string[]>([]);
  const [details, setDetails] = useState<Properties | null>(null);
  const [detailPath, setDetailPath] = useState('');
  const [permissionMode, setPermissionMode] = useState('');
  const [acl, setAcl] = useState('');
  const [renameNames, setRenameNames] = useState<Record<string, string>>({});
  const [renameSearch, setRenameSearch] = useState('');
  const [renameReplace, setRenameReplace] = useState('');
  const [linkTarget, setLinkTarget] = useState('');
  const [hardLink, setHardLink] = useState(false);
  const [replacement, setReplacement] = useState<File | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');
  const [issues, setIssues] = useState<string[]>([]);
  const [dialogError, setDialogError] = useState('');
  const fileInput = useRef<HTMLInputElement>(null);
  const folderInput = useRef<HTMLInputElement>(null);
  const operationLock = useRef(false);
  const editorRequest = useRef<AbortController | null>(null);
  const all = entries.length > 0 && entries.every((entry) => selection.includes(entry.path));
  const blocked = disabled || busy || dialog !== null;
  const destinationDialog = dialog === 'copy' || dialog === 'move';
  useEffect(() => {
    folderInput.current?.setAttribute('webkitdirectory', '');
  }, []);
  useEffect(() => () => editorRequest.current?.abort(), []);
  useEffect(() => {
    if (!destinationDialog) return;
    const request = new AbortController();
    setDestinationEntries(null);
    setDestinationError('');
    setDestinationBusy(true);
    const query = new URLSearchParams({ path: destinationPath, offset: '0', limit: '200' });
    api<DirectoryEntries>(endpoint(destinationRoot, 'entries?' + query), { signal: request.signal })
      .then((value) => { if (!request.signal.aborted) setDestinationEntries(value); })
      .catch((error) => { if (!request.signal.aborted) setDestinationError(errorText(error)); })
      .finally(() => { if (!request.signal.aborted) setDestinationBusy(false); });
    return () => request.abort();
  }, [destinationDialog, destinationRoot, destinationPath]);
  useEffect(() => {
    setDialog(null);
    setMessage('');
    setIssues([]);
    editorRequest.current?.abort();
  }, [root.id, path]);

  function applyDetails(value: Properties) {
    setDetails(value);
    setPermissionMode(value.mode == null ? '' : value.mode.toString(8).padStart(4, '0'));
    setAcl(value.acl || '');
  }

  function open(next: Dialog) {
    setName(next === 'rename' && single ? single.name : next === 'duplicate' && single ? duplicateName(single) : '');
    if (next === 'compress') setName(single ? single.name + '.zip' : '文件归档.zip');
    if (next === 'extract' && single) setName(single.name.replace(/\.zip$/i, ''));
    setRenameNames(Object.fromEntries(selected.map((entry) => [entry.path, entry.name])));
    setRenameSearch('');
    setRenameReplace('');
    setDestinationRoot(root.id);
    setDestinationPath(path);
    setText(null);
    setReplacement(null);
    setDialogError('');
    setDialog(next);
    setDetails(null);
    setTrash(null);
    setTrashSelection([]);
    setLinkTarget(single && single.kind !== 'symlink' ? single.path : '');
    setHardLink(false);
    if (next === 'trash' || next === 'properties') {
      editorRequest.current?.abort();
      const request = new AbortController();
      editorRequest.current = request;
      if (next === 'trash') {
        api<TrashEntry[]>(endpoint(root.id, 'trash'), { signal: request.signal })
          .then((value) => { if (!request.signal.aborted) setTrash(value); })
          .catch((error) => { if (!request.signal.aborted) setDialogError(errorText(error)); });
      } else if (single) {
        setDetailPath(single.path);
        api<Properties>(endpoint(root.id, 'properties?' + new URLSearchParams({ path: single.path })), { signal: request.signal })
          .then((value) => { if (!request.signal.aborted) applyDetails(value); })
          .catch((error) => { if (!request.signal.aborted) setDialogError(errorText(error)); });
      }
    }
    if (next === 'edit' && single) {
      editorRequest.current?.abort();
      const request = new AbortController();
      editorRequest.current = request;
      api<TextDocument>(textUrl(root.id, single.path), { signal: request.signal })
        .then((value) => { if (!request.signal.aborted) { setText(value); setOriginalText(value.content); } })
        .catch((error) => { if (!request.signal.aborted) setDialogError(errorText(error)); });
    }
  }
  function close() {
    if (operationLock.current) return;
    if (dialog === 'edit' && text && text.content !== originalText && !window.confirm('放弃未保存的修改？')) return;
    editorRequest.current?.abort();
    setDialog(null);
  }
  async function run(task: () => Promise<void>) {
    if (operationLock.current) return;
    operationLock.current = true;
    setBusy(true);
    onBusy(true);
    setMessage('');
    setIssues([]);
    setDialogError('');
    try {
      await task();
    } catch (error) {
      const value = errorText(error);
      setDialogError(value);
      setIssues([value]);
    } finally {
      operationLock.current = false;
      setBusy(false);
      onBusy(false);
    }
  }
  async function finish(report: FileOperationReport, label = '操作完成', refresh = true) {
    const succeeded = report.items.filter((item) => !item.error);
    setIssues(errors(report));
    setMessage(label + '：' + succeeded.length + ' 项成功，' + (report.items.length - succeeded.length) + ' 项失败');
    if (refresh) await onChanged();
    return succeeded.length;
  }
  async function trashAction(action: 'restore' | 'purge', directory?: string) {
    if (action === 'purge' && !window.confirm('永久清除选中的回收站条目？此操作无法撤销。')) return;
    await run(async () => {
      const report = await post<FileOperationReport>(endpoint(root.id, 'operations'), {
        action, ids: trashSelection, directory,
      });
      setTrashSelection(report.items.filter((item) => item.error).map((item) => item.path));
      setTrash(await api<TrashEntry[]>(endpoint(root.id, 'trash')));
      await finish(report);
      setDialogError(errors(report).join('\n'));
    });
  }

  async function changePermissions(change: { readonly?: boolean; mode?: number; acl?: string }) {
    if (!details || !window.confirm('修改文件权限可能影响后续访问，确认修改？')) return;
    await run(async () => {
      const report = await post<FileOperationReport>(endpoint(root.id, 'operations'), {
        action: 'permissions', path: detailPath, ...change,
      });
      await finish(report, '权限修改完成', false);
      setDialogError(errors(report).join('\n'));
      if (report.items.every((item) => !item.error)) {
        const next = await api<Properties>(endpoint(root.id, 'properties?' + new URLSearchParams({ path: detailPath })));
        applyDetails(next);
      }
    });
  }

  async function transfer(value: FileClipboard, targetRoot: string, targetPath: string, newName?: string) {
    const report = await post<FileOperationReport>(endpoint(value.root_id, 'operations'), {
      action: 'transfer', paths: value.paths, destination_root: targetRoot, directory: targetPath,
      move_files: value.move, name: newName,
    });
    if (value.move && clipboard === value) {
      const remaining = report.items.filter((item) => item.error).map((item) => item.path);
      onClipboard(remaining.length ? { ...value, paths: remaining } : null);
    }
    return report;
  }
  async function upload(file: File, target: string, replace = false) {
    const response = await fetch('/api' + fileUrl(root.id, target, replace), {
      method: 'PUT',
      headers: { ...authHeaders(), 'Content-Type': 'application/octet-stream' },
      body: file,
    });
    await requireOk(response);
    return response.json() as Promise<FileOperationReport>;
  }
  async function uploadFiles(files: File[], folders: boolean) {
    if (!files.length) return;
    await run(async () => {
      const report: FileOperationReport = { items: [], index_errors: [] };
      const directories = new Map<string, boolean>();
      for (const file of files) {
        const relative = folders ? file.webkitRelativePath || file.name : file.name;
        const parts = relative.split('/');
        const filename = parts.pop()!;
        let parent = path;
        try {
          for (const part of parts) {
            const child = join(parent, part);
            if (!directories.has(child)) {
              const result = await post<FileOperationReport>(endpoint(root.id, 'operations'), {
                action: 'create', directory: parent, name: part, folder: true, exist_ok: true,
              });
              report.index_errors.push(...result.index_errors);
              directories.set(child, result.items.every((item) => !item.error));
            }
            if (!directories.get(child)) throw new Error('无法创建上传目录：' + child);
            parent = child;
          }
          const result = await upload(file, join(parent, filename));
          report.items.push(...result.items);
          report.index_errors.push(...result.index_errors);
        } catch (error) {
          report.items.push({ path: relative, error: errorText(error) });
        }
        setMessage('正在上传：' + report.items.length + ' / ' + files.length);
      }
      await finish(report, '上传完成');
    });
  }
  async function submit() {
    await run(async () => {
      let report: FileOperationReport;
      const operationUrl = endpoint(root.id, 'operations');
      if (dialog === 'file' || dialog === 'folder') {
        report = await post(operationUrl, { action: 'create', directory: path, name, folder: dialog === 'folder' });
      } else if (dialog === 'rename' && single) {
        report = await post(operationUrl, { action: 'rename', path: single.path, name });
      } else if (dialog === 'duplicate' && single) {
        report = await transfer({ root_id: root.id, paths: [single.path], move: false }, root.id, path, name);
      } else if (dialog === 'delete' || dialog === 'recycle') {
        report = await post(operationUrl, { action: dialog, paths: selected.map((entry) => entry.path) });
      } else if (dialog === 'compress') {
        report = await post(operationUrl, { action: 'compress', paths: selected.map((entry) => entry.path), directory: path, name });
      } else if (dialog === 'extract' && single) {
        report = await post(operationUrl, { action: 'extract_archive', path: single.path, directory: path, name });
      } else if (dialog === 'batchRename') {
        report = await post(operationUrl, { action: 'batch_rename', entries: selected.map((entry) => ({ path: entry.path, name: renameNames[entry.path] })) });
      } else if (dialog === 'link') {
        report = await post(operationUrl, { action: 'link', directory: path, name, target: linkTarget, hard: hardLink });
      } else if (destinationDialog) {
        report = await transfer({ root_id: root.id, paths: selected.map((entry) => entry.path), move: dialog === 'move' }, destinationRoot, destinationPath);
      } else if (dialog === 'edit' && single && text) {
        report = await api(endpoint(root.id, 'text'), {
          method: 'PUT', body: JSON.stringify({ path: single.path, ...text }),
        });
      } else if (dialog === 'replace' && single && replacement) {
        report = await upload(replacement, single.path, true);
      } else {
        throw new Error('请选择需要操作的文件');
      }
      const failures = report.items.filter((item) => item.error);
      if (failures.length === report.items.length && failures.length && dialog !== 'delete' && !destinationDialog) {
        await finish(report, '操作完成', false);
        setDialogError(failures.map((item) => item.path + '：' + item.error).join('\n'));
      } else {
        setDialog(null);
        await finish(report);
      }
    });
  }

  function download() {
    void run(async () => {
      const archive = selected.length > 1;
      const filename = archive ? 'files.zip' : single!.name + (single!.kind === 'directory' ? '.zip' : '');
      await saveDownload(filename, () => fetch('/api' + (archive ? endpoint(root.id, 'archive') : fileUrl(root.id, single!.path)), {
        method: archive ? 'POST' : 'GET',
        headers: { ...authHeaders(), ...(archive ? { 'Content-Type': 'application/json' } : {}) },
        ...(archive ? { body: JSON.stringify({ paths: selected.map((entry) => entry.path) }) } : {}),
      }));
    });
  }
  function setClipboard(move: boolean) {
    onClipboard({ root_id: root.id, paths: selected.map((entry) => entry.path), move });
    setMessage((move ? '已剪切 ' : '已复制 ') + selected.length + ' 项，请进入目标目录后粘贴');
    setIssues([]);
  }
  const labels: Record<Dialog, string> = {
    file: '新建文件', folder: '新建文件夹', rename: '重命名', duplicate: '创建副本', delete: '永久删除',
    copy: '复制到目录', move: '移动到目录', edit: '编辑原始文本', replace: '替换原始文件',
    recycle: '移入回收站', trash: '回收站', link: '创建链接', properties: '文件属性与权限',
    compress: '压缩为 ZIP', extract: '解压 ZIP', batchRename: '批量重命名',
  };
  const requiresName = dialog === 'file' || dialog === 'folder' || dialog === 'rename' || dialog === 'duplicate' || dialog === 'link' || dialog === 'compress' || dialog === 'extract';
  const invalid = requiresName && !name.trim() || dialog === 'batchRename' && selected.some((entry) => !renameNames[entry.path]?.trim()) || dialog === 'link' && !linkTarget.trim() || dialog === 'edit' && !text ||
    dialog === 'replace' && !replacement || destinationDialog && (!destinationEntries || destinationBusy);

  return (
    <section className="file-manager" aria-label="文件管理"
      onDragOver={(event) => { if (!blocked && event.dataTransfer.types.includes('Files')) event.preventDefault(); }}
      onDrop={(event) => {
        if (blocked || !event.dataTransfer.types.includes('Files')) return;
        event.preventDefault();
        void uploadFiles(Array.from(event.dataTransfer.files), false);
      }}
    >
      <div className="file-actions">
        <Button variant="secondary" disabled={blocked} onClick={() => open('folder')}><FolderPlus size={16} />新建文件夹</Button>
        <Button variant="secondary" disabled={blocked} onClick={() => open('file')}><FilePlus2 size={16} />新建文件</Button>
        <Button variant="secondary" disabled={blocked} onClick={() => fileInput.current?.click()}><Upload size={16} />上传文件</Button>
        <Button variant="secondary" disabled={blocked} onClick={() => folderInput.current?.click()}><FolderOpen size={16} />上传文件夹</Button>
        <Button variant="secondary" disabled={blocked} onClick={() => open('link')}><Link2 size={16} />创建链接</Button>
        <Button variant="secondary" disabled={blocked} onClick={() => open('trash')}><ArchiveRestore size={16} />回收站</Button>
        <input hidden multiple type="file" aria-label="选择上传文件" ref={fileInput} onChange={(event) => {
          const files = Array.from(event.target.files || []);
          event.target.value = '';
          void uploadFiles(files, false);
        }} />
        <input hidden multiple type="file" aria-label="选择上传文件夹" ref={folderInput} onChange={(event) => {
          const files = Array.from(event.target.files || []);
          event.target.value = '';
          void uploadFiles(files, true);
        }} />
      </div>
      <div className="file-selection-bar">
        <label><input type="checkbox" checked={all} disabled={blocked || !entries.length} onChange={(event) => onSelection(event.target.checked ? entries.map((entry) => entry.path) : [])} />选择已显示的文件（{selected.length}）</label>
        {clipboard && (
          <div className="file-actions">
            <Button variant="secondary" disabled={blocked || !roots.some((item) => item.id === clipboard.root_id)} onClick={() => void run(async () => {
              await finish(await transfer(clipboard, root.id, path));
            })}><ClipboardPaste size={16} />粘贴 {clipboard.paths.length} 项</Button>
            <Button variant="ghost" disabled={blocked} aria-label="清空文件剪贴板" onClick={() => onClipboard(null)}><X size={15} /></Button>
          </div>
        )}
      </div>
      {selected.length > 0 && (
        <div className="file-actions selection-actions">
          <Button variant="secondary" disabled={blocked || !single} onClick={() => open('rename')}><Pencil size={15} />重命名</Button>
          {selected.length > 1 && <Button variant="secondary" disabled={blocked} onClick={() => open('batchRename')}><Pencil size={15} />批量重命名</Button>}
          <Button variant="secondary" disabled={blocked || !single} onClick={() => open('duplicate')}><Copy size={15} />创建副本</Button>
          <Button variant="secondary" disabled={blocked} onClick={() => setClipboard(false)}><Copy size={15} />复制</Button>
          <Button variant="secondary" disabled={blocked} onClick={() => setClipboard(true)}><Scissors size={15} />剪切</Button>
          <Button variant="secondary" disabled={blocked} onClick={() => open('copy')}><Copy size={15} />复制到…</Button>
          <Button variant="secondary" disabled={blocked} onClick={() => open('move')}><ArrowRightLeft size={15} />移动到…</Button>
          <Button variant="secondary" disabled={blocked || selected.some((entry) => entry.kind === 'symlink')} onClick={download}><ArrowDownToLine size={15} />下载</Button>
          <Button variant="secondary" disabled={blocked || single?.kind !== 'file'} onClick={() => open('edit')}><FilePenLine size={15} />编辑文本</Button>
          <Button variant="secondary" disabled={blocked || single?.kind !== 'file'} onClick={() => open('replace')}><FileUp size={15} />替换文件</Button>
          <Button variant="secondary" disabled={blocked || selected.some((entry) => entry.kind === 'symlink')} onClick={() => open('compress')}><FileArchive size={15} />压缩为 ZIP</Button>
          {single?.kind === 'file' && single.extension.toLowerCase() === 'zip' && <Button variant="secondary" disabled={blocked} onClick={() => open('extract')}><FolderArchive size={15} />解压 ZIP</Button>}
          <Button variant="secondary" disabled={blocked || !single} onClick={() => open('properties')}><Info size={15} />属性与权限</Button>
          <Button variant="secondary" disabled={blocked} onClick={() => open('recycle')}><ArchiveRestore size={15} />移入回收站</Button>
          <Button variant="danger" disabled={blocked} onClick={() => open('delete')}><Trash2 size={15} />删除</Button>
          {single && <CopyButton text={single.absolute_path} label="复制路径" />}
        </div>
      )}
      {busy && <p role="status" className="file-operation-progress">{message || '正在处理文件及更新索引…'}</p>}
      {!busy && message && <p role="status" className="file-operation-progress">{message}</p>}
      {!dialog && issues.length > 0 && <div className="error-card file-operation-errors" role="alert">{issues.map((issue, index) => <div key={index}>{issue}</div>)}</div>}
      {dialog && (
        <Modal title={labels[dialog]} onClose={close} wide={dialog === 'edit' || dialog === 'trash' || dialog === 'properties' || dialog === 'batchRename' || destinationDialog}>
          <form onSubmit={(event) => { event.preventDefault(); if (!invalid && !busy && dialog !== 'trash' && dialog !== 'properties') void submit(); }}>
            {requiresName && <Field label="文件名称"><TextInput autoFocus value={name} disabled={busy} onChange={(event) => setName(event.target.value)} required /></Field>}
            {(dialog === 'delete' || dialog === 'recycle') && <div className="file-delete-confirmation"><p>{dialog === 'delete' ? '将永久删除' : '将移入回收站'}以下 {selected.length} 项及文件夹中的全部内容。</p><ul>{selected.map((entry) => <li key={entry.path}>{entry.name}</li>)}</ul></div>}
            {dialog === 'batchRename' && (
              <div className="file-advanced-fields">
                <div className="permission-edit">
                  <TextInput aria-label="查找名称中的文本" placeholder="查找文本" value={renameSearch} disabled={busy} onChange={(event) => setRenameSearch(event.target.value)} />
                  <TextInput aria-label="替换为" placeholder="替换为" value={renameReplace} disabled={busy} onChange={(event) => setRenameReplace(event.target.value)} />
                  <Button type="button" variant="secondary" disabled={busy || !renameSearch} onClick={() => setRenameNames(Object.fromEntries(selected.map((entry) => [entry.path, entry.name.replaceAll(renameSearch, renameReplace)])))}>应用替换</Button>
                </div>
                <div className="trash-list">{selected.map((entry) => (
                  <div className="batch-rename-entry" key={entry.path}>
                    <Field label={entry.name}>
                      <TextInput aria-label={'新名称 ' + entry.name} value={renameNames[entry.path] || ''} disabled={busy} onChange={(event) => setRenameNames((previous) => ({ ...previous, [entry.path]: event.target.value }))} />
                    </Field>
                  </div>
                ))}</div>
                <p className="field-hint">每个文件单独处理；同名目标会保留原文件。</p>
              </div>
            )}
            {dialog === 'compress' && <p className="field-hint">将所选文件和文件夹压缩到当前目录中的新 ZIP 文件。</p>}
            {dialog === 'extract' && <p className="field-hint">将 ZIP 解压到当前目录中的新文件夹，保留归档内的目录结构。</p>}
            {dialog === 'link' && (
              <div className="file-advanced-fields">
                <Field label="链接目标（资料库内相对路径）" hint="例如 项目/方案.md。符号链接不会被跟随或建立索引。">
                  <TextInput value={linkTarget} disabled={busy} onChange={(event) => setLinkTarget(event.target.value)} required />
                </Field>
                <Field label="链接类型">
                  <Select label="链接类型" value={hardLink ? 'hard' : 'symbolic'} disabled={busy} onChange={(value) => setHardLink(value === 'hard')}>
                    <option value="symbolic">符号链接</option><option value="hard">硬链接（同一文件系统内的文件）</option>
                  </Select>
                </Field>
              </div>
            )}
            {dialog === 'trash' && (
              <div className="file-advanced-fields">
                {trash === null && !dialogError && <p role="status">正在读取回收站…</p>}
                {trash?.length === 0 && <p className="field-hint">回收站为空。</p>}
                {trash && trash.length > 0 && <>
                  <label className="trash-select-all"><input type="checkbox" disabled={busy} checked={trash.every((item) => trashSelection.includes(item.id))} onChange={(event) => setTrashSelection(event.target.checked ? trash.map((item) => item.id) : [])} />全选（{trashSelection.length} / {trash.length}）</label>
                  <div className="trash-list">{trash.map((item) => (
                    <label className="trash-entry" key={item.id}>
                      <input type="checkbox" disabled={busy} aria-label={'选择已删除项 ' + item.original_path} checked={trashSelection.includes(item.id)} onChange={(event) => setTrashSelection((previous) => event.target.checked ? [...previous, item.id] : previous.filter((id) => id !== item.id))} />
                      <span><strong>{item.original_name}</strong><small>{item.original_path} · {new Date(item.deleted_at).toLocaleString()}</small></span>
                    </label>
                  ))}</div>
                  <div className="file-actions">
                    <Button type="button" variant="secondary" disabled={busy || !trashSelection.length} onClick={() => void trashAction('restore')}><RotateCcw size={15} />恢复到原位置</Button>
                    <Button type="button" variant="secondary" disabled={busy || !trashSelection.length} onClick={() => void trashAction('restore', path)}>恢复到当前目录</Button>
                    <Button type="button" variant="danger" disabled={busy || !trashSelection.length} onClick={() => void trashAction('purge')}>永久清除</Button>
                  </div>
                </>}
                {message && <p className="field-hint" role="status">{message}</p>}
              </div>
            )}
            {dialog === 'properties' && (
              <div className="file-advanced-fields">
                {!details && !dialogError && <p role="status">正在读取属性…</p>}
                {details && <>
                  <dl className="file-properties">
                    <dt>路径</dt><dd>{detailPath}</dd>
                    <dt>类型</dt><dd>{details.kind === 'symlink' ? '符号链接' : details.kind === 'directory' ? '文件夹' : '文件'}</dd>
                    {details.kind === 'file' && <><dt>大小</dt><dd>{details.size.toLocaleString()} B</dd></>}
                    <dt>创建时间</dt><dd>{details.created_at ? new Date(details.created_at).toLocaleString() : '不可用'}</dd>
                    <dt>修改时间</dt><dd>{details.modified_at ? new Date(details.modified_at).toLocaleString() : '不可用'}</dd>
                    <dt>访问时间</dt><dd>{details.accessed_at ? new Date(details.accessed_at).toLocaleString() : '不可用'}</dd>
                    {details.link_target !== null && <><dt>链接目标</dt><dd>{details.link_target}</dd></>}
                    {details.uid !== null && <><dt>所有者 UID / GID</dt><dd>{details.uid} / {details.gid}</dd></>}
                    {details.hard_links !== null && <><dt>硬链接数量</dt><dd>{details.hard_links}</dd></>}
                    <dt>只读状态</dt><dd>{details.readonly ? '只读' : '可写'}</dd>
                  </dl>
                  {details.kind !== 'symlink' && <>
                    <Button type="button" variant="secondary" disabled={busy} onClick={() => void changePermissions({ readonly: !details.readonly })}>{details.readonly ? '取消只读' : '设为只读'}</Button>
                    {details.mode !== null && <Field label="Unix 权限（八进制）" hint="例如 0644 或 0755。">
                      <div className="permission-edit">
                        <TextInput value={permissionMode} disabled={busy} onChange={(event) => setPermissionMode(event.target.value)} />
                        <Button type="button" variant="secondary" disabled={busy || !/^[0-7]{1,4}$/.test(permissionMode)} onClick={() => void changePermissions({ mode: parseInt(permissionMode, 8) })}>保存权限</Button>
                      </div>
                    </Field>}
                    {details.acl !== null && <Field label={'访问控制列表 · ' + details.acl_format} hint="使用本操作系统的原生 ACL 格式；保存将替换现有访问控制列表。">
                      <textarea className="acl-editor" aria-label="访问控制列表" value={acl} disabled={busy} spellCheck={false} onChange={(event) => setAcl(event.target.value)} />
                    </Field>}
                    {details.acl !== null && <Button type="button" variant="secondary" disabled={busy || acl === details.acl} onClick={() => void changePermissions({ acl })}>保存访问控制列表</Button>}
                    {details.acl_error && <p className="field-hint">{details.acl_error}</p>}
                  </>}
                </>}
                {message && <p className="field-hint" role="status">{message}</p>}
              </div>
            )}
            {destinationDialog && (
              <div className="file-destination">
                <Field label="目标资料库"><Select label="目标资料库" disabled={busy} value={destinationRoot} onChange={(value) => { setDestinationRoot(value); setDestinationPath(''); }}>
                  {roots.map((item) => <option key={item.id} value={item.id}>{item.name}</option>)}
                </Select></Field>
                <p className="destination-path">{roots.find((item) => item.id === destinationRoot)?.name} / {destinationPath}</p>
                <Button type="button" variant="secondary" disabled={busy || !destinationPath} onClick={() => setDestinationPath(destinationPath.split('/').slice(0, -1).join('/'))}>上一级</Button>
                {destinationBusy && <p role="status">正在读取目标目录…</p>}
                {destinationError && <p role="alert" className="error-card">{destinationError}</p>}
                <div className="file-destination-list">
                  {destinationEntries?.entries.filter((entry) => entry.kind === 'directory').map((entry) => <Button type="button" key={entry.path} variant="ghost" disabled={busy} onClick={() => setDestinationPath(entry.path)}><FolderOpen size={16} />{entry.name}</Button>)}
                </div>
                {destinationEntries?.next_offset != null && <Button type="button" variant="secondary" busy={destinationBusy} disabled={busy} onClick={() => {
                  const previous = destinationEntries;
                  setDestinationBusy(true);
                  const query = new URLSearchParams({ path: destinationPath, offset: String(previous.next_offset), limit: '200' });
                  void api<DirectoryEntries>(endpoint(destinationRoot, 'entries?' + query)).then((next) => setDestinationEntries((current) => current === previous ? { ...next, entries: [...previous.entries, ...next.entries] } : current)).catch((error) => setDestinationError(errorText(error))).finally(() => setDestinationBusy(false));
                }}>加载更多目标目录</Button>}
                <p className="field-hint">同名目标会保留原有文件，并报告冲突。</p>
              </div>
            )}
            {dialog === 'edit' && (
              <div className="file-editor">
                <p className="field-hint">{single?.name} · {text?.encoding || '文本'}</p>
                {text ? <textarea aria-label="原始文件内容" disabled={busy} spellCheck={false} value={text.content} onChange={(event) => setText({ ...text, content: event.target.value })} /> : !dialogError && <p role="status">正在读取文件…</p>}
              </div>
            )}
            {dialog === 'replace' && <Field label={'替换 ' + single?.name} hint="将使用上传文件的内容替换原始文件，保留原文件名。"><input type="file" disabled={busy} onChange={(event) => setReplacement(event.target.files?.[0] || null)} /></Field>}
            {dialogError && <div className="error-card file-operation-errors" role="alert">{dialogError}</div>}
            <div className="modal-actions">
              <Button type="button" variant="secondary" disabled={busy} onClick={close}>{dialog === 'trash' || dialog === 'properties' ? '关闭' : '取消'}</Button>
              {dialog !== 'trash' && dialog !== 'properties' && <Button type="submit" variant={dialog === 'delete' || dialog === 'replace' ? 'danger' : 'primary'} disabled={!!invalid} busy={busy}>{dialog === 'delete' ? '确认永久删除' : dialog === 'recycle' ? '确认移入回收站' : dialog === 'edit' ? '保存文件' : dialog === 'replace' ? '确认替换' : '确认'}</Button>}
            </div>
          </form>
        </Modal>
      )}
    </section>
  );
}
