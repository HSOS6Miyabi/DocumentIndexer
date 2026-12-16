import { useEffect, useImperativeHandle, useRef, useState, type Ref, type KeyboardEvent } from 'react';
import {
  ArrowDownToLine, ClipboardPaste, Copy, FilePlus2, FolderPlus, FolderOpen,
  Pencil, Scissors, Trash2, Upload, FilePenLine, ArrowRightLeft, FileUp, X, ArchiveRestore, Link2, Info, RotateCcw, FileArchive, FolderArchive, MoreHorizontal,
} from 'lucide-react';
import type { DirectoryEntry, DirectoryEntries, FileClipboard, FileOperationReport, SourceRoot } from './types';
import { ApiError, api, authHeaders, errorText, post, requireOk, saveDownload } from './api';
import { Button, Field, Modal, Select, TextInput } from './ui';
import FileContextMenu, { type FileMenuItem } from './FileContextMenu';
import { newId } from './id';
import { canPreviewFile } from './officeTypes';
import { FILE_DRAG_TYPE, captureDrop, collectDropItems, moveTargetError, selectedUploadItems, uploadBatch, type UploadItem, type UploadProgress } from './fileTransfers';

export type FileDropTarget = { path: string; mode: 'move' | 'upload'; error: string };
export type FileManagerHandle = {
  showMenu: (x: number, y: number, entry?: DirectoryEntry) => void;
  startDrag: (data: DataTransfer, entry: DirectoryEntry) => boolean;
  dragOver: (data: DataTransfer, directory: string) => void;
  drop: (data: DataTransfer, directory: string) => void;
  endDrag: () => void;
  shortcut: (event: KeyboardEvent) => void;
};

type Dialog = 'file' | 'folder' | 'rename' | 'duplicate' | 'delete' | 'copy' | 'move' | 'edit' | 'replace' | 'recycle' | 'trash' | 'link' | 'properties' | 'compress' | 'extract' | 'batchRename' | 'history';
type TextDocument = { content: string; revision: string; encoding?: string };
type HistoryVersion = { id: string; created_at: string; size: number; source: string; changed_bytes: number; storage_bytes: number };
type TrashEntry = { id: string; original_path: string; original_name: string; kind: string; deleted_at: string };
type Properties = {
  kind: string; size: number; readonly: boolean; created_at: string | null; modified_at: string | null;
  accessed_at: string | null; link_target: string | null; mode: number | null; uid: number | null;
  gid: number | null; hard_links: number | null; acl_format: string | null; acl: string | null;
  acl_error: string | null;
};
type Props = {
  ref?: Ref<FileManagerHandle>;
  onOpenEntry: (entry: DirectoryEntry) => void;
  onDropTarget: (target: FileDropTarget | null) => void;
  root: SourceRoot;
  roots: SourceRoot[];
  path: string;
  entries: DirectoryEntry[];
  selection: string[];
  onSelection: (paths: string[]) => void;
  clipboard: FileClipboard | null;
  onClipboard: (clipboard: FileClipboard | null) => void;
  disabled: boolean;
  readOnly: boolean;
  onBusy: (busy: boolean) => void;
  onChanged: () => Promise<void>;
};

function endpoint(id: string, suffix: string) {
  return '/roots/' + encodeURIComponent(id) + '/' + suffix;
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
    ...(report.history_errors || []).map((error) => '历史版本：' + error),
  ];
}

