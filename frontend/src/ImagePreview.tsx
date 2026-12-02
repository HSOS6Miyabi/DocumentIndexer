import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { AlertCircle, FileText, LoaderCircle, Maximize2, RefreshCw, X } from 'lucide-react';
import { authHeaders, errorText, requireOk } from './api';
import { Button, FileBadge, IconButton } from './ui';
import type { OfficeFile } from './officeTypes';

export default function ImagePreview({ file, onClose, onReadText }: {
  file: OfficeFile;
  onClose: () => void;
  onReadText?: () => void;
}) {
  const query = new URLSearchParams();
  if (file.relative_path !== undefined) query.set('path', file.relative_path);
  if (file.image_chunk) query.set('chunk', file.image_chunk);
  else if (file.image_asset) query.set('asset', file.image_asset);
  const endpoint = (file.root_id && file.relative_path !== undefined
    ? '/api/roots/' + encodeURIComponent(file.root_id) + '/image'
    : '/api/documents/' + encodeURIComponent(file.document_id || '') + '/image') + (query.size ? '?' + query : '');
  const title = file.image_asset ? file.image_asset.split('/').at(-1) || file.title : file.title;
  const extension = title.split('.').at(-1) || file.extension;
  const [image, setImage] = useState('');
  const [error, setError] = useState('');
  const [loading, setLoading] = useState(true);
  const [attempt, setAttempt] = useState(0);
  const [fit, setFit] = useState(true);
  const [dimensions, setDimensions] = useState('');
  const panel = useRef<HTMLElement>(null);
  const close = useRef(onClose);
  close.current = onClose;

  useEffect(() => {
    const request = new AbortController();
    let object = '';
    setImage('');
    setError('');
    setLoading(true);
    setDimensions('');
    setFit(true);
    async function load() {
      try {
        const response = await fetch(endpoint, { headers: authHeaders(), signal: request.signal });
        await requireOk(response);
        const blob = await response.blob();
        if (!request.signal.aborted) {
          object = URL.createObjectURL(blob);
          setImage(object);
        }
      } catch (caught) {
        if (!request.signal.aborted) setError(errorText(caught));
      } finally {
        if (!request.signal.aborted) setLoading(false);
      }
    }
    void load();
    return () => {
      request.abort();
      if (object) URL.revokeObjectURL(object);
    };
  }, [endpoint, attempt]);

  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    const overflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    const handler = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopImmediatePropagation();
        close.current();
      }
      if (event.key === 'Tab') {
        const items = panel.current?.querySelectorAll<HTMLElement>('button:not(:disabled), [tabindex="0"]');
        if (!items?.length) return;
        const first = items[0], last = items[items.length - 1];
        if (event.shiftKey && (document.activeElement === first || !panel.current?.contains(document.activeElement))) {
          event.preventDefault();
          last.focus();
        } else if (!event.shiftKey && (document.activeElement === last || !panel.current?.contains(document.activeElement))) {
          event.preventDefault();
          first.focus();
        }
      }
    };
    document.addEventListener('keydown', handler, true);
    panel.current?.querySelector<HTMLElement>('button:not(:disabled)')?.focus();
    return () => {
      document.body.style.overflow = overflow;
      document.removeEventListener('keydown', handler, true);
      previous?.focus();
    };
  }, []);

  return createPortal(
    <div className="office-overlay">
      <section className="office-dialog" role="dialog" aria-modal="true" aria-label="图片预览" ref={panel}>
        <header className="office-dialog-header">
          <div className="office-document-name">
            <FileBadge extension={extension} />
            <div><h2 title={title}>{title}</h2><p>{extension.toUpperCase()}{dimensions && ' · ' + dimensions}</p></div>
          </div>
          <div className="office-header-actions">
            <Button variant="secondary" disabled={!image || !!error} onClick={() => setFit((value) => !value)}>
              <Maximize2 size={16} />{fit ? '原始大小' : '适应窗口'}
            </Button>
            {onReadText && <Button variant="secondary" onClick={onReadText}><FileText size={16} />索引正文</Button>}
            <IconButton label="刷新图片预览" disabled={loading} onClick={() => setAttempt((value) => value + 1)}><RefreshCw size={17} /></IconButton>
            <IconButton label="关闭图片预览" onClick={onClose}><X size={22} /></IconButton>
          </div>
        </header>
        {error && <div className="office-error" role="alert"><AlertCircle size={18} /><span>{error}</span></div>}
        {loading && <div className="office-empty" role="status"><LoaderCircle className="spin" size={24} />正在读取图片…</div>}
        {image && !error && <div className={'image-preview-stage' + (fit ? ' fit' : '')} tabIndex={0} role="region" aria-label="图片内容">
          <img src={image} alt={title} onLoad={(event) => setDimensions(event.currentTarget.naturalWidth + ' × ' + event.currentTarget.naturalHeight)} onError={() => setError('无法解码此图片')} />
        </div>}
        <footer className="office-statusbar"><span title={file.path}>{file.path}</span><span>{file.image_asset ? '文档内嵌图片' : '原始图片'} · 只读预览</span></footer>
      </section>
    </div>,
    document.body,
  );
}
