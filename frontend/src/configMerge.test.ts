import { expect, test } from 'vitest';
import { emptyConfig } from './types';
import { rebaseSettings } from './configMerge';

test('merges distinct settings and preserves the latest revision', () => {
  const base = { ...structuredClone(emptyConfig), revision: 'old' };
  const draft = { ...structuredClone(base), rag: { ...base.rag, top_k: 12 } };
  const latest = { ...structuredClone(base), revision: 'new', rag: { ...base.rag, candidate_k: 60 } };
  const merged = rebaseSettings(base, draft, latest);
  expect(merged?.revision).toBe('new');
  expect(merged?.rag).toMatchObject({ top_k: 12, candidate_k: 60 });
});

test('refuses concurrent modifications of the same value and permits identical changes', () => {
  const base = structuredClone(emptyConfig);
  const draft = { ...base, rag: { ...base.rag, top_k: 12 } };
  expect(rebaseSettings(base, draft, { ...base, rag: { ...base.rag, top_k: 14 } })).toBeNull();
  expect(rebaseSettings(base, draft, { ...draft, revision: 'new' })?.rag.top_k).toBe(12);
});

test('preserves latest model configurations but never automatically reapplies model edits', () => {
  const base = structuredClone(emptyConfig);
  const latest = { ...base, revision: 'new', default_llm_id: 'new-model' };
  const draft = { ...base, indexing: { ...base.indexing, poll_interval_secs: 120 } };
  expect(rebaseSettings(base, draft, latest)?.default_llm_id).toBe('new-model');
  const edited = { ...base, models: [{ id: 'new-model' } as AppConfigModel] };
  expect(rebaseSettings(base, edited, latest)).toBeNull();
});
type AppConfigModel = typeof emptyConfig.models[number];
