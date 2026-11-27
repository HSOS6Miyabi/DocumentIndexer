import { useCallback, useEffect, useRef, useState } from 'react';
import {
  Activity,
  AlertCircle,
  ArrowUpRight,
  CheckCircle2,
  CircleHelp,
  Database,
  FileSearch,
  KeyRound,
  Menu,
  MessageSquare,
  Moon,
  Network,
  Plus,
  Search,
  Settings2,
  Sun,
  Trash2,
  X,
} from 'lucide-react';
import { ApiError, api, errorText, getToken, setToken } from './api';
import type { AppConfig, Conversation, IndexJob, SearchHit, SourceRoot, Status } from './types';
import { emptyConfig, emptyStatus } from './types';
import { Button, IconButton, Modal, TextInput } from './ui';
import ChatView from './ChatView';
import SearchView from './SearchView';
import LibraryView from './LibraryView';
import SettingsView from './SettingsView';
import McpView from './McpView';
import SourcePreview from './SourcePreview';

type Page = 'chat' | 'search' | 'library' | 'settings' | 'mcp';
const navigation = [
  { id: 'search', label: '搜索文件', icon: Search },
  { id: 'library', label: '资料库', icon: Database },
  { id: 'settings', label: '模型与设置', icon: Settings2 },
  { id: 'mcp', label: 'MCP 集成', icon: Network },
] as const;
export type Notify = (message: string, type?: 'success' | 'error') => void;
export default function App() {
  const [page, setPage] = useState<Page>('chat');
  const [config, setConfig] = useState<AppConfig>(emptyConfig);
  const [status, setStatus] = useState<Status>(emptyStatus);
  const [roots, setRoots] = useState<SourceRoot[]>([]);
  const [jobs, setJobs] = useState<IndexJob[]>([]);
  const [conversations, setConversations] = useState<Conversation[]>([]);
  const [initialConversation, setInitialConversation] = useState<Conversation | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [chatKey, setChatKey] = useState(0);
  const [preview, setPreview] = useState<SearchHit | null>(null);
  const [sidebarOpen, setSidebarOpen] = useState(false);
  const [loading, setLoading] = useState(true);
  const [connectionError, setConnectionError] = useState('');
  const [authOpen, setAuthOpen] = useState(false);
  const [authToken, setAuthToken] = useState(getToken);
  const [deleting, setDeleting] = useState<Conversation | null>(null);
  const [theme, setTheme] = useState(
    () => localStorage.getItem('document-indexer-theme') || 'light',
  );
  const [toast, setToast] = useState<{ message: string; type: string } | null>(null);
  const toastTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const notify = useCallback<Notify>((message, type = 'success') => {
    if (toastTimer.current) clearTimeout(toastTimer.current);
    setToast({ message, type });
    toastTimer.current = setTimeout(() => setToast(null), type === 'error' ? 8000 : 4000);
  }, []);
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    localStorage.setItem('document-indexer-theme', theme);
  }, [theme]);
  const refreshHistory = useCallback(async () => {
    try {
      setConversations(await api<Conversation[]>('/conversations'));
    } catch (error) {
      notify(errorText(error), 'error');
    }
  }, [notify]);
  const refresh = useCallback(async (full = false) => {
    try {
      const [nextStatus, nextRoots, nextJobs] = await Promise.all([
        api<Status>('/status'),
        api<SourceRoot[]>('/roots'),
        api<IndexJob[]>('/jobs'),
      ]);
      setStatus(nextStatus);
      setRoots(nextRoots);
      setJobs(nextJobs);
      setConnectionError('');
      if (full) {
        const [nextConfig, nextConversations] = await Promise.all([
          api<AppConfig>('/config'),
          api<Conversation[]>('/conversations'),
        ]);
        setConfig(nextConfig);
        setConversations(nextConversations);
      }
    } catch (error) {
      setConnectionError(errorText(error));
      if (error instanceof ApiError && error.status === 401) setAuthOpen(true);
    } finally {
      setLoading(false);
    }
  }, []);
  useEffect(() => {
    void refresh(true);
    let active = false;
    const timer = setInterval(() => {
      if (!active && document.visibilityState === 'visible') {
        active = true;
        void refresh().finally(() => {
          active = false;
        });
      }
    }, 3000);
    return () => clearInterval(timer);
  }, [refresh]);
  useEffect(
    () => () => {
      if (toastTimer.current) clearTimeout(toastTimer.current);
    },
    [],
  );
  function navigate(next: Page) {
    setPage(next);
    setSidebarOpen(false);
    setPreview(null);
  }
  function newChat() {
    setSelectedId(null);
    setInitialConversation(null);
    setChatKey((key) => key + 1);
    navigate('chat');
  }
  async function selectConversation(conversation: Conversation) {
    try {
      const item = await api<Conversation>(`/conversations/${encodeURIComponent(conversation.id)}`);
      setInitialConversation(item);
      setSelectedId(item.id);
      setChatKey((key) => key + 1);
      navigate('chat');
    } catch (error) {
      notify(errorText(error), 'error');
    }
  }
  async function deleteConversation() {
    if (!deleting) return;
    try {
      await api(`/conversations/${encodeURIComponent(deleting.id)}`, { method: 'DELETE' });
      if (selectedId === deleting.id) newChat();
      setDeleting(null);
      await refreshHistory();
      notify('对话已删除');
    } catch (error) {
      notify(errorText(error), 'error');
    }
  }
  const title = page === 'chat' ? '文件对话' : navigation.find((item) => item.id === page)?.label;
  return (
    <div className="app-shell">
      {sidebarOpen && (
        <button
          className="sidebar-backdrop"
          aria-label="关闭导航"
          onClick={() => setSidebarOpen(false)}
        />
      )}
      <aside className={`sidebar ${sidebarOpen ? 'open' : ''}`}>
        <button className="brand" onClick={newChat} aria-label="DocumentIndexer 首页">
          <span className="brand-icon">
            <FileSearch size={24} strokeWidth={1.6} />
          </span>
          <span>
            <strong>DocumentIndexer</strong>
            <small>你的文件，随时可寻</small>
          </span>
        </button>
        <Button variant="secondary" className="new-chat" onClick={newChat}>
          <Plus size={17} />
          新建对话<span className="shortcut">新</span>
        </Button>
        <nav aria-label="主导航">
          <button
            className={`nav-item ${page === 'chat' ? 'active' : ''}`}
            onClick={() => navigate('chat')}
          >
            <MessageSquare size={18} />
            文件对话
          </button>
          {navigation.map((item) => (
            <button
              key={item.id}
              className={`nav-item ${page === item.id ? 'active' : ''}`}
              onClick={() => navigate(item.id)}
            >
              <item.icon size={18} />
              {item.label}
              {item.id === 'library' && roots.length > 0 && (
                <span className="nav-count">{roots.length}</span>
              )}
            </button>
          ))}
        </nav>
        <div className="history">
          <div className="sidebar-label">
            最近对话 <span>{conversations.length || ''}</span>
          </div>
          {conversations.length === 0 ? (
            <p className="history-empty">
              开始一次对话，
              <br />
              让资料中的答案浮现。
            </p>
          ) : (
            <div className="history-list">
              {conversations.map((conversation) => (
                <div
                  className={`history-item ${page === 'chat' && selectedId === conversation.id ? 'selected' : ''}`}
                  key={conversation.id}
                >
                  <button
                    title={conversation.title}
                    onClick={() => void selectConversation(conversation)}
                  >
                    <MessageSquare size={14} />
                    <span>{conversation.title || '未命名对话'}</span>
                  </button>
                  <IconButton
                    label={`删除对话 ${conversation.title}`}
                    onClick={() => setDeleting(conversation)}
                  >
                    <Trash2 size={13} />
                  </IconButton>
                </div>
              ))}
            </div>
          )}
        </div>
        <div className="sidebar-bottom">
          <button className="library-health" onClick={() => navigate('library')}>
            <span
              className={`health-dot ${connectionError ? 'error' : status.indexing ? 'busy' : ''}`}
            />
            <span>
              {connectionError ? '连接中断' : status.indexing ? '正在更新索引' : '本地知识库'}
              <small>
                {loading
                  ? '正在连接…'
                  : `${status.documents.toLocaleString()} 个文件 · ${status.chunks.toLocaleString()} 个片段`}
              </small>
            </span>
            <ArrowUpRight size={14} />
          </button>
          <div className="sidebar-footer">
            <span className="local-badge">
              <Activity size={12} /> {connectionError ? '未连接' : '本地优先'}
            </span>
            <div>
              <IconButton label="连接认证" onClick={() => setAuthOpen(true)}>
                <KeyRound size={15} />
              </IconButton>
              <IconButton
                label={theme === 'light' ? '切换深色模式' : '切换浅色模式'}
                onClick={() => setTheme(theme === 'light' ? 'dark' : 'light')}
              >
                {theme === 'light' ? <Moon size={16} /> : <Sun size={16} />}
              </IconButton>
            </div>
          </div>
        </div>
      </aside>
      <main className={`main-area ${preview ? 'has-preview' : ''}`}>
        <header className="topbar">
          <div className="topbar-title">
            <IconButton
              label="打开导航"
              className="mobile-menu"
              onClick={() => setSidebarOpen(true)}
            >
              <Menu size={20} />
            </IconButton>
            <span>{title}</span>
            <span className="topbar-divider" />
            <span className="workspace-name">个人工作区</span>
          </div>
          <div className="topbar-right">
            <span className="private-indicator">
              <span />
              文件保存在原目录
            </span>
            <IconButton label="查看使用说明" onClick={() => navigate('mcp')}>
              <CircleHelp size={17} />
            </IconButton>
          </div>
        </header>
        {connectionError && (
          <div className="connection-banner" role="alert">
            <AlertCircle size={17} />
            <span>{connectionError}</span>
            <button onClick={() => void refresh(true)}>重新连接</button>
          </div>
        )}
        {loading ? (
          <div className="boot-loading">
            <span className="loading-orbit" />
            <p>正在打开你的知识库…</p>
          </div>
        ) : (
          <>
            <div className="chat-route" hidden={page !== 'chat'}>
              <ChatView
                key={chatKey}
                config={config}
                roots={roots}
                status={status}
                initialConversation={initialConversation}
                onPreview={setPreview}
                onSettings={() => navigate('settings')}
                onLibrary={() => navigate('library')}
                onCreated={(id) => {
                  setSelectedId(id);
                  void refreshHistory();
                }}
                onHistory={refreshHistory}
                notify={notify}
              />
            </div>
            {page === 'search' && (
              <SearchView
                config={config}
                roots={roots}
                status={status}
                onPreview={setPreview}
                onLibrary={() => navigate('library')}
                onSettings={() => navigate('settings')}
                notify={notify}
              />
            )}
            {page === 'library' && (
              <LibraryView
                roots={roots}
                jobs={jobs}
                status={status}
                refresh={() => refresh()}
                notify={notify}
              />
            )}
            {page === 'settings' && (
              <SettingsView
                config={config}
                onSaved={(next) => {
                  setConfig(next);
                  void refresh();
                }}
                notify={notify}
              />
            )}
            {page === 'mcp' && <McpView />}
          </>
        )}
      </main>
      {preview && <SourcePreview hit={preview} onClose={() => setPreview(null)} />}
      {toast && (
        <div className={`toast ${toast.type}`} role={toast.type === 'error' ? 'alert' : 'status'}>
          {toast.type === 'error' ? <AlertCircle size={19} /> : <CheckCircle2 size={19} />}
          <span>{toast.message}</span>
          <IconButton label="关闭通知" onClick={() => setToast(null)}>
            <X size={15} />
          </IconButton>
        </div>
      )}
      {authOpen && (
        <Modal
          title="连接认证"
          description="服务端启用访问令牌时，请在此输入。令牌仅保存在当前浏览器会话中。"
          onClose={() => setAuthOpen(false)}
        >
          <form
            onSubmit={(e) => {
              e.preventDefault();
              setToken(authToken.trim());
              setAuthOpen(false);
              void refresh(true);
            }}
          >
            <div className="modal-body">
              <TextInput
                aria-label="服务访问令牌"
                type="password"
                value={authToken}
                onChange={(e) => setAuthToken(e.target.value)}
                autoComplete="off"
                placeholder="输入访问令牌"
              />
            </div>
            <div className="modal-actions">
              <Button variant="secondary" type="button" onClick={() => setAuthOpen(false)}>
                取消
              </Button>
              <Button type="submit">保存并连接</Button>
            </div>
          </form>
        </Modal>
      )}
      {deleting && (
        <Modal
          title="删除这段对话？"
          description="删除后将清除对话记录。资料库中的文件和索引会继续保留。"
          onClose={() => setDeleting(null)}
        >
          <div className="modal-body">
            <p className="delete-name">{deleting.title}</p>
          </div>
          <div className="modal-actions">
            <Button variant="secondary" onClick={() => setDeleting(null)}>
              取消
            </Button>
            <Button variant="danger" onClick={() => void deleteConversation()}>
              删除对话
            </Button>
          </div>
        </Modal>
      )}
    </div>
  );
}
