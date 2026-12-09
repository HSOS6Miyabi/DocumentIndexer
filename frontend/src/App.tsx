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
  LoaderCircle,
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
import type {
  AppConfig,
  Conversation,
  DirectoryScope,
  FileClipboard,
  IndexJob,
  PreviewTarget,
  SearchHit,
  SourceRoot,
  Status,
} from './types';
import { emptyConfig, emptyStatus } from './types';
import { Button, EmptyState, IconButton, Modal, TextInput } from './ui';
import ChatView from './ChatView';
import SearchView from './SearchView';
import LibraryView from './LibraryView';
import SettingsView from './SettingsView';
import McpView from './McpView';
import SourcePreview from './SourcePreview';
import OfficePreview from './OfficePreview';
import LibraryExplorer from './LibraryExplorer';

type Page = 'chat' | 'search' | 'library' | 'directory' | 'settings' | 'mcp';
const navigation = [
  { id: 'search', label: '搜索文件', icon: Search },
  { id: 'library', label: '资料库', icon: Database },
  { id: 'settings', label: '模型与设置', icon: Settings2 },
  { id: 'mcp', label: 'MCP 集成', icon: Network },
] as const;
export type Notify = (message: string, type?: 'success' | 'error') => void;
const HISTORY_PAGE_SIZE = 100;
function historyListPath(query: string, offset = 0) {
  if (!query && offset === 0) return '/conversations';
  return '/conversations?' + new URLSearchParams({
    q: query, offset: String(offset), limit: String(HISTORY_PAGE_SIZE),
  });
}

