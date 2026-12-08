import { ChevronDown, Sparkles } from 'lucide-react';
import type { ModelConfig } from './types';

function objectField(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

export function configuredEffort(model: ModelConfig | undefined): string {
  if (!model) return '';
  const params = model.parameters;
  if (model.protocol === 'openai_responses')
    return String(objectField(params.reasoning).effort ?? params.reasoning_effort ?? '');
  if (model.protocol === 'anthropic') {
    if (objectField(params.thinking).type === 'disabled') return 'none';
    return String(objectField(params.output_config).effort ?? params.reasoning_effort ?? '');
  }
  if (model.protocol === 'ollama' && params.think != null) {
    if (params.think === false) return 'none';
    if (params.think === true) return 'enabled';
    return String(params.think);
  }
  if (model.protocol === 'openai_chat') {
    const mode = objectField(params.thinking).type;
    if (mode === 'disabled') return 'none';
    if (mode === 'enabled' && params.reasoning_effort === 'none') return '';
  }
  return params.reasoning_effort == null ? '' : String(params.reasoning_effort);
}

export function reasoningOverride(model: ModelConfig | undefined, effort: string) {
  if (!effort) return {};
  if (model?.protocol === 'ollama' && effort === 'enabled') return { think: true };
  return { reasoning_effort: effort };
}

const primaryOptions = [
  ['none', '关闭'],
  ['low', '低'],
  ['high', '高'],
  ['xhigh', '极高'],
] as const;
const extraOptions = [
  ['minimal', '最低（minimal）'],
  ['medium', '中（medium）'],
  ['max', '最高（max）'],
] as const;

export function ReasoningEffortSelect({
  model,
  value,
  onChange,
  defaultLabel = '使用模型设置',
  ariaLabel = '思考强度',
  disabled = false,
}: {
  model: ModelConfig | undefined;
  value: string;
  onChange: (value: string) => void;
  defaultLabel?: string;
  ariaLabel?: string;
  disabled?: boolean;
}) {
  const ollama = model?.protocol === 'ollama';
  const options = [...primaryOptions, ...extraOptions];
  const known = options.some(([key]) => key === value) || (ollama && value === 'enabled');
  const saved = configuredEffort(model);
  const effectiveLabel = options.find(([key]) => key === saved)?.[1];
  return (
    <select
      aria-label={ariaLabel}
      value={value}
      onChange={(event) => onChange(event.target.value)}
      disabled={disabled}
    >
      <option value="">
        {defaultLabel}{defaultLabel === '使用模型设置' && effectiveLabel ? '：' + effectiveLabel : ''}
      </option>
      {primaryOptions.map(([key, label]) => (
        <option key={key} value={key} disabled={ollama && key === 'xhigh' && value !== key}>
          {label}{ollama && key === 'xhigh' ? '（接口不支持）' : ''}
        </option>
      ))}
      <optgroup label="其他模型支持的强度">
        {ollama && <option value="enabled">开启（模型默认强度）</option>}
        {extraOptions.filter(([key]) => !ollama || key === 'medium' || key === value).map(([key, label]) => (
          <option key={key} value={key}>{label}</option>
        ))}
        {value && !known && <option value={value}>{value}</option>}
      </optgroup>
    </select>
  );
}

export function ReasoningDetails({ content }: { content: string }) {
  if (!content) return null;
  return (
    <details className="reasoning">
      <summary>
        <Sparkles size={14} aria-hidden="true" />
        思考过程
        <ChevronDown size={14} aria-hidden="true" />
      </summary>
      <p>{content}</p>
    </details>
  );
}
