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

function officialOpenAI(model: ModelConfig | undefined): boolean {
  if (!model || !['openai_chat', 'openai_responses'].includes(model.protocol)) return false;
  try {
    return ['api.openai.com', 'us.api.openai.com', 'eu.api.openai.com'].includes(
      new URL(model.endpoint).hostname,
    );
  } catch {
    return false;
  }
}

function matchesFamily(model: string, family: string): boolean {
  return model === family || (model.startsWith(family + '-') && /^\d/.test(model.slice(family.length + 1)));
}

const defaultReasoningFamilies = [
  'gpt-5', 'gpt-5-mini', 'gpt-5-nano', 'gpt-5-pro', 'gpt-5.5', 'gpt-5.6',
  'gpt-6-astra', 'gpt-6-sol', 'gpt-6-luna', 'gpt-6.1-sol', 'gpt-6.1-terra',
  'gpt-6.2-astra', 'gpt-6.2-sol', 'o1', 'o1-mini', 'o1-preview', 'o1-pro',
  'o3', 'o3-mini', 'o3-pro', 'o4-mini',
];

export function openAiSamplingRestricted(
  model: ModelConfig | undefined,
  effectiveEffort = configuredEffort(model),
): boolean {
  if (!model || !officialOpenAI(model)) return false;
  return effectiveEffort
    ? effectiveEffort !== 'none'
    : defaultReasoningFamilies.some((family) => matchesFamily(model.model, family));
}

export function unsupportedOpenAiEffort(model: ModelConfig | undefined, effort: string): boolean {
  return !!model
    && officialOpenAI(model)
    && (effort === 'none' || effort === 'minimal')
    && ['gpt-6-astra', 'gpt-6.1-sol', 'gpt-6.2-astra', 'gpt-6.2-sol'].some(
      (family) => matchesFamily(model.model, family),
    );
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
  const unavailable = (key: string) => (ollama && key === 'xhigh') || unsupportedOpenAiEffort(model, key);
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
        <option key={key} value={key} disabled={unavailable(key)}>
          {label}{unavailable(key) ? '（模型不支持）' : ''}
        </option>
      ))}
      <optgroup label="其他模型支持的强度">
        {ollama && <option value="enabled">开启（模型默认强度）</option>}
        {extraOptions.filter(([key]) => !ollama || key === 'medium' || key === value).map(([key, label]) => (
          <option key={key} value={key} disabled={unavailable(key)}>
            {label}{unavailable(key) ? '（模型不支持）' : ''}
          </option>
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