export default function App() {
  const [page, setPage] = useState<Page>('chat');
  const [searchOpened, setSearchOpened] = useState(false);
  const [config, setConfig] = useState<AppConfig>(emptyConfig);
  const [status, setStatus] = useState<Status>(emptyStatus);
  const [fileClipboard, setFileClipboard] = useState<FileClipboard | null>(null);
  const [roots, setRoots] = useState<SourceRoot[]>([]);
  const [jobs, setJobs] = useState<IndexJob[]>([]);
  const [conversations, setConversations] = useState<Conversation[]>([]);
  const [historySearch, setHistorySearch] = useState('');
  const [activeHistorySearch, setActiveHistorySearch] = useState('');
  const [historyError, setHistoryError] = useState('');
  const [historyMore, setHistoryMore] = useState(false);
  const [historyBusy, setHistoryBusy] = useState(false);
  const historyFilter = useRef('');
  const historyOffset = useRef(0);
  const historyRetryAppend = useRef(false);
  const historyListRequest = useRef<AbortController | null>(null);
  const [initialConversation, setInitialConversation] = useState<Conversation | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const selectedIdRef = useRef<string | null>(null);
  function selectChat(id: string | null) {
    selectedIdRef.current = id;
    setSelectedId(id);
  }
  const [openingId, setOpeningId] = useState<string | null>(null);
  const historyRequest = useRef<{ controller: AbortController; id: string } | null>(null);
  const [chatKey, setChatKey] = useState(0);
  const [preview, setPreview] = useState<PreviewTarget | null>(null);
  const previewSource = useCallback((hit: SearchHit) => setPreview({ type: 'source', hit }), []);
  const fileOperationActive = useRef(false);
  const [directoryLocation, setDirectoryLocation] = useState<{
    rootId: string;
    path: string;
  } | null>(null);
  const [searchDirectory, setSearchDirectory] = useState<DirectoryScope | null>(null);
  const [chatDirectory, setChatDirectory] = useState<DirectoryScope | null>(null);
  const [sidebarOpen, setSidebarOpen] = useState(false);
  const [loading, setLoading] = useState(true);
  const configurationLoaded = useRef(false);
  const refreshRequest = useRef<{ controller: AbortController; full: boolean } | null>(null);
  const historyRevision = useRef(0);
  const [connectionError, setConnectionError] = useState('');
  const [authOpen, setAuthOpen] = useState(false);
  const [authToken, setAuthToken] = useState(getToken);
  const [deleting, setDeleting] = useState<Conversation | null>(null);
  const deleteLock = useRef(false);
  const [deletingBusy, setDeletingBusy] = useState(false);
  const [theme, setTheme] = useState(
    () => localStorage.getItem('document-indexer-theme') || 'light',
  );
  const [toast, setToast] = useState<{ message: string; type: string } | null>(null);
  const toastTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const dismissNotice = useCallback(() => {
    if (toastTimer.current) clearTimeout(toastTimer.current);
    toastTimer.current = null;
    setToast(null);
  }, []);
  const notify = useCallback<Notify>((message, type = 'success') => {
    if (toastTimer.current) clearTimeout(toastTimer.current);
    setToast({ message, type });
    toastTimer.current = setTimeout(() => setToast(null), type === 'error' ? 8000 : 4000);
  }, []);
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    localStorage.setItem('document-indexer-theme', theme);
  }, [theme]);
  const applyHistoryPage = useCallback((next: Conversation[], offset: number) => {
    setConversations((current) => offset === 0 ? next :
      [...new Map([...current, ...next].map((item) => [item.id, item])).values()]);
    historyOffset.current = offset + next.length;
    setHistoryMore(next.length >= HISTORY_PAGE_SIZE);
    setHistoryError('');
  }, []);
  const refreshHistory = useCallback(async (append = false) => {
    if (append && historyListRequest.current) return;
    const revision = ++historyRevision.current;
    historyListRequest.current?.abort();
    const controller = new AbortController();
    historyListRequest.current = controller;
    const offset = append ? historyOffset.current : 0;
    setHistoryBusy(true);
    setHistoryError('');
    const timeout = setTimeout(() => controller.abort(), 15000);
    try {
      const next = await api<Conversation[]>(historyListPath(historyFilter.current, offset), {
        signal: controller.signal,
      });
      if (historyRevision.current === revision && !controller.signal.aborted)
        applyHistoryPage(next, offset);
    } catch (error) {
      if (historyRevision.current === revision) {
        historyRetryAppend.current = append;
        setHistoryError(controller.signal.aborted ? '历史记录读取超时，请重试。' : errorText(error));
      }
    } finally {
      clearTimeout(timeout);
      if (historyListRequest.current === controller) {
        historyListRequest.current = null;
        setHistoryBusy(false);
      }
    }
  }, [applyHistoryPage]);
  function searchHistory(query: string) {
    const next = query.trim();
    if (next !== historyFilter.current) {
      setConversations([]);
      setHistoryMore(false);
      historyOffset.current = 0;
    }
    historyFilter.current = next;
    setActiveHistorySearch(next);
    setHistorySearch(query);
    void refreshHistory();
  }
  const refresh = useCallback(async (full = false) => {
    const needsConfig = full || !configurationLoaded.current || !!refreshRequest.current?.full;
    refreshRequest.current?.controller.abort();
    const request = { controller: new AbortController(), full: needsConfig };
    refreshRequest.current = request;
    const options = { signal: request.controller.signal };
    let timedOut = false;
    const timeout = setTimeout(() => {
      timedOut = true;
      request.controller.abort();
    }, 15000);
    const isCurrent = () => refreshRequest.current === request && !options.signal.aborted;
    try {
      const [nextStatus, nextRoots, nextJobs] = await Promise.all([
        api<Status>('/status', options),
        api<SourceRoot[]>('/roots', options),
        api<IndexJob[]>('/jobs', options),
      ]);
      if (!isCurrent()) return;
      setStatus(nextStatus);
      setRoots(nextRoots);
      setJobs(nextJobs);
      if (needsConfig) {
        const revision = ++historyRevision.current;
        historyListRequest.current?.abort();
        historyListRequest.current = null;
        setHistoryBusy(false);
        const [nextConfig, nextConversations] = await Promise.all([
          api<AppConfig>('/config', options),
          api<Conversation[]>(historyListPath(historyFilter.current), options),
        ]);
        if (!isCurrent()) return;
        setConfig(nextConfig);
        if (historyRevision.current === revision) applyHistoryPage(nextConversations, 0);
        configurationLoaded.current = true;
      }
      setConnectionError('');
    } catch (error) {
      if (refreshRequest.current !== request || (options.signal.aborted && !timedOut)) return;
      setConnectionError(timedOut ? '状态请求超时，正在尝试重新连接。' : errorText(error));
      if (error instanceof ApiError && error.status === 401) setAuthOpen(true);
    } finally {
      clearTimeout(timeout);
      if (refreshRequest.current === request) {
        refreshRequest.current = null;
        setLoading(!configurationLoaded.current);
      }
    }
  }, [applyHistoryPage]);
  useEffect(() => {
    void refresh(true);
    const timer = setInterval(() => {
      if (!refreshRequest.current && document.visibilityState === 'visible') void refresh();
    }, 3000);
    return () => {
      clearInterval(timer);
      refreshRequest.current?.controller.abort();
      refreshRequest.current = null;
      historyRevision.current++;
      historyListRequest.current?.abort();
      historyListRequest.current = null;
    };
  }, [refresh]);
  useEffect(
    () => () => {
      if (toastTimer.current) clearTimeout(toastTimer.current);
      historyRequest.current?.controller.abort();
    },
    [],
  );
  function canLeaveDirectory() {
    if (!fileOperationActive.current) return true;
    notify('文件操作正在进行。上传时可先停止剩余上传，待正在传输的文件完成后再切换页面。', 'error');
    setSidebarOpen(false);
    return false;
  }
  function navigate(next: Page) {
    if (next !== page && !canLeaveDirectory()) return;
    historyRequest.current?.controller.abort();
    historyRequest.current = null;
    setOpeningId(null);
    setPage(next);
    if (next === 'search') setSearchOpened(true);
    setSidebarOpen(false);
    setPreview(null);
  }
  function resetChat() {
    setChatDirectory(null);
    selectChat(null);
    setInitialConversation(null);
    setChatKey((key) => key + 1);
  }
  function newChat() {
    if (!canLeaveDirectory()) return;
    resetChat();
    navigate('chat');
  }
  async function selectConversation(conversation: Conversation) {
    if (!canLeaveDirectory()) return;
    if (conversation.id === selectedId) {
      navigate('chat');
      return;
    }
    historyRequest.current?.controller.abort();
    const request = { controller: new AbortController(), id: conversation.id };
    historyRequest.current = request;
    setOpeningId(conversation.id);
    setSidebarOpen(false);
    let timedOut = false;
    const timeout = setTimeout(() => {
      timedOut = true;
      request.controller.abort();
    }, 15000);
    try {
      const item = await api<Conversation>(
        `/conversations/${encodeURIComponent(conversation.id)}`,
        {
          signal: request.controller.signal,
        },
      );
      if (request.controller.signal.aborted || historyRequest.current !== request || !canLeaveDirectory()) return;
      setInitialConversation(item);
      setChatDirectory(item.directory ?? null);
      selectChat(item.id);
      setChatKey((key) => key + 1);
      navigate('chat');
    } catch (error) {
      if (historyRequest.current === request && (!request.controller.signal.aborted || timedOut)) {
        notify(timedOut ? '对话读取超时，请重试。' : errorText(error), 'error');
      }
    } finally {
      clearTimeout(timeout);
      if (historyRequest.current === request) {
        historyRequest.current = null;
        setOpeningId(null);
      }
    }
  }
  async function deleteConversation() {
    if (!deleting || deleteLock.current) return;
    const id = deleting.id;
    deleteLock.current = true;
    setDeletingBusy(true);
    try {
      await api(`/conversations/${encodeURIComponent(id)}`, { method: 'DELETE' });
      if (historyRequest.current?.id === id) {
        historyRequest.current.controller.abort();
        historyRequest.current = null;
        setOpeningId(null);
      }
      if (selectedIdRef.current === id) {
        resetChat();
        setSidebarOpen(false);
      }
      setDeleting(null);
      await refreshHistory();
      notify('对话已删除');
    } catch (error) {
      notify(errorText(error), 'error');
    } finally {
      deleteLock.current = false;
      setDeletingBusy(false);
    }
  }
  function browseDirectory(directory: DirectoryScope) {
    if (!canLeaveDirectory()) return;
    setDirectoryLocation({ rootId: directory.root_id, path: directory.path });
    navigate('directory');
  }
  const browsingRoot = roots.find((root) => root.id === directoryLocation?.rootId);
  const title =
    page === 'chat'
      ? '文件对话'
      : page === 'directory'
        ? '文件目录'
        : navigation.find((item) => item.id === page)?.label;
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
              aria-label={item.label}
              className={`nav-item ${page === item.id || (page === 'directory' && item.id === 'library') ? 'active' : ''}`}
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
            {activeHistorySearch ? '搜索结果' : '最近对话'} <span>{conversations.length || ''}{historyMore ? '+' : ''}</span>
          </div>
          <form className="history-search" onSubmit={(event) => {
            event.preventDefault();
            searchHistory(historySearch);
          }}>
            <TextInput aria-label="搜索历史对话" placeholder="搜索历史对话" maxLength={200}
              value={historySearch} onChange={(event) => setHistorySearch(event.target.value)} />
            <IconButton label="查找历史对话" type="submit"><Search size={15} /></IconButton>
            {(activeHistorySearch || historySearch) && (
              <IconButton label="清除历史搜索" type="button" onClick={() => searchHistory('')}><X size={15} /></IconButton>
            )}
          </form>
          {activeHistorySearch && <p className="history-filter" title={activeHistorySearch}>关键词：{activeHistorySearch}</p>}
          {historyError && (
            <div className="history-error" role="alert">
              <span>{historyError}</span>
              <button className="text-button" onClick={() => void refreshHistory(historyRetryAppend.current)}>重试</button>
            </div>
          )}
          {conversations.length === 0 ? (
            <p className="history-empty">
              {historyBusy ? '正在读取历史记录…' : historyError ? '暂时无法读取历史记录。' : activeHistorySearch ? '没有匹配的对话。' : <>开始一次对话，<br />让资料中的答案浮现。</>}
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
                    aria-busy={openingId === conversation.id}
                    onClick={() => void selectConversation(conversation)}
                  >
                    {openingId === conversation.id ? (
                      <LoaderCircle size={14} className="spin" />
                    ) : (
                      <MessageSquare size={14} />
                    )}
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
              {historyMore && (
                <Button variant="ghost" className="history-more" busy={historyBusy}
                  onClick={() => void refreshHistory(true)}>加载更多对话</Button>
              )}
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
        {toast && (
          <div className={`toast ${toast.type}`} role={toast.type === 'error' ? 'alert' : 'status'}>
            {toast.type === 'error' ? <AlertCircle size={19} /> : <CheckCircle2 size={19} />}
            <span>{toast.message}</span>
            <IconButton label="关闭通知" onClick={dismissNotice}>
              <X size={15} />
            </IconButton>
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
                directory={chatDirectory}
                onDirectoryChange={setChatDirectory}
                onBrowseDirectory={browseDirectory}
                onPreview={previewSource}
                onSettings={() => navigate('settings')}
                onLibrary={() => navigate('library')}
                onCreated={(id) => {
                  selectChat(id);
                  void refreshHistory();
                }}
                onHistory={refreshHistory}
                notify={notify}
              />
            </div>
            {searchOpened && (
              <div className="search-route" hidden={page !== 'search'}>
                <SearchView
                  config={config}
                  roots={roots}
                  status={status}
                  directory={searchDirectory}
                  onDirectoryChange={setSearchDirectory}
                  onBrowseDirectory={browseDirectory}
                  onPreview={previewSource}
                  onLibrary={() => navigate('library')}
                  onSettings={() => navigate('settings')}
                  notify={notify}
                />
              </div>
            )}
            {page === 'library' && (
              <LibraryView
                roots={roots}
                jobs={jobs}
                status={status}
                onBrowse={(root) =>
                  browseDirectory({ root_id: root.id, path: '', recursive: false })
                }
                refresh={() => refresh()}
                notify={notify}
              />
            )}
            {page === 'directory' &&
              (browsingRoot && directoryLocation ? (
                <LibraryExplorer
                  onOperationStateChange={(active) => { fileOperationActive.current = active; }}
                  root={browsingRoot}
                  roots={roots}
                  clipboard={fileClipboard}
                  onClipboard={setFileClipboard}
                  onFilesChanged={() => refresh()}
                  path={directoryLocation.path}
                  onNavigate={(path) => setDirectoryLocation({ rootId: browsingRoot.id, path })}
                  onBack={() => navigate('library')}
                  onSearch={(directory) => {
                    setSearchDirectory(directory);
                    navigate('search');
                  }}
                  onChat={(directory) => {
                    newChat();
                    setChatDirectory(directory);
                  }}
                  onDocument={(document) => setPreview({ type: 'document', document })}
                  onOffice={(file) => setPreview({ type: 'office', file })}
                />
              ) : (
                <EmptyState
                  icon={<Database size={30} />}
                  title="资料库已移除"
                  action={<Button onClick={() => navigate('library')}>返回资料库</Button>}
                >
                  请选择一个资料库查看目录。
                </EmptyState>
              ))}
            {page === 'settings' && (
              <SettingsView
                config={config}
                onSaved={(next) => {
                  setConfig(next);
                  void refresh();
                }}
                notify={notify}
                dismissNotice={dismissNotice}
              />
            )}
            {page === 'mcp' && <McpView />}
          </>
        )}
      </main>
      {preview?.type === 'office' ? (
        <OfficePreview
          key={preview.file.root_id + ':' + preview.file.relative_path}
          file={preview.file}
          onClose={() => setPreview(null)}
          onReadText={preview.file.document_id ? () => {
            const file = preview.file;
            if (file.document_id) setPreview({ type: 'document', document: { ...file, document_id: file.document_id } });
          } : undefined}
        />
      ) : preview ? <SourcePreview target={preview} onClose={() => setPreview(null)} /> : null}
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
          onClose={() => { if (!deleteLock.current) setDeleting(null); }}
        >
          <div className="modal-body">
            <p className="delete-name">{deleting.title}</p>
          </div>
          <div className="modal-actions">
            <Button variant="secondary" disabled={deletingBusy} onClick={() => setDeleting(null)}>
              取消
            </Button>
            <Button variant="danger" busy={deletingBusy} onClick={() => void deleteConversation()}>
              删除对话
            </Button>
          </div>
        </Modal>
      )}
    </div>
  );
}
