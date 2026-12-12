import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import {
  AnnotationMode, GlobalWorkerOptions, PasswordResponses, TextLayer, getDocument, version,
  type PDFDocumentProxy, type PDFDocumentLoadingTask, type RenderTask,
} from 'pdfjs-dist/legacy/build/pdf.mjs';
import { AlertCircle, ChevronLeft, ChevronRight, Download, LoaderCircle, Maximize2, Minus, Plus, RotateCw } from 'lucide-react';
import { api, authHeaders, errorText, saveDownload } from './api';
import { nextZoomPercent } from './zoom';
import { Button, IconButton, TextInput } from './ui';
import type { OfficeFile } from './officeTypes';

const resourceBase = '/pdfjs/' + version + '/';
GlobalWorkerOptions.workerSrc = resourceBase + 'pdf.worker.min.mjs';
const maxPixels = 12_000_000;

interface Ticket {
  id: string;
  length: number;
  revision: string;
}
type Zoom = number | 'width' | 'page';
function endpoint(file: OfficeFile) {
  return file.root_id && file.relative_path !== undefined
    ? '/roots/' + encodeURIComponent(file.root_id) + '/layout?' + new URLSearchParams({ path: file.relative_path })
    : '/documents/' + encodeURIComponent(file.document_id || '') + '/layout';
}
function pdfUrl(ticket: Ticket) {
  return '/api/layout/' + encodeURIComponent(ticket.id);
}
function release(ticket: Ticket) {
  void fetch(pdfUrl(ticket), { method: 'DELETE', headers: authHeaders(), keepalive: true }).catch(() => {});
}

