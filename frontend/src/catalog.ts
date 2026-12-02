import { api, post } from './api';
import type { DirectoryScope, Mode } from './types';

export interface DocumentFilters {
  favorite?: boolean;
  tags?: string[];
  modified_from?: string | null;
  modified_to?: string | null;
  min_size?: number | null;
  max_size?: number | null;
}
export interface SearchQuery {
  query: string;
  mode: Mode;
  top_k: number;
  root_ids: string[];
  directory: DirectoryScope | null;
  document_ids?: string[] | null;
  filters?: DocumentFilters;
  extensions: string[];
  rerank: boolean;
}
export interface Metadata {
  favorite: boolean;
  tags: string[];
  note: string;
  properties: Record<string, string>;
}
export interface CatalogDocument {
  id: string;
  root_id: string;
  title: string;
  path: string;
  extension: string;
  modified_at: string;
  size: number;
  metadata: Metadata;
}
export interface CatalogPage {
  documents: CatalogDocument[];
  total: number;
  offset: number;
  next_offset: number | null;
}
export interface Collection {
  id: string;
  name: string;
  description: string;
  search: SearchQuery | null;
  updated_at: string;
  count: number;
  document_ids?: string[];
}
export const emptyMetadata: Metadata = { favorite: false, tags: [], note: '', properties: {} };
export const catalogMetadata = (id: string, signal?: AbortSignal) =>
  api<Metadata>('/catalog/documents/' + encodeURIComponent(id), { signal });
export const saveMetadata = (id: string, value: Metadata) =>
  api<Metadata>('/catalog/documents/' + encodeURIComponent(id), { method: 'PUT', body: JSON.stringify(value) });
export const getCollections = (signal?: AbortSignal) => api<Collection[]>('/catalog/collections', { signal });
export const getCollection = (id: string) => api<Collection>('/catalog/collections/' + encodeURIComponent(id));
export const createCollection = (value: { name: string; description?: string; document_ids?: string[]; search?: SearchQuery }) =>
  post<Collection>('/catalog/collections', value);
export const changeMembers = (id: string, value: { add?: string[]; remove?: string[] }) =>
  api<Collection>('/catalog/collections/' + encodeURIComponent(id), { method: 'PATCH', body: JSON.stringify(value) });
export function fileSize(size: number | null | undefined): string {
  if (size == null) return '—';
  if (size < 1024) return size + ' B';
  if (size < 1024 * 1024) return (size / 1024).toFixed(1) + ' KiB';
  if (size < 1024 ** 3) return (size / 1024 ** 2).toFixed(1) + ' MiB';
  return (size / 1024 ** 3).toFixed(2) + ' GiB';
}
export const documentPrompts = [
  ['问答', ''],
  ['阅读与总结', '请概括所选文档的主要内容、关键结论和重要细节，并标明来源。'],
  ['比较文档', '请比较所选文档的主要观点、方法和结论，列出相同点与差异，并引用原文。'],
  ['翻译', '请将检索到的所选文档中的相关内容翻译为中文，保留术语与出处。'],
  ['结构化提取', '请从所选文档中提取关键实体、时间、数值和结论，整理成表格并注明来源。'],
  ['研究报告', '请基于所选文档撰写结构化研究报告，列出主要发现、局限与参考来源。'],
] as const;
export function downloadText(name: string, content: string, mime = 'text/markdown;charset=utf-8') {
  const url = URL.createObjectURL(new Blob([content], { type: mime }));
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
