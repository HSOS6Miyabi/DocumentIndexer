import { useEffect, useState } from 'react';
import { api, errorText, post } from './api';
import { Button } from './ui';

interface Status {
  configured: boolean;
  running: boolean;
  paused?: boolean;
  mode?: 'client' | 'server';
  shared_memory?: boolean;
  ipc?: { shared_responses: number; shared_bytes: number; inline_responses: number; inline_bytes: number };
  root_id?: string;
  server?: string;
}

export default function CloudSyncPanel() {
  const [status, setStatus] = useState<Status | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');
  useEffect(() => {
    const controller = new AbortController();
    const refresh = () => api<Status>('/cloud/status', { signal: controller.signal })
      .then((value) => { if (!controller.signal.aborted) setStatus(value); })
      .catch(() => {});
    void refresh();
    const timer = window.setInterval(() => void refresh(), 5000);
    return () => { controller.abort(); window.clearInterval(timer); };
  }, []);
  if (!status?.configured) return null;
  if (status.mode === 'server') {
    return (
      <section className="cloud-sync-panel root-card" aria-label="CloudSync">
        <div><strong>CloudSync 同步服务</strong><p>{status.server}</p>
          <p role="status">{status.running ? '同步服务进程正在运行' : '同步服务进程已停止'} · {status.shared_memory ? '匿名管道与共享内存' : '匿名管道通信'}</p>
          {status.shared_memory && status.ipc && <p>共享内存传输：{status.ipc.shared_responses.toLocaleString()} 次，{(status.ipc.shared_bytes / (1024 * 1024)).toFixed(2)} MiB</p>}</div>
      </section>
    );
  }
  async function sync(pause?: boolean) {
    setBusy(true);
    setMessage('');
    try {
      if (pause !== undefined) {
        await post('/cloud/pause', { paused: pause });
        setStatus((current) => current ? { ...current, paused: pause } : current);
        setMessage(pause ? '已请求暂停同步' : '已请求恢复同步');
      } else {
        await post('/cloud/sync');
        setMessage('已请求立即同步');
      }
    } catch (error) {
      setMessage(errorText(error));
    } finally {
      setBusy(false);
    }
  }
  return (
    <section className="cloud-sync-panel root-card" aria-label="CloudSync">
      <div><strong>CloudSync 文件同步</strong><p>{status.server}</p>
        <p role="status">{status.running ? status.paused ? '同步已暂停' : '同步客户端正在运行' : '同步客户端已停止'}{message && ' · ' + message}</p></div>
      <div className="file-actions">
        <Button variant="secondary" disabled={!status.running || status.paused} busy={busy} onClick={() => void sync()}>立即同步</Button>
        <Button variant="secondary" disabled={!status.running} busy={busy} onClick={() => void sync(!status.paused)}>{status.paused ? '恢复同步' : '暂停同步'}</Button>
      </div>
    </section>
  );
}
