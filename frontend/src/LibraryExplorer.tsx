import { useEffect, useRef, useState } from 'react';
import {
  ArrowLeft,
  ChevronRight,
  FileText,
  FolderOpen,
  Link2,
  LoaderCircle,
  MessageSquare,
  MoreHorizontal,
  Upload,
  ArrowRightLeft,
  RefreshCw,
  Search,
} from 'lucide-react';
import type { DirectoryEntry, DirectoryEntries, DirectoryScope, DocumentReference, FileClipboard, SourceRoot } from './types';
import { ApiError, api, errorText } from './api';
import { Button, EmptyState, PageHeader, formatDate } from './ui';
import FileThumbnail from './FileThumbnail';
import FileManager, { type FileDropTarget, type FileManagerHandle } from './FileManager';
import { FILE_DRAG_TYPE } from './fileTransfers';
import { canPreviewFile, type OfficeFile } from './officeTypes';

function formatSize(size: number | null) {
  if (size == null) return '';
  if (size < 1024) return `${size} B`;
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(1)} KiB`;
  return `${(size / (1024 * 1024)).toFixed(1)} MiB`;
}

export default function LibraryExplorer({
  root,
  roots,
  clipboard,
  onClipboard,
  onFilesChanged,
  path,
  onNavigate,
  onBack,
  onSearch,
  onChat,
  onDocument,
  onOffice,
  onOperationStateChange,
}: {
  root: SourceRoot;
  onOperationStateChange: (active: boolean) => void;
  roots: SourceRoot[];
  clipboard: FileClipboard | null;
  onClipboard: (value: FileClipboard | null) => void;
  onFilesChanged: () => Promise<void>;
  path: string;
  onNavigate: (path: string) => void;
  onBack: () => void;
  onSearch: (directory: DirectoryScope) => void;
  onChat: (directory: DirectoryScope) => void;
  onDocument: (document: DocumentReference) => void;
  onOffice: (file: OfficeFile) => void;
}) {
  const reportOperationState = useRef(onOperationStateChange);
  reportOperationState.current = onOperationStateChange;
  useEffect(() => () => reportOperationState.current(false), []);
  const [selection, setSelection] = useState<string[]>([]);
  const [dropTarget, setDropTarget] = useState<FileDropTarget | null>(null);
  const manager = useRef<FileManagerHandle>(null);
  const selectionAnchor = useRef<string | null>(null);
  const [managing, setManaging] = useState(false);
  const [listing, setListing] = useState<DirectoryEntries | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [retryOffset, setRetryOffset] = useState(0);
  const [refreshKey, setRefreshKey] = useState(0);
  const controller = useRef<AbortController | null>(null);
  const current = listing?.root_id === root.id && listing.path === path ? listing : null;
  const scope = { root_id: root.id, path, recursive: false };
  const selectedPaths = new Set(selection);
  const cutPaths = new Set(clipboard?.move && clipboard.root_id === root.id ? clipboard.paths : []);
  function updateDropTarget(target: FileDropTarget | null) {
    setDropTarget((previous) => previous?.path === target?.path && previous?.mode === target?.mode && previous?.error === target?.error ? previous : target);
  }
  async function load(offset: number) {
    controller.current?.abort();
    const request = new AbortController();
    controller.current = request;
    setBusy(true);
    setError('');
    setRetryOffset(offset);
    try {
      const query = new URLSearchParams({ path, offset: String(offset), limit: '200' });
      if (offset > 0 && current?.snapshot_id) query.set('snapshot_id', current.snapshot_id);
      const data = await api<DirectoryEntries>(
        `/roots/${encodeURIComponent(root.id)}/entries?${query}`,
        { signal: request.signal },
      );
      if (request.signal.aborted || controller.current !== request) return;
      if (data.path !== path) {
        setListing(data);
        onNavigate(data.path);
        return;
      }
      if (offset === 0) {
        const visible = new Set(data.entries.map((entry) => entry.path));
        setSelection((previous) => previous.filter((selected) => visible.has(selected)));
        if (selectionAnchor.current && !visible.has(selectionAnchor.current)) selectionAnchor.current = null;
      }
      setListing((previous) => {
        if (offset === 0 || previous?.path !== data.path || previous.root_id !== data.root_id)
          return data;
        const entries = new Map(previous.entries.map((entry) => [entry.path, entry]));
        for (const entry of data.entries) entries.set(entry.path, entry);
        return { ...data, entries: [...entries.values()] };
      });
    } catch (caught) {
      if (!request.signal.aborted) {
        if (offset > 0 && caught instanceof ApiError && caught.status === 409) {
          setListing(null);
          setSelection([]);
          selectionAnchor.current = null;
          setRetryOffset(0);
        }
        setError(errorText(caught));
      }
    } finally {
      if (!request.signal.aborted) setBusy(false);
    }
  }
  useEffect(() => {
    void load(0);
    return () => controller.current?.abort();
  }, [root.id, path, refreshKey]);
  useEffect(() => { setSelection([]); selectionAnchor.current = null; }, [root.id, path]);
  function entryAt(target: EventTarget | null) {
    const element = target instanceof Element ? target.closest<HTMLElement>('[data-file-path]') : null;
    return current?.entries.find((entry) => entry.path === element?.dataset.filePath);
  }
  function directoryAt(target: EventTarget | null) {
    return (target instanceof Element ? target.closest<HTMLElement>('[data-drop-directory]')?.dataset.dropDirectory : undefined) ?? path;
  }
  function fileDrag(data: DataTransfer) {
    return data.types.includes(FILE_DRAG_TYPE) || data.types.includes('Files');
  }
  function openEntry(entry: DirectoryEntry) {
    if (entry.kind === 'directory') onNavigate(entry.path);
    else if (entry.kind === 'file' && canPreviewFile(entry.extension)) {
      onOffice({
        document_id: entry.document_id, root_id: root.id,
        relative_path: entry.path, title: entry.name,
        path: entry.absolute_path, extension: entry.extension,
      });
    } else if (entry.document_id) {
      onDocument({ document_id: entry.document_id, title: entry.name, path: entry.absolute_path, extension: entry.extension });
    }
  }
  function selectEntry(entry: DirectoryEntry, checked: boolean, range: boolean) {
    const entries = current?.entries || [];
    const anchor = entries.findIndex((item) => item.path === selectionAnchor.current);
    const index = entries.findIndex((item) => item.path === entry.path);
    const paths = new Set(range && anchor >= 0 && index >= 0
      ? entries.slice(Math.min(anchor, index), Math.max(anchor, index) + 1).map((item) => item.path)
      : [entry.path]);
    setSelection((previous) => checked ? [...new Set([...previous, ...paths])] : previous.filter((path) => !paths.has(path)));
    selectionAnchor.current = entry.path;
  }
  const segments = path.split('/').filter(Boolean);
  return (
    <div className="page-scroll">
      <div className="page-content explorer-page" tabIndex={0}
        onContextMenu={(event) => {
          if (root.read_only) return;
          if (event.defaultPrevented || (event.target as Element).closest('input, textarea, [contenteditable="true"]')) return;
          event.preventDefault();
          const row = (event.target as Element).closest<HTMLElement>('[data-file-path]');
          row?.focus({ preventScroll: true });
          manager.current?.showMenu(event.clientX, event.clientY, entryAt(event.target));
        }}
        onKeyDown={(event) => {
          if (event.defaultPrevented) return;
          const targetEntry = entryAt(event.target);
          if ((event.target as HTMLElement).matches('[data-file-path]') && targetEntry && !managing && !busy) {
            if (event.key === ' ') { event.preventDefault(); selectEntry(targetEntry, !selectedPaths.has(targetEntry.path), event.shiftKey); return; }
            if (event.key === 'Enter') { event.preventDefault(); openEntry(targetEntry); return; }
          }
          if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
            event.preventDefault();
            const target = event.target as HTMLElement;
            const box = target.getBoundingClientRect();
            manager.current?.showMenu(box.left, box.bottom, entryAt(target));
          } else if (!root.read_only) manager.current?.shortcut(event);
        }}
        onDragStart={(event) => {
          if (root.read_only) { event.preventDefault(); return; }
          const entry = entryAt(event.target);
          if (!entry || !manager.current?.startDrag(event.dataTransfer, entry)) event.preventDefault();
        }}
        onDragOver={(event) => {
          if (root.read_only || !fileDrag(event.dataTransfer)) return;
          event.preventDefault();
          manager.current?.dragOver(event.dataTransfer, directoryAt(event.target));
        }}
        onDrop={(event) => {
          if (root.read_only || !fileDrag(event.dataTransfer)) return;
          event.preventDefault();
          event.stopPropagation();
          manager.current?.drop(event.dataTransfer, directoryAt(event.target));
        }}
        onDragLeave={(event) => {
          if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setDropTarget(null);
        }}
        onDragEnd={() => manager.current?.endDrag()}
      >
        <button className="text-button explorer-back" onClick={onBack} disabled={managing}>
          <ArrowLeft size={15} />
          返回资料库
        </button>
        <PageHeader
          eyebrow="BROWSE YOUR FILES"
          title="文件目录"
          description="管理文件和文件夹，阅读文档，或在当前目录中查找答案。"
        />
        <div className="explorer-toolbar">
          <nav className="directory-breadcrumbs" aria-label="目录路径">
            <button disabled={managing} data-drop-directory="" className={dropTarget?.path === '' ? 'drop-target' : undefined} onClick={() => onNavigate('')} aria-current={!path ? 'location' : undefined}>
              <FolderOpen size={16} />
              {root.name}
            </button>
            {segments.map((segment, index) => (
              <span key={segments.slice(0, index + 1).join('/')}>
                <ChevronRight size={13} />
                <button
                  disabled={managing}
                  data-drop-directory={segments.slice(0, index + 1).join('/')}
                  className={dropTarget?.path === segments.slice(0, index + 1).join('/') ? 'drop-target' : undefined}
                  onClick={() => onNavigate(segments.slice(0, index + 1).join('/'))}
                  aria-current={index === segments.length - 1 ? 'location' : undefined}
                >
                  {segment}
                </button>
              </span>
            ))}
          </nav>
          <Button
            variant="secondary"
            disabled={busy || managing}
            onClick={() => setRefreshKey((value) => value + 1)}
            aria-label="刷新目录"
          >
            <RefreshCw size={15} className={busy ? 'spin' : ''} />
            刷新
          </Button>
        </div>
        <div className="explorer-scope-actions">
          <span>
            <FolderOpen size={15} />
            当前目录
          </span>
          <Button variant="secondary" disabled={!current || busy || managing} onClick={() => onSearch(scope)}>
            <Search size={15} />
            在此目录搜索
          </Button>
          <Button disabled={!current || busy || managing} onClick={() => onChat(scope)}>
            <MessageSquare size={15} />
            在此目录对话
          </Button>
        </div>
        {path && (
          <button
            className={'text-button explorer-parent' + (dropTarget?.path === segments.slice(0, -1).join('/') ? ' drop-target' : '')}
            data-drop-directory={segments.slice(0, -1).join('/')}
            disabled={managing}
            onClick={() => onNavigate(current?.parent ?? segments.slice(0, -1).join('/'))}
          >
            <ArrowLeft size={14} />
            上一级
          </button>
        )}
        {error && (
          <div className="error-card explorer-error" role="alert">
            <span>{error}</span>
            <Button variant="secondary" disabled={busy} onClick={() => void load(retryOffset)}>
              重试
            </Button>
          </div>
        )}
        {busy && !current && (
          <div className="directory-loading" role="status">
            <LoaderCircle className="spin" size={22} />
            正在读取目录…
          </div>
        )}
        {current && (
          <>
            <FileManager
              ref={manager}
              onOpenEntry={openEntry}
              onDropTarget={updateDropTarget}
              root={root}
              roots={roots}
              path={path}
              entries={current.entries}
              selection={selection}
              onSelection={setSelection}
              clipboard={clipboard}
              onClipboard={onClipboard}
              disabled={busy}
              readOnly={root.read_only}
              onBusy={(active) => { setManaging(active); onOperationStateChange(active); }}
              onChanged={async () => {
                setSelection([]);
                setRefreshKey((value) => value + 1);
                await onFilesChanged();
              }}
            />
            <div className="explorer-summary">
              <span role="status">已显示 {current.entries.length.toLocaleString()} / {current.total.toLocaleString()} 项</span>
              {current.snapshot_id === null && current.next_offset != null && (
                <span className="muted">目录超出快照容量，文件变更后请刷新目录。</span>
              )}
              <span className="file-drag-tip">拖入文件或文件夹上传；拖动列表项目到文件夹以移动。</span>
              <Button variant="ghost" disabled={busy || managing} aria-label="当前目录操作" onClick={(event) => {
                const box = event.currentTarget.getBoundingClientRect();
                manager.current?.showMenu(box.left, box.bottom);
              }}><MoreHorizontal size={18} /></Button>
            </div>
            {dropTarget && <div className={'file-drop-hint' + (dropTarget.error ? ' invalid' : '')} role="status">
              {dropTarget.mode === 'move' ? <ArrowRightLeft size={20} /> : <Upload size={20} />}
              <span>{dropTarget.error || (dropTarget.mode === 'move' ? '移动到：' : '上传到：') + root.name + (dropTarget.path ? ' / ' + dropTarget.path : '')}</span>
            </div>}
            {current.entries.length ? (
              <div className="explorer-list" role="list" aria-label="目录内容">
                {current.entries.map((entry) => (
                  <div className={`explorer-entry ${entry.kind}${selectedPaths.has(entry.path) ? ' selected' : ''}${dropTarget?.path === entry.path ? dropTarget.error ? ' drop-invalid' : ' drop-target' : ''}${cutPaths.has(entry.path) ? ' cut' : ''}`} role="listitem" key={entry.path}
                    data-file-path={entry.path} data-drop-directory={entry.kind === 'directory' ? entry.path : undefined}
                    draggable={!managing && !busy} tabIndex={0}>
                    <input
                      type="checkbox"
                      className="file-selection"
                      aria-label={`选择 ${entry.name}`}
                      checked={selectedPaths.has(entry.path)}
                      disabled={managing}
                      onChange={(event) => selectEntry(entry, event.target.checked, !!(event.nativeEvent as MouseEvent).shiftKey)}
                    />
                    <button
                      className="explorer-entry-main"
                      disabled={managing || entry.kind === 'symlink' || (entry.kind === 'file' && !entry.document_id && !canPreviewFile(entry.extension))}
                      aria-label={`${entry.kind === 'directory' ? '打开目录' : '查看文档'} ${entry.name}`}
                      onClick={() => openEntry(entry)}
                    >
                      {entry.kind === 'directory' ? (
                        <span className="explorer-folder">
                          <FolderOpen size={23} />
                        </span>
                      ) : entry.kind === 'symlink' ? (
                        <span className="explorer-folder"><Link2 size={23} /></span>
                      ) : (
                        <FileThumbnail extension={entry.extension} rootId={root.id} path={entry.path} revision={String(entry.modified_at) + ':' + entry.size + ':' + refreshKey} />
                      )}
                      <span className="explorer-entry-name">
                        <strong>{entry.name}</strong>
                        <small>
                          {entry.kind === 'directory'
                            ? '文件夹'
                            : entry.kind === 'symlink' ? '符号链接 · 选择后查看属性' : entry.document_id
                              ? canPreviewFile(entry.extension) ? '已索引 · 文档预览' : '已索引 · 可阅读正文'
                              : canPreviewFile(entry.extension) ? '尚未索引 · 文档预览' : '尚未索引'}
                        </small>
                      </span>
                      {entry.kind === 'directory' ? (
                        <ChevronRight className="explorer-entry-arrow" size={17} />
                      ) : (
                        <FileText className="explorer-entry-arrow" size={16} />
                      )}
                    </button>
                    <div className="explorer-entry-details">
                      {entry.kind === 'file' && <span>{formatSize(entry.size)}</span>}
                      {entry.modified_at && <time>{formatDate(entry.modified_at)}</time>}
                    </div>
                    <Button variant="ghost" className="file-entry-menu" disabled={managing || busy}
                      aria-label={'文件操作 ' + entry.name} aria-haspopup="menu" onClick={(event) => {
                        const box = event.currentTarget.getBoundingClientRect();
                        manager.current?.showMenu(box.left, box.bottom, entry);
                      }}><MoreHorizontal size={19} /></Button>
                  </div>
                ))}
              </div>
            ) : (
              <EmptyState icon={<FolderOpen size={30} />} title="这个目录还没有文件">
                将文件或文件夹拖到这里，也可以使用上传按钮。
              </EmptyState>
            )}
            {current.next_offset != null && (
              <div className="explorer-pagination">
                <Button
                  variant="secondary"
                  busy={busy}
                  disabled={managing}
                  onClick={() => void load(current.next_offset!)}
                >
                  加载更多
                </Button>
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
}
