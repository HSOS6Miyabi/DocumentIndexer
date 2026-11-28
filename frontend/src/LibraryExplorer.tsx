import { useEffect, useRef, useState } from 'react';
import {
  ArrowLeft,
  ChevronRight,
  FileText,
  FolderOpen,
  Link2,
  LoaderCircle,
  MessageSquare,
  RefreshCw,
  Search,
} from 'lucide-react';
import type { DirectoryEntries, DirectoryScope, DocumentReference, FileClipboard, SourceRoot } from './types';
import { api, errorText } from './api';
import { Button, EmptyState, FileBadge, PageHeader, formatDate } from './ui';
import FileManager from './FileManager';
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
}: {
  root: SourceRoot;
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
  const [selection, setSelection] = useState<string[]>([]);
  const [managing, setManaging] = useState(false);
  const [listing, setListing] = useState<DirectoryEntries | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [retryOffset, setRetryOffset] = useState(0);
  const [refreshKey, setRefreshKey] = useState(0);
  const controller = useRef<AbortController | null>(null);
  const current = listing?.root_id === root.id && listing.path === path ? listing : null;
  const scope = { root_id: root.id, path, recursive: false };
  async function load(offset: number) {
    controller.current?.abort();
    const request = new AbortController();
    controller.current = request;
    setBusy(true);
    setError('');
    setRetryOffset(offset);
    try {
      const query = new URLSearchParams({ path, offset: String(offset), limit: '200' });
      const data = await api<DirectoryEntries>(
        `/roots/${encodeURIComponent(root.id)}/entries?${query}`,
        { signal: request.signal },
      );
      if (request.signal.aborted || controller.current !== request) return;
      setListing((previous) => {
        if (offset === 0 || previous?.path !== data.path || previous.root_id !== data.root_id)
          return data;
        const entries = new Map(previous.entries.map((entry) => [entry.path, entry]));
        for (const entry of data.entries) entries.set(entry.path, entry);
        return { ...data, entries: [...entries.values()] };
      });
    } catch (caught) {
      if (!request.signal.aborted) setError(errorText(caught));
    } finally {
      if (!request.signal.aborted) setBusy(false);
    }
  }
  useEffect(() => {
    void load(0);
    return () => controller.current?.abort();
  }, [root.id, path, refreshKey]);
  useEffect(() => setSelection([]), [root.id, path]);
  const segments = path.split('/').filter(Boolean);
  return (
    <div className="page-scroll">
      <div className="page-content explorer-page">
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
            <button disabled={managing} onClick={() => onNavigate('')} aria-current={!path ? 'location' : undefined}>
              <FolderOpen size={16} />
              {root.name}
            </button>
            {segments.map((segment, index) => (
              <span key={segments.slice(0, index + 1).join('/')}>
                <ChevronRight size={13} />
                <button
                  disabled={managing}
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
            className="text-button explorer-parent"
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
              root={root}
              roots={roots}
              path={path}
              entries={current.entries}
              selection={selection}
              onSelection={setSelection}
              clipboard={clipboard}
              onClipboard={onClipboard}
              disabled={busy}
              onBusy={setManaging}
              onChanged={async () => {
                setSelection([]);
                setRefreshKey((value) => value + 1);
                await onFilesChanged();
              }}
            />
            <div className="explorer-summary" role="status">
              已显示 {current.entries.length.toLocaleString()} / {current.total.toLocaleString()} 项
            </div>
            {current.entries.length ? (
              <div className="explorer-list" role="list" aria-label="目录内容">
                {current.entries.map((entry) => (
                  <div className={`explorer-entry ${entry.kind}${selection.includes(entry.path) ? ' selected' : ''}`} role="listitem" key={entry.path}>
                    <input
                      type="checkbox"
                      className="file-selection"
                      aria-label={`选择 ${entry.name}`}
                      checked={selection.includes(entry.path)}
                      disabled={managing}
                      onChange={(event) => setSelection((previous) => event.target.checked
                        ? [...previous, entry.path]
                        : previous.filter((item) => item !== entry.path))}
                    />
                    <button
                      className="explorer-entry-main"
                      disabled={managing || entry.kind === 'symlink' || (entry.kind === 'file' && !entry.document_id && !canPreviewFile(entry.extension))}
                      aria-label={`${entry.kind === 'directory' ? '打开目录' : '查看文档'} ${entry.name}`}
                      onClick={() => {
                        if (entry.kind === 'directory') onNavigate(entry.path);
                        else if (entry.kind === 'file' && canPreviewFile(entry.extension)) {
                          onOffice({
                            document_id: entry.document_id,
                            root_id: root.id,
                            relative_path: entry.path,
                            title: entry.name,
                            path: entry.absolute_path,
                            extension: entry.extension,
                          });
                        } else if (entry.document_id)
                          onDocument({
                            document_id: entry.document_id,
                            title: entry.name,
                            path: entry.absolute_path,
                            extension: entry.extension,
                          });
                      }}
                    >
                      {entry.kind === 'directory' ? (
                        <span className="explorer-folder">
                          <FolderOpen size={23} />
                        </span>
                      ) : entry.kind === 'symlink' ? (
                        <span className="explorer-folder"><Link2 size={23} /></span>
                      ) : (
                        <FileBadge extension={entry.extension} />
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
                      <span>{entry.kind === 'file' ? formatSize(entry.size) : ''}</span>
                      {entry.modified_at && <time>{formatDate(entry.modified_at)}</time>}
                    </div>
                  </div>
                ))}
              </div>
            ) : (
              <EmptyState icon={<FolderOpen size={30} />} title="这个目录还没有文件">
                可以返回上一级，或刷新查看最新内容。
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
