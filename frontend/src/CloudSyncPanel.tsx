import { useEffect, useState } from 'react';
import { api, errorText, post } from './api';
import { Button } from './ui';

interface Status {
  configured: boolean;
  running: boolean;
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
  async function sync() {
    setBusy(true);
    setMessage('');
    try {
      await post('/cloud/sync');
      setMessage('已请求立即同步');
    } catch (error) {
      setMessage(errorText(error));
    } finally {
      setBusy(false);
    }
  }
  return (
    <section className="cloud-sync-panel root-card" aria-label="CloudSync">
      <div><strong>CloudSync 文件同步</strong><p>{status.server}</p>
        <p role="status">{status.running ? '同步客户端正在运行' : '同步客户端已停止'}{message && ' · ' + message}</p></div>
      <Button variant="secondary" disabled={!status.running} busy={busy} onClick={() => void sync()}>立即同步</Button>
    </section>
  );
}
