import { newId } from './id';
import { useEffect, useRef, useState } from 'react';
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
import { downloadText, documentPrompts } from './catalog';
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
import { modeLabels } from './types';
import { errorText, streamChat } from './api';
import type { Notify } from './App';
import {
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
  if (temperature) parameters.temperature = Number(temperature);
  if (topP) parameters.top_p = Number(topP);
  if (maxTokens)
    parameters[
      model?.protocol === 'openai_responses'
        ? 'max_output_tokens'
        : model?.protocol === 'openai_chat'
          ? 'max_completion_tokens'
          : 'max_tokens'
    ] = Number(maxTokens);
  if (effort) {
    if (model?.protocol === 'openai_responses') {
      parameters.reasoning_effort = null;
      parameters.reasoning = {
        ...((model.parameters.reasoning as Record<string, unknown>) || {}),
        effort,
      };
    } else if (model?.protocol === 'anthropic') {
      parameters.reasoning_effort = null;
      parameters.thinking = { type: effort === 'none' ? 'disabled' : 'adaptive' };
      const output = { ...((model.parameters.output_config as Record<string, unknown>) || {}) };
      if (effort === 'none') delete output.effort;
      else output.effort = effort;
      parameters.output_config = Object.keys(output).length ? output : null;
    } else if (model?.protocol === 'ollama') {
      parameters.reasoning_effort = null;
      parameters.think = effort === 'none' ? false : effort === 'enabled' ? true : effort;
    } else parameters.reasoning_effort = effort;
  }
  return parameters;
}
export default function ChatView({
  config,
  roots,
  status,
  initialConversation,
  documentIds,
  initialDraft,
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
  documentIds: string[] | null;
  initialDraft: string;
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
  const conversationId = useRef(initialConversation?.id);
  const [draft, setDraft] = useState(initialDraft);
  const [modelId, setModelId] = useState(config.default_llm_id || llms[0]?.id || '');
  const [mode, setMode] = useState<Mode>(
    config.rag.embedding_model_id ? config.rag.default_mode : 'keyword',
  );
  const [rerank, setRerank] = useState(false);
  const [rootIds, setRootIds] = useState<string[]>([]);
  const [sending, setSending] = useState(false);
  const [stage, setStage] = useState('');
  const [warnings, setWarnings] = useState<string[]>([]);
  const [error, setError] = useState('');
  const [paramsOpen, setParamsOpen] = useState(false);
  const [scopeOpen, setScopeOpen] = useState(false);
  const [modelOverrides, setModelOverrides] = useState<Record<string, typeof defaultOverrides>>({});
  const { effort, temperature, topP, maxTokens } = modelOverrides[modelId] || defaultOverrides;
  function changeOverride(key: keyof typeof defaultOverrides, value: string) {
    setModelOverrides((current) => ({
      ...current,
      [modelId]: { ...defaultOverrides, ...current[modelId], [key]: value },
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
    };
  }, []);
  useEffect(() => {
    if (composer.current) {
      composer.current.style.height = 'auto';
      composer.current.style.height = `${Math.min(composer.current.scrollHeight, 180)}px`;
    }
  }, [draft]);
  useEffect(() => {
    if (scroll.current && follow.current) scroll.current.scrollTop = scroll.current.scrollHeight;
  }, [messages, stage]);
  useEffect(() => {
    if (!llms.some((item) => item.id === modelId))
      setModelId(config.default_llm_id || llms[0]?.id || '');
  }, [config, llms, modelId]);
  const selectedModel = llms.find((model) => model.id === modelId);
  const hasEmbedding = !!config.rag.embedding_model_id;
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
    if (documentIds && !documentIds.length) { notify('所选文档已失效，请新建对话。', 'error'); return; }
    if (Array.from(question).length > 16000) {
      notify('问题不能超过 16000 个字符，请精简后发送。', 'error');
      return;
    }
    if (!modelId) {
      onSettings();
      return;
    }
    if (mode !== 'keyword' && !hasEmbedding) {
      notify('请先在模型与设置中选择嵌入模型。', 'error');
      return;
    }
    if (removedRoots || removedDirectory) {
      setScopeOpen(true);
      setParamsOpen(false);
      return;
    }
    if (
      temperature &&
      (!Number.isFinite(Number(temperature)) || Number(temperature) < 0 || Number(temperature) > 2)
    ) {
      notify('温度应为 0 至 2 之间的数字。', 'error');
      return;
    }
    if (topP && (!Number.isFinite(Number(topP)) || Number(topP) < 0 || Number(topP) > 1)) {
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
    const update = (change: Partial<Message> | ((message: Message) => Partial<Message>)) => {
      if (mounted.current)
        setMessages((items) =>
          items.map((item) =>
            item.id === assistant.id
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
          document_ids: documentIds,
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
            setStage('正在生成回答');
          } else if (event === 'delta') {
            update((item) => ({ content: item.content + String(data.content || '') }));
            setStage('');
          } else if (event === 'reasoning') {
            update((item) => ({ reasoning: item.reasoning + String(data.content || '') }));
            setStage('正在思考');
          } else if (event === 'done') {
            complete = true;
            if (data.message) {
              const message = data.message as unknown as Message;
              setMessages((items) =>
                items.map((item) => (item.id === assistant.id ? message : item)),
              );
            }
          } else if (event === 'error') throw new Error(String(data.error || '模型请求失败'));
        },
      );
      if (!complete && !requestController.signal.aborted)
        throw new Error('模型连接已结束，回答未完成。');
    } catch (error) {
      update({ interrupted: true });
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
            {messages.map((message, index) => (
              <article key={message.id} className={`message message-${message.role}`}>
                <div className="message-avatar">
                  {message.role === 'assistant' ? <FileSearch size={19} /> : '你'}
                </div>
                <div className="message-main">
                  {message.role === 'assistant' && (
                    <div className="message-label">
                      DocumentIndexer
                      {index === messages.length - 1 && sending && <span>{stage}</span>}
                    </div>
                  )}
                  {message.reasoning && (
                    <details className="reasoning">
                      <summary>
                        <Sparkles size={14} />
                        模型思考
                        <ChevronDown size={14} />
                      </summary>
                      <p>{message.reasoning}</p>
                    </details>
                  )}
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
                        <button className="text-button" onClick={() => downloadText('文档分析.md', message.content + '\n\n## 参考来源\n' + message.sources.map((source, i) => '[' + (i + 1) + '] ' + source.title + ' — ' + source.path + '\n' + source.text).join('\n\n'))}>导出 Markdown</button>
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
        {documentIds !== null && <div className="catalog-chat-scope" role="status">
          <BookOpen size={16} /><span>本次对话限定在 {documentIds.length} 个指定文档内</span>
          {!messages.length && <select aria-label="文档分析方式" value="" disabled={sending} onChange={(event) => choosePrompt(event.target.value)}>
            <option value="">选择阅读与分析方式</option>
            {documentPrompts.slice(1).map(([name, prompt]) => <option key={name} value={prompt}>{name}</option>)}
          </select>}
        </div>}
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
            <div className="form-grid four">
              <Field label="思考强度">
                <select value={effort} onChange={(e) => changeOverride('effort', e.target.value)}>
                  <option value="">使用模型设置</option>
                  {selectedModel?.protocol === 'ollama' && (
                    <option value="enabled">开启（模型默认强度）</option>
                  )}
                  {['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'].map((value) => (
                    <option value={value} key={value}>
                      {value}
                    </option>
                  ))}
                </select>
              </Field>
              <Field label="温度">
                <TextInput
                  type="number"
                  min="0"
                  max="2"
                  step="0.1"
                  placeholder="模型默认"
                  value={temperature}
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
              留空时使用已保存的模型设置。临时参数按模型分别保留，思考强度以模型支持的取值为准。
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
                disabled={documentIds !== null}
                onClick={() => {
                  setScopeOpen(!scopeOpen);
                  setParamsOpen(false);
                }}
                aria-expanded={scopeOpen}
              >
                <FolderOpen size={15} />
                <span>
                  {documentIds !== null ? `${documentIds.length} 个指定文档` : removedRoots || removedDirectory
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
