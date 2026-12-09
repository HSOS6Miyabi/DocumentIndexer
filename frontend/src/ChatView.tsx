import { newId } from './id';
import { useEffect, useRef, useState, useLayoutEffect } from 'react';
import {
  ArrowRight,
  ArrowUp,
  BookOpen,
  ChevronDown,
  FileSearch,
  Files,
  FolderOpen,
  Search,
  SlidersHorizontal,
  Sparkles,
  Square,
  WandSparkles,
  X,
} from 'lucide-react';
import type {
  AppConfig,
  Conversation,
  DirectoryScope,
  Message,
  ModelConfig,
  Mode,
  SearchHit,
  SearchResponse,
  SourceRoot,
  Status,
} from './types';
import { initialRetrievalMode, modeLabels, requiresEmbedding } from './types';
import { ApiError, api, errorText, streamChat } from './api';
import type { Notify } from './App';
import {
  Button,
  CopyButton,
  Field,
  FileBadge,
  IconButton,
  ModeSelect,
  Select,
  Switch,
  TextInput,
} from './ui';
import Markdown from './Markdown';
import DirectoryScopeControl from './DirectoryScopeControl';
import { configuredEffort, openAiSamplingRestricted, ReasoningDetails, ReasoningEffortSelect, reasoningOverride, unsupportedOpenAiEffort } from './Reasoning';
function freshMessage(role: Message['role'], content: string): Message {
  return {
    id: newId(),
    role,
    content,
    reasoning: '',
    sources: [],
    created_at: new Date().toISOString(),
    interrupted: false,
  };
}
const defaultOverrides = { effort: '', temperature: '', topP: '', maxTokens: '' };
function overrideParameters(
  model: ModelConfig | undefined,
  effort: string,
  temperature: string,
  topP: string,
  maxTokens: string,
) {
  const parameters: Record<string, unknown> = {};
  if (!openAiSamplingRestricted(model, effort || configuredEffort(model))) {
    if (temperature) parameters.temperature = Number(temperature);
    if (topP) parameters.top_p = Number(topP);
  }
  if (maxTokens)
    parameters[
      model?.protocol === 'openai_responses'
        ? 'max_output_tokens'
        : model?.protocol === 'openai_chat'
          ? 'max_completion_tokens'
          : 'max_tokens'
    ] = Number(maxTokens);
  Object.assign(parameters, reasoningOverride(model, effort));
  return parameters;
}
export default function ChatView({
  config,
  roots,
  status,
  initialConversation,
  directory,
  onDirectoryChange,
  onBrowseDirectory,
  onPreview,
  onSettings,
  onLibrary,
  onCreated,
  onHistory,
  notify,
}: {
  config: AppConfig;
  roots: SourceRoot[];
  status: Status;
  initialConversation: Conversation | null;
  directory: DirectoryScope | null;
  onDirectoryChange: (directory: DirectoryScope | null) => void;
  onBrowseDirectory: (directory: DirectoryScope) => void;
  onPreview: (hit: SearchHit) => void;
  onSettings: () => void;
  onLibrary: () => void;
  onCreated: (id: string) => void;
  onHistory: () => Promise<void>;
  notify: Notify;
}) {
  const llms = config.models.filter((model) => model.kind === 'llm');
  const [messages, setMessages] = useState<Message[]>(initialConversation?.messages || []);
  const messageKeys = useRef(new Map<string, string>());
  const conversationId = useRef(initialConversation?.id);
  const [draft, setDraft] = useState('');
  const [modelId, setModelId] = useState(config.default_llm_id || llms[0]?.id || '');
  const [mode, setMode] = useState<Mode>(initialRetrievalMode(config.rag));
  const [rerank, setRerank] = useState(false);
  const [rootIds, setRootIds] = useState<string[]>(initialConversation?.root_ids || []);
  const [hasOlderMessages, setHasOlderMessages] = useState(!!initialConversation?.has_older_messages);
  const [olderBusy, setOlderBusy] = useState(false);
  const olderRequest = useRef<AbortController | null>(null);
  const olderScroll = useRef<{ height: number; top: number } | null>(null);
  const [sending, setSending] = useState(false);
  const [stage, setStage] = useState('');
  const [warnings, setWarnings] = useState<string[]>([]);
  const [error, setError] = useState('');
  const [paramsOpen, setParamsOpen] = useState(false);
  const [scopeOpen, setScopeOpen] = useState(false);
  const [modelOverrides, setModelOverrides] = useState<Record<string, typeof defaultOverrides>>({});
  const selectedModel = llms.find((model) => model.id === modelId);
  const modelOverrideKey = JSON.stringify([modelId, selectedModel?.protocol, selectedModel?.endpoint, selectedModel?.model]);
  const { effort, temperature, topP, maxTokens } = modelOverrides[modelOverrideKey] || defaultOverrides;
  const effectiveEffort = effort || configuredEffort(selectedModel);
  const samplingRestricted = openAiSamplingRestricted(selectedModel, effectiveEffort);
  function changeOverride(key: keyof typeof defaultOverrides, value: string) {
    setModelOverrides((current) => ({
      ...current,
      [modelOverrideKey]: { ...defaultOverrides, ...current[modelOverrideKey], [key]: value },
    }));
  }
  const controller = useRef<AbortController | null>(null);
  const mounted = useRef(true);
  const composer = useRef<HTMLTextAreaElement>(null);
  const scroll = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      controller.current?.abort();
      olderRequest.current?.abort();
    };
  }, []);
  useEffect(() => {
    if (composer.current) {
      composer.current.style.height = 'auto';
      composer.current.style.height = `${Math.min(composer.current.scrollHeight, 180)}px`;
    }
  }, [draft]);
  useLayoutEffect(() => {
    if (scroll.current && olderScroll.current) {
      const previous = olderScroll.current;
      olderScroll.current = null;
      scroll.current.scrollTop = previous.top + scroll.current.scrollHeight - previous.height;
    }
  }, [messages]);
  useEffect(() => {
    if (scroll.current && follow.current) scroll.current.scrollTop = scroll.current.scrollHeight;
  }, [messages, stage]);
  useEffect(() => {
    if (!llms.some((item) => item.id === modelId))
      setModelId(config.default_llm_id || llms[0]?.id || '');
  }, [config, llms, modelId]);
  const hasEmbedding = !!config.rag.embedding_model_id;
  useEffect(() => {
    if (!hasEmbedding) {
      setMode((current) => requiresEmbedding(current, config.rag.vector_weight) ? 'keyword' : current);
    }
  }, [hasEmbedding, config.rag.vector_weight]);
  const hasReranker = !!config.rag.reranker_model_id;
  const removedRoots = rootIds.some((id) => !roots.some((root) => root.id === id));
  const removedDirectory = !!directory && !roots.some((root) => root.id === directory.root_id);
  useEffect(() => {
    if (directory) setRootIds([directory.root_id]);
  }, [directory?.root_id, directory?.path]);
  function changeDirectory(next: DirectoryScope | null) {
    if (!next) setRootIds([]);
    onDirectoryChange(next);
  }
  async function send() {
    const question = draft.trim();
    if (!question || sending) return;
    if (Array.from(question).length > 16000) {
      notify('问题不能超过 16000 个字符，请精简后发送。', 'error');
      return;
    }
    if (!modelId) {
      onSettings();
      return;
    }
    if (requiresEmbedding(mode, config.rag.vector_weight) && !hasEmbedding) {
      notify('请先在模型与设置中选择嵌入模型。', 'error');
      return;
    }
    if (removedRoots || removedDirectory) {
      setScopeOpen(true);
      setParamsOpen(false);
      return;
    }
    if (unsupportedOpenAiEffort(selectedModel, effectiveEffort)) {
      notify('当前模型不支持所选思考强度，请选择低、高或极高。', 'error');
      return;
    }
    if (
      !samplingRestricted &&
      temperature &&
      (!Number.isFinite(Number(temperature)) || Number(temperature) < 0 || Number(temperature) > 2)
    ) {
      notify('温度应为 0 至 2 之间的数字。', 'error');
      return;
    }
    if (!samplingRestricted && topP && (!Number.isFinite(Number(topP)) || Number(topP) < 0 || Number(topP) > 1)) {
      notify('Top P 应为 0 至 1 之间的数字。', 'error');
      return;
    }
    if (maxTokens && (!Number.isInteger(Number(maxTokens)) || Number(maxTokens) < 1)) {
      notify('输出长度应为正整数。', 'error');
      return;
    }
    const assistant = freshMessage('assistant', '');
    const user = freshMessage('user', question);
    setMessages((items) => [...items, user, assistant]);
    setDraft('');
    setSending(true);
    setStage('正在检索文件');
    setWarnings([]);
    setError('');
    follow.current = true;
    setParamsOpen(false);
    setScopeOpen(false);
    const requestController = new AbortController();
    controller.current = requestController;
    let complete = false;
    let streamFailed = false;
    let assistantId = assistant.id;
    const update = (change: Partial<Message> | ((message: Message) => Partial<Message>)) => {
      const targetId = assistantId;
      if (mounted.current)
        setMessages((items) =>
          items.map((item) =>
            item.id === targetId
              ? { ...item, ...(typeof change === 'function' ? change(item) : change) }
              : item,
          ),
        );
    };
    try {
      await streamChat(
        {
          conversation_id: conversationId.current,
          message: question,
          model_id: modelId,
          mode,
          root_ids: directory ? [directory.root_id] : rootIds,
          directory,
          rerank: rerank && hasReranker,
          parameters: overrideParameters(selectedModel, effort, temperature, topP, maxTokens),
        },
        requestController.signal,
        (event, data) => {
          if (!mounted.current) return;
          if (event === 'start') {
            const id = String(data.conversation_id);
            conversationId.current = id;
            onCreated(id);
          } else if (event === 'sources') {
            const result = data as unknown as SearchResponse;
            update({ sources: result.results });
            setWarnings(result.warnings || []);
            setStage((effort || configuredEffort(selectedModel)) === 'none' ? '正在生成回答' : '正在思考');
          } else if (event === 'delta') {
            update((item) => ({ content: item.content + String(data.content || '') }));
            setStage('正在生成回答');
          } else if (event === 'reasoning') {
            update((item) => ({ reasoning: item.reasoning + String(data.content || '') }));
            setStage('正在思考');
          } else if (event === 'done') {
            if (data.message) {
              const message = data.message as unknown as Message;
              messageKeys.current.set(message.id, assistant.id);
              update({ ...message, interrupted: message.interrupted || streamFailed });
              assistantId = message.id;
              complete = true;
            }
          } else if (event === 'error') {
            streamFailed = true;
            update({ interrupted: true });
            setStage('正在保存对话');
            setError(String(data.error || '模型请求失败'));
          }
        },
      );
      if (!complete) {
        update({ interrupted: true });
        if (!requestController.signal.aborted && !streamFailed)
          throw new Error('模型连接已结束，回答未完成。');
      }
    } catch (error) {
      if (error instanceof ApiError && !requestController.signal.aborted && mounted.current) {
        setMessages((items) => items.filter((item) => item.id !== user.id && item.id !== assistant.id));
        setDraft((current) => current ? `${question}\n\n${current}` : question);
      } else {
        update({ interrupted: true });
      }
      if (!requestController.signal.aborted && mounted.current) setError(errorText(error));
    } finally {
      if (mounted.current) {
        setSending(false);
        setStage('');
        void onHistory();
        composer.current?.focus();
      }
      controller.current = null;
    }
  }
  async function loadOlderMessages() {
    const id = conversationId.current;
    const before = messages[0]?.id;
    if (!id || !before || olderRequest.current || sending || !hasOlderMessages) return;
    const request = new AbortController();
    olderRequest.current = request;
    setOlderBusy(true);
    const timeout = setTimeout(() => request.abort(), 15000);
    try {
      const query = new URLSearchParams({ before, limit: '50' });
      const result = await api<Conversation>(`/conversations/${encodeURIComponent(id)}?${query}`, {
        signal: request.signal,
      });
      if (!mounted.current || request.signal.aborted) return;
      if (scroll.current) olderScroll.current = { height: scroll.current.scrollHeight, top: scroll.current.scrollTop };
      follow.current = false;
      setMessages((current) => {
        const existing = new Set(current.map((message) => message.id));
        return [...result.messages.filter((message) => !existing.has(message.id)), ...current];
      });
      setHasOlderMessages(!!result.has_older_messages);
    } catch (error) {
      if (mounted.current) notify(request.signal.aborted ? '历史消息读取超时，请重试。' : errorText(error), 'error');
    } finally {
      clearTimeout(timeout);
      if (olderRequest.current === request) {
        olderRequest.current = null;
        if (mounted.current) setOlderBusy(false);
      }
    }
  }
  function choosePrompt(value: string) {
    setDraft(value);
    composer.current?.focus();
  }
  return (
    <div className={`chat-view ${messages.length ? 'has-messages' : ''}`}>
      <div className="conversation-toolbar">
        <div className="model-picker">
          <Sparkles size={16} />
          <Select label="对话模型" value={modelId} onChange={setModelId} disabled={sending}>
            {llms.length ? (
              llms.map((model) => (
                <option key={model.id} value={model.id}>
                  {model.name}
                </option>
              ))
            ) : (
              <option value="">选择对话模型</option>
            )}
          </Select>
          {!llms.length && (
            <button className="text-button" onClick={onSettings}>
              配置模型
              <ArrowRight size={13} />
            </button>
          )}
        </div>
        <span className="toolbar-mode">
          <span />
          {modeLabels[mode]}
        </span>
      </div>
      <div
        className="chat-scroll"
        ref={scroll}
        onScroll={() => {
          if (scroll.current)
            follow.current =
              scroll.current.scrollHeight - scroll.current.scrollTop - scroll.current.clientHeight <
              120;
        }}
      >
        {messages.length === 0 ? (
          <div className="welcome">
            <div className="welcome-symbol">
              <FileSearch size={34} strokeWidth={1.45} />
              <span>
                <Sparkles size={13} />
              </span>
            </div>
            <div className="eyebrow">让知识触手可及</div>
            <h1>
              从你的文件里，
              <br />
              <span>找到更多答案。</span>
            </h1>
            <p>
              搜索散落的资料，连接相关的想法。
              <br />
              每一次回答，都可以回到原文。
            </p>
            <div className="prompt-grid">
              <button
                onClick={() => choosePrompt('帮我查找资料中与项目计划有关的内容，并列出来源。')}
              >
                <Search size={18} />
                <strong>找到一处信息</strong>
                <span>从文件中寻找关键内容</span>
                <ArrowUp size={14} />
              </button>
              <button
                onClick={() =>
                  choosePrompt('比较资料中关于同一主题的不同观点，说明异同并引用来源。')
                }
              >
                <Files size={18} />
                <strong>连接不同观点</strong>
                <span>比较多份资料中的异同</span>
                <ArrowUp size={14} />
              </button>
              <button
                onClick={() => choosePrompt('概括相关资料的核心结论，整理成清晰的要点并引用来源。')}
              >
                <WandSparkles size={18} />
                <strong>整理一份总结</strong>
                <span>梳理重点并保留引用</span>
                <ArrowUp size={14} />
              </button>
            </div>
            {roots.length === 0 && (
              <button className="setup-hint" onClick={onLibrary}>
                <FolderOpen size={17} />
                <span>先添加一个文件夹，建立自己的知识库</span>
                <ArrowRight size={15} />
              </button>
            )}
            {roots.length > 0 && (
              <div className="welcome-library">
                <BookOpen size={14} />
                {status.documents.toLocaleString()} 个文件，等待下一次发现
              </div>
            )}
          </div>
        ) : (
          <div className="message-list">
            {hasOlderMessages && (
              <div className="older-messages">
                <Button variant="secondary" busy={olderBusy} disabled={sending}
                  onClick={() => void loadOlderMessages()}>加载更早消息</Button>
              </div>
            )}
            {messages.map((message, index) => (
              <article
                key={messageKeys.current.get(message.id) || message.id}
                className={`message message-${message.role}`}
              >
                <div className="message-avatar">
                  {message.role === 'assistant' ? <FileSearch size={19} /> : '你'}
                </div>
                <div className="message-main">
                  {message.role === 'assistant' && (
                    <div className="message-label">
                      DocumentIndexer
                      {index === messages.length - 1 && sending && <span role="status">{stage}</span>}
                    </div>
                  )}
                  {message.role === 'assistant' && <ReasoningDetails content={message.reasoning} />}
                  {message.content ? (
                    message.role === 'user' ? (
                      <div className="user-content">{message.content}</div>
                    ) : (
                      <Markdown
                        sourceCount={message.sources.length}
                        onCitation={(sourceIndex) => onPreview(message.sources[sourceIndex])}
                      >
                        {message.content}
                      </Markdown>
                    )
                  ) : index === messages.length - 1 && sending ? (
                    <div className="thinking-dots">
                      <span />
                      <span />
                      <span />
                    </div>
                  ) : (
                    <span className="muted">本次生成未完成</span>
                  )}
                  {message.sources.length > 0 && (
                    <div className="message-sources">
                      <div className="sources-label">
                        <BookOpen size={13} />
                        参考了 {message.sources.length} 个片段
                      </div>
                      <div className="source-chips">
                        {message.sources.map((source, sourceIndex) => (
                          <button
                            key={`${source.chunk_id}-${sourceIndex}`}
                            onClick={() => onPreview(source)}
                            title={source.path}
                          >
                            <span>{sourceIndex + 1}</span>
                            <FileBadge extension={source.extension} />
                            <strong>{source.title}</strong>
                            {source.visual_source && <span title={source.visual_source}>图片语义</span>}
                          </button>
                        ))}
                      </div>
                    </div>
                  )}
                  {message.role === 'assistant' &&
                    message.content &&
                    !(sending && index === messages.length - 1) && (
                      <div className="message-actions">
                        <CopyButton text={message.content} label="复制回答" />
                        {message.interrupted && <span>已停止生成</span>}
                      </div>
                    )}
                </div>
              </article>
            ))}
          </div>
        )}
      </div>
      <div className="composer-area">
        {directory && (
          <DirectoryScopeControl
            directory={directory}
            roots={roots}
            onChange={changeDirectory}
            onBrowse={onBrowseDirectory}
            disabled={sending}
          />
        )}
        {warnings.length > 0 && (
          <div className="chat-warning" role="status">
            {warnings.join('；')}
          </div>
        )}
        {error && (
          <div className="chat-error" role="alert">
            <span>{error}</span>
            <IconButton label="关闭错误提示" onClick={() => setError('')}>
              <X size={14} />
            </IconButton>
          </div>
        )}
        {paramsOpen && (
          <div className="composer-panel">
            <div className="section-label">
              <h3>本次对话参数</h3>
              <IconButton label="关闭参数" onClick={() => setParamsOpen(false)}>
                <X size={16} />
              </IconButton>
            </div>
            <div className="form-grid three">
              <Field label="温度">
                <TextInput
                  type="number"
                  min="0"
                  max="2"
                  step="0.1"
                  placeholder="模型默认"
                  value={temperature}
                  disabled={samplingRestricted || sending}
                  onChange={(e) => changeOverride('temperature', e.target.value)}
                />
              </Field>
              <Field label="Top P">
                <TextInput
                  type="number"
                  min="0"
                  max="1"
                  step="0.05"
                  placeholder="模型默认"
                  value={topP}
                  disabled={samplingRestricted || sending}
                  onChange={(e) => changeOverride('topP', e.target.value)}
                />
              </Field>
              <Field label="输出长度">
                <TextInput
                  type="number"
                  min="1"
                  placeholder="模型默认"
                  value={maxTokens}
                  onChange={(e) => changeOverride('maxTokens', e.target.value)}
                />
              </Field>
            </div>
            <p className="field-hint">
              {samplingRestricted
                ? '当前 OpenAI 模型启用思考时不接受温度和 Top P；原设置会保留，关闭思考后可继续使用。'
                : '留空时使用已保存的模型设置。临时参数按模型分别保留，思考强度以模型支持的取值为准。'}
            </p>
          </div>
        )}
        {scopeOpen && (
          <div className="composer-panel scope-panel">
            <div className="section-label">
              <h3>检索范围</h3>
              <button
                className="text-button"
                onClick={() => {
                  setRootIds([]);
                  onDirectoryChange(null);
                }}
              >
                全部资料库
              </button>
            </div>
            {(removedRoots || removedDirectory) && (
              <p className="inline-error" role="alert">
                所选资料库已被移除，请确认检索范围。
              </p>
            )}
            {roots.map((root) => (
              <label key={root.id}>
                <input
                  type="checkbox"
                  checked={rootIds.includes(root.id)}
                  onChange={(e) => {
                    onDirectoryChange(null);
                    setRootIds((ids) => {
                      const current = ids.filter((id) => roots.some((item) => item.id === id));
                      return e.target.checked
                        ? [...current, root.id]
                        : current.filter((id) => id !== root.id);
                    });
                  }}
                />
                <FolderOpen size={15} />
                <span>{root.name}</span>
                <small>{root.file_count} 个文件</small>
              </label>
            ))}
            {roots.length > 0 && (
              <button className="text-button scope-directory-choice" onClick={onLibrary}>
                <FolderOpen size={14} />
                选择目录
              </button>
            )}
            {roots.length === 0 && (
              <button className="text-button" onClick={onLibrary}>
                添加资料文件夹
                <ArrowRight size={14} />
              </button>
            )}
          </div>
        )}
        <form
          className="composer"
          onSubmit={(e) => {
            e.preventDefault();
            void send();
          }}
        >
          <textarea
            ref={composer}
            aria-label="向资料库提问"
            placeholder={llms.length ? '向你的文件提问…' : '配置一个对话模型，开始与文件对话…'}
            value={draft}
            rows={2}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
                e.preventDefault();
                void send();
              }
            }}
          />
          <div className="composer-bottom">
            <div className="composer-tools">
              <button
                type="button"
                className={`scope-button ${scopeOpen ? 'selected' : ''}`}
                onClick={() => {
                  setScopeOpen(!scopeOpen);
                  setParamsOpen(false);
                }}
                aria-expanded={scopeOpen}
              >
                <FolderOpen size={15} />
                <span>
                  {removedRoots || removedDirectory
                    ? '更新检索范围'
                    : directory
                      ? '当前目录'
                      : rootIds.length
                        ? `${rootIds.length} 个资料库`
                        : '全部资料库'}
                </span>
                <ChevronDown size={12} />
              </button>
              <span className="tool-separator" />
              <ModeSelect compact value={mode} onChange={setMode} />
              <label className="composer-effort">
                <Sparkles size={14} aria-hidden="true" />
                <span>思考</span>
                <ReasoningEffortSelect
                  model={selectedModel}
                  value={effort}
                  onChange={(value) => changeOverride('effort', value)}
                  disabled={sending || !selectedModel}
                />
              </label>
              <IconButton
                type="button"
                label="调整生成参数"
                className={paramsOpen ? 'selected' : ''}
                onClick={() => {
                  setParamsOpen(!paramsOpen);
                  setScopeOpen(false);
                }}
              >
                <SlidersHorizontal size={17} />
              </IconButton>
            </div>
            {sending ? (
              <button
                className="send-button stop"
                type="button"
                aria-label="停止生成"
                onClick={() => controller.current?.abort()}
              >
                <Square size={15} fill="currentColor" />
              </button>
            ) : (
              <button
                className="send-button"
                type="submit"
                aria-label={modelId ? '发送问题' : '配置对话模型'}
                disabled={!draft.trim()}
              >
                {modelId ? <ArrowUp size={21} /> : <ArrowRight size={21} />}
              </button>
            )}
          </div>
        </form>
        <div className="composer-footnote">
          <span>回答来源于检索内容 · 点击引用查看原文</span>
          <label className="rerank-toggle">
            <Switch
              label="启用重排"
              checked={rerank && hasReranker}
              onChange={setRerank}
              disabled={!hasReranker}
            />
            <span>Reranker</span>
          </label>
        </div>
      </div>
    </div>
  );
}
