import { useEffect, useState } from 'react';
import { ArchiveRestore, Download, RefreshCw } from 'lucide-react';
import { api, authHeaders, errorText, saveDownload } from './api';
import { Button } from './ui';

interface RecoveryEntry {
  id: string;
  original_path: string;
  original_name: string;
  size: number;
  created_at: string | null;
}

interface RecoveryListing {
  entries: RecoveryEntry[];
  unreadable: number;
}

function formatSize(bytes: number): string {
  if (bytes < 1024) return bytes + ' B';
  if (bytes < 1024 ** 2) return (bytes / 1024).toFixed(1) + ' KiB';
  if (bytes < 1024 ** 3) return (bytes / 1024 ** 2).toFixed(1) + ' MiB';
  if (bytes < 1024 ** 4) return (bytes / 1024 ** 3).toFixed(1) + ' GiB';
  return (bytes / 1024 ** 4).toFixed(1) + ' TiB';
}

export default function RecoveryPanel() {
  const [listing, setListing] = useState<RecoveryListing | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [refresh, setRefresh] = useState(0);
  const [downloading, setDownloading] = useState<string | null>(null);

  useEffect(() => {
    const request = new AbortController();
    setLoading(true);
    setListing(null);
    setError('');
    api<RecoveryListing>('/recovery', { signal: request.signal })
      .then((value) => { if (!request.signal.aborted) setListing(value); })
      .catch((error) => { if (!request.signal.aborted) setError(errorText(error)); })
      .finally(() => { if (!request.signal.aborted) setLoading(false); });
    return () => request.abort();
  }, [refresh]);

  async function download(entry: RecoveryEntry) {
    setDownloading(entry.id);
    setError('');
    try {
      await saveDownload(entry.original_name, () => fetch(
        '/api/recovery/' + encodeURIComponent(entry.id),
        { headers: authHeaders() },
      ), () => api<{ id: string }>('/recovery/' + encodeURIComponent(entry.id) + '/download-ticket', { method: 'POST' }));
    } catch (error) {
      setError(errorText(error));
    } finally {
      setDownloading(null);
    }
  }

  return (
    <section className="settings-section" aria-label="异常写入恢复备份">
      <h2><ArchiveRestore size={18} />异常写入恢复备份</h2>
      <p>查看硬链接文件写入中断后保留的原始内容。下载前校验备份完整性，下载操作不会修改原文件或删除备份。</p>
      <div className="setting-row recovery-toolbar">
        <div>
          <strong>{loading ? '正在读取备份…' : listing ? listing.entries.length + ' 份恢复备份' : '备份列表不可用'}</strong>
          <p>请确认下载的内容后，再决定如何恢复原文件。</p>
        </div>
        <Button variant="secondary" disabled={loading || downloading !== null} onClick={() => setRefresh((value) => value + 1)}>
          <RefreshCw size={16} />刷新备份
        </Button>
      </div>
      {error && <p className="error-card" role="alert">{error}</p>}
      {!loading && listing?.unreadable ? (
        <p role="status">有 {listing.unreadable} 个备份目录无法读取，已保留供管理员检查。</p>
      ) : null}
      {!loading && listing?.entries.length === 0 && <p role="status">没有可下载的恢复备份。</p>}
      <div className="recovery-list">
        {listing?.entries.map((entry) => (
          <div className="recovery-entry" key={entry.id}>
            <div className="recovery-info">
              <strong>{entry.original_name}</strong>
              <span>{entry.original_path}</span>
              <small>{formatSize(entry.size)}{entry.created_at ? ' · ' + new Date(entry.created_at).toLocaleString() : ''}</small>
            </div>
            <Button
              variant="secondary"
              busy={downloading === entry.id}
              disabled={loading || downloading !== null}
              aria-label={'下载备份 ' + entry.original_name}
              onClick={() => void download(entry)}
            >
              <Download size={16} />下载备份
            </Button>
          </div>
        ))}
      </div>
    </section>
  );
}