export default function FileManager(props: Props) {
  const { root, roots, path, entries, selection, onSelection, clipboard, onClipboard, disabled, readOnly, onBusy, onChanged, onOpenEntry, onDropTarget } = props;
  const selectedPaths = new Set(selection);
  const selected = entries.filter((entry) => selectedPaths.has(entry.path));
  const single = selected.length === 1 ? selected[0] : null;
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [menu, setMenu] = useState<{ x: number; y: number; entry?: DirectoryEntry } | null>(null);
  const [operationDirectory, setOperationDirectory] = useState(path);
  const [uploadProgress, setUploadProgress] = useState<UploadProgress | null>(null);
  const [readingUpload, setReadingUpload] = useState(false);
  const [uploadDirectory, setUploadDirectory] = useState(path);
  const [stopRequested, setStopRequested] = useState(false);
  const [retryUpload, setRetryUpload] = useState<{ items: UploadItem[]; directory: string } | null>(null);
  const stopUpload = useRef(false);
  const pendingPicker = useRef<{ rootId: string; directory: string } | null>(null);
  const dragged = useRef<{ token: string; paths: string[] } | null>(null);
  const [name, setName] = useState('');
  const [destinationRoot, setDestinationRoot] = useState(root.id);
  const [destinationPath, setDestinationPath] = useState(path);
  const [destinationEntries, setDestinationEntries] = useState<DirectoryEntries | null>(null);
  const [destinationError, setDestinationError] = useState('');
  const [destinationBusy, setDestinationBusy] = useState(false);
  const currentDestination = destinationEntries?.root_id === destinationRoot && destinationEntries.path === destinationPath
    ? destinationEntries : null;
  const [text, setText] = useState<TextDocument | null>(null);
  const [originalText, setOriginalText] = useState('');
  const [trash, setTrash] = useState<TrashEntry[] | null>(null);
  const [trashSelection, setTrashSelection] = useState<string[]>([]);
  const selectedTrashIds = new Set(trashSelection);
  const [details, setDetails] = useState<Properties | null>(null);
  const [history, setHistory] = useState<HistoryVersion[]>([]);
  const [historyPreview, setHistoryPreview] = useState<{ version: HistoryVersion; content: string } | null>(null);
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
  const destinationRequest = useRef<AbortController | null>(null);
  const selectAllRef = useRef<HTMLInputElement>(null);
  const all = entries.length > 0 && entries.every((entry) => selectedPaths.has(entry.path));
  const blocked = disabled || busy || dialog !== null;
  const destinationDialog = dialog === 'copy' || dialog === 'move';
  useEffect(() => {
    folderInput.current?.setAttribute('webkitdirectory', '');
  }, []);
  useEffect(() => () => {
    stopUpload.current = true;
    editorRequest.current?.abort();
    destinationRequest.current?.abort();
  }, []);
  useEffect(() => {
    if (selectAllRef.current) selectAllRef.current.indeterminate = selected.length > 0 && !all;
  }, [selected.length, all]);
  async function loadDestination(offset = 0) {
    destinationRequest.current?.abort();
    const request = new AbortController();
    destinationRequest.current = request;
    if (!offset) setDestinationEntries(null);
    setDestinationError('');
    setDestinationBusy(true);
    try {
      const query = new URLSearchParams({ path: destinationPath, offset: String(offset), limit: '200' });
      if (offset > 0 && currentDestination?.snapshot_id) query.set('snapshot_id', currentDestination.snapshot_id);
      const value = await api<DirectoryEntries>(endpoint(destinationRoot, 'entries?' + query), { signal: request.signal });
      if (request.signal.aborted || destinationRequest.current !== request) return;
      if (value.path !== destinationPath) {
        setDestinationEntries(value);
        setDestinationPath(value.path);
        return;
      }
      setDestinationEntries((previous) => {
        if (!offset || previous?.root_id !== value.root_id || previous.path !== value.path) return value;
        const entries = new Map(previous.entries.map((entry) => [entry.path, entry]));
        for (const entry of value.entries) entries.set(entry.path, entry);
        return { ...value, entries: [...entries.values()] };
      });
    } catch (error) {
      if (!request.signal.aborted && destinationRequest.current === request) {
        if (offset > 0 && error instanceof ApiError && error.status === 409) setDestinationEntries(null);
        setDestinationError(errorText(error));
      }
    } finally {
      if (!request.signal.aborted && destinationRequest.current === request) setDestinationBusy(false);
    }
  }
  useEffect(() => {
    if (!destinationDialog) return;
    void loadDestination();
    return () => destinationRequest.current?.abort();
  }, [destinationDialog, destinationRoot, destinationPath]);
  useEffect(() => {
    setDialog(null);
    setMenu(null);
    setRetryUpload(null);
    setMessage('');
    setIssues([]);
    dragged.current = null;
    onDropTarget(null);
    editorRequest.current?.abort();
  }, [root.id, path]);
  useEffect(() => {
    if (!uploadProgress && !readingUpload) return;
    const warn = (event: BeforeUnloadEvent) => { event.preventDefault(); event.returnValue = ''; };
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  }, [!!uploadProgress, readingUpload]);

  function applyDetails(value: Properties) {
    setDetails(value);
    setPermissionMode(value.mode == null ? '' : value.mode.toString(8).padStart(4, '0'));
    setAcl(value.acl || '');
  }

  function open(next: Dialog, directory = path) {
    setOperationDirectory(directory);
    setMenu(null);
    setName(next === 'rename' && single ? single.name : next === 'duplicate' && single ? duplicateName(single) : '');
    if (next === 'compress') setName(single ? single.name + '.zip' : '文件归档.zip');
    if (next === 'extract' && single) setName(single.name.replace(/\.zip$/i, ''));
    setRenameNames(Object.fromEntries(selected.map((entry) => [entry.path, entry.name])));
    setRenameSearch('');
    setRenameReplace('');
    setDestinationRoot(root.id);
    setDestinationPath(path);
    setDestinationEntries(null);
    setDestinationError('');
    setDestinationBusy(false);
    setText(null);
    setReplacement(null);
    setDialogError('');
    setDialog(next);
    setDetails(null);
    setTrash(null);
    setTrashSelection([]);
    setHistory([]);
    setHistoryPreview(null);
    setLinkTarget(single && single.kind !== 'symlink' ? single.path : '');
    setHardLink(false);
    if (next === 'history' && single?.kind === 'file') {
      editorRequest.current?.abort();
      const request = new AbortController();
      editorRequest.current = request;
      api<HistoryVersion[]>(endpoint(root.id, 'history?' + new URLSearchParams({ path: single.path })), { signal: request.signal })
        .then((value) => { if (!request.signal.aborted) setHistory(value); })
        .catch((error) => { if (!request.signal.aborted) setDialogError(errorText(error)); });
    }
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
      const succeeded = new Set(report.items.filter((item) => !item.error).map((item) => item.path));
      setTrash((previous) => previous?.filter((item) => !succeeded.has(item.id)) ?? null);
      setTrashSelection(report.items.filter((item) => item.error).map((item) => item.path));
      await finish(report);
      const messages = errors(report);
      try {
        setTrash(await api<TrashEntry[]>(endpoint(root.id, 'trash')));
      } catch (error) {
        messages.push('回收站列表刷新失败：' + errorText(error));
      }
      setDialogError(messages.join('\n'));
    });
  }

  async function restoreHistory(version: HistoryVersion) {
    if (!single || !window.confirm('将文件恢复到 ' + new Date(version.created_at).toLocaleString() + ' 的版本？当前内容也会保存为一个历史版本。')) return;
    await run(async () => {
      const report = await post<FileOperationReport>(endpoint(root.id, 'history/restore'), { path: single.path, version_id: version.id });
      await finish(report, '历史版本恢复完成');
      if (report.items.some((item) => !item.error)) setDialog(null);
    });
  }
  async function deleteHistory(version: HistoryVersion) {
    if (version.source === 'vss' || !single || !window.confirm('永久删除所选历史版本？')) return;
    await run(async () => {
      await api<void>(endpoint(root.id, 'history'), {
        method: 'DELETE',
        body: JSON.stringify({ path: single.path, version_id: version.id }),
      });
      setHistory((previous) => previous.filter((item) => item.id !== version.id));
      setMessage('历史版本已删除');
    });
  }
  async function previewHistory(version: HistoryVersion) {
    if (!single) return;
    await run(async () => {
      const value = await api<{ version: HistoryVersion; content: string }>(endpoint(root.id, 'history/content?' + new URLSearchParams({ path: single.path, version_id: version.id })));
      setHistoryPreview(value);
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
  async function beginUpload(source: () => Promise<UploadItem[]>, directory: string) {
    if (blocked || operationLock.current) return;
    await run(async () => {
      stopUpload.current = false;
      setStopRequested(false);
      setRetryUpload(null);
      setReadingUpload(true);
      setUploadDirectory(directory);
      setMessage('正在读取上传项目…');
      try {
        const items = await source();
        setReadingUpload(false);
        if (stopUpload.current) {
          setMessage('已停止读取上传项目。');
          return;
        }
        if (!items.length) {
          setMessage('没有可上传的项目。空文件夹可以直接拖入文件列表。');
          return;
        }
        const result = await uploadBatch(items, directory, {
          createDirectory: (parent, name) => post(endpoint(root.id, 'operations'), {
            action: 'create', directory: parent, name, folder: true, exist_ok: true,
          }),
          upload: (file, target) => upload(file, target),
        }, { stopped: () => stopUpload.current, progress: setUploadProgress });
        setRetryUpload(result.remaining.length ? { items: result.remaining, directory } : null);
        await finish(result.report, result.stopped ? '上传已停止' : '上传完成');
      } finally {
        setReadingUpload(false);
        setUploadProgress(null);
      }
    });
  }
  function chooseUpload(folders: boolean, directory = path) {
    pendingPicker.current = { rootId: root.id, directory };
    (folders ? folderInput : fileInput).current?.click();
  }
  function uploadFiles(files: File[], folders: boolean) {
    const target = pendingPicker.current;
    pendingPicker.current = null;
    if (!files.length) return;
    if (target && target.rootId !== root.id) {
      setIssues(['资料库已切换，请重新选择上传位置。']);
      return;
    }
    void beginUpload(async () => selectedUploadItems(files, folders), target?.directory ?? path);
  }
  async function submit() {
    await run(async () => {
      let report: FileOperationReport;
      const operationUrl = endpoint(root.id, 'operations');
      if (dialog === 'file' || dialog === 'folder') {
        report = await post(operationUrl, { action: 'create', directory: operationDirectory, name, folder: dialog === 'folder' });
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
        report = await post(operationUrl, { action: 'link', directory: operationDirectory, name, target: linkTarget, hard: hardLink });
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
      if (failures.length === report.items.length && failures.length && dialog !== 'delete') {
        await finish(report, '操作完成', false);
        setDialogError(failures.map((item) => item.path + '：' + item.error).join('\n'));
      } else {
        setDialog(null);
        await finish(report);
      }
    });
  }

  function download(targets = selected) {
    if (!targets.length) return;
    void run(async () => {
      const archive = targets.length > 1;
      const first = targets[0];
      const filename = archive ? 'files.zip' : first.name + (first.kind === 'directory' ? '.zip' : '');
      setMessage(first.kind === 'directory' || archive ? '正在准备 ZIP 下载…' : '正在准备下载…');
      const result = await saveDownload(filename, () => fetch('/api' + (archive ? endpoint(root.id, 'archive') : fileUrl(root.id, first.path)), {
        method: archive ? 'POST' : 'GET',
        headers: { ...authHeaders(), ...(archive ? { 'Content-Type': 'application/json' } : {}) },
        ...(archive ? { body: JSON.stringify({ paths: targets.map((entry) => entry.path) }) } : {}),
      }), () => api<{ id: string }>(endpoint(root.id, 'download-ticket'), {
        method: 'POST', body: JSON.stringify({ paths: targets.map((entry) => entry.path) }),
      }));
      setMessage(result === 'cancelled' ? '已取消下载。' : result === 'saved' ? '文件已保存。' : '已发起下载，请查看浏览器下载记录。');
    });
  }
  function setClipboard(move: boolean) {
    onClipboard({ root_id: root.id, paths: selected.map((entry) => entry.path), move });
    setMessage((move ? '已剪切 ' : '已复制 ') + selected.length + ' 项，请进入目标目录后粘贴');
    setIssues([]);
  }
  function paste(directory = path) {
    if (!clipboard) return;
    void run(async () => { await finish(await transfer(clipboard, root.id, directory)); });
  }
  function showMenu(x: number, y: number, entry?: DirectoryEntry) {
    if (blocked || operationLock.current) return;
    if (entry && !selection.includes(entry.path)) onSelection([entry.path]);
    if (!entry) onSelection([]);
    setMenu({ x, y, entry });
  }
  function endDrag() {
    dragged.current = null;
    onDropTarget(null);
  }
  useImperativeHandle(props.ref, () => ({
    showMenu,
    startDrag(data, entry) {
      if (blocked || operationLock.current) return false;
      const paths = selection.includes(entry.path) ? selected.map((item) => item.path) : [entry.path];
      const token = newId();
      dragged.current = { token, paths };
      data.setData(FILE_DRAG_TYPE, token);
      data.effectAllowed = 'move';
      setMenu(null);
      return true;
    },
    dragOver(data, directory) {
      const internal = data.types.includes(FILE_DRAG_TYPE);
      const supported = internal ? !!dragged.current : data.types.includes('Files');
      const error = blocked || operationLock.current ? '请等待当前操作完成。'
        : !supported ? '请在当前文件列表中选择需要移动的项目。'
          : internal ? moveTargetError(dragged.current!.paths, directory) : '';
      data.dropEffect = error ? 'none' : internal ? 'move' : 'copy';
      onDropTarget({ path: directory, mode: internal ? 'move' : 'upload', error });
    },
    drop(data, directory) {
      onDropTarget(null);
      if (blocked || operationLock.current) return;
      if (data.types.includes(FILE_DRAG_TYPE)) {
        const value = dragged.current;
        dragged.current = null;
        if (!value || data.getData(FILE_DRAG_TYPE) !== value.token) return;
        const error = moveTargetError(value.paths, directory);
        if (error) { setIssues([error]); return; }
        onSelection(value.paths);
        void run(async () => {
          setMessage('正在移动 ' + value.paths.length + ' 项…');
          const report = await transfer({ root_id: root.id, paths: value.paths, move: true }, root.id, directory);
          await finish(report, '移动完成');
          onSelection(report.items.filter((item) => item.error).map((item) => item.path));
        });
      } else if (data.types.includes('Files')) {
        try {
          const sources = captureDrop(data);
          void beginUpload(() => collectDropItems(sources, {
            stopped: () => stopUpload.current,
            progress: (count) => setMessage('正在读取上传项目：已发现 ' + count.toLocaleString() + ' 项'),
          }), directory);
        } catch (error) { setIssues([errorText(error)]); }
      }
    },
    endDrag,
    shortcut(event) {
      if (blocked || operationLock.current || event.defaultPrevented) return;
      const target = event.target as HTMLElement;
      if (target.closest('input, textarea, select, [contenteditable="true"]')) return;
      const command = event.ctrlKey || event.metaKey;
      const key = event.key.toLowerCase();
      if (command && key === 'a') { event.preventDefault(); onSelection(entries.map((entry) => entry.path)); }
      else if (command && key === 'v' && clipboard) { event.preventDefault(); paste(); }
      else if (command && (key === 'c' || key === 'x') && selected.length && !window.getSelection()?.toString()) {
        event.preventDefault(); setClipboard(key === 'x');
      } else if (event.key === 'Delete' && selected.length) {
        event.preventDefault(); open(event.shiftKey ? 'delete' : 'recycle');
      } else if (event.key === 'F2' && single) { event.preventDefault(); open('rename'); }
    },
  }));
  const menuDirectory = menu?.entry?.kind === 'directory' && selected.length === 1 ? menu.entry.path : path;
  const currentDirectory: DirectoryEntry = {
    name: path.split('/').at(-1) || root.name, path,
    absolute_path: root.path + (path ? '/' + path : ''), kind: 'directory',
    document_id: null, extension: '', size: null, modified_at: null,
  };
  const editableMenuGroups: FileMenuItem[][] = [
    menu?.entry ? [
      ...(single ? [{ label: single.kind === 'directory' ? '打开文件夹' : '预览文件', icon: <FolderOpen size={16} />,
        disabled: single.kind === 'symlink' || (single.kind === 'file' && !single.document_id && !canPreviewFile(single.extension)),
        action: () => onOpenEntry(single) }] : []),
      { label: single?.kind === 'directory' ? '下载文件夹（ZIP）' : selected.length > 1 ? '打包下载（ZIP）' : '下载文件',
        icon: <ArrowDownToLine size={16} />, disabled: selected.some((entry) => entry.kind === 'symlink'), action: () => download() },
    ] : [{ label: '下载当前文件夹（ZIP）', icon: <ArrowDownToLine size={16} />, action: () => download([currentDirectory]) }],
    ...(!menu?.entry || single?.kind === 'directory' ? [[
      { label: '上传文件', icon: <Upload size={16} />, action: () => chooseUpload(false, menuDirectory) },
      { label: '上传文件夹', icon: <FolderOpen size={16} />, action: () => chooseUpload(true, menuDirectory) },
      { label: '新建文件夹', icon: <FolderPlus size={16} />, action: () => open('folder', menuDirectory) },
      { label: '新建文件', icon: <FilePlus2 size={16} />, action: () => open('file', menuDirectory) },
    ]] : []),
    [
      ...(menu?.entry ? [
        { label: '剪切', icon: <Scissors size={16} />, shortcut: 'Ctrl+X', action: () => setClipboard(true) },
        { label: '复制', icon: <Copy size={16} />, shortcut: 'Ctrl+C', action: () => setClipboard(false) },
        { label: '移动到…', icon: <ArrowRightLeft size={16} />, action: () => open('move') },
        { label: '复制到…', icon: <Copy size={16} />, action: () => open('copy') },
      ] : []),
      { label: single?.kind === 'directory' && menu?.entry ? '粘贴到此文件夹' : '粘贴', icon: <ClipboardPaste size={16} />,
        shortcut: 'Ctrl+V', disabled: !clipboard || !roots.some((item) => item.id === clipboard.root_id), action: () => paste(menuDirectory) },
    ],
    menu?.entry ? [
      { label: single ? '重命名' : '批量重命名', icon: <Pencil size={16} />, shortcut: single ? 'F2' : undefined,
        action: () => open(single ? 'rename' : 'batchRename') },
      ...(single ? [{ label: '创建副本', icon: <Copy size={16} />, action: () => open('duplicate') }] : []),
      ...(single?.kind === 'file' ? [
        { label: '编辑文本', icon: <FilePenLine size={16} />, action: () => open('edit') },
        { label: '替换文件', icon: <FileUp size={16} />, action: () => open('replace') },
      ] : []),
      ...(single?.kind === 'file' ? [{ label: '历史版本', icon: <RotateCcw size={16} />, action: () => open('history') }] : []),
      { label: '压缩为 ZIP', icon: <FileArchive size={16} />, disabled: selected.some((entry) => entry.kind === 'symlink'), action: () => open('compress') },
      ...(single?.extension.toLowerCase() === 'zip' && single.kind === 'file'
        ? [{ label: '解压 ZIP', icon: <FolderArchive size={16} />, action: () => open('extract') }] : []),
    ] : [
      { label: '创建链接', icon: <Link2 size={16} />, action: () => open('link', menuDirectory) },
      { label: '回收站', icon: <ArchiveRestore size={16} />, action: () => open('trash') },
    ],
    menu?.entry ? [
      { label: '移入回收站', icon: <ArchiveRestore size={16} />, shortcut: 'Delete', action: () => open('recycle') },
      { label: '永久删除', icon: <Trash2 size={16} />, danger: true, action: () => open('delete') },
    ] : [],
    single && menu?.entry ? [
      { label: '创建链接', icon: <Link2 size={16} />, action: () => open('link') },
      { label: '复制路径', icon: <Copy size={16} />, action: async () => {
        try {
          await navigator.clipboard.writeText(single.absolute_path);
          setMessage('已复制文件路径');
          setIssues([]);
        } catch {
          setIssues(['无法访问系统剪贴板，请在文件属性中复制路径。']);
        }
      } },
      { label: '属性与权限', icon: <Info size={16} />, action: () => open('properties') },
    ] : [],
  ];
  const menuGroups: FileMenuItem[][] = readOnly
    ? menu?.entry
      ? [
          [
            ...(single ? [{
              label: single.kind === 'directory' ? '打开文件夹' : '预览文件',
              icon: <FolderOpen size={16} />,
              disabled: single.kind === 'symlink' || (single.kind === 'file' && !single.document_id && !canPreviewFile(single.extension)),
              action: () => onOpenEntry(single),
            }] : []),
            {
              label: single?.kind === 'directory' ? '下载文件夹（ZIP）' : selected.length > 1 ? '打包下载（ZIP）' : '下载文件',
              icon: <ArrowDownToLine size={16} />,
              disabled: selected.some((entry) => entry.kind === 'symlink'),
              action: () => download(),
            },
          ],
          ...(single?.kind === 'file' ? [[
            { label: '历史版本', icon: <RotateCcw size={16} />, action: () => open('history') },
          ]] : []),
          ...(single ? [[
            { label: '复制路径', icon: <Copy size={16} />, action: async () => {
              try {
                await navigator.clipboard.writeText(single.absolute_path);
                setMessage('已复制文件路径');
                setIssues([]);
              } catch {
                setIssues(['无法访问系统剪贴板，请在文件属性中复制路径。']);
              }
            } },
          ]] : []),
        ]
      : [[
          { label: '下载当前文件夹（ZIP）', icon: <ArrowDownToLine size={16} />, action: () => download([currentDirectory]) },
        ]]
    : editableMenuGroups;

  const labels: Record<Dialog, string> = {
    history: '文件历史版本', file: '新建文件', folder: '新建文件夹', rename: '重命名', duplicate: '创建副本', delete: '永久删除',
    copy: '复制到目录', move: '移动到目录', edit: '编辑原始文本', replace: '替换原始文件',
    recycle: '移入回收站', trash: '回收站', link: '创建链接', properties: '文件属性与权限',
    compress: '压缩为 ZIP', extract: '解压 ZIP', batchRename: '批量重命名',
  };
  const requiresName = dialog === 'file' || dialog === 'folder' || dialog === 'rename' || dialog === 'duplicate' || dialog === 'link' || dialog === 'compress' || dialog === 'extract';
  const invalid = requiresName && !name.trim() || dialog === 'batchRename' && selected.some((entry) => !renameNames[entry.path]?.trim()) || dialog === 'link' && !linkTarget.trim() || dialog === 'edit' && !text ||
    dialog === 'replace' && !replacement || destinationDialog && (!currentDestination || destinationBusy);

  return (
    <section className="file-manager" aria-label="文件管理">
      {menu && <FileContextMenu x={menu.x} y={menu.y}
        title={menu.entry ? selected.length > 1 ? '已选择 ' + selected.length + ' 项' : menu.entry.name : '当前目录：' + currentDirectory.name}
        groups={menuGroups} onClose={() => setMenu(null)} />}
      <div className="file-actions directory-actions">
        <Button variant="secondary" disabled={blocked || readOnly} onClick={() => open('folder')}><FolderPlus size={16} />新建文件夹</Button>
        <Button variant="secondary" disabled={blocked || readOnly} onClick={() => open('file')}><FilePlus2 size={16} />新建文件</Button>
        <Button variant="secondary" disabled={blocked || readOnly} onClick={() => chooseUpload(false)}><Upload size={16} />上传文件</Button>
        <Button variant="secondary" disabled={blocked || readOnly} onClick={() => chooseUpload(true)}><FolderOpen size={16} />上传文件夹</Button>
        <Button variant="secondary" disabled={blocked || readOnly} onClick={() => open('trash')}><ArchiveRestore size={16} />回收站</Button>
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
        <label><input ref={selectAllRef} type="checkbox" checked={all} disabled={blocked || !entries.length} onChange={(event) => onSelection(event.target.checked ? entries.map((entry) => entry.path) : [])} />选择已显示的文件（{selected.length}）</label>
        {clipboard && (
          <div className="file-actions">
            <Button variant="secondary" disabled={blocked || readOnly || !roots.some((item) => item.id === clipboard.root_id)} onClick={() => void run(async () => {
              await finish(await transfer(clipboard, root.id, path));
            })}><ClipboardPaste size={16} />粘贴 {clipboard.paths.length} 项</Button>
            <Button variant="ghost" disabled={blocked} aria-label="清空文件剪贴板" onClick={() => onClipboard(null)}><X size={15} /></Button>
          </div>
        )}
      </div>
      {selected.length > 0 && (
        <div className="file-actions selection-actions">
          <Button variant="secondary" disabled={!selected.length || blocked || selected.some((entry) => entry.kind === 'symlink')} onClick={() => download()}><ArrowDownToLine size={15} />下载</Button>
          <Button variant="secondary" disabled={!selected.length || blocked || readOnly} onClick={() => open('move')}><ArrowRightLeft size={15} />移动到…</Button>
          <Button variant="secondary" disabled={!selected.length || blocked} aria-haspopup="menu" onClick={(event) => {
            const rect = event.currentTarget.getBoundingClientRect();
            setMenu({ x: rect.left, y: rect.bottom + 4, entry: selected[0] });
          }}><MoreHorizontal size={16} />更多操作</Button>
        </div>
      )}
      {(readingUpload || uploadProgress) ? <div className="file-upload-progress" role="status" aria-live="polite">
        <div><strong>{stopRequested ? '正在完成已开始的上传…' : readingUpload ? message : '正在上传到 ' + root.name + (uploadDirectory ? ' / ' + uploadDirectory : '')}</strong>
          <Button variant="secondary" disabled={stopRequested} onClick={() => { stopUpload.current = true; setStopRequested(true); }}>停止剩余上传</Button></div>
        {uploadProgress && <><progress aria-label="上传进度" value={uploadProgress.completed} max={Math.max(1, uploadProgress.total)} />
          <p>已处理 {uploadProgress.completed} / {uploadProgress.total} 项{uploadProgress.active.length > 0 && ' · ' + uploadProgress.active.join('、')}</p></>}
      </div> : busy && <p role="status" className="file-operation-progress">{message || '正在处理文件及更新索引…'}</p>}
      {!busy && retryUpload && <Button variant="secondary" onClick={() => void beginUpload(async () => retryUpload.items, retryUpload.directory)}>重试未完成的 {retryUpload.items.length} 项</Button>}
      {!busy && message && <p role="status" className="file-operation-progress">{message}</p>}
      {!dialog && issues.length > 0 && <div className="error-card file-operation-errors" role="alert">{issues.map((issue, index) => <div key={index}>{issue}</div>)}</div>}
      {dialog && (
        <Modal title={labels[dialog]} onClose={close} wide={dialog === 'edit' || dialog === 'trash' || dialog === 'properties' || dialog === 'history' || dialog === 'batchRename' || destinationDialog}>
          <form onSubmit={(event) => { event.preventDefault(); if (!invalid && !busy && dialog !== 'trash' && dialog !== 'properties') void submit(); }}>
            <div className="modal-body">
              {(dialog === 'file' || dialog === 'folder') && <p className="destination-path">创建位置：{root.name} / {operationDirectory}</p>}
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
                    <label className="trash-select-all"><input type="checkbox" disabled={busy} checked={trash.every((item) => selectedTrashIds.has(item.id))} onChange={(event) => setTrashSelection(event.target.checked ? trash.map((item) => item.id) : [])} />全选（{trashSelection.length} / {trash.length}）</label>
                    <div className="trash-list">{trash.map((item) => (
                      <label className="trash-entry" key={item.id}>
                        <input type="checkbox" disabled={busy} aria-label={'选择已删除项 ' + item.original_path} checked={selectedTrashIds.has(item.id)} onChange={(event) => setTrashSelection((previous) => event.target.checked ? [...previous, item.id] : previous.filter((id) => id !== item.id))} />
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
              {dialog === 'history' && (
                <div className="file-advanced-fields">
                  <p className="field-hint">优先使用文件系统 CoW；不支持时使用 BLAKE3 分块增量 Diff。每个文件默认保留最多 200 个版本，预算为 512 MiB，并优先清理变化较小的旧版本。Windows 同时读取系统已有的 VSS 版本，不会主动创建卷影副本。</p>
                  {history.length === 0 && !dialogError && <p className="field-hint">当前文件没有可用的历史版本。</p>}
                  {history.map((version) => (
                    <div className="trash-entry" key={version.id}>
                      <span><strong>{new Date(version.created_at).toLocaleString()}</strong><small>{version.size.toLocaleString()} B · {version.source === 'vss' ? 'Windows VSS' : version.source === 'application-diff' ? '应用级增量 Diff' : version.source === 'filesystem-copy' ? '历史文件副本' : '文件系统 CoW'} · 变化 {version.changed_bytes.toLocaleString()} B · 占用约 {version.storage_bytes.toLocaleString()} B</small></span>
                      <div className="file-actions">
                        <Button type="button" variant="secondary" disabled={busy} onClick={() => void previewHistory(version)}>预览</Button>
                        <Button type="button" variant="secondary" disabled={busy || readOnly} onClick={() => void restoreHistory(version)}>恢复</Button>
                        {version.source !== 'vss' && <Button type="button" variant="ghost" disabled={busy || readOnly} onClick={() => void deleteHistory(version)}>删除</Button>}
                      </div>
                    </div>
                  ))}
                  {historyPreview && <div className="file-editor"><p className="field-hint">{new Date(historyPreview.version.created_at).toLocaleString()}</p><textarea aria-label="历史版本内容" readOnly value={historyPreview.content} /></div>}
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
                  {destinationError && <div className="error-card"><p role="alert">{destinationError}</p><Button type="button" variant="secondary" disabled={busy || destinationBusy} onClick={() => void loadDestination(currentDestination?.next_offset ?? 0)}>{currentDestination?.next_offset != null ? '重试加载目标目录' : '重新读取目标目录'}</Button></div>}
                  <div className="file-destination-list">
                    {currentDestination?.entries.filter((entry) => entry.kind === 'directory').map((entry) => <Button type="button" key={entry.path} variant="ghost" disabled={busy} onClick={() => setDestinationPath(entry.path)}><FolderOpen size={16} /><span>{entry.name}</span></Button>)}
                  </div>
                  {!destinationError && currentDestination?.next_offset != null && <Button type="button" variant="secondary" busy={destinationBusy} disabled={busy} onClick={() => void loadDestination(currentDestination.next_offset!)}>加载更多目标目录</Button>}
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
            </div>
            <div className="modal-actions">
              <Button type="button" variant="secondary" disabled={busy} onClick={close}>{dialog === 'trash' || dialog === 'properties' || dialog === 'history' ? '关闭' : '取消'}</Button>
              {dialog !== 'trash' && dialog !== 'properties' && dialog !== 'history' && <Button type="submit" variant={dialog === 'delete' || dialog === 'replace' ? 'danger' : 'primary'} disabled={!!invalid} busy={busy}>{dialog === 'delete' ? '确认永久删除' : dialog === 'recycle' ? '确认移入回收站' : dialog === 'edit' ? '保存文件' : dialog === 'replace' ? '确认替换' : '确认'}</Button>}
            </div>
          </form>
        </Modal>
      )}
    </section>
  );
}
