import { useEffect, useRef, useState } from 'react';
import { authHeaders } from './api';
import { FileBadge } from './ui';

const images = ['png', 'jpg', 'jpeg', 'webp', 'gif', 'bmp', 'tif', 'tiff'];
const documents = ['pdf', 'doc', 'dot', 'docx', 'docm', 'dotx', 'dotm', 'xls', 'xlt', 'xlsx', 'xlsm', 'xltx', 'xltm', 'xlsb', 'ppt', 'pps', 'pot', 'pptx', 'pptm', 'ppsx', 'ppsm', 'potx', 'potm', 'odt', 'odp', 'ods', 'rtf'];

async function canvasBlob(canvas: HTMLCanvasElement) {
  return new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, 'image/png'));
}

async function imageThumbnail(blob: Blob, signal: AbortSignal) {
  if (blob.size > 64 * 1024 * 1024 || signal.aborted) return null;
  const bitmap = await createImageBitmap(blob);
  try {
    if (!bitmap.width || !bitmap.height) return null;
    const scale = Math.min(1, 256 / Math.max(bitmap.width, bitmap.height));
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.round(bitmap.width * scale));
    canvas.height = Math.max(1, Math.round(bitmap.height * scale));
    canvas.getContext('2d')?.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    return await canvasBlob(canvas);
  } finally {
    bitmap.close();
  }
}

async function pdfThumbnail(route: string, signal: AbortSignal) {
  const response = await fetch(route.replace('/thumbnail', '/thumbnail-pdf'), {
    headers: authHeaders(), signal,
  });
  if (!response.ok || signal.aborted || response.headers.get('content-type') !== 'application/pdf') return null;
  const limit = 64 * 1024 * 1024;
  const length = Number(response.headers.get('content-length') || 0);
  if (length > limit) return null;
  const bytes = await response.arrayBuffer();
  if (bytes.byteLength > limit || signal.aborted) return null;
  const { getDocument, GlobalWorkerOptions, version } = await import('pdfjs-dist/legacy/build/pdf.mjs');
  if (signal.aborted) return null;
  const base = '/pdfjs/' + version + '/';
  GlobalWorkerOptions.workerSrc = base + 'pdf.worker.min.mjs';
  const task = getDocument({
    data: new Uint8Array(bytes), cMapUrl: base + 'cmaps/', cMapPacked: true,
    standardFontDataUrl: base + 'standard_fonts/', wasmUrl: base + 'wasm/',
    iccUrl: base + 'iccs/', enableXfa: false, maxImageSize: 16_000_000,
    canvasMaxAreaInBytes: 16_000_000,
  });
  const abort = () => { void task.destroy().catch(() => {}); };
  signal.addEventListener('abort', abort, { once: true });
  try {
    task.onPassword = abort;
    const pdf = await task.promise;
    if (signal.aborted) return null;
    const page = await pdf.getPage(1);
    const original = page.getViewport({ scale: 1 });
    const viewport = page.getViewport({ scale: Math.min(1, 256 / Math.max(original.width, original.height)) });
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.ceil(viewport.width));
    canvas.height = Math.max(1, Math.ceil(viewport.height));
    const render = page.render({ canvas, viewport, background: 'white' });
    const cancel = () => render.cancel();
    signal.addEventListener('abort', cancel, { once: true });
    try {
      await render.promise;
      return signal.aborted ? null : await canvasBlob(canvas);
    } finally {
      signal.removeEventListener('abort', cancel);
    }
  } finally {
    signal.removeEventListener('abort', abort);
    await task.destroy().catch(() => {});
  }
}

// Keep background thumbnail work bounded, even for large directory listings.
const thumbnailQueue: (() => void)[] = [];
let activeThumbnails = 0;
function runThumbnails() {
  while (activeThumbnails < 3 && thumbnailQueue.length) {
    thumbnailQueue.shift()?.();
  }
}
function enqueueThumbnail(load: () => Promise<void>, signal: AbortSignal) {
  const start = () => {
    if (signal.aborted) return;
    activeThumbnails++;
    void load().catch(() => {}).finally(() => {
      activeThumbnails--;
      runThumbnails();
    });
  };
  thumbnailQueue.push(start);
  runThumbnails();
  signal.addEventListener('abort', () => {
    const index = thumbnailQueue.indexOf(start);
    if (index >= 0) thumbnailQueue.splice(index, 1);
  }, { once: true });
}

export default function FileThumbnail({ extension, rootId, path, documentId, revision }: {
  extension: string;
  rootId?: string;
  path?: string;
  documentId?: string;
  revision?: string;
}) {
  const ext = extension.toLowerCase();
  const supported = images.includes(ext) || documents.includes(ext);
  const route = rootId && path !== undefined
    ? '/api/roots/' + encodeURIComponent(rootId) + '/thumbnail?' + new URLSearchParams({ path })
    : documentId ? '/api/documents/' + encodeURIComponent(documentId) + '/thumbnail' : '';
  const element = useRef<HTMLSpanElement>(null);
  const [visible, setVisible] = useState(false);
  const [loaded, setLoaded] = useState<{ key: string; url: string; source: string } | null>(null);
  const key = route + ':' + (revision || '');
  useEffect(() => {
    if (!supported || !route || !element.current) return;
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((entry) => entry.isIntersecting)) {
        setVisible(true);
        observer.disconnect();
      }
    }, { rootMargin: '120px' });
    observer.observe(element.current);
    return () => observer.disconnect();
  }, [supported, route]);
  useEffect(() => {
    if (!visible || !supported || !route) return;
    const controller = new AbortController();
    const signal = controller.signal;
    let url = '';
    async function fromServer(endpoint: string) {
      const response = await fetch(endpoint, { headers: authHeaders(), signal });
      if (!response.ok) return null;
      const blob = await response.blob();
      if (!['image/png', 'image/jpeg'].includes(blob.type) || blob.size > 1024 * 1024) return null;
      // Decode before publishing the object URL; malformed cloud images fall back locally.
      const bitmap = await createImageBitmap(blob);
      bitmap.close();
      return { blob, source: response.headers.get('x-thumbnail-source') || 'local' };
    }
    async function load() {
      const localRoute = route + (route.includes('?') ? '&' : '?') + 'local_only=true';
      let image = await fromServer(route).catch(() => null);
      if (!image && !signal.aborted) image = await fromServer(localRoute).catch(() => null);
      if (!image && !signal.aborted) {
        let blob: Blob | null = null;
        if (images.includes(ext)) {
          const original = await fetch(route.replace('/thumbnail', '/image'), { headers: authHeaders(), signal });
          if (original.ok) blob = await imageThumbnail(await original.blob(), signal);
        } else {
          blob = await pdfThumbnail(route, signal);
        }
        if (blob) image = { blob, source: 'local' };
      }
      if (signal.aborted || !image || image.blob.size > 1024 * 1024) return;
      url = URL.createObjectURL(image.blob);
      setLoaded({ key, url, source: image.source });
    }
    enqueueThumbnail(load, signal);
    return () => {
      controller.abort();
      if (url) URL.revokeObjectURL(url);
    };
  }, [visible, supported, route, key, ext]);
  return (
    <span ref={element} className="file-thumbnail" aria-hidden="true">
      {loaded?.key === key
        ? <img src={loaded.url} alt="" data-thumbnail-source={loaded.source} onError={() => setLoaded(null)} />
        : <FileBadge extension={extension} />}
    </span>
  );
}
