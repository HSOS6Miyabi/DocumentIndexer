import type { AppConfig } from './types';

function equal(a: unknown, b: unknown): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

function mergeFields<T extends object>(base: T, draft: T, latest: T): T | null {
  const result = { ...latest };
  for (const key of Object.keys(draft) as (keyof T)[]) {
    if (equal(base[key], draft[key])) continue;
    if (!equal(base[key], latest[key]) && !equal(draft[key], latest[key])) return null;
    result[key] = draft[key];
  }
  return result;
}

// Saved credentials are redacted, so model edits must be reviewed after a concurrent save.
export function rebaseSettings(base: AppConfig, draft: AppConfig, latest: AppConfig): AppConfig | null {
  if (!equal(base.models, draft.models)) return null;
  const rag = mergeFields(base.rag, draft.rag, latest.rag);
  const indexing = mergeFields(base.indexing, draft.indexing, latest.indexing);
  const defaults = mergeFields(
    { default_llm_id: base.default_llm_id },
    { default_llm_id: draft.default_llm_id },
    { default_llm_id: latest.default_llm_id },
  );
  if (!rag || !indexing || !defaults) return null;
  return { ...latest, ...defaults, rag, indexing };
}
