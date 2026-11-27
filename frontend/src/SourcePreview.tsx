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
import type { Document, SearchHit } from './types';
import { api, errorText } from './api';
import { Button, CopyButton, FileBadge, IconButton, formatDate } from './ui';

const PAGE_SIZE = 50_000;

export default function SourcePreview({ hit, onClose }: { hit: SearchHit; onClose: () => void }) {
  const [pageRequest, setPageRequest] = useState({
    documentId: hit.document_id,
    offset: 0,
    attempt: 0,
  });
  const [loaded, setLoaded] = useState<{ documentId: string; document: Document } | null>(null);
  const [requestState, setRequestState] = useState({ key: '', status: 'loading', error: '' });
  const sectionRef = useRef<HTMLElement>(null);
  const requestedOffset = pageRequest.documentId === hit.document_id ? pageRequest.offset : 0;
  const requestKey = `${hit.document_id}:${requestedOffset}:${pageRequest.attempt}`;
  const document = loaded?.documentId === hit.document_id ? loaded.document : null;
  const loading = requestState.key !== requestKey || requestState.status === 'loading';
  const error = requestState.key === requestKey ? requestState.error : '';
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
    api<Document>(
      `/documents/${encodeURIComponent(hit.document_id)}?offset=${requestedOffset}&limit=${PAGE_SIZE}`,
      { signal: controller.signal },
    )
      .then((document) => {
        if (controller.signal.aborted) return;
        setLoaded({ documentId: hit.document_id, document });
        setRequestState({ key: requestKey, status: 'ready', error: '' });
        if (pageRequest.documentId === hit.document_id && pageRequest.attempt > 0) {
          requestAnimationFrame(() => sectionRef.current?.scrollIntoView({ block: 'start' }));
        }
      })
      .catch((error) => {
        if (!controller.signal.aborted) {
          setRequestState({ key: requestKey, status: 'error', error: errorText(error) });
        }
      });
    return () => controller.abort();
  }, [hit.document_id, requestedOffset, requestKey, pageRequest.documentId, pageRequest.attempt]);

  useEffect(() => {
    const handler = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', handler);
    return () => window.removeEventListener('keydown', handler);
  }, [onClose]);

  function goToPage(offset: number) {
    setPageRequest((request) => ({
      documentId: hit.document_id,
      offset,
      attempt: request.attempt + 1,
    }));
  }

  return (
    <aside className="source-preview" aria-label="来源预览">
      <header>
        <div>
          <FileText size={17} />
          <strong>来源预览</strong>
        </div>
        <IconButton label="关闭来源预览" onClick={onClose}>
          <X size={19} />
        </IconButton>
      </header>
      <div className="preview-scroll">
        <div className="preview-title">
          <FileBadge extension={hit.extension} />
          <div>
            <h2>{hit.title}</h2>
            <span>第 {hit.chunk_index + 1} 个片段</span>
          </div>
        </div>
        <div className="source-path">{hit.path}</div>
        <div className="preview-actions">
          <CopyButton text={hit.path} label="复制路径" />
          <button
            className="text-button"
            onClick={() => sectionRef.current?.scrollIntoView({ behavior: 'smooth' })}
          >
            查看正文
            <ArrowDown size={13} />
          </button>
        </div>
        <section className="quoted-source">
          <span className="eyebrow">检索片段</span>
          <p>{hit.text || hit.snippet}</p>
        </section>
        <div className="source-scores">
          {hit.lexical_score != null && <span>BM25 {hit.lexical_score.toFixed(3)}</span>}
          {hit.vector_score != null && <span>向量 {hit.vector_score.toFixed(3)}</span>}
          {hit.rerank_score != null && <span>重排 {hit.rerank_score.toFixed(3)}</span>}
        </div>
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
                  disabled={loading || offset === 0}
                  onClick={() => goToPage(previousOffset)}
                >
                  <ChevronLeft size={14} />
                  上一页
                </Button>
                <Button
                  variant="secondary"
                  disabled={loading || nextOffset === null}
                  onClick={() => nextOffset !== null && goToPage(nextOffset)}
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
              <button className="text-button" onClick={() => goToPage(requestedOffset)}>
                <RotateCw size={13} />
                重试这一页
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
    </aside>
  );
}
