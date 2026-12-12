export class ApiError extends Error {
  constructor(
    message: string,
    public status: number,
  ) {
    super(message);
    this.name = 'ApiError';
  }
}
export function getToken() {
  return sessionStorage.getItem('document-indexer-token') || '';
}
export function setToken(value: string) {
  if (value) sessionStorage.setItem('document-indexer-token', value);
  else sessionStorage.removeItem('document-indexer-token');
}
export function authHeaders(): Record<string, string> {
  const token = getToken();
  return token ? { Authorization: `Bearer ${token}` } : {};
}
export async function requireOk(response: Response) {
  if (!response.ok) {
    let message = `请求失败（${response.status}）`;
    try {
      const body = await response.json();
      if (body.error) message = String(body.error);
    } catch {
      /* HTTP status remains available. */
    }
    throw new ApiError(message, response.status);
  }
}
export async function api<T>(path: string, options: RequestInit = {}): Promise<T> {
  const headers = new Headers(authHeaders());
  if (options.body) headers.set('Content-Type', 'application/json');
  new Headers(options.headers).forEach((value, key) => headers.set(key, value));
  const response = await fetch(`/api${path}`, { ...options, headers });
  await requireOk(response);
  if (response.status === 204) return undefined as T;
  return response.json() as Promise<T>;
}
export const post = <T>(path: string, body: unknown = {}) =>
  api<T>(path, { method: 'POST', body: JSON.stringify(body) });
export interface SseEvent {
  event: string;
  data: string;
}
export function createSseParser(onEvent: (event: SseEvent) => void) {
  let lineParts: string[] = [];
  let data: string[] = [];
  let event = '';
  let skipLf = false;
  let firstLine = true;

  function dispatch() {
    if (data.length) onEvent({ event: event || 'message', data: data.join('\n') });
    event = '';
    data = [];
  }

  function consumeLine(line: string) {
    if (firstLine) {
      firstLine = false;
      line = line.replace(/^\uFEFF/, '');
    }
    if (!line) {
      dispatch();
      return;
    }
    if (line.startsWith(':')) return;
    const colon = line.indexOf(':');
    const field = colon < 0 ? line : line.slice(0, colon);
    const value = colon < 0 ? '' : line.slice(colon + 1).replace(/^ /, '');
    if (field === 'event') event = value;
    else if (field === 'data') data.push(value);
  }

  return {
    push(chunk: string) {
      if (!chunk) return;
      let start = 0;
      if (skipLf) {
        if (chunk[0] === '\n') start = 1;
        skipLf = false;
      }
      for (let i = start; i < chunk.length; i++) {
        const ch = chunk[i];
        if (ch !== '\r' && ch !== '\n') continue;
        lineParts.push(chunk.slice(start, i));
        consumeLine(lineParts.join(''));
        lineParts = [];
        if (ch === '\r') {
          if (chunk[i + 1] === '\n') i++;
          else if (i + 1 === chunk.length) skipLf = true;
        }
        start = i + 1;
      }
      if (start < chunk.length) lineParts.push(chunk.slice(start));
    },
    finish() {
      if (lineParts.length) consumeLine(lineParts.join(''));
      lineParts = [];
      dispatch();
    },
  };
}
export async function streamChat(
  body: unknown,
  signal: AbortSignal,
  onEvent: (event: string, data: Record<string, unknown>) => void,
) {
  const response = await fetch('/api/chat', {
    method: 'POST',
    headers: { ...authHeaders(), 'Content-Type': 'application/json', Accept: 'text/event-stream' },
    body: JSON.stringify(body),
    signal,
  });
  await requireOk(response);
  if (!response.body) throw new Error('没有收到模型响应。');
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  const parser = createSseParser(({ event, data }) => {
    if (data === '[DONE]') return;
    onEvent(event, JSON.parse(data) as Record<string, unknown>);
  });
  let finished = false;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) {
        finished = true;
        break;
      }
      parser.push(decoder.decode(value, { stream: true }));
    }
    parser.push(decoder.decode());
    parser.finish();
  } finally {
    if (!finished) await reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}
export function errorText(error: unknown) {
  return error instanceof Error ? error.message : String(error);
}


type SavePicker = (options: { suggestedName: string }) => Promise<{
  createWritable: () => Promise<WritableStream<Uint8Array>>;
}>;

export async function saveDownload(
  name: string,
  fetchResponse: () => Promise<Response>,
  ticket: () => Promise<{ id: string }>,
) {
  const picker = (window as Window & { showSaveFilePicker?: SavePicker }).showSaveFilePicker;
  if (picker) {
    let target: Awaited<ReturnType<SavePicker>> | undefined;
    try {
      target = await picker.call(window, { suggestedName: name });
    } catch (error) {
      if (error instanceof DOMException && error.name === 'AbortError') return 'cancelled' as const;
      if (!(error instanceof DOMException && error.name === 'SecurityError')) throw error;
    }
    if (target) {
      const response = await fetchResponse();
      await requireOk(response);
      if (!response.body) throw new Error('下载内容不可用');
      let writable: WritableStream<Uint8Array>;
      try {
        writable = await target.createWritable();
      } catch (error) {
        await response.body.cancel().catch(() => {});
        throw error;
      }
      await response.body.pipeTo(writable);
      return 'saved' as const;
    }
  }
  const { id } = await ticket();
  if (!/^[0-9a-f-]{36}$/i.test(id)) throw new Error('下载凭据无效');
  const anchor = document.createElement('a');
  anchor.href = '/api/downloads/' + encodeURIComponent(id);
  anchor.download = name;
  anchor.rel = 'noreferrer';
  document.body.append(anchor);
  anchor.click();
  anchor.remove();
  return 'started' as const;
}
