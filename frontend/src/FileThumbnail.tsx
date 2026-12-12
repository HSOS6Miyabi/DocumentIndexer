import { useEffect, useRef, useState } from 'react';
import { authHeaders } from './api';
import { FileBadge } from './ui';

const images = ['png', 'jpg', 'jpeg', 'webp', 'gif', 'bmp', 'tif', 'tiff'];
const documents = ['pdf', 'doc', 'dot', 'docx', 'docm', 'dotx', 'dotm', 'xls', 'xlt', 'xlsx', 'xlsm', 'xltx', 'xltm', 'xlsb', 'ppt', 'pps', 'pot', 'pptx', 'pptm', 'ppsx', 'ppsm', 'potx', 'potm', 'odt', 'odp', 'ods', 'rtf'];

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
  const [loaded, setLoaded] = useState<{ key: string; url: string } | null>(null);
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
    let url = '';
    async function load() {
      let blob: Blob;
      const response = await fetch(route, { headers: authHeaders(), signal: controller.signal });
      if (response.ok) {
        blob = await response.blob();
      } else if (images.includes(ext)) {
        // Browser image decoders provide a local fallback without an external renderer.
        const original = route.replace('/thumbnail', '/image');
        const fallback = await fetch(original, { headers: authHeaders(), signal: controller.signal });
        if (!fallback.ok) return;
        const bytes = await fallback.blob();
        if (bytes.size > 64 * 1024 * 1024 || controller.signal.aborted) return;
        const bitmap = await createImageBitmap(bytes);
        try {
          const scale = Math.min(1, 256 / Math.max(bitmap.width, bitmap.height));
          const canvas = document.createElement('canvas');
          canvas.width = Math.max(1, Math.round(bitmap.width * scale));
          canvas.height = Math.max(1, Math.round(bitmap.height * scale));
          canvas.getContext('2d')?.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
          const thumbnail = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, 'image/png'));
          if (!thumbnail) return;
          blob = thumbnail;
        } finally {
          bitmap.close();
        }
      } else {
        return;
      }
      if (controller.signal.aborted || !['image/png', 'image/jpeg'].includes(blob.type) || blob.size > 1024 * 1024) return;
      url = URL.createObjectURL(blob);
      setLoaded({ key, url });
    }
    void load().catch(() => {});
    return () => {
      controller.abort();
      if (url) URL.revokeObjectURL(url);
    };
  }, [visible, supported, route, key, ext]);
  return (
    <span ref={element} className="file-thumbnail" aria-hidden="true">
      {loaded?.key === key
        ? <img src={loaded.url} alt="" onError={() => setLoaded(null)} />
        : <FileBadge extension={extension} />}
    </span>
  );
}
