import { describe, expect, test } from 'vitest';
import { createSseParser } from './api';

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
