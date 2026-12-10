import { afterEach, describe, expect, test, vi } from 'vitest';
import { api, createSseParser, saveDownload } from './api';

describe('API request headers', () => {
  afterEach(() => vi.unstubAllGlobals());

  test('merges all HeadersInit forms with authentication and explicit overrides', async () => {
    vi.stubGlobal('sessionStorage', { getItem: () => 'saved-token' });
    const fetchMock = vi.fn(async (_url: string, _options: RequestInit) => new Response('{}'));
    vi.stubGlobal('fetch', fetchMock);
    for (const headers of [new Headers({ 'content-type': 'text/plain', 'X-Test': 'custom' }), [['content-type', 'text/plain'], ['X-Test', 'custom']], { 'content-type': 'text/plain', 'X-Test': 'custom' }] as HeadersInit[]) {
      await api('/example', { method: 'POST', body: 'data', headers });
      const sent = new Headers(fetchMock.mock.lastCall![1].headers);
      expect(sent.get('Authorization')).toBe('Bearer saved-token');
      expect(sent.get('Content-Type')).toBe('text/plain');
      expect(sent.get('X-Test')).toBe('custom');
    }
  });
});

describe('SSE event parser', () => {
  test('preserves frame boundaries and event names across reads', () => {
    const events: { event: string; data: string }[] = [];
    const parser = createSseParser((event) => events.push(event));
    parser.push('event: sta');
    parser.push('rt\r\ndata: {"conversation_id":"c1"}\r');
    parser.push('\n\r\nevent: delta\ndata: {"content":"中文"}\n\n');
    parser.finish();
    expect(events).toEqual([
      { event: 'start', data: '{"conversation_id":"c1"}' },
      { event: 'delta', data: '{"content":"中文"}' },
    ]);
  });
  test('joins data lines, skips comments, and flushes a final frame', () => {
    const events: { event: string; data: string }[] = [];
    const parser = createSseParser((event) => events.push(event));
    parser.push(
      ': heartbeat\n\nevent: sources\ndata: {\ndata: "results": []\ndata: }\n\nevent: done\ndata: {}',
    );
    parser.finish();
    expect(events).toEqual([
      { event: 'sources', data: '{\n"results": []\n}' },
      { event: 'done', data: '{}' },
    ]);
  });
  test('handles mixed line endings, BOM and field-only data across every chunk boundary', () => {
    const stream = '\uFEFFevent: start\rdata: one\r\n\nevent: delta\ndata: two\r\rdata\r\n\r\n';
    const expected = [
      { event: 'start', data: 'one' },
      { event: 'delta', data: 'two' },
      { event: 'message', data: '' },
    ];
    for (let size = 1; size <= stream.length; size++) {
      const events: { event: string; data: string }[] = [];
      const parser = createSseParser((event) => events.push(event));
      for (let i = 0; i < stream.length; i += size) parser.push(stream.slice(i, i + size));
      parser.finish();
      expect(events).toEqual(expected);
    }
  });
  test('assembles a large response from many small chunks', () => {
    const content = '中文🦀'.repeat(250000);
    const stream = 'event: done\ndata: ' + JSON.stringify({ content }) + '\n\n';
    const events: { event: string; data: string }[] = [];
    const parser = createSseParser((event) => events.push(event));
    for (let i = 0; i < stream.length; i += 17) parser.push(stream.slice(i, i + 17));
    parser.finish();
    expect(events).toHaveLength(1);
    expect(events[0].event).toBe('done');
    expect(JSON.parse(events[0].data).content).toBe(content);
  });
  test('decodes Chinese code points divided across transport chunks', () => {
    const events: string[] = [];
    const parser = createSseParser((event) => events.push(event.data));
    const decoder = new TextDecoder();
    const bytes = new TextEncoder().encode('event: delta\ndata: {"content":"中文检索🌿"}\n\n');
    for (let i = 0; i < bytes.length; i += 2)
      parser.push(decoder.decode(bytes.slice(i, i + 2), { stream: true }));
    parser.push(decoder.decode());
    parser.finish();
    expect(JSON.parse(events[0]).content).toBe('中文检索🌿');
  });
});

describe('file downloads', () => {
  afterEach(() => vi.unstubAllGlobals());

  test('cancelling the save picker does not start a download', async () => {
    vi.stubGlobal('window', {
      showSaveFilePicker: vi.fn().mockRejectedValue(new DOMException('Cancelled', 'AbortError')),
    });
    const fetchResponse = vi.fn();
    const ticket = vi.fn();
    await expect(saveDownload('notes.txt', fetchResponse, ticket)).resolves.toBe('cancelled');
    expect(fetchResponse).not.toHaveBeenCalled();
    expect(ticket).not.toHaveBeenCalled();
  });

  test('failure opening the chosen file cancels the response and does not download twice', async () => {
    const failure = new DOMException('Access denied', 'SecurityError');
    const cancel = vi.fn();
    const body = new ReadableStream<Uint8Array>({ cancel });
    vi.stubGlobal('window', {
      showSaveFilePicker: vi.fn().mockResolvedValue({
        createWritable: vi.fn().mockRejectedValue(failure),
      }),
    });
    const fetchResponse = vi.fn().mockResolvedValue(new Response(body));
    const ticket = vi.fn();
    await expect(saveDownload('notes.txt', fetchResponse, ticket)).rejects.toBe(failure);
    expect(cancel).toHaveBeenCalledOnce();
    expect(ticket).not.toHaveBeenCalled();
  });

  test('an interrupted write is reported instead of treating it as picker cancellation', async () => {
    const failure = new DOMException('Write aborted', 'AbortError');
    vi.stubGlobal('window', {
      showSaveFilePicker: vi.fn().mockResolvedValue({
        createWritable: vi.fn().mockResolvedValue(new WritableStream<Uint8Array>({
          write() { throw failure; },
        })),
      }),
    });
    const fetchResponse = vi.fn().mockResolvedValue(new Response('content'));
    const ticket = vi.fn();
    await expect(saveDownload('notes.txt', fetchResponse, ticket)).rejects.toBe(failure);
    expect(ticket).not.toHaveBeenCalled();
  });

  test('streams a successful response into the selected file', async () => {
    const chunks: Uint8Array[] = [];
    vi.stubGlobal('window', {
      showSaveFilePicker: vi.fn().mockResolvedValue({
        createWritable: vi.fn().mockResolvedValue(new WritableStream<Uint8Array>({
          write(chunk) { chunks.push(chunk); },
        })),
      }),
    });
    const fetchResponse = vi.fn().mockResolvedValue(new Response('中文'));
    const ticket = vi.fn();
    await expect(saveDownload('notes.txt', fetchResponse, ticket)).resolves.toBe('saved');
    expect(chunks.map((chunk) => new TextDecoder().decode(chunk)).join('')).toBe('中文');
    expect(ticket).not.toHaveBeenCalled();
  });
});
