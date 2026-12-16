import { useEffect, useRef, useState } from 'react';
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
import type { IndexJob, SourceRoot, Status, SynologyLocalConnection, SynologyShare, SynologySource } from './types';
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
  Select,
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
  const [synologySources, setSynologySources] = useState<SynologySource[]>([]);
  const [synologyAdding, setSynologyAdding] = useState(false);
  const [synologyHost, setSynologyHost] = useState('');
  const [synologyPort, setSynologyPort] = useState('6690');
  const [synologyUsername, setSynologyUsername] = useState('');
  const [synologyPassword, setSynologyPassword] = useState('');
  const [synologySession, setSynologySession] = useState('');
  const [synologyRestoreId, setSynologyRestoreId] = useState('');
  const [synologyOtp, setSynologyOtp] = useState('');
  const [synologyInsecureTls, setSynologyInsecureTls] = useState(false);
  const [synologyShares, setSynologyShares] = useState<SynologyShare[]>([]);
  const [synologyViewId, setSynologyViewId] = useState('');
  const [synologyRemotePath, setSynologyRemotePath] = useState('/');
  const [synologyLocalPath, setSynologyLocalPath] = useState('');
  const [synologyName, setSynologyName] = useState('');
  const [synologyTesting, setSynologyTesting] = useState(false);
  const [synologyLocalConnections, setSynologyLocalConnections] = useState<SynologyLocalConnection[]>([]);
  const [synologyLocalConnectionId, setSynologyLocalConnectionId] = useState('');

  async function loadSynologySources() {
    try {
      setSynologySources(await api<SynologySource[]>('/synology/sources'));
    } catch {
      setSynologySources([]);
    }
  }

  useEffect(() => {
    let active = true;
    void api<SynologySource[]>('/synology/sources')
      .then((sources) => {
        if (active) setSynologySources(sources);
      })
      .catch(() => {
        if (active) setSynologySources([]);
      });
    return () => {
      active = false;
    };
  }, []);

  function invalidateSynologyShares() {
    setSynologyShares([]);
    setSynologyViewId('');
  }

  async function loadSynologyLocalConnections() {
    setError('');
    try {
      const connections = await api<SynologyLocalConnection[]>('/synology/local-connections');
      setSynologyLocalConnections(connections);
      setSynologyLocalConnectionId(connections[0]?.id || '');
      if (connections.length === 0) setError('本机 Synology Drive Client 中没有可复用的登录会话。');
    } catch (error) {
      setError(errorText(error));
    }
  }

  function useSynologyLocalConnection() {
    const connection = synologyLocalConnections.find((item) => item.id === synologyLocalConnectionId);
    if (!connection) return;
    setSynologyHost(connection.host);
    setSynologyPort(String(connection.port));
    setSynologyUsername('');
    setSynologyPassword('');
    setSynologySession(connection.session);
    setSynologyRestoreId(connection.restore_id);
    setSynologyInsecureTls(connection.insecure_tls);
    setSynologyLocalConnections([]);
    setSynologyLocalConnectionId('');
    invalidateSynologyShares();
    notify('已读取 Synology Drive Client 登录会话。');
  }

  function synologyConnection() {
    const sessionMode = !!(synologySession.trim() || synologyRestoreId.trim());
    return {
      host: synologyHost.trim(),
      port: Number(synologyPort) || 6690,
      username: sessionMode ? undefined : synologyUsername.trim(),
      password: sessionMode ? undefined : synologyPassword,
      session: sessionMode ? synologySession.trim() : undefined,
      restore_id: sessionMode ? synologyRestoreId.trim() : undefined,
      otp: synologyOtp.trim() || undefined,
      insecure_tls: synologyInsecureTls,
    };
  }

  async function testSynology() {
    if (synologyTesting) return;
    setSynologyTesting(true);
    setError('');
    try {
      const shares = await post<SynologyShare[]>('/synology/shares', synologyConnection());
      setSynologyShares(shares);
      const available = shares.find((share) => share.can_download && share.can_sync);
      setSynologyViewId(available ? String(available.view_id) : '');
      if (!available) setError('当前账号没有可同步的共享文件夹。');
      else notify(`已连接 Synology Drive，共发现 ${shares.length} 个共享文件夹。`);
    } catch (error) {
      setError(errorText(error));
    } finally {
      setSynologyTesting(false);
    }
  }

  async function syncSynology(source: SynologySource, initialOtp?: string) {
    let otp: string | undefined = initialOtp;
    if (source.requires_otp && !otp) {
      const value = window.prompt(`同步“${source.name}”需要新的两步验证代码。`);
      if (value == null) return;
      otp = value.trim();
      if (!otp) {
        notify('请输入两步验证代码。', 'error');
        return;
      }
    }
    setPending((ids) => [...ids, source.id]);
    try {
      const report = await post<{ downloaded: number; skipped: number; moved: number; removed: number; warnings: string[] }>(
        `/synology/sources/${encodeURIComponent(source.id)}/sync`,
        { otp },
      );
      await refresh();
      await loadSynologySources();
      const warningSummary = report.warnings.length
        ? `需要处理 ${report.warnings.length} 项：${report.warnings.slice(0, 3).join('；')}${report.warnings.length > 3 ? '；其余项目请查看同步日志' : ''}`
        : '';
      notify(`Synology Drive 同步完成：下载 ${report.downloaded} 个，跳过 ${report.skipped} 个，移动 ${report.moved} 个，删除 ${report.removed} 个。${warningSummary}`);
    } catch (error) {
      notify(errorText(error), 'error');
    } finally {
      setPending((ids) => ids.filter((item) => item !== source.id));
    }
  }

  async function removeSynology(source: SynologySource) {
    if (!window.confirm(`移除 Synology Drive 资料库“${source.name}”？本地缓存文件会保留。`)) return;
    setPending((ids) => [...ids, source.id]);
    try {
      await api(`/synology/sources/${encodeURIComponent(source.id)}`, { method: 'DELETE' });
      await refresh();
      await loadSynologySources();
      notify('Synology Drive 资料库已移除，本地缓存文件仍然保留。');
    } catch (error) {
      notify(errorText(error), 'error');
    } finally {
      setPending((ids) => ids.filter((item) => item !== source.id));
    }
  }

  async function addSynology() {
    if (mutationPending.current) return;
    if (!synologyShares.some((share) => String(share.view_id) === synologyViewId && share.can_download && share.can_sync)) {
      setError('请先连接 NAS 并选择有同步权限的共享文件夹。');
      return;
    }
    if (!synologyLocalPath.trim()) {
      setError('请输入本地缓存目录的绝对路径。');
      return;
    }
    mutationPending.current = true;
    setBusy(true);
    setError('');
    try {
      const source = await post<SynologySource>('/synology/sources', {
        ...synologyConnection(),
        view_id: Number(synologyViewId),
        remote_path: synologyRemotePath.trim() || '/',
        local_path: synologyLocalPath.trim(),
        name: synologyName.trim() || synologyShares.find((share) => String(share.view_id) === synologyViewId)?.name,
      });
      setSynologyAdding(false);
      await refresh();
      await loadSynologySources();
      notify(`已添加 Synology Drive 资料库“${source.name}”，开始首次同步。`);
      const initialOtp = synologyOtp.trim() || undefined;
      setSynologyPassword('');
      setSynologySession('');
      setSynologyRestoreId('');
      setSynologyOtp('');
      setSynologyLocalConnections([]);
      setSynologyLocalConnectionId('');
      void syncSynology(source, initialOtp);
    } catch (error) {
      setError(errorText(error));
    } finally {
      mutationPending.current = false;
      setBusy(false);
    }
  }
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
            <div className="library-header-actions" style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
              <Button
                variant="secondary"
                onClick={() => {
                  setSynologyAdding(true);
                  setError('');
                }}
              >
                <HardDrive size={16} />
                连接 Synology Drive
              </Button>
              <Button
                onClick={() => {
                  setAdding(true);
                  setError('');
                }}
              >
                <Plus size={17} />
                添加文件夹
              </Button>
            </div>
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
                      {root.read_only && <span className="source-mode-badge">Synology Drive · 只读</span>}
                    </h3>
                    <p title={root.path}>{root.path}</p>
                    {root.read_only && synologySources.find((source) => source.root_id === root.id) && (
                      <p className="source-path">
                        {synologySources.find((source) => source.root_id === root.id)!.host}
                        {' · '}
                        {synologySources.find((source) => source.root_id === root.id)!.share_name}
                        {' · '}
                        {synologySources.find((source) => source.root_id === root.id)!.remote_path}
                      </p>
                    )}
                    <div>
                      <span>{root.file_count.toLocaleString()} 个文件</span>
                      <span>最近扫描：{formatDate(root.last_scan)}</span>
                    </div>
                  </div>
                  <div className="root-controls">
                    {root.read_only ? (
                      <>
                        <span className="read-only-source-label">Synology Drive · 只读</span>
                        {synologySources.find((source) => source.root_id === root.id) && (
                          <>
                            <IconButton
                              label={`同步 ${root.name}`}
                              disabled={pending.includes(synologySources.find((source) => source.root_id === root.id)!.id)}
                              onClick={() => {
                                const source = synologySources.find((item) => item.root_id === root.id);
                                if (source) void syncSynology(source);
                              }}
                            >
                              <RefreshCw size={17} className={pending.includes(synologySources.find((source) => source.root_id === root.id)!.id) ? 'spin' : ''} />
                            </IconButton>
                            <IconButton
                              label={`移除 ${root.name}`}
                              disabled={pending.includes(synologySources.find((source) => source.root_id === root.id)!.id)}
                              onClick={() => {
                                const source = synologySources.find((item) => item.root_id === root.id);
                                if (source) void removeSynology(source);
                              }}
                            >
                              <Trash2 size={16} />
                            </IconButton>
                          </>
                        )}
                      </>
                    ) : (
                      <>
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
                      </>
                    )}
                  </div>
                </div>
                <div className="root-browse-actions">
                  <button
                    className="text-button"
                    aria-label={`浏览目录 ${root.name}`}
                    onClick={() => onBrowse(root)}
                  >
                    <FolderOpen size={15} />
                    {root.read_only ? '浏览只读缓存' : '浏览目录'}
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
      {synologyAdding && (
        <Modal
          title="连接 Synology Drive"
          description="使用 Synology Drive Client 同步协议读取 NAS 文件，并在本机建立只读索引缓存。"
          onClose={() => {
            if (!mutationPending.current) {
              setSynologyAdding(false);
              setSynologyPassword('');
              setSynologySession('');
              setSynologyRestoreId('');
              setSynologyOtp('');
              setSynologyLocalConnections([]);
              setSynologyLocalConnectionId('');
            }
          }}
        >
          <form
            onSubmit={(event) => {
              event.preventDefault();
              void addSynology();
            }}
          >
            <fieldset className="modal-body" disabled={busy}>
              <Field label="NAS 地址" hint="填写主机名或 IP 地址，例如 nas.example.com">
                <TextInput
                  required
                  aria-label="Synology NAS 地址"
                  placeholder="192.168.1.10"
                  value={synologyHost}
                  onChange={(event) => { setSynologyHost(event.target.value); invalidateSynologyShares(); }}
                />
              </Field>
              <Field label="Synology Drive 端口">
                <TextInput
                  required
                  type="number"
                  min="1"
                  max="65535"
                  aria-label="Synology Drive 端口"
                  value={synologyPort}
                  onChange={(event) => { setSynologyPort(event.target.value); invalidateSynologyShares(); }}
                />
              </Field>
              <Field label="用户名">
                <TextInput
                  aria-label="Synology 用户名"
                  autoComplete="username"
                  value={synologyUsername}
                  onChange={(event) => { setSynologyUsername(event.target.value); invalidateSynologyShares(); }}
                />
              </Field>
              <Field label="密码">
                <TextInput
                  aria-label="Synology 密码"
                  type="password"
                  autoComplete="current-password"
                  value={synologyPassword}
                  onChange={(event) => { setSynologyPassword(event.target.value); invalidateSynologyShares(); }}
                />
              </Field>
              <details className="advanced-settings">
                <summary>使用 Synology Drive Client 会话凭据</summary>
                <p>仅以只读方式读取客户端 sys.sqlite，不会修改 Synology Drive Client 的配置。</p>
                <div className="synology-share-actions">
                  <Button
                    type="button"
                    variant="secondary"
                    onClick={() => void loadSynologyLocalConnections()}
                  >
                    读取本机客户端登录会话
                  </Button>
                </div>
                {synologyLocalConnections.length > 0 && (
                  <>
                    <Field label="本机客户端连接">
                      <Select
                        label="Synology Drive Client 连接"
                        value={synologyLocalConnectionId}
                        onChange={setSynologyLocalConnectionId}
                      >
                        {synologyLocalConnections.map((connection) => (
                          <option key={connection.id} value={connection.id}>
                            {connection.host}:{connection.port}
                          </option>
                        ))}
                      </Select>
                    </Field>
                    <Button
                      type="button"
                      variant="secondary"
                      onClick={useSynologyLocalConnection}
                    >
                      使用所选登录会话
                    </Button>
                  </>
                )}
                <Field label="Session">
                  <TextInput
                    aria-label="Synology Session"
                    value={synologySession}
                    onChange={(event) => { setSynologySession(event.target.value); invalidateSynologyShares(); }}
                  />
                </Field>
                <Field label="Restore ID">
                  <TextInput
                    aria-label="Synology Restore ID"
                    value={synologyRestoreId}
                    onChange={(event) => { setSynologyRestoreId(event.target.value); invalidateSynologyShares(); }}
                  />
                </Field>
              </details>
              <Field label="两步验证代码" hint="启用两步验证时填写。后续每次同步都需要输入新的验证码。">
                <TextInput
                  aria-label="Synology 两步验证代码"
                  inputMode="numeric"
                  autoComplete="one-time-code"
                  value={synologyOtp}
                  onChange={(event) => setSynologyOtp(event.target.value)}
                />
              </Field>
              <div className="setting-row">
                <div>
                  <strong>接受 NAS 自签名证书</strong>
                  <p>仅在 NAS 使用自签名 TLS 证书且系统无法信任时启用。</p>
                </div>
                <Switch
                  checked={synologyInsecureTls}
                  label="接受 NAS 自签名证书"
                  onChange={(value) => { setSynologyInsecureTls(value); invalidateSynologyShares(); }}
                />
              </div>
              <div className="synology-share-actions">
                <Button
                  type="button"
                  variant="secondary"
                  busy={synologyTesting}
                  disabled={synologyTesting}
                  onClick={() => void testSynology()}
                >
                  获取共享文件夹
                </Button>
              </div>
              {synologyShares.length > 0 && (
                <Field label="共享文件夹">
                  <Select
                    label="Synology 共享文件夹"
                    value={synologyViewId}
                    onChange={setSynologyViewId}
                  >
                    <option value="">选择共享文件夹</option>
                    {synologyShares.map((share) => (
                      <option
                        key={share.view_id}
                        value={String(share.view_id)}
                        disabled={!share.can_download || !share.can_sync}
                      >
                        {share.name}{share.can_download && share.can_sync ? '' : '（无同步权限）'}
                      </option>
                    ))}
                  </Select>
                </Field>
              )}
              <Field label="NAS 目录路径" hint="填写共享文件夹内的路径，/ 表示整个共享文件夹。">
                <TextInput
                  aria-label="Synology 远程目录"
                  value={synologyRemotePath}
                  onChange={(event) => setSynologyRemotePath(event.target.value)}
                />
              </Field>
              <Field label="本地缓存目录" hint="必须填写后端计算机上的绝对路径，目录需要为空。">
                <TextInput
                  required
                  aria-label="Synology 本地缓存目录"
                  placeholder="例如 /data/synology/research"
                  value={synologyLocalPath}
                  onChange={(event) => setSynologyLocalPath(event.target.value)}
                />
              </Field>
              <Field label="资料库名称">
                <TextInput
                  aria-label="Synology 资料库名称"
                  placeholder="留空时使用共享文件夹名称"
                  value={synologyName}
                  onChange={(event) => setSynologyName(event.target.value)}
                />
              </Field>
              {error && <p className="inline-error" role="alert">{error}</p>}
            </fieldset>
            <div className="modal-actions">
              <Button
                type="button"
                variant="secondary"
                disabled={busy}
                onClick={() => setSynologyAdding(false)}
              >
                取消
              </Button>
              <Button type="submit" busy={busy} disabled={!synologyViewId}>
                添加只读资料库
                <ArrowUpRight size={15} />
              </Button>
            </div>
          </form>
        </Modal>
      )}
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
