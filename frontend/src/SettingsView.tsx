import { useEffect, useRef, useState } from 'react';
import {
  Activity,
  ArrowRight,
  BrainCircuit,
  Check,
  Database,
  Edit3,
  Layers3,
  Network,
  Plus,
  RefreshCw,
  Save,
  Settings2,
  SlidersHorizontal,
  Sparkles,
  Trash2,
  Zap,
} from 'lucide-react';
import type { AppConfig, ModelConfig, ModelKind } from './types';
import { ApiError, api, errorText, post } from './api';
import { rebaseSettings } from './configMerge';
import RecoveryPanel from './RecoveryPanel';
import type { Notify } from './App';
import { Button, Field, IconButton, Modal, PageHeader, Switch, TextInput } from './ui';
import ModelEditor, { kindLabels, newModel, protocolOptions } from './ModelEditor';
import { configuredEffort, ReasoningDetails, ReasoningEffortSelect, reasoningOverride } from './Reasoning';
const kindMeta = {
  llm: { icon: Sparkles, description: '理解你的问题，结合检索内容生成回答。' },
  embedding: { icon: Layers3, description: '将文档和问题转换为向量，用于语义检索。' },
  reranker: { icon: SlidersHorizontal, description: '可选配置，对候选内容重新排序。' },
};
export default function SettingsView({
  config,
  onSaved,
  notify,
  dismissNotice,
}: {
  config: AppConfig;
  onSaved: (config: AppConfig) => void;
  notify: Notify;
  dismissNotice: () => void;
}) {
  const [tab, setTab] = useState<'models' | 'retrieval' | 'indexing' | 'recovery'>('models');
  const [draft, setDraft] = useState(config);
  const [editing, setEditing] = useState<ModelConfig | null>(null);
  const [deleting, setDeleting] = useState<ModelConfig | null>(null);
  const [saving, setSaving] = useState(false);
  const saveLock = useRef(false);
  const draftBase = useRef(config);
  const [conflict, setConflict] = useState(false);
  const [testing, setTesting] = useState<string[]>([]);
  const [testEfforts, setTestEfforts] = useState<Record<string, string>>({});
  const [testResults, setTestResults] = useState<Record<string, { content?: string; reasoning?: string }>>({});
  const [visionTesting, setVisionTesting] = useState(false);
  const [visionEffort, setVisionEffort] = useState('');
  const [visionResult, setVisionResult] = useState('');
  const [visionReasoning, setVisionReasoning] = useState('');
  const visionModel = draft.models.find((model) => model.id === draft.indexing.vision?.model_id);
  const visionModelKey = JSON.stringify(visionModel ?? null);
  const visionRequest = useRef<AbortController | null>(null);
  useEffect(() => {
    setVisionTesting(false);
    setVisionResult('');
    setVisionReasoning('');
    setVisionEffort('');
    return () => {
      visionRequest.current?.abort();
      visionRequest.current = null;
    };
  }, [visionModelKey]);
  const [rebuilding, setRebuilding] = useState(false);
  const [error, setError] = useState('');
  const [confirmRebuild, setConfirmRebuild] = useState(false);
  const [ocrCapabilities, setOcrCapabilities] = useState<{
    image_ocr: boolean;
    pdf_ocr: boolean;
    languages: string[];
    error: string | null;
  } | null>(null);
  const [ocrError, setOcrError] = useState('');
  const [ocrRefresh, setOcrRefresh] = useState(0);
  useEffect(() => {
    if (draftBase.current === config || editing || deleting || saving || conflict) return;
    if (JSON.stringify(draft) === JSON.stringify(draftBase.current)) {
      draftBase.current = config;
      setDraft(config);
    }
  }, [config, draft, editing, deleting, saving, conflict]);
  useEffect(() => {
    if (tab !== 'indexing') return;
    const request = new AbortController();
    setOcrCapabilities(null);
    setOcrError('');
    api<NonNullable<typeof ocrCapabilities>>('/ocr/capabilities', { signal: request.signal })
      .then((value) => { if (!request.signal.aborted) setOcrCapabilities(value); })
      .catch((error) => { if (!request.signal.aborted) setOcrError(errorText(error)); });
    return () => request.abort();
  }, [tab, ocrRefresh]);
  const dirty = JSON.stringify(draft) !== JSON.stringify(draftBase.current);
  const missingLanguages = draft.indexing.ocr.enabled && ocrCapabilities?.image_ocr
    ? draft.indexing.ocr.languages.split('+').filter((language) => !ocrCapabilities.languages.includes(language))
    : [];
  async function save(next: AppConfig, quiet = false) {
    if (saveLock.current) throw new Error('正在保存设置，请稍后重试');
    saveLock.current = true;
    dismissNotice();
    setSaving(true);
    setError('');
    try {
      const put = (value: AppConfig) => api<AppConfig>('/config', { method: 'PUT', body: JSON.stringify(value) });
      let saved: AppConfig;
      try {
        saved = await put(next);
      } catch (error) {
        if (!(error instanceof ApiError) || error.status !== 409) throw error;
        const latest = await api<AppConfig>('/config');
        const rebased = rebaseSettings(draftBase.current, next, latest);
        if (!rebased) throw new ApiError('设置已在其他页面更新，当前修改仍保留。请核对后重新读取设置。', 409);
        saved = await put(rebased);
      }
      draftBase.current = saved;
      setDraft(saved);
      setConflict(false);
      onSaved(saved);
      if (!quiet) notify('设置已保存');
      return saved;
    } catch (error) {
      setError(errorText(error));
      if (error instanceof ApiError && error.status === 409) setConflict(true);
      throw error;
    } finally {
      saveLock.current = false;
      setSaving(false);
    }
  }
  async function reloadSettings() {
    if (saveLock.current) return;
    saveLock.current = true;
    dismissNotice();
    setSaving(true);
    try {
      const latest = await api<AppConfig>('/config');
      draftBase.current = latest;
      setDraft(latest);
      onSaved(latest);
      setEditing(null);
      setDeleting(null);
      setConflict(false);
      setError('');
    } catch (error) {
      setError(errorText(error));
    } finally {
      saveLock.current = false;
      setSaving(false);
    }
  }
  function clearModelTest(id: string) {
    setTestResults((current) => {
      const next = { ...current };
      delete next[id];
      return next;
    });
    setTestEfforts((current) => {
      const next = { ...current };
      delete next[id];
      return next;
    });
    if (draft.indexing.vision?.model_id === id) {
      setVisionResult('');
      setVisionReasoning('');
      setVisionEffort('');
    }
  }
  async function saveModel(model: ModelConfig) {
    const models = draft.models.some((item) => item.id === model.id)
      ? draft.models.map((item) => (item.id === model.id ? model : item))
      : [...draft.models, model];
    const next = { ...draft, models };
    if (model.kind === 'llm' && !next.default_llm_id) next.default_llm_id = model.id;
    if (model.kind === 'embedding' && !next.rag.embedding_model_id)
      next.rag = { ...next.rag, embedding_model_id: model.id };
    if (model.kind === 'reranker' && !next.rag.reranker_model_id)
      next.rag = { ...next.rag, reranker_model_id: model.id };
    await save(next, true);
    clearModelTest(model.id);
    setEditing(null);
    notify('模型配置已保存');
  }
  async function deleteModel() {
    if (!deleting) return;
    const id = deleting.id;
    const next = {
      ...draft,
      models: draft.models.filter((model) => model.id !== id),
      default_llm_id: draft.default_llm_id === id ? null : draft.default_llm_id,
      indexing: {
        ...draft.indexing,
        vision: {
          ...draft.indexing.vision,
          model_id: draft.indexing.vision?.model_id === id ? null : draft.indexing.vision?.model_id ?? null,
          max_images: draft.indexing.vision?.max_images ?? 20,
        },
      },
      rag: {
        ...draft.rag,
        embedding_model_id:
          draft.rag.embedding_model_id === id ? null : draft.rag.embedding_model_id,
        reranker_model_id: draft.rag.reranker_model_id === id ? null : draft.rag.reranker_model_id,
      },
    };
    try {
      await save(next, true);
      clearModelTest(id);
      setDeleting(null);
      notify('模型已删除');
    } catch {
      /* Error is displayed by save. */
    }
  }
  async function testModel(id: string) {
    setTesting((ids) => [...ids, id]);
    setTestResults((results) => ({ ...results, [id]: {} }));
    const model = draft.models.find((item) => item.id === id);
    const effort = testEfforts[id] || '';
    const parameters = model?.kind === 'llm' ? reasoningOverride(model, effort) : {};
    try {
      const result = await post<{
        ok: boolean;
        message: string;
        details?: { details?: { content?: string; reasoning?: string } };
      }>('/providers/test', { id, ...(effort && model?.kind === 'llm' ? { parameters } : {}) });
      if (result.ok && result.details?.details)
        setTestResults((results) => ({ ...results, [id]: result.details!.details! }));
      notify(
        result.message || (result.ok ? '连接测试成功' : '连接测试失败'),
        result.ok ? 'success' : 'error',
      );
    } catch (error) {
      notify(errorText(error), 'error');
    } finally {
      setTesting((ids) => ids.filter((item) => item !== id));
    }
  }
  async function testVision() {
    const id = draft.indexing.vision?.model_id;
    if (!id || visionRequest.current) return;
    const request = new AbortController();
    visionRequest.current = request;
    setVisionTesting(true);
    setVisionResult('');
    setVisionReasoning('');
    try {
      const parameters = reasoningOverride(visionModel, visionEffort);
      const result = await api<{ ok: boolean; description: string; reasoning?: string }>(
        '/providers/test',
        {
          method: 'POST',
          body: JSON.stringify({ id, vision: true, ...(visionEffort ? { parameters } : {}) }),
          signal: request.signal,
        },
      );
      if (request.signal.aborted || visionRequest.current !== request) return;
      setVisionResult(result.description);
      setVisionReasoning(result.reasoning || '');
      notify('视觉模型连接成功');
    } catch (error) {
      if (!request.signal.aborted && visionRequest.current === request) {
        notify(errorText(error), 'error');
      }
    } finally {
      if (visionRequest.current === request) {
        visionRequest.current = null;
        setVisionTesting(false);
      }
    }
  }
  async function rebuild() {
    setRebuilding(true);
    try {
      const current = dirty ? await save(draft, true) : draft;
      await post('/embeddings/rebuild', { model_id: current.rag.embedding_model_id });
      setConfirmRebuild(false);
      notify('向量生成任务已开始，可在资料库查看进度');
    } catch (error) {
      notify(errorText(error), 'error');
    } finally {
      setRebuilding(false);
    }
  }
  function rag<K extends keyof AppConfig['rag']>(key: K, value: AppConfig['rag'][K]) {
    setDraft((current) => ({ ...current, rag: { ...current.rag, [key]: value } }));
  }
  function indexing<K extends keyof AppConfig['indexing']>(
    key: K,
    value: AppConfig['indexing'][K],
  ) {
    setDraft((current) => ({ ...current, indexing: { ...current.indexing, [key]: value } }));
  }
  function modelSelect(
    kind: ModelKind,
    value: string | null,
    onChange: (value: string | null) => void,
  ) {
    return (
      <select value={value || ''} onChange={(e) => onChange(e.target.value || null)}>
        <option value="">{kind === 'reranker' ? '不使用重排模型' : '请选择模型'}</option>
        {draft.models
          .filter((model) => model.kind === kind)
          .map((model) => (
            <option value={model.id} key={model.id}>
              {model.name}
            </option>
          ))}
      </select>
    );
  }
  return (
    <div className="page-scroll">
      <div className="page-content settings-page">
        <PageHeader
          eyebrow="MAKE IT YOURS"
          title="模型与设置"
          description="选择喜欢的模型，按自己的方式检索与思考。"
        />
        <fieldset className="settings-fields" disabled={saving}>
        <div className="settings-tabs" role="tablist" aria-label="设置分类">
          {[
            { id: 'models', label: '模型服务', icon: BrainCircuit },
            { id: 'retrieval', label: '检索与 RAG', icon: Database },
            { id: 'indexing', label: '索引与监听', icon: Activity },
            { id: 'recovery', label: '文件恢复', icon: Database },
          ].map((item) => (
            <button
              key={item.id}
              role="tab"
              aria-selected={tab === item.id}
              className={tab === item.id ? 'active' : ''}
              onClick={() => setTab(item.id as typeof tab)}
            >
              <item.icon size={16} />
              {item.label}
            </button>
          ))}
        </div>
        {tab === 'models' && (
          <div className="model-groups">
            {(['llm', 'embedding', 'reranker'] as ModelKind[]).map((kind) => {
              const models = draft.models.filter((model) => model.kind === kind);
              const Icon = kindMeta[kind].icon;
              return (
                <section className="model-group" key={kind}>
                  <div className="model-group-heading">
                    <div>
                      <h2>
                        <Icon size={18} />
                        {kindLabels[kind]}
                        <span>{models.length}</span>
                        {kind === 'reranker' && <small>可选</small>}
                      </h2>
                      <p>{kindMeta[kind].description}</p>
                    </div>
                    <Button variant="secondary" onClick={() => setEditing(newModel(kind))}>
                      <Plus size={15} />
                      添加{kindLabels[kind]}
                    </Button>
                  </div>
                  {models.length ? (
                    <div className="models-grid">
                      {models.map((model) => (
                        <div className="model-card" key={model.id}>
                          <div className="model-card-top">
                            <div className={`model-symbol ${kind}`}>
                              <Icon size={22} />
                            </div>
                            <div>
                              <h3>{model.name}</h3>
                              <p>
                                {protocolOptions[kind].find((item) => item.value === model.protocol)
                                  ?.label || model.protocol}
                              </p>
                            </div>
                            {(draft.default_llm_id === model.id ||
                              draft.rag.embedding_model_id === model.id ||
                              draft.rag.reranker_model_id === model.id) && (
                              <span className="default-badge">
                                <Check size={10} />
                                默认
                              </span>
                            )}
                          </div>
                          <div className="model-identifier">{model.model}</div>
                          <p className="model-endpoint" title={model.endpoint}>
                            {model.endpoint}
                          </p>
                          {kind === 'llm' && (
                            <label className="test-effort">
                              <span>测试思考强度</span>
                              <ReasoningEffortSelect
                                model={model}
                                value={testEfforts[model.id] || ''}
                                onChange={(value) => setTestEfforts((current) => ({ ...current, [model.id]: value }))}
                                ariaLabel={`测试思考强度 ${model.name}`}
                                disabled={testing.includes(model.id)}
                              />
                            </label>
                          )}
                          <div className="model-card-bottom">
                            <button
                              className="text-button"
                              disabled={testing.includes(model.id)}
                              onClick={() => void testModel(model.id)}
                            >
                              <Zap
                                size={13}
                                className={testing.includes(model.id) ? 'pulse' : ''}
                              />
                              {testing.includes(model.id) ? (
                                <span role="status">
                                  {kind === 'llm' && (testEfforts[model.id] || configuredEffort(model)) !== 'none'
                                    ? '正在思考'
                                    : '正在测试…'}
                                </span>
                              ) : '测试连接'}
                            </button>
                            <div>
                              <IconButton
                                label={`编辑模型 ${model.name}`}
                                disabled={testing.includes(model.id) || (visionTesting && visionModel?.id === model.id)}
                                onClick={() => setEditing(model)}
                              >
                                <Edit3 size={15} />
                              </IconButton>
                              <IconButton
                                label={`删除模型 ${model.name}`}
                                disabled={testing.includes(model.id) || (visionTesting && visionModel?.id === model.id)}
                                onClick={() => setDeleting(model)}
                              >
                                <Trash2 size={15} />
                              </IconButton>
                            </div>
                          </div>
                          {kind === 'llm' && testResults[model.id] && (
                            <>
                              <ReasoningDetails content={testResults[model.id].reasoning || ''} />
                              {testResults[model.id].content && (
                                <div className="model-test-answer" role="region" aria-label="模型测试回答">
                                  {testResults[model.id].content}
                                </div>
                              )}
                            </>
                          )}
                        </div>
                      ))}
                    </div>
                  ) : (
                    <button className="model-empty" onClick={() => setEditing(newModel(kind))}>
                      <span>
                        <Plus size={20} />
                      </span>
                      <strong>连接你的第一个{kindLabels[kind]}</strong>
                      <p>
                        {kind === 'llm'
                          ? 'OpenAI 兼容接口、Claude、Ollama 或自定义 API'
                          : kind === 'embedding'
                            ? '连接嵌入服务，开始向量与混合检索'
                            : '按需启用，进一步优化检索结果的顺序'}
                      </p>
                      <ArrowRight size={17} />
                    </button>
                  )}
                </section>
              );
            })}
            <section className="settings-section">
              <h2>
                <Settings2 size={18} />
                默认模型
              </h2>
              <div className="form-grid">
                <Field label="默认对话模型">
                  {modelSelect('llm', draft.default_llm_id, (id) =>
                    setDraft((current) => ({ ...current, default_llm_id: id })),
                  )}
                </Field>
                <Field label="默认嵌入模型">
                  {modelSelect('embedding', draft.rag.embedding_model_id, (id) =>
                    rag('embedding_model_id', id),
                  )}
                </Field>
                <Field label="默认重排模型">
                  {modelSelect('reranker', draft.rag.reranker_model_id, (id) =>
                    rag('reranker_model_id', id),
                  )}
                </Field>
              </div>
            </section>
          </div>
        )}
        {tab === 'retrieval' && (
          <>
            <section className="settings-section">
              <h2>
                <Database size={18} />
                检索方式
              </h2>
              <p>经典搜索、向量检索和混合检索均可单独使用，重排可在检索时开启。</p>
              <div className="form-grid">
                <Field label="默认检索模式">
                  <select
                    value={draft.rag.default_mode}
                    onChange={(e) =>
                      rag('default_mode', e.target.value as AppConfig['rag']['default_mode'])
                    }
                  >
                    <option value="keyword">经典搜索</option>
                    <option value="vector">向量检索</option>
                    <option value="hybrid">混合检索</option>
                  </select>
                </Field>
                <Field label="嵌入模型">
                  {modelSelect('embedding', draft.rag.embedding_model_id, (id) =>
                    rag('embedding_model_id', id),
                  )}
                </Field>
                <Field label="重排模型">
                  {modelSelect('reranker', draft.rag.reranker_model_id, (id) =>
                    rag('reranker_model_id', id),
                  )}
                </Field>
                <Field label="返回结果数量" hint="最终提供给界面与对话模型的片段数量">
                  <TextInput
                    type="number"
                    min="1"
                    max="50"
                    value={draft.rag.top_k}
                    onChange={(e) => rag('top_k', Number(e.target.value))}
                  />
                </Field>
                <Field label="候选片段数量" hint="混合排序与重排之前的候选数量">
                  <TextInput
                    type="number"
                    min={draft.rag.top_k}
                    max="500"
                    value={draft.rag.candidate_k}
                    onChange={(e) => rag('candidate_k', Number(e.target.value))}
                  />
                </Field>
                <Field label="RRF 平滑常数" hint="合并关键词和向量结果时使用">
                  <TextInput
                    type="number"
                    min="1"
                    max="1000"
                    value={draft.rag.rrf_k}
                    onChange={(e) => rag('rrf_k', Number(e.target.value))}
                  />
                </Field>
              </div>
              <Field
                label={`混合检索中的向量权重：${Math.round(draft.rag.vector_weight * 100)}%`}
                hint="其余权重分配给关键词搜索。0% 仅使用关键词，100% 仅使用语义检索。"
              >
                <div className="range-row">
                  <span>关键词</span>
                  <input
                    aria-label="向量权重"
                    type="range"
                    min="0"
                    max="1"
                    step="0.05"
                    value={draft.rag.vector_weight}
                    onChange={(e) => rag('vector_weight', Number(e.target.value))}
                  />
                  <span>语义</span>
                </div>
              </Field>
            </section>
            <section className="settings-section">
              <h2>
                <Layers3 size={18} />
                文档分段与上下文
              </h2>
              <p>按 Unicode 字符切分文本，并保留相邻片段的重叠内容。</p>
              <div className="form-grid">
                <Field label="片段长度（字符）">
                  <TextInput
                    type="number"
                    min="100"
                    max="16000"
                    value={draft.rag.chunk_size}
                    onChange={(e) => rag('chunk_size', Number(e.target.value))}
                  />
                </Field>
                <Field label="重叠长度（字符）">
                  <TextInput
                    type="number"
                    min="0"
                    max={draft.rag.chunk_size - 1}
                    value={draft.rag.chunk_overlap}
                    onChange={(e) => rag('chunk_overlap', Number(e.target.value))}
                  />
                </Field>
                <Field label="最大检索上下文（字符）">
                  <TextInput
                    type="number"
                    min="1000"
                    max="200000"
                    value={draft.rag.max_context_chars}
                    onChange={(e) => rag('max_context_chars', Number(e.target.value))}
                  />
                </Field>
              </div>
            </section>
            <section className="settings-section embedding-section">
              <div>
                <h2>
                  <RefreshCw size={18} />
                  生成文档向量
                </h2>
                <p>为当前嵌入模型生成向量。新增或变化的文件会在后台自动处理。</p>
              </div>
              <Button
                variant="secondary"
                disabled={!draft.rag.embedding_model_id}
                onClick={() => setConfirmRebuild(true)}
              >
                重新生成向量
              </Button>
            </section>
          </>
        )}
        {tab === 'indexing' && (
          <>
            <section className="settings-section">
              <h2>
                <Activity size={18} />
                文件变更监听
              </h2>
              <div className="setting-row">
                <div>
                  <strong>自动监听</strong>
                  <p>通过系统文件通知及时更新索引，并定期检查目录变化。</p>
                </div>
                <Switch
                  label="全局文件监听"
                  checked={draft.indexing.watch_enabled}
                  onChange={(value) => indexing('watch_enabled', value)}
                />
              </div>
              <div className="form-grid">
                <Field label="合并事件间隔（毫秒）" hint="将连续保存产生的重复事件合并处理">
                  <TextInput
                    type="number"
                    min="100"
                    max="30000"
                    value={draft.indexing.debounce_ms}
                    onChange={(e) => indexing('debounce_ms', Number(e.target.value))}
                  />
                </Field>
                <Field label="目录核对间隔（秒）" hint="适用于网络目录、系统漏报以及离线后的变化">
                  <TextInput
                    type="number"
                    min="5"
                    max="86400"
                    value={draft.indexing.poll_interval_secs}
                    onChange={(e) => indexing('poll_interval_secs', Number(e.target.value))}
                  />
                </Field>
              </div>
            </section>
            <section className="settings-section">
              <h2>
                <Network size={18} />
                文件范围
              </h2>
              <div className="form-grid">
                <Field label="单个文件大小上限（MiB）">
                  <TextInput
                    type="number"
                    min="1"
                    max="512"
                    value={draft.indexing.max_file_size_mb}
                    onChange={(e) => indexing('max_file_size_mb', Number(e.target.value))}
                  />
                </Field>
              </div>
              <Field
                label="排除规则"
                hint="每行一条规则，可使用 * 通配符。例如 .git、node_modules、~$*。"
              >
                <textarea
                  aria-label="排除规则"
                  className="code-input"
                  rows={7}
                  value={draft.indexing.exclude_patterns.join('\n')}
                  onChange={(e) => indexing('exclude_patterns', e.target.value.split('\n'))}
                  spellCheck={false}
                />
              </Field>
            </section>
            <section className="settings-section">
              <h2><Sparkles size={18} />多模态语义索引（MRAG）</h2>
              <p>分析原始图片、Office 内嵌图片及 PDF 页面，生成可供全文检索、向量检索和对话使用的图片描述。</p>
              <div className="form-grid">
                <Field label="视觉模型" hint="仅选择能够理解图片的模型；未选择时关闭图片语义索引。">
                  <select
                    aria-label="视觉模型"
                    value={draft.indexing.vision?.model_id ?? ''}
                    disabled={visionTesting}
                    onChange={(e) => indexing('vision', { max_images: draft.indexing.vision?.max_images ?? 20, model_id: e.target.value || null })}
                  >
                    <option value="">关闭视觉分析</option>
                    {draft.models.filter((model) => model.kind === 'llm' && (['openai_chat', 'openai_responses', 'anthropic', 'ollama'].includes(model.protocol) || (model.protocol === 'custom' && JSON.stringify(model.request_template).includes('"{{messages}}"')))).map((model) => <option key={model.id} value={model.id}>{model.name}</option>)}
                  </select>
                </Field>
                <Field label="每份文档分析数量上限" hint="限制图片数或 PDF 页数，每份文档最多处理 300 秒。">
                  <TextInput
                    type="number"
                    min="1"
                    max="100"
                    value={draft.indexing.vision?.max_images ?? 20}
                    disabled={!draft.indexing.vision?.model_id}
                    onChange={(e) => indexing('vision', { model_id: draft.indexing.vision?.model_id ?? null, max_images: Number(e.target.value) })}
                  />
                </Field>
              </div>
              <div className="setting-row vision-test-controls">
                <div>
                  <strong>视觉模型测试</strong>
                  <p>使用内置测试图片确认模型能接收图片并生成描述，不会发送资料库中的文件。</p>
                </div>
                <div className="vision-test-actions">
                  <label className="test-effort">
                    <span>思考强度</span>
                    <ReasoningEffortSelect
                      model={visionModel}
                      value={visionEffort}
                      onChange={setVisionEffort}
                      ariaLabel="视觉模型测试思考强度"
                      disabled={!visionModel || visionTesting}
                    />
                  </label>
                  <Button variant="secondary" disabled={!draft.indexing.vision?.model_id || visionTesting || saving} onClick={testVision}>
                    {visionTesting ? (
                      <span role="status">
                        {(visionEffort || configuredEffort(visionModel)) === 'none' ? '正在测试…' : '正在思考'}
                      </span>
                    ) : '测试视觉模型'}
                  </Button>
                </div>
              </div>
              <ReasoningDetails content={visionReasoning} />
              {visionResult && <div className="vision-test-result" role="region" aria-label="视觉模型测试结果" aria-live="polite" tabIndex={0}>{visionResult}</div>}
              <p>启用后，图片将发送到所选模型的接口。使用本地视觉模型可在服务器本地分析。PDF 需要安装 Poppler；保存后重新检查资料库。</p>
            </section>
            <section className="settings-section">
              <h2><Network size={18} />光学字符识别（OCR）</h2>
              <div className="setting-row">
                <div>
                  <strong>扫描文档和图片索引</strong>
                  <p>识别图片及 PDF 页面中的文字。识别在服务器本地完成。</p>
                </div>
                <Switch
                  label="启用 OCR"
                  checked={draft.indexing.ocr.enabled}
                  disabled={!draft.indexing.ocr.enabled && !ocrCapabilities?.image_ocr}
                  onChange={(enabled) => indexing('ocr', { ...draft.indexing.ocr, enabled })}
                />
              </div>
              <div className="setting-row">
                <div>
                  <strong>引擎状态</strong>
                  <p role="status">{ocrError || (ocrCapabilities
                    ? ocrCapabilities.image_ocr
                      ? ocrCapabilities.pdf_ocr ? '图片与 PDF OCR 可用' : '图片 OCR 可用；尚未安装 Poppler'
                      : ocrCapabilities.error || 'OCR 引擎不可用'
                    : '正在检查 OCR 引擎…')}</p>
                </div>
                <Button variant="secondary" onClick={() => setOcrRefresh((value) => value + 1)}>重新检查</Button>
              </div>
              <div className="form-grid">
                <Field label="OCR 语言" hint="语言代码使用 + 分隔，例如 chi_sim+eng">
                  <TextInput
                    aria-label="OCR 语言"
                    value={draft.indexing.ocr.languages}
                    disabled={!draft.indexing.ocr.enabled}
                    onChange={(e) => indexing('ocr', { ...draft.indexing.ocr, languages: e.target.value })}
                  />
                </Field>
                <Field label="PDF OCR 页数上限" hint="仅统计需要识别的页面，每份文档最多处理 120 秒。">
                  <TextInput
                    type="number"
                    min="1"
                    max="100"
                    value={draft.indexing.ocr.max_pages}
                    disabled={!draft.indexing.ocr.enabled}
                    onChange={(e) => indexing('ocr', { ...draft.indexing.ocr, max_pages: Number(e.target.value) })}
                  />
                </Field>
              </div>
              {!!ocrCapabilities?.languages.length && (
                <details className="ocr-language-list">
                  <summary>查看已安装语言（{ocrCapabilities.languages.length}）</summary>
                  <div>{ocrCapabilities.languages.join(', ')}</div>
                </details>
              )}
              {missingLanguages.length > 0 && <p className="ocr-language-missing" role="status">尚未安装：{missingLanguages.join(', ')}</p>}
              <div className="setting-row">
                <div>
                  <strong>识别含文本层的 PDF 页面</strong>
                  <p>补充同一页面内扫描图片中的文字，保留已有正文，并减少重复文本。优先识别无文本页。</p>
                </div>
                <Switch
                  label="识别含文本层的 PDF 页面"
                  checked={draft.indexing.ocr.pdf_all_pages}
                  disabled={!draft.indexing.ocr.enabled || !ocrCapabilities?.pdf_ocr}
                  onChange={(enabled) => indexing('ocr', { ...draft.indexing.ocr, pdf_all_pages: enabled })}
                />
              </div>
              <p>保存后重新检查所有资料库。OCR 需要服务器安装 Tesseract 和相应语言数据；扫描 PDF 另需 Poppler。</p>
            </section>
          </>
        )}
        {tab === 'recovery' && <RecoveryPanel />}
        </fieldset>
        {(tab !== 'recovery' || dirty || conflict || error) && <div className={`settings-save ${dirty ? 'dirty' : ''}`}>
          {!editing && !deleting && error && (
            <p className="settings-save-error" role="alert">{error}</p>
          )}
          <span>{conflict ? '设置存在保存冲突' : dirty ? '有尚未保存的设置' : '设置已同步'}</span>
          <div>
            <Button
              variant="secondary"
              disabled={(!dirty && !conflict) || saving}
              onClick={() => {
                if (conflict || draftBase.current.revision !== config.revision) {
                  void reloadSettings();
                  return;
                }
                setDraft(draftBase.current);
                setError('');
              }}
            >
              {conflict ? '放弃修改并重新读取' : '还原未保存修改'}
            </Button>
            <Button
              disabled={!dirty}
              busy={saving}
              onClick={() =>
                void save({
                  ...draft,
                  indexing: {
                    ...draft.indexing,
                    exclude_patterns: draft.indexing.exclude_patterns
                      .map((value) => value.trim())
                      .filter(Boolean),
                  },
                }).catch(() => {})
              }
            >
              <Save size={15} />
              保存设置
            </Button>
          </div>
        </div>}
      </div>
      {editing && (
        <ModelEditor
          initial={editing}
          existing={draft.models.some((model) => model.id === editing.id)}
          onClose={() => setEditing(null)}
          onSave={saveModel}
        />
      )}{' '}
      {deleting && (
        <Modal
          title={`删除${kindLabels[deleting.kind]}？`}
          description="删除后，可以重新添加模型配置。"
          onClose={() => {
            if (!saving) setDeleting(null);
          }}
        >
          <div className="modal-body">
            <p className="delete-name">{deleting.name}</p>
            {error && <p className="inline-error">{error}</p>}
          </div>
          <div className="modal-actions">
            <Button variant="secondary" onClick={() => setDeleting(null)}>
              取消
            </Button>
            <Button variant="danger" busy={saving} onClick={() => void deleteModel()}>
              删除模型
            </Button>
          </div>
        </Modal>
      )}
      {confirmRebuild && (
        <Modal
          title="重新生成文档向量？"
          description="将使用当前嵌入模型处理已索引的文档片段。调用远程接口时可能产生费用。"
          onClose={() => {
            if (!rebuilding) setConfirmRebuild(false);
          }}
        >
          <div className="modal-body">
            <p>
              当前模型：
              {draft.models.find((model) => model.id === draft.rag.embedding_model_id)?.name}
            </p>
          </div>
          <div className="modal-actions">
            <Button variant="secondary" onClick={() => setConfirmRebuild(false)}>
              取消
            </Button>
            <Button busy={rebuilding} onClick={() => void rebuild()}>
              开始生成
            </Button>
          </div>
        </Modal>
      )}
    </div>
  );
}
