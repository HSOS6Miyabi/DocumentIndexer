import { useRef, useState } from 'react';
import {
  Activity,
  ArrowUpRight,
  Check,
  Clock3,
  Database,
  FileText,
  FolderOpen,
  HardDrive,
  Layers3,
  Plus,
  RefreshCw,
  Trash2,
} from 'lucide-react';
import type { IndexJob, SourceRoot, Status } from './types';
import { api, errorText, post } from './api';
import type { Notify } from './App';
import DirectoryBrowser from './DirectoryBrowser';
import CloudSyncPanel from './CloudSyncPanel';
import {
  Button,
  EmptyState,
  Field,
  IconButton,
  Modal,
  PageHeader,
  Switch,
  TextInput,
  formatDate,
  statusLabel,
} from './ui';
export default function LibraryView({
  roots,
  jobs,
  status,
  onBrowse,
  refresh,
  notify,
}: {
  roots: SourceRoot[];
  jobs: IndexJob[];
  status: Status;
  onBrowse: (root: SourceRoot) => void;
  refresh: () => Promise<void>;
  notify: Notify;
}) {
  const [adding, setAdding] = useState(false);
  const [browsing, setBrowsing] = useState(false);
  const [path, setPath] = useState('');
  const [name, setName] = useState('');
  const [watch, setWatch] = useState(true);
  const [busy, setBusy] = useState(false);
  const mutationPending = useRef(false);
  const [error, setError] = useState('');
  const [deleting, setDeleting] = useState<SourceRoot | null>(null);
  const [pending, setPending] = useState<string[]>([]);
  async function addRoot() {
    if (mutationPending.current) return;
    if (!path.trim()) {
      setError('请输入文件夹路径。');
      return;
    }
    mutationPending.current = true;
    setBusy(true);
    setError('');
    try {
      await post<SourceRoot>('/roots', {
        path,
        name: name.trim() || undefined,
        watch,
      });
      setAdding(false);
      setPath('');
      setName('');
      setWatch(true);
      await refresh();
      notify('已添加文件夹，正在建立索引');
    } catch (error) {
      setError(errorText(error));
    } finally {
      mutationPending.current = false;
      setBusy(false);
    }
  }
  async function action(id: string, task: () => Promise<unknown>, message?: string) {
    setPending((ids) => [...ids, id]);
    try {
      await task();
      await refresh();
      if (message) notify(message);
    } catch (error) {
      notify(errorText(error), 'error');
    } finally {
      setPending((ids) => ids.filter((item) => item !== id));
    }
  }
  async function removeRoot() {
    if (!deleting || mutationPending.current) return;
    mutationPending.current = true;
    setBusy(true);
    setError('');
    try {
      await api(`/roots/${encodeURIComponent(deleting.id)}`, { method: 'DELETE' });
      setDeleting(null);
      await refresh();
      notify('资料库已移除');
    } catch (error) {
      setError(errorText(error));
    } finally {
      mutationPending.current = false;
      setBusy(false);
    }
  }
  const stats = [
    { icon: FileText, title: '已索引文件', value: status.documents, unit: '个文件' },
    { icon: Layers3, title: '文本片段', value: status.chunks, unit: '个片段' },
    {
      icon: Database,
      title: '已生成向量',
      value: status.embedded_chunks,
      unit: status.embedding_running
        ? `正在生成 · 剩余 ${status.embedding_pending || 0}`
        : '个片段',
    },
    {
      icon: Activity,
      title: '变更监听',
      value: status.watcher_running ? '运行中' : '未运行',
      unit: status.indexing ? '正在更新索引' : `${status.queue_depth} 个待处理任务`,
    },
  ];
  return (
    <div className="page-scroll">
      <div className="page-content library-page">
        <PageHeader
          eyebrow="YOUR KNOWLEDGE, ORGANIZED"
          title="资料库"
          description="连接文件夹，让每一份资料都能被找到。"
          action={
            <Button
              onClick={() => {
                setAdding(true);
                setError('');
              }}
            >
              <Plus size={17} />
              添加文件夹
            </Button>
          }
        />
        <CloudSyncPanel />
        <div className="stats-grid">
          {stats.map((stat) => (
            <div className="stat-card" key={stat.title}>
              <span>
                <stat.icon size={17} />
                {stat.title}
              </span>
              <strong>
                {typeof stat.value === 'number' ? stat.value.toLocaleString() : stat.value}
              </strong>
              <small>{stat.unit}</small>
            </div>
          ))}
        </div>
        <div className="section-heading">
          <h2>
            已连接的文件夹<span>{roots.length}</span>
          </h2>
          <span>
            <HardDrive size={14} />
            原始文件保持原位
          </span>
        </div>
        {roots.length ? (
          <div className="root-list">
            {roots.map((root) => (
              <div className="root-card" key={root.id}>
                <div className="root-main">
                  <div className="folder-icon">
                    <FolderOpen size={25} strokeWidth={1.5} />
                  </div>
                  <div className="root-info">
                    <h3>
                      {root.name}
                      <span className={`status-badge ${root.error ? 'warning' : ''}`}>
                        <span />
                        {statusLabel(root.status)}
                      </span>
                    </h3>
                    <p title={root.path}>{root.path}</p>
                    <div>
                      <span>{root.file_count.toLocaleString()} 个文件</span>
                      <span>最近扫描：{formatDate(root.last_scan)}</span>
                    </div>
                  </div>
                  <div className="root-controls">
                    <label className="watch-control">
                      <Switch
                        checked={root.watch}
                        label={`监听 ${root.name}`}
                        disabled={pending.includes(root.id)}
                        onChange={(watch) =>
                          void action(root.id, () =>
                            api(`/roots/${encodeURIComponent(root.id)}`, {
                              method: 'PATCH',
                              body: JSON.stringify({ watch }),
                            }),
                          )
                        }
                      />
                      <span>监听变更</span>
                    </label>
                    <IconButton
                      label={`扫描 ${root.name}`}
                      disabled={pending.includes(root.id)}
                      onClick={() =>
                        void action(
                          root.id,
                          () => post(`/roots/${encodeURIComponent(root.id)}/scan`),
                          '扫描任务已开始',
                        )
                      }
                    >
                      <RefreshCw size={17} className={pending.includes(root.id) ? 'spin' : ''} />
                    </IconButton>
                    <IconButton label={`移除 ${root.name}`} onClick={() => {
                      setError('');
                      setDeleting(root);
                    }}>
                      <Trash2 size={16} />
                    </IconButton>
                  </div>
                </div>
                <div className="root-browse-actions">
                  <button
                    className="text-button"
                    aria-label={`浏览目录 ${root.name}`}
                    onClick={() => onBrowse(root)}
                  >
                    <FolderOpen size={15} />
                    浏览目录
                    <ArrowUpRight size={14} />
                  </button>
                </div>
                {root.error && (
                  <div className="root-error" role="status">
                    {root.error}
                  </div>
                )}
              </div>
            ))}
          </div>
        ) : (
          <div className="empty-library">
            <EmptyState
              icon={<FolderOpen size={32} />}
              title="从一个文件夹开始"
              action={
                <Button
                  variant="secondary"
                  onClick={() => {
                    setAdding(true);
                    setError('');
                  }}
                >
                  <Plus size={16} />
                  添加第一个文件夹
                </Button>
              }
            >
              选择文档所在的目录，自动索引其中的文件。
              <br />
              文件新增、修改或删除后，索引会自动更新。
            </EmptyState>
          </div>
        )}
        <div className="library-info">
          <div>
            <Check size={16} />
            <span>中文全文检索</span>
          </div>
          <div>
            <RefreshCw size={16} />
            <span>变更自动同步</span>
          </div>
          <div>
            <ArrowUpRight size={16} />
            <span>文本与 Office 文档解析</span>
          </div>
        </div>
        <div className="section-heading jobs-heading">
          <h2>索引任务</h2>
          <button className="text-button" onClick={() => void refresh()}>
            <RefreshCw size={13} />
            刷新
          </button>
        </div>
        {jobs.length ? (
          <div className="jobs-list">
            {jobs.slice(0, 15).map((job) => (
              <div className="job-card" key={job.id}>
                <div className="job-top">
                  <div>
                    <span
                      className={`job-state ${job.status === 'running' ? 'running' : job.errors.length ? 'warning' : ''}`}
                    >
                      {job.status === 'running' ? (
                        <RefreshCw size={15} className="spin" />
                      ) : job.errors.length ? (
                        <Clock3 size={15} />
                      ) : (
                        <Check size={15} />
                      )}
                    </span>
                    <strong>
                      {roots.find((root) => root.id === job.root_id)?.name || '索引任务'}
                    </strong>
                    <span className="muted">{statusLabel(job.status)}</span>
                  </div>
                  <time>{formatDate(job.started_at)}</time>
                </div>
                <div className="job-stats">
                  <span>扫描 {job.scanned}</span>
                  <span>更新 {job.indexed}</span>
                  <span>删除 {job.removed}</span>
                  <span>跳过 {job.skipped}</span>
                </div>
                {job.status === 'running' && (
                  <div className="indeterminate-progress">
                    <span />
                  </div>
                )}
                {job.errors.length > 0 && (
                  <details className="job-errors">
                    <summary>{job.errors.length} 项需要处理</summary>
                    <ul>
                      {job.errors.map((message, index) => (
                        <li key={index}>{message}</li>
                      ))}
                    </ul>
                  </details>
                )}
              </div>
            ))}
          </div>
        ) : (
          <div className="jobs-empty">
            <Clock3 size={18} />
            <span>开始索引后，任务进度会显示在这里。</span>
          </div>
        )}
      </div>
      {adding && !browsing && (
        <Modal
          title="添加资料文件夹"
          description="输入后端所在计算机上的目录路径，包括已挂载的网络目录。"
          onClose={() => {
            if (!mutationPending.current) setAdding(false);
          }}
        >
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void addRoot();
            }}
          >
            <fieldset className="modal-body" disabled={busy}>
              <Field
                label="文件夹路径"
                hint="例如 C:\Users\你的用户名\Documents 或 /home/user/Documents"
              >
                <TextInput
                  autoFocus
                  required
                  aria-label="文件夹路径"
                  placeholder="输入完整文件夹路径"
                  value={path}
                  onChange={(e) => setPath(e.target.value)}
                />
                <button
                  type="button"
                  className="text-button browse-link"
                  onClick={() => setBrowsing(true)}
                >
                  <FolderOpen size={14} />
                  浏览服务器目录
                </button>
              </Field>
              <Field label="显示名称" hint="留空时使用文件夹名称">
                <TextInput
                  aria-label="资料库名称"
                  placeholder="例如：研究资料"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                />
              </Field>
              <div className="setting-row">
                <div>
                  <strong>自动监听文件变更</strong>
                  <p>新增、修改、重命名和删除文件后自动更新索引。</p>
                </div>
                <Switch checked={watch} label="自动监听文件变更" onChange={setWatch} />
              </div>
              {error && (
                <p className="inline-error" role="alert">
                  {error}
                </p>
              )}
            </fieldset>
            <div className="modal-actions">
              <Button
                type="button"
                variant="secondary"
                disabled={busy}
                onClick={() => setAdding(false)}
              >
                取消
              </Button>
              <Button type="submit" busy={busy}>
                添加并建立索引
                <ArrowUpRight size={15} />
              </Button>
            </div>
          </form>
        </Modal>
      )}
      {deleting && (
        <Modal
          title="移除这个资料库？"
          description="将删除这个目录的索引和向量，原始文件会继续保留。"
          onClose={() => {
            if (!mutationPending.current) setDeleting(null);
          }}
        >
          <div className="modal-body">
            <p className="delete-name">{deleting.name}</p>
            <p className="source-path">{deleting.path}</p>
            {error && <p className="inline-error" role="alert">{error}</p>}
          </div>
          <div className="modal-actions">
            <Button variant="secondary" disabled={busy} onClick={() => setDeleting(null)}>
              取消
            </Button>
            <Button variant="danger" busy={busy} onClick={() => void removeRoot()}>
              移除资料库
            </Button>
          </div>
        </Modal>
      )}
      {browsing && (
        <DirectoryBrowser
          initialPath={path}
          onClose={() => setBrowsing(false)}
          onSelect={(selected) => {
            setPath(selected);
            setBrowsing(false);
          }}
        />
      )}
    </div>
  );
}
