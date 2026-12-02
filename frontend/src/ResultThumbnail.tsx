import { useEffect, useRef, useState } from 'react';
import { authHeaders } from './api';
import { isImage, isEmbeddedImage } from './officeTypes';
import { FileBadge } from './ui';
import type { SearchHit } from './types';

export function ResultThumbnail({ hit }: { hit: SearchHit }) {
  const container = useRef<HTMLDivElement>(null);
  const [visible,setVisible] = useState(false);
  const [image,setImage] = useState('');
  const embedded = isEmbeddedImage(hit.extension,hit.visual_source);
  const supported = embedded || (isImage(hit.extension) && (hit.file_size == null || hit.file_size <= 12 * 1024 * 1024));
  useEffect(() => {
    if (!container.current || !supported) return;
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((entry) => entry.isIntersecting)) {setVisible(true);observer.disconnect();}
    },{rootMargin:'120px'});
    observer.observe(container.current);
    return () => observer.disconnect();
  },[supported]);
  useEffect(() => {
    if (!visible || !supported) return;
    const controller = new AbortController();
    let url = '';
    setImage('');
    (async () => {
      const response = await fetch('/api/documents/' + encodeURIComponent(hit.document_id) + '/image' + (embedded ? '?chunk=' + encodeURIComponent(hit.chunk_id) : ''),{headers:authHeaders(),signal:controller.signal});
      if (!response.ok || !/^image\/(png|jpeg|webp|gif)$/.test(response.headers.get('Content-Type') || '') || !response.body) return;
      const reader = response.body.getReader();
      const chunks: Uint8Array<ArrayBuffer>[] = [];
      let size = 0;
      try {
        while (true) {
          const next = await reader.read();
          if (next.done) break;
          size += next.value.length;
          if (size > 12 * 1024 * 1024) { await reader.cancel(); return; }
          chunks.push(new Uint8Array(next.value));
        }
      } finally { reader.releaseLock(); }
      if (controller.signal.aborted) return;
      url = URL.createObjectURL(new Blob(chunks,{type:response.headers.get('Content-Type')!}));
      setImage(url);
    })().catch(() => {});
    return () => {controller.abort();if(url) URL.revokeObjectURL(url);};
  },[visible,supported,embedded,hit.document_id,hit.chunk_id]);
  return <div ref={container} className="catalog-thumbnail">
    {image ? <img src={image} alt="" onError={() => setImage('')} /> : <FileBadge extension={hit.extension} />}
  </div>;
}
