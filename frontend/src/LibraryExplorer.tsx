import { useEffect, useRef, useState } from 'react';
import {
  ArrowLeft,
  ChevronRight,
  FileText,
  FolderOpen,
  LoaderCircle,
  MessageSquare,
  RefreshCw,
  Search,
} from 'lucide-react';
import type { DirectoryEntries, DirectoryScope, DocumentReference, SourceRoot } from './types';
import { api, errorText } from './api';
import { Button, EmptyState, FileBadge, PageHeader, formatDate } from './ui';

function formatSize(size: number | null) {
  if (size == null) return '';
  if (size < 1024) return `${size} B`;
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(1)} KiB`;
  return `${(size / (1024 * 1024)).toFixed(1)} MiB`;
}

export default function LibraryExplorer({
  root,
  path,
  onNavigate,
  onBack,
  onSearch,
  onChat,
  onDocument,
}: {
  root: SourceRoot;
  path: string;
  onNavigate: (path: string) => void;
  onBack: () => void;
  onSearch: (directory: DirectoryScope) => void;
  onChat: (directory: DirectoryScope) => void;
  onDocument: (document: DocumentReference) => void;
}) {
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
    if (offset === 0) setListing(null);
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
  const segments = path.split('/').filter(Boolean);
  return (
    <div className="page-scroll">
      <div className="page-content explorer-page">
        <button className="text-button explorer-back" onClick={onBack}>
          <ArrowLeft size={15} />
          返回资料库
        </button>
        <PageHeader
          eyebrow="BROWSE YOUR FILES"
          title="文件目录"
          description="浏览文件夹，阅读文档，或在当前目录中查找答案。"
        />
        <div className="explorer-toolbar">
          <nav className="directory-breadcrumbs" aria-label="目录路径">
            <button onClick={() => onNavigate('')} aria-current={!path ? 'location' : undefined}>
              <FolderOpen size={16} />
              {root.name}
            </button>
            {segments.map((segment, index) => (
              <span key={segments.slice(0, index + 1).join('/')}>
                <ChevronRight size={13} />
                <button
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
            disabled={busy}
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
          <Button variant="secondary" disabled={!current || busy} onClick={() => onSearch(scope)}>
            <Search size={15} />
            在此目录搜索
          </Button>
          <Button disabled={!current || busy} onClick={() => onChat(scope)}>
            <MessageSquare size={15} />
            在此目录对话
          </Button>
        </div>
        {path && (
          <button
            className="text-button explorer-parent"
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
            <div className="explorer-summary" role="status">
              已显示 {current.entries.length.toLocaleString()} / {current.total.toLocaleString()} 项
            </div>
            {current.entries.length ? (
              <div className="explorer-list" role="list" aria-label="目录内容">
                {current.entries.map((entry) => (
                  <div className={`explorer-entry ${entry.kind}`} role="listitem" key={entry.path}>
                    <button
                      className="explorer-entry-main"
                      disabled={entry.kind === 'file' && !entry.document_id}
                      aria-label={`${entry.kind === 'directory' ? '打开目录' : '查看文档'} ${entry.name}`}
                      onClick={() => {
                        if (entry.kind === 'directory') onNavigate(entry.path);
                        else if (entry.document_id)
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
                      ) : (
                        <FileBadge extension={entry.extension} />
                      )}
                      <span className="explorer-entry-name">
                        <strong>{entry.name}</strong>
                        <small>
                          {entry.kind === 'directory'
                            ? '文件夹'
                            : entry.document_id
                              ? '已索引 · 可阅读正文'
                              : '尚未索引'}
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
