import { useEffect, useState } from 'react';
import { ArrowLeft, ChevronRight, Folder, FolderOpen, LoaderCircle } from 'lucide-react';
import { api, errorText } from './api';
import { Button, Modal, TextInput } from './ui';
interface DirectoryListing {
  path: string;
  parent: string | null;
  directories: { name: string; path: string }[];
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
  const [requestedPath, setRequestedPath] = useState(initialPath);
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState('');
  const [refreshKey, setRefreshKey] = useState(0);
  useEffect(() => {
    const controller = new AbortController();
    setBusy(true);
    setError('');
    api<DirectoryListing>(
      `/browse${requestedPath ? `?path=${encodeURIComponent(requestedPath)}` : ''}`,
      { signal: controller.signal },
    )
      .then((data) => {
        if (controller.signal.aborted) return;
        setListing(data);
        setPath(data.path);
      })
      .catch((error) => {
        if (!controller.signal.aborted) setError(errorText(error));
      })
      .finally(() => {
        if (!controller.signal.aborted) setBusy(false);
      });
    return () => controller.abort();
  }, [requestedPath, refreshKey]);
  return (
    <Modal title="选择资料文件夹" description="浏览后端所在计算机上的目录。" onClose={onClose}>
      <div className="modal-body browser-body">
        <form
          className="browser-location"
          onSubmit={(e) => {
            e.preventDefault();
            if (busy) return;
            setRequestedPath(path);
            setRefreshKey((value) => value + 1);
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
            onClick={() => setRequestedPath(listing.parent!)}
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
        <div className="directory-list">
          {busy ? (
            <div className="directory-loading">
              <LoaderCircle className="spin" size={22} />
              正在读取目录…
            </div>
          ) : !error && listing ? (
            listing.directories.length ? (
              listing.directories.map((directory) => (
                <button key={directory.path} onClick={() => setRequestedPath(directory.path)}>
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
      </div>
      <div className="modal-actions">
        <Button variant="secondary" onClick={onClose}>
          取消
        </Button>
        <Button
          disabled={busy || !listing || path !== listing.path || !!error}
          onClick={() => {
            if (!busy && !error && listing && path === listing.path) onSelect(listing.path);
          }}
        >
          选择当前文件夹
        </Button>
      </div>
    </Modal>
  );
}
