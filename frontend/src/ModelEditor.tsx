import { newId } from './id';
import { useRef, useState } from 'react';
import { ChevronDown, KeyRound, SlidersHorizontal } from 'lucide-react';
import type { ModelConfig, ModelKind } from './types';
import { Button, Field, Modal, Switch, TextInput } from './ui';
import { configuredEffort, openAiSamplingRestricted, ReasoningEffortSelect, unsupportedOpenAiEffort } from './Reasoning';
export const protocolOptions: Record<
  ModelKind,
  { value: string; label: string; endpoint: string }[]
> = {
  llm: [
    {
      value: 'openai_chat',
      label: 'OpenAI Chat Completions',
      endpoint: 'https://api.openai.com/v1/chat/completions',
    },
    {
      value: 'openai_responses',
      label: 'OpenAI Responses',
      endpoint: 'https://api.openai.com/v1/responses',
    },
    {
      value: 'anthropic',
      label: 'Anthropic Messages',
      endpoint: 'https://api.anthropic.com/v1/messages',
    },
    { value: 'ollama', label: 'Ollama', endpoint: 'http://127.0.0.1:11434/api/chat' },
    { value: 'custom', label: '自定义 JSON 接口', endpoint: '' },
  ],
  embedding: [
    {
      value: 'openai_embeddings',
      label: 'OpenAI Embeddings',
      endpoint: 'https://api.openai.com/v1/embeddings',
    },
    { value: 'ollama', label: 'Ollama', endpoint: 'http://127.0.0.1:11434/api/embed' },
    { value: 'custom', label: '自定义 JSON 接口', endpoint: '' },
  ],
  reranker: [
    { value: 'cohere', label: 'Cohere Rerank', endpoint: 'https://api.cohere.com/v2/rerank' },
    { value: 'jina', label: 'Jina Reranker', endpoint: 'https://api.jina.ai/v1/rerank' },
    { value: 'custom', label: '自定义 JSON 接口', endpoint: '' },
  ],
};
export const kindLabels: Record<ModelKind, string> = {
  llm: '对话模型',
  embedding: '嵌入模型',
  reranker: '重排模型',
};
export function newModel(kind: ModelKind): ModelConfig {
  return {
    id: newId(),
    name: '',
    kind,
    protocol: protocolOptions[kind][0].value,
    endpoint: protocolOptions[kind][0].endpoint,
    model: '',
    api_key: '',
    has_api_key: false,
    clear_api_key: false,
    headers: {},
    parameters: {},
    request_template: null,
    response_path: null,
    timeout_secs: 120,
  };
}
function objectValue(raw: string, label: string): Record<string, unknown> {
  let value: unknown;
  try {
    value = JSON.parse(raw || '{}');
  } catch {
    throw new Error(`${label}需要填写有效的 JSON。`);
  }
  if (!value || typeof value !== 'object' || Array.isArray(value))
    throw new Error(`${label}需要填写 JSON 对象。`);
  return value as Record<string, unknown>;
}
function objectField(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}
const tokenAliases = ['max_tokens', 'max_completion_tokens', 'max_output_tokens'];
export default function ModelEditor({
  initial,
  existing,
  onClose,
  onSave,
}: {
  initial: ModelConfig;
  existing: boolean;
  onClose: () => void;
  onSave: (model: ModelConfig) => Promise<void>;
}) {
  const [model, setModel] = useState(initial);
  const [headers, setHeaders] = useState(JSON.stringify(initial.headers, null, 2));
  const [parameters, setParameters] = useState(JSON.stringify(initial.parameters, null, 2));
  const [template, setTemplate] = useState(
    initial.request_template ? JSON.stringify(initial.request_template, null, 2) : '',
  );
  const [responsePath, setResponsePath] = useState(initial.response_path || '');
  const [busy, setBusy] = useState(false);
  const savePending = useRef(false);
  const [error, setError] = useState('');
  function update<K extends keyof ModelConfig>(key: K, value: ModelConfig[K]) {
    setModel((current) => ({ ...current, [key]: value }));
  }
  function parameter(key: string) {
    try {
      const params = objectValue(parameters, '模型参数');
      const options = objectField(params.options);
      let value = params[key];
      if (key === tokenKey) {
        value ??= tokenAliases.map((name) => params[name]).find((item) => item != null);
        if (model.protocol === 'ollama') value = options.num_predict ?? value;
      } else if (model.protocol === 'ollama') value = options[key] ?? value;
      return value == null ? '' : String(value);
    } catch {
      return '';
    }
  }
  function effort() {
    try {
      return configuredEffort({ ...model, parameters: objectValue(parameters, '模型参数') });
    } catch {
      return '';
    }
  }
  function changeParameter(key: string, value: string, numeric = true) {
    try {
      const params = objectValue(parameters, '模型参数');
      if (key === tokenKey) for (const alias of tokenAliases) delete params[alias];
      if (model.protocol === 'ollama') {
        const options = { ...objectField(params.options) };
        const nativeKey = key === tokenKey ? 'num_predict' : key;
        delete params[key];
        if (!value) delete options[nativeKey];
        else options[nativeKey] = numeric ? Number(value) : value;
        if (Object.keys(options).length) params.options = options;
        else delete params.options;
      } else {
        if (!value) delete params[key];
        else params[key] = numeric ? Number(value) : value;
      }
      setParameters(JSON.stringify(params, null, 2));
      setError('');
    } catch (error) {
      setError((error as Error).message);
    }
  }
  function changeEffort(value: string) {
    try {
      const params = objectValue(parameters, '模型参数');
      if (model.protocol === 'openai_responses') {
        delete params.reasoning_effort;
        const reasoning = { ...((params.reasoning as Record<string, unknown>) || {}) };
        if (value) reasoning.effort = value;
        else delete reasoning.effort;
        if (Object.keys(reasoning).length) params.reasoning = reasoning;
        else delete params.reasoning;
      } else if (model.protocol === 'anthropic') {
        delete params.reasoning_effort;
        const output = { ...((params.output_config as Record<string, unknown>) || {}) };
        if (value && value !== 'none') {
          output.effort = value;
          params.thinking = { type: 'adaptive' };
        } else {
          delete output.effort;
          if (value === 'none') params.thinking = { type: 'disabled' };
          else delete params.thinking;
        }
        if (Object.keys(output).length) params.output_config = output;
        else delete params.output_config;
      } else if (model.protocol === 'ollama') {
        delete params.reasoning_effort;
        if (!value) delete params.think;
        else params.think = value === 'none' ? false : value === 'enabled' ? true : value;
      } else {
        if (value) params.reasoning_effort = value;
        else delete params.reasoning_effort;
        const thinking = objectField(params.thinking);
        if (model.protocol === 'openai_chat' && (thinking.type === 'enabled' || thinking.type === 'disabled')) {
          if (value) params.thinking = { ...thinking, type: value === 'none' ? 'disabled' : 'enabled' };
          else delete params.thinking;
        }
      }
      setParameters(JSON.stringify(params, null, 2));
      setError('');
    } catch (error) {
      setError((error as Error).message);
    }
  }
  function changeProtocol(protocol: string) {
    const next = protocolOptions[model.kind].find((option) => option.value === protocol);
    if (!next || next.value === model.protocol) return;
    const current = protocolOptions[model.kind].find((option) => option.value === model.protocol);
    let endpoint = model.endpoint === current?.endpoint || !model.endpoint ? next.endpoint : model.endpoint;
    const openAiProtocols = ['openai_chat', 'openai_responses'];
    if (model.kind === 'llm' && openAiProtocols.includes(model.protocol) && openAiProtocols.includes(protocol)) {
      try {
        const params = objectValue(parameters, '模型参数');
        const strength = configuredEffort({ ...model, parameters: params });
        const tokens = params[tokenKey] ?? tokenAliases.map((key) => params[key]).find((value) => value != null);
        for (const key of tokenAliases) delete params[key];
        delete params.reasoning_effort;
        if (protocol === 'openai_responses') {
          const thinking = objectField(params.thinking);
          if (thinking.type === 'enabled' || thinking.type === 'disabled') delete params.thinking;
          const reasoning = { ...objectField(params.reasoning) };
          if (strength) reasoning.effort = strength;
          else delete reasoning.effort;
          if (Object.keys(reasoning).length) params.reasoning = reasoning;
          else delete params.reasoning;
          if (tokens != null) params.max_output_tokens = tokens;
        } else {
          delete params.reasoning;
          if (strength) params.reasoning_effort = strength;
          if (tokens != null) params.max_completion_tokens = tokens;
        }
        if (endpoint === model.endpoint) {
          try {
            const url = new URL(endpoint);
            const oldSuffix = model.protocol === 'openai_chat' ? '/chat/completions' : '/responses';
            const newSuffix = protocol === 'openai_chat' ? '/chat/completions' : '/responses';
            const path = url.pathname.replace(/\/$/, '');
            if (path.endsWith(oldSuffix)) {
              url.pathname = path.slice(0, -oldSuffix.length) + newSuffix;
              endpoint = url.toString();
            }
          } catch {
            // The address can still be edited before saving.
          }
        }
        setParameters(JSON.stringify(params, null, 2));
        setError('');
      } catch (error) {
        setError((error as Error).message);
        return;
      }
    }
    setModel((item) => ({ ...item, protocol: next.value, endpoint }));
  }
  async function save() {
    if (savePending.current) return;
    savePending.current = true;
    setError('');
    try {
      const url = new URL(model.endpoint);
      if (!['https:', 'http:'].includes(url.protocol))
        throw new Error('接口地址需要使用 http 或 https。');
      if (!model.name.trim() || !model.model.trim()) throw new Error('请填写显示名称和模型标识。');
      const parsedHeaders = objectValue(headers, '请求头');
      if (Object.values(parsedHeaders).some((value) => typeof value !== 'string'))
        throw new Error('请求头的值需要是字符串。');
      const parsedParameters = objectValue(parameters, '模型参数');
      if (unsupportedOpenAiEffort(model, configuredEffort({ ...model, parameters: parsedParameters })))
        throw new Error('当前模型不支持所选思考强度，请选择低、高或极高。');
      const parsedTemplate = template.trim() ? objectValue(template, '请求模板') : null;
      if (
        model.protocol === 'custom' &&
        (!parsedTemplate || (responsePath !== '' && !responsePath.startsWith('/')))
      )
        throw new Error('自定义接口需要请求模板。响应路径以 / 开头，留空时读取完整响应。');
      setBusy(true);
      await onSave({
        ...model,
        name: model.name.trim(),
        model: model.model.trim(),
        endpoint: model.endpoint.trim(),
        headers: parsedHeaders as Record<string, string>,
        parameters: parsedParameters,
        request_template: parsedTemplate,
        response_path: model.protocol === 'custom' ? responsePath : responsePath || null,
      });
    } catch (error) {
      setError((error as Error).message);
    } finally {
      savePending.current = false;
      setBusy(false);
    }
  }
  const tokenKey =
    model.protocol === 'openai_chat'
      ? 'max_completion_tokens'
      : model.protocol === 'openai_responses'
        ? 'max_output_tokens'
        : 'max_tokens';
  const samplingRestricted = openAiSamplingRestricted(model, effort());
  return (
    <Modal
      wide
      title={`${existing ? '编辑' : '添加'}${kindLabels[model.kind]}`}
      description="连接云端服务或本地模型，使用完整的 API 地址。"
      onClose={() => {
        if (!savePending.current) onClose();
      }}
    >
      <form
        onSubmit={(e) => {
          e.preventDefault();
          void save();
        }}
      >
        <fieldset className="modal-body model-editor" disabled={busy}>
          <div className="form-grid">
            <Field label="显示名称">
              <TextInput
                aria-label="模型显示名称"
                required
                placeholder="为这个模型起一个名字"
                value={model.name}
                onChange={(e) => update('name', e.target.value)}
              />
            </Field>
            <Field label="接口协议">
              <select
                aria-label="接口协议"
                value={model.protocol}
                onChange={(e) => changeProtocol(e.target.value)}
              >
                {protocolOptions[model.kind].map((option) => (
                  <option key={option.value} value={option.value}>
                    {option.label}
                  </option>
                ))}
              </select>
            </Field>
          </div>
          <Field label="接口地址" hint="填写完整请求地址，可以使用 OpenAI 兼容服务或自己的 API。">
            <TextInput
              required
              type="url"
              aria-label="接口地址"
              value={model.endpoint}
              onChange={(e) => update('endpoint', e.target.value)}
              placeholder="https://example.com/v1/chat/completions"
            />
          </Field>
          <div className="form-grid">
            <Field label="模型标识">
              <TextInput
                required
                aria-label="模型标识"
                placeholder="服务端提供的模型 ID"
                value={model.model}
                onChange={(e) => update('model', e.target.value)}
              />
            </Field>
            <Field label="请求超时（秒）">
              <TextInput
                required
                aria-label="请求超时"
                type="number"
                min="1"
                max="1800"
                value={model.timeout_secs}
                onChange={(e) => update('timeout_secs', Number(e.target.value))}
              />
            </Field>
          </div>
          <Field
            label="API Key"
            hint={
              model.has_api_key
                ? '已保存密钥。留空时保留，输入新密钥后替换。'
                : '本地模型服务无需认证时，可以留空。'
            }
          >
            <div className="key-input">
              <KeyRound size={16} />
              <TextInput
                aria-label="API Key"
                type="password"
                autoComplete="new-password"
                value={model.api_key}
                onChange={(e) => {
                  update('api_key', e.target.value);
                  update('clear_api_key', false);
                }}
                placeholder={model.has_api_key ? '已保存 · 输入新密钥以替换' : '输入 API Key'}
              />
            </div>
          </Field>
          {model.has_api_key && (
            <div className="clear-key">
              <Switch
                label="清除已保存密钥"
                checked={model.clear_api_key}
                onChange={(value) => update('clear_api_key', value)}
              />
              <span>清除已保存密钥</span>
            </div>
          )}
          {model.kind === 'llm' && (
            <div className="parameter-section">
              <h3>
                <SlidersHorizontal size={15} />
                生成参数
              </h3>
              <div className="form-grid">
                <Field label="默认思考强度">
                  <ReasoningEffortSelect
                    ariaLabel="默认思考强度"
                    model={model}
                    value={effort()}
                    onChange={changeEffort}
                    defaultLabel="使用服务端默认值"
                  />
                </Field>
                <Field label="最大输出长度">
                  <TextInput
                    type="number"
                    min="1"
                    placeholder="使用服务端默认值"
                    value={parameter(tokenKey)}
                    onChange={(e) => changeParameter(tokenKey, e.target.value)}
                  />
                </Field>
                <Field label="温度">
                  <TextInput
                    aria-label="模型温度"
                    type="number"
                    min="0"
                    max="2"
                    step="0.1"
                    placeholder="不发送"
                    value={parameter('temperature')}
                    disabled={samplingRestricted}
                    onChange={(e) => changeParameter('temperature', e.target.value)}
                  />
                </Field>
                <Field label="Top P">
                  <TextInput
                    type="number"
                    min="0"
                    max="1"
                    step="0.05"
                    placeholder="不发送"
                    value={parameter('top_p')}
                    disabled={samplingRestricted}
                    onChange={(e) => changeParameter('top_p', e.target.value)}
                  />
                </Field>
              </div>
              <p className="field-hint">
                {samplingRestricted
                  ? '当前 OpenAI 模型启用思考时不接受温度和 Top P；原设置仍会保存。'
                  : '使用模型支持的思考强度和输出长度。Responses 接口会在启用思考时请求思考摘要；可在高级接口配置中调整。'}
              </p>
            </div>
          )}
          <details className="advanced-settings" open={model.protocol === 'custom'}>
            <summary>
              高级接口配置
              <ChevronDown size={16} />
            </summary>
            <Field
              label="模型参数 JSON"
              hint="可填写 dimensions、seed、stop 等接口参数。上方的生成参数会同步显示在此处。"
            >
              <textarea
                className="code-input"
                aria-label="模型参数 JSON"
                value={parameters}
                onChange={(e) => setParameters(e.target.value)}
                rows={6}
                spellCheck={false}
              />
            </Field>
            <Field
              label="自定义请求头 JSON"
              hint="已保存的敏感请求头显示为 __SAVED_SECRET__，保存时保留原值。"
            >
              <textarea
                className="code-input"
                aria-label="请求头 JSON"
                value={headers}
                onChange={(e) => setHeaders(e.target.value)}
                rows={4}
                spellCheck={false}
              />
            </Field>
            {model.protocol === 'custom' && (
              <>
                <Field
                  label="请求模板 JSON"
                  hint={
                    '使用完整 JSON 值占位符："{{model}}"、"{{input}}"、"{{query}}"、"{{documents}}"、"{{messages}}"。'
                  }
                >
                  <textarea
                    className="code-input"
                    aria-label="请求模板 JSON"
                    value={template}
                    onChange={(e) => setTemplate(e.target.value)}
                    rows={6}
                    spellCheck={false}
                    placeholder={'{\n  "model": "{{model}}",\n  "input": "{{input}}"\n}'}
                  />
                </Field>
                <Field
                  label="响应路径"
                  hint="使用 JSON Pointer，例如 /embeddings、/results 或 /answer，留空时读取完整响应。自定义对话接口返回 JSON 文本响应。"
                >
                  <TextInput
                    aria-label="响应路径"
                    value={responsePath}
                    onChange={(e) => setResponsePath(e.target.value)}
                    placeholder="/answer"
                  />
                </Field>
              </>
            )}
          </details>
          {error && (
            <p className="inline-error" role="alert">
              {error}
            </p>
          )}
        </fieldset>
        <div className="modal-actions">
          <Button type="button" variant="secondary" disabled={busy} onClick={onClose}>
            取消
          </Button>
          <Button type="submit" busy={busy}>
            保存模型
          </Button>
        </div>
      </form>
    </Modal>
  );
}