export default function LayoutViewer({ file, refresh, onStructured }: {
  file: OfficeFile;
  refresh: number;
  onStructured?: () => void;
}) {
  const [pdf, setPdf] = useState<PDFDocumentProxy | null>(null);
  const [ticket, setTicket] = useState<Ticket | null>(null);
  const [page, setPage] = useState(1);
  const [pageInput, setPageInput] = useState('1');
  const [zoom, setZoom] = useState<Zoom>('page');
  const [rotation, setRotation] = useState(0);
  const [size, setSize] = useState(() => ({ width: 900, height: 620, pixelRatio: window.devicePixelRatio || 1 }));
  const [status, setStatus] = useState('正在准备版式预览…');
  const [error, setError] = useState('');
  const [password, setPassword] = useState('');
  const [passwordPrompt, setPasswordPrompt] = useState('');
  const [exporting, setExporting] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [currentScale, setCurrentScale] = useState(1);
  const stage = useRef<HTMLDivElement>(null);
  const sheet = useRef<HTMLDivElement>(null);
  const passwordCallback = useRef<((value: string) => void) | null>(null);
  const url = endpoint(file);
  const renderWidth = typeof zoom === 'number' ? 0 : size.width;
  const renderHeight = zoom === 'page' ? size.height : 0;
  const pixelRatio = size.pixelRatio;

  useLayoutEffect(() => {
    const element = stage.current;
    if (!element) return;
    function measure() {
      const width = element!.clientWidth;
      const height = element!.clientHeight;
      const pixelRatio = window.devicePixelRatio || 1;
      setSize((old) => old.width === width && old.height === height && old.pixelRatio === pixelRatio ? old : { width, height, pixelRatio });
    }
    let resolution: MediaQueryList | undefined;
    function watchResolution() {
      resolution?.removeEventListener('change', watchResolution);
      resolution = window.matchMedia(`(resolution: ${window.devicePixelRatio || 1}dppx)`);
      resolution.addEventListener('change', watchResolution);
      measure();
    }
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    watchResolution();
    return () => {
      observer.disconnect();
      resolution?.removeEventListener('change', watchResolution);
    };
  }, []);

  useEffect(() => {
    let session: Ticket | undefined;
    let task: PDFDocumentLoadingTask | undefined;
    let disposed = false;
    function disposeSession() {
      const current = session;
      session = undefined;
      const loading = task;
      task = undefined;
      if (loading) {
        void loading.destroy().catch(() => {});
      }
      if (current) release(current);
    }
    setPdf(null);
    setTicket(null);
    setError('');
    setPassword('');
    setPasswordPrompt('');
    setStatus('正在准备版式预览…');
    setPage(1);
    setPageInput('1');
    setRotation(0);
    async function open() {
      try {
        session = await api<Ticket>(url, { method: 'POST' });
        if (disposed) {
          release(session);
          session = undefined;
          return;
        }
        setTicket(session);
        task = getDocument({
          url: pdfUrl(session),
          httpHeaders: authHeaders(),
          disableStream: true,
          disableAutoFetch: true,
          rangeChunkSize: 256 * 1024,
          cMapUrl: resourceBase + 'cmaps/',
          cMapPacked: true,
          standardFontDataUrl: resourceBase + 'standard_fonts/',
          wasmUrl: resourceBase + 'wasm/',
          iccUrl: resourceBase + 'iccs/',
          enableXfa: false,
          maxImageSize: 48_000_000,
          canvasMaxAreaInBytes: 48_000_000,
        });
        task.onPassword = (update: (password: string) => void, reason: number) => {
          if (disposed) return;
          passwordCallback.current = update;
          setPassword('');
          setPasswordPrompt(reason === PasswordResponses.INCORRECT_PASSWORD ? '密码错误，请重新输入。' : '此 PDF 需要打开密码。');
          setStatus('');
        };
        const document = await task.promise;
        if (!disposed) {
          passwordCallback.current = null;
          setPasswordPrompt('');
          const initialPage = Math.min(document.numPages, Math.max(1, file.initial_page || 1));
          setPage(initialPage);
          setPageInput(String(initialPage));
          setPdf(document);
          setStatus('正在绘制页面…');
        }
      } catch (error) {
        if (!disposed) {
          passwordCallback.current = null;
          disposeSession();
          setTicket(null);
          setError(errorText(error));
          setStatus('');
          setPasswordPrompt('');
        }
      }
    }
    // Defer preparation until this effect is committed. A closed viewer still
    // receives its preparation ticket and releases it when conversion finishes.
    queueMicrotask(() => { if (!disposed) void open(); });
    return () => {
      disposed = true;
      passwordCallback.current = null;
      disposeSession();
    };
  }, [url, refresh, attempt, file.initial_page]);

  useEffect(() => {
    if (!ticket) return;
    const controller = new AbortController();
    const timer = window.setInterval(() => {
      void fetch(pdfUrl(ticket), { method: 'HEAD', headers: authHeaders(), signal: controller.signal })
        .then((response) => {
          if (!controller.signal.aborted && response.status === 410) {
            setError('版式预览已失效，请重新读取版式。');
          }
        }).catch(() => {});
    }, 5 * 60 * 1000);
    return () => { controller.abort(); window.clearInterval(timer); };
  }, [ticket]);

  useEffect(() => {
    if (!pdf || !sheet.current) return;
    let disposed = false;
    let task: RenderTask | undefined;
    let textLayer: TextLayer | undefined;
    const host = sheet.current;
    setStatus('正在绘制页面…');
    setError('');
    async function draw() {
      try {
        const current = await pdf!.getPage(page);
        if (disposed) return;
        const angle = (current.rotate + rotation) % 360;
        const natural = current.getViewport({ scale: 1, rotation: angle });
        const widthScale = Math.max(.1, (renderWidth - 36) / natural.width);
        const heightScale = Math.max(.1, (renderHeight - 36) / natural.height);
        const wanted = typeof zoom === 'number' ? zoom / 100 * 96 / 72 : zoom === 'width' ? widthScale : Math.min(widthScale, heightScale);
        const scale = Math.max(.05, Math.min(8, wanted, Math.sqrt(maxPixels / Math.max(1, natural.width * natural.height))));
        const viewport = current.getViewport({ scale, rotation: angle });
        const ratio = Math.max(.1, Math.min(pixelRatio, 3, Math.sqrt(maxPixels / Math.max(1, viewport.width * viewport.height))));
        const canvas = document.createElement('canvas');
        canvas.className = 'layout-canvas';
        canvas.width = Math.max(1, Math.floor(viewport.width * ratio));
        canvas.height = Math.max(1, Math.floor(viewport.height * ratio));
        canvas.style.width = viewport.width + 'px';
        canvas.style.height = viewport.height + 'px';
        canvas.setAttribute('aria-label', 'PDF 页面 ' + page);
        const layer = document.createElement('div');
        layer.className = 'textLayer layout-text-layer';
        layer.style.setProperty('--total-scale-factor', String(viewport.scale * viewport.userUnit));
        const paper = document.createElement('div');
        paper.className = 'layout-page';
        paper.style.width = viewport.width + 'px';
        paper.style.height = viewport.height + 'px';
        paper.dataset.page = String(page);
        paper.append(canvas, layer);
        task = current.render({
          canvas, viewport,
          transform: ratio === 1 ? undefined : [ratio, 0, 0, ratio, 0, 0],
          annotationMode: AnnotationMode.ENABLE,
          background: 'white',
        });
        await task.promise;
        if (disposed) return;
        host.replaceChildren(paper);
        setCurrentScale(scale * 72 / 96);
        setStatus('');
        // The canvas remains usable even if a damaged font prevents text selection.
        try {
          textLayer = new TextLayer({ textContentSource: current.streamTextContent(), container: layer, viewport });
          await textLayer.render();
        } catch {
          if (!disposed) layer.replaceChildren();
        }
      } catch (error) {
        if (!disposed) {
          setError(errorText(error));
          setStatus('');
        }
      }
    }
    void draw();
    return () => { disposed = true; task?.cancel(); textLayer?.cancel(); };
  }, [pdf, page, zoom, rotation, renderWidth, renderHeight, pixelRatio]);

  function go(value: number) {
    if (!pdf) return;
    const next = Math.max(1, Math.min(pdf.numPages, Math.trunc(value)));
    setPage(next);
    setPageInput(String(next));
    stage.current?.scrollTo(0, 0);
  }
  async function savePdf() {
    if (!pdf || !ticket || exporting) return;
    setExporting(true);
    try {
      const name = file.title.replace(/\.[^.]+$/, '') + '.pdf';
      await saveDownload(name, () => fetch(pdfUrl(ticket), { headers: authHeaders() }), () => api<{ id: string }>('/layout/' + encodeURIComponent(ticket.id) + '/download-ticket', { method: 'POST', body: JSON.stringify({ name }) }));
    } catch (error) { setError(errorText(error)); }
    finally { setExporting(false); }
  }
  const zoomLabel = zoom === 'page' ? '适应页面' : zoom === 'width' ? '适应宽度' : zoom + '%';
  const zoomPercent = typeof zoom === 'number' ? zoom : currentScale * 100;
  return <>
    <div className="office-view-toolbar layout-toolbar">
      <div className="office-page-nav">
        <IconButton label="上一 PDF 页" disabled={!pdf || page <= 1} onClick={() => go(page - 1)}><ChevronLeft size={18} /></IconButton>
        <form className="layout-page-input" onSubmit={(event) => { event.preventDefault(); const n = Number(pageInput); if (Number.isFinite(n) && n >= 1) go(n); else setPageInput(String(page)); }}>
          <TextInput aria-label="PDF 页码" inputMode="numeric" value={pageInput} disabled={!pdf} onChange={(event) => setPageInput(event.target.value)} />
        </form>
        <span role="status" aria-label="PDF 总页数">/ {pdf?.numPages ?? '–'}</span>
        <IconButton label="下一 PDF 页" disabled={!pdf || page >= pdf.numPages} onClick={() => go(page + 1)}><ChevronRight size={18} /></IconButton>
      </div>
      <div className="office-zoom">
        <IconButton label="缩小 PDF" disabled={!pdf || zoomPercent <= 25} onClick={() => setZoom(nextZoomPercent(zoomPercent, -1, 300))}><Minus size={16} /></IconButton>
        <select aria-label="PDF 缩放" value={zoom} disabled={!pdf} onChange={(event) => setZoom(event.target.value === 'width' || event.target.value === 'page' ? event.target.value : Number(event.target.value))}>
          <option value="page">适应页面</option><option value="width">适应宽度</option>
          {Array.from(new Set([25, 50, 75, 100, 125, 150, 175, 200, 250, 300, ...(typeof zoom === 'number' ? [zoom] : [])])).sort((a,b) => a-b).map((value) => <option key={value} value={value}>{value}%</option>)}
        </select>
        <IconButton label="放大 PDF" disabled={!pdf || zoomPercent >= 300} onClick={() => setZoom(nextZoomPercent(zoomPercent, 1, 300))}><Plus size={16} /></IconButton>
        <IconButton label="适应页面" disabled={!pdf} onClick={() => setZoom('page')}><Maximize2 size={15} /></IconButton>
        <IconButton label="旋转 PDF" disabled={!pdf} onClick={() => setRotation((value) => (value + 90) % 360)}><RotateCw size={16} /></IconButton>
        <IconButton label="下载预览 PDF" disabled={!pdf || !ticket || exporting} onClick={() => void savePdf()}><Download size={17} /></IconButton>
      </div>
    </div>
    {error && <div className="office-error" role="alert"><AlertCircle size={18} /><span>{error}</span><Button variant="secondary" onClick={() => setAttempt((value) => value + 1)}>重新读取版式</Button>{onStructured && <Button variant="secondary" onClick={onStructured}>结构化预览</Button>}</div>}
    <div ref={stage} className="office-stage layout-stage" aria-busy={!!status}>
      {passwordPrompt && <form className="layout-password" onSubmit={(event) => { event.preventDefault(); const update = passwordCallback.current; if (update) { passwordCallback.current = null; setPasswordPrompt(''); setStatus('正在打开 PDF…'); update(password); setPassword(''); } }}>
        <strong>{passwordPrompt}</strong>
        <TextInput type="password" autoFocus aria-label="PDF 密码" value={password} onChange={(event) => setPassword(event.target.value)} />
        <Button type="submit" disabled={!password}>打开 PDF</Button>
      </form>}
      {status && <div className="layout-loading" role="status"><LoaderCircle className="spin" size={20} />{status}</div>}
      <div key={pdf ? 'document-' + page : 'empty'} ref={sheet} className="layout-page-host" />
    </div>
    <div className="office-view-footnote">{file.extension.toLowerCase() === 'pdf' ? 'PDF 原始版式' : 'LibreOffice 版式渲染'} · {zoomLabel} · 旋转 {rotation}° · 可选择并复制页面文本</div>
  </>;
}
