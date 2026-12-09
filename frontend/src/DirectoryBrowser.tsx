import { useEffect, useState } from 'react';
import { ArrowLeft, ChevronRight, Folder, FolderOpen, LoaderCircle } from 'lucide-react';
import { api, errorText } from './api';
import { Button, Modal, TextInput } from './ui';

interface DirectoryListing {
  path: string;
  parent: string | null;
  directories: { name: string; path: string }[];
  next_offset?: number | null;
}

export default function DirectoryBrowser({
  initialPath,
  onClose,
  onSelect,
}: {
  initialPath: string;
  onClose: () => void;
  onSelect: (path: string) => void;
}) {
  const [listing, setListing] = useState<DirectoryListing | null>(null);
  const [path, setPath] = useState(initialPath);
  const [request, setRequest] = useState({ path: initialPath, offset: 0 });
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState('');
  const nextOffset = listing?.next_offset;
  const retryMore = request.offset > 0 && !!error;

  useEffect(() => {
    const controller = new AbortController();
    const query = new URLSearchParams({ offset: String(request.offset), limit: '200' });
    if (request.path) query.set('path', request.path);
    api<DirectoryListing>('/browse?' + query, { signal: controller.signal })
      .then((data) => {
        if (controller.signal.aborted) return;
        if (request.offset === 0) {
          setListing(data);
          setPath(data.path);
        } else {
          if (data.path !== request.path) throw new Error('目录已变化，请重新浏览。');
          setListing((previous) => {
            if (!previous || previous.path !== data.path) return data;
            const directories = new Map(previous.directories.map((entry) => [entry.path, entry]));
            for (const entry of data.directories) directories.set(entry.path, entry);
            return { ...data, directories: [...directories.values()] };
          });
        }
      })
      .catch((error) => {
        if (!controller.signal.aborted) setError(errorText(error));
      })
      .finally(() => {
        if (!controller.signal.aborted) setBusy(false);
      });
    return () => controller.abort();
  }, [request]);

  function browse(nextPath: string) {
    setBusy(true);
    setError('');
    setListing(null);
    setRequest({ path: nextPath, offset: 0 });
  }

  function loadMore() {
    const offset = retryMore ? request.offset : nextOffset;
    if (!listing || busy || offset == null) return;
    setBusy(true);
    setError('');
    setRequest({ path: listing.path, offset });
  }

  return (
    <Modal title="选择资料文件夹" description="浏览后端所在计算机上的目录。" onClose={onClose}>
      <div className="modal-body browser-body">
        <form
          className="browser-location"
          onSubmit={(e) => {
            e.preventDefault();
            if (!busy) browse(path);
          }}
        >
          <TextInput
            aria-label="浏览目录路径"
            value={path}
            disabled={busy}
            onChange={(e) => setPath(e.target.value)}
            placeholder="输入目录路径"
          />
          <Button type="submit" variant="secondary" disabled={busy}>
            前往
          </Button>
        </form>
        {listing?.parent && (
          <button
            className="browser-parent"
            disabled={busy}
            onClick={() => browse(listing.parent!)}
          >
            <ArrowLeft size={14} />
            上一级
          </button>
        )}
        {error && (
          <p className="inline-error" role="alert">
            {error}
          </p>
        )}
        <div className="directory-list" aria-busy={busy}>
          {busy && !listing ? (
            <div className="directory-loading">
              <LoaderCircle className="spin" size={22} />
              正在读取目录…
            </div>
          ) : listing ? (
            listing.directories.length ? (
              listing.directories.map((directory) => (
                <button key={directory.path} disabled={busy} onClick={() => browse(directory.path)}>
                  <Folder size={17} />
                  <span>{directory.name}</span>
                  <ChevronRight size={15} />
                </button>
              ))
            ) : (
              <div className="directory-empty">
                <FolderOpen size={28} />
                <span>这个目录没有子文件夹</span>
              </div>
            )
          ) : null}
        </div>
        {listing && (nextOffset != null || retryMore) && (
          <div className="directory-pagination">
            <Button type="button" variant="secondary" busy={busy} onClick={loadMore}>
              {retryMore ? '重试加载子文件夹' : '加载更多子文件夹'}
            </Button>
          </div>
        )}
      </div>
      <div className="modal-actions">
        <Button variant="secondary" onClick={onClose}>
          取消
        </Button>
        <Button
          disabled={busy || !listing || path !== listing.path}
          onClick={() => {
            if (!busy && listing && path === listing.path) onSelect(listing.path);
          }}
        >
          选择当前文件夹
        </Button>
      </div>
    </Modal>
  );
}
