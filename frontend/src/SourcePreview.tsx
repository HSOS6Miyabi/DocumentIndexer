import { useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertCircle,
  ArrowDown,
  ChevronLeft,
  ChevronRight,
  FileText,
  LoaderCircle,
  RotateCw,
  X,
} from 'lucide-react';
import type { Document, PreviewTarget } from './types';
import { ApiError, api, errorText } from './api';
import { Button, CopyButton, FileBadge, IconButton, formatDate } from './ui';
import OfficePreview from './OfficePreview';
import { canPreviewFile, isEmbeddedImage, isImage, visualSourceLabel } from './officeTypes';

const PAGE_SIZE = 50_000;

export default function SourcePreview({
  target,
  onClose,
}: {
  target: Exclude<PreviewTarget, { type: 'office' }>;
  onClose: () => void;
}) {
  const hit = target.type === 'source' ? target.hit : null;
  const reference = target.type === 'source' ? target.hit : target.document;
  const title = hit ? '来源预览' : '文档查看';
  const [officeOpen, setOfficeOpen] = useState<'document' | 'asset' | null>(null);
  const visualSource = hit?.visual_source;
  const embedded = isEmbeddedImage(reference.extension, visualSource);
  const pdfPage = reference.extension.toLowerCase() === 'pdf' ? Number(/^PDF 第 (\d+) 页$/.exec(visualSource || '')?.[1] || 1) : undefined;
  const [pageRequest, setPageRequest] = useState<{
    documentId: string; offset: number; attempt: number; revision?: string;
  }>({
    documentId: reference.document_id,
    offset: 0,
    attempt: 0,
  });
  const [loaded, setLoaded] = useState<{ documentId: string; document: Document } | null>(null);
  const [requestState, setRequestState] = useState({ key: '', status: 'loading', error: '' });
  const sectionRef = useRef<HTMLElement>(null);
  const requestedOffset = pageRequest.documentId === reference.document_id ? pageRequest.offset : 0;
  const requestedRevision = pageRequest.documentId === reference.document_id ? pageRequest.revision : undefined;
  const requestKey = `${reference.document_id}:${requestedOffset}:${pageRequest.attempt}`;
  const document = loaded?.documentId === reference.document_id ? loaded.document : null;
  const loading = requestState.key !== requestKey || requestState.status === 'loading';
  const error = requestState.key === requestKey ? requestState.error : '';
  const changed = requestState.key === requestKey && requestState.status === 'changed';
  const characterCount = useMemo(() => {
    let count = 0;
    for (const _character of document?.content || '') count++;
    return count;
  }, [document?.content]);
  const offset = document?.offset ?? 0;
  const total = document?.total_characters ?? characterCount;
  const end = Math.min(total, offset + characterCount);
  const nextOffset =
    document?.next_offset != null && document.next_offset > offset && document.next_offset < total
      ? document.next_offset
      : null;
  const previousOffset = Math.max(
    0,
    Math.min(offset - PAGE_SIZE, Math.floor(Math.max(0, total - 1) / PAGE_SIZE) * PAGE_SIZE),
  );

  useEffect(() => {
    const controller = new AbortController();
    setRequestState({ key: requestKey, status: 'loading', error: '' });
    const query = new URLSearchParams({ offset: String(requestedOffset), limit: String(PAGE_SIZE) });
    if (requestedRevision) query.set('revision', requestedRevision);
    api<Document>(
      `/documents/${encodeURIComponent(reference.document_id)}?${query}`,
      { signal: controller.signal },
    )
      .then((document) => {
        if (controller.signal.aborted) return;
        setLoaded({ documentId: reference.document_id, document });
        setRequestState({ key: requestKey, status: 'ready', error: '' });
        if (pageRequest.documentId === reference.document_id && pageRequest.attempt > 0) {
          requestAnimationFrame(() => sectionRef.current?.scrollIntoView({ block: 'start' }));
        }
      })
      .catch((error) => {
        if (!controller.signal.aborted) {
          setRequestState({ key: requestKey, status: error instanceof ApiError && error.status === 409 ? 'changed' : 'error', error: errorText(error) });
        }
      });
    return () => controller.abort();
  }, [
    reference.document_id,
    requestedOffset,
    requestedRevision,
    requestKey,
    pageRequest.documentId,
    pageRequest.attempt,
  ]);

  useEffect(() => {
    const handler = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !officeOpen) onClose();
    };
    window.addEventListener('keydown', handler);
    return () => window.removeEventListener('keydown', handler);
  }, [onClose, officeOpen]);

  function goToPage(offset: number, revision?: string) {
    setPageRequest((request) => ({
      documentId: reference.document_id,
      offset,
      revision,
      attempt: request.attempt + 1,
    }));
  }

  return (
    <aside className="source-preview" aria-label={title}>
      <header>
        <div>
          <FileText size={17} />
          <strong>{title}</strong>
        </div>
        <IconButton label={`关闭${title}`} onClick={onClose}>
          <X size={19} />
        </IconButton>
      </header>
      <div className="preview-scroll">
        <div className="preview-title">
          <FileBadge extension={reference.extension} />
          <div>
            <h2>{reference.title}</h2>
            <span>{hit ? `第 ${hit.chunk_index + 1} 个片段` : '已索引文档'}</span>
          </div>
        </div>
        <div className="source-path">{reference.path}</div>
        <div className="preview-actions">
          <CopyButton text={reference.path} label="复制路径" />
          {canPreviewFile(reference.extension) && <Button variant="secondary" onClick={() => setOfficeOpen('document')} >{isImage(reference.extension) ? '图片预览' : reference.extension.toLowerCase() === 'pdf' ? 'PDF 预览' : 'Office 预览'}</Button>}
          {embedded && <Button variant="secondary" onClick={() => setOfficeOpen('asset')}>查看内嵌图片</Button>}
          <button
            className="text-button"
            onClick={() => sectionRef.current?.scrollIntoView({ behavior: 'smooth' })}
          >
            查看正文
            <ArrowDown size={13} />
          </button>
        </div>
        {hit && (hit.text || hit.snippet) && (
          <section className="quoted-source">
            <span className="eyebrow" title={hit.visual_source || undefined}>{hit.visual_source ? '图片语义 · ' + visualSourceLabel(hit.visual_source) : '检索片段'}</span>
            <p>{hit.text || hit.snippet}</p>
          </section>
        )}
        {hit && (
          <div className="source-scores">
            {hit.lexical_score != null && <span>BM25 {hit.lexical_score.toFixed(3)}</span>}
            {hit.vector_score != null && <span>向量 {hit.vector_score.toFixed(3)}</span>}
            {hit.rerank_score != null && <span>重排 {hit.rerank_score.toFixed(3)}</span>}
          </div>
        )}
        <section className="document-content" ref={sectionRef} aria-busy={loading}>
          <div className="section-label">
            <h3>文档正文</h3>
            {document && <span>{formatDate(document.modified_at)}</span>}
          </div>
          {document && (
            <div className="document-navigation">
              <p className="document-range" role="status" aria-label="正文显示范围">
                {characterCount > 0
                  ? `第 ${(offset + 1).toLocaleString()}–${end.toLocaleString()} 个字符，共 ${total.toLocaleString()} 个字符`
                  : `本页没有正文，共 ${total.toLocaleString()} 个字符`}
              </p>
              <div className="document-page-actions">
                <Button
                  variant="secondary"
                  disabled={loading || changed || offset === 0}
                  onClick={() => goToPage(previousOffset, document.revision)}
                >
                  <ChevronLeft size={14} />
                  上一页
                </Button>
                <Button
                  variant="secondary"
                  disabled={loading || changed || nextOffset === null}
                  onClick={() => nextOffset !== null && goToPage(nextOffset, document.revision)}
                >
                  下一页
                  <ChevronRight size={14} />
                </Button>
              </div>
            </div>
          )}
          {error && (
            <div className="document-error" role="alert">
              <p>
                <AlertCircle size={16} />
                {error}
              </p>
              <button className="text-button" onClick={() => changed ? goToPage(0) : goToPage(requestedOffset, requestedRevision)}>
                <RotateCw size={13} />
                {changed ? '重新读取正文' : '重试这一页'}
              </button>
            </div>
          )}
          {loading && (
            <div className={`preview-loading ${document ? 'page-loading' : ''}`} role="status">
              <LoaderCircle className="spin" size={document ? 16 : 22} />
              <span>{document ? '正在读取页面…' : '正在读取正文…'}</span>
            </div>
          )}
          {document && <pre>{document.content || '本页没有可显示的文本。'}</pre>}
        </section>
      </div>
      {officeOpen && <OfficePreview file={{ ...reference, initial_page: pdfPage, image_asset: officeOpen === 'asset' ? visualSource || undefined : undefined, image_chunk: officeOpen === 'asset' && !reference.document_id.startsWith('cloud-') ? hit?.chunk_id : undefined }} onClose={() => setOfficeOpen(null)} onReadText={() => setOfficeOpen(null)} />}
    </aside>
  );
}
