import { test, expect, type Locator, type Page } from '@playwright/test';
import { mkdir, writeFile, readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { emptyConfig } from '../src/types';
import type { AppConfig, Conversation, ModelConfig } from '../src/types';
const llm: ModelConfig = {
  id: 'llm1',
  name: '测试对话模型',
  kind: 'llm',
  protocol: 'openai_chat',
  endpoint: 'http://127.0.0.1:9999/chat',
  model: 'test-model',
  api_key: '',
  has_api_key: true,
  clear_api_key: false,
  headers: {},
  parameters: {},
  request_template: null,
  response_path: null,
  timeout_secs: 120,
};
const root = {
  id: 'root1',
  name: '研究资料',
  path: '/documents/research',
  watch: true,
  status: 'ready',
  last_scan: '2026-11-27T10:00:00Z',
  file_count: 12,
  error: null,
};
const hit = {
  chunk_id: 'chunk1',
  document_id: 'doc1',
  root_id: 'root1',
  title: '项目计划.md',
  path: '/documents/research/项目计划.md',
  extension: 'md',
  text: '中文全文检索和向量检索可以分别使用，也可以混合使用。',
  snippet: '中文全文检索和向量检索可以分别使用，也可以混合使用。',
  chunk_index: 0,
  score: 0.87,
  lexical_score: 3.2,
  vector_score: 0.8,
  rerank_score: null,
};
async function setup(page: Page, populated = true, reasoning = '') {
  let config: AppConfig = structuredClone(emptyConfig);
  if (populated) {
    config.models = [
      llm,
      {
        ...llm,
        id: 'embedding1',
        kind: 'embedding',
        name: '测试嵌入模型',
        protocol: 'openai_embeddings',
      },
      { ...llm, id: 'reranker1', kind: 'reranker', name: '测试重排模型', protocol: 'cohere' },
    ];
    config.default_llm_id = 'llm1';
    config.rag.embedding_model_id = 'embedding1';
    config.rag.reranker_model_id = 'reranker1';
  }
  let roots = populated ? [root] : [];
  let lastSearch: Record<string, unknown> = {};
  let lastChat: Record<string, unknown> = {};
  let conversations: Conversation[] = [];
  let messageNumber = 0;
  const created: unknown[] = [];
  await page.route('**/api/**', async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    const method = request.method();
    const path = url.pathname;
    if (path.startsWith('/api/downloads/')) return route.continue();
    const body =
      method === 'POST' || method === 'PUT' || method === 'PATCH' ? request.postDataJSON() : null;
    const json = (value: unknown, status = 200) =>
      route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(value) });
    if (path === '/api/status')
      return json({
        version: '0.1.5',
        documents: populated ? 12 : 0,
        chunks: populated ? 48 : 0,
        embedded_chunks: populated ? 48 : 0,
        roots: roots.length,
        watcher_running: true,
        queue_depth: 0,
        indexing: false,
        last_error: null,
      });
    if (path === '/api/ocr/capabilities')
      return json({ image_ocr: true, pdf_ocr: true, languages: ['chi_sim', 'eng'], error: null });
    if (path === '/api/recovery') return json({ entries: [], unreadable: 0 });
    if (path === '/api/config') {
      if (method === 'PUT') {
        config = body;
        config.models = config.models.map((model) => ({
          ...model,
          has_api_key: model.has_api_key || !!model.api_key,
          api_key: '',
        }));
      }
      return json(config);
    }
    if (path === '/api/roots' && method === 'GET') return json(roots);
    if (path === '/api/roots' && method === 'POST') {
      const added = {
        ...root,
        id: 'root-new',
        path: body.path,
        name: body.name || 'Documents',
        watch: body.watch,
      };
      roots = [...roots, added];
      created.push(body);
      return json(added);
    }
    if (path.startsWith('/api/roots/') && method === 'PATCH') {
      const id = path.split('/').at(-1);
      roots = roots.map((item) => (item.id === id ? { ...item, watch: body.watch } : item));
      return json(roots.find((item) => item.id === id));
    }
    if (path.startsWith('/api/roots/') && method === 'DELETE') {
      roots = roots.filter((item) => item.id !== path.split('/').at(-1));
      return route.fulfill({ status: 204 });
    }
    if (path.endsWith('/scan')) return json({ accepted: true });
    if (path === '/api/jobs') return json([]);
    if (path === '/api/conversations') {
      const q = url.searchParams.get('q') || '';
      const offset = Number(url.searchParams.get('offset') || 0);
      const limit = Number(url.searchParams.get('limit') || 100);
      const matching = conversations.filter((item) => item.title.includes(q) || item.messages.some((message) => message.content.includes(q)));
      return json(matching.slice(offset, offset + limit).map((item) => ({ ...item, messages: [] })));
    }
    if (path.startsWith('/api/conversations/')) {
      const id = path.split('/').at(-1);
      if (method === 'DELETE') {
        conversations = conversations.filter((item) => item.id !== id);
        return route.fulfill({ status: 204 });
      }
      const conversation = conversations.find((item) => item.id === id);
      if (!conversation) return json({ error: '对话不存在' }, 404);
      const before = url.searchParams.get('before');
      const end = before ? conversation.messages.findIndex((message) => message.id === before) : conversation.messages.length;
      const start = Math.max(0, end - Number(url.searchParams.get('limit') || 50));
      return json({ ...conversation, messages: conversation.messages.slice(start, end), has_older_messages: start > 0 });
    }
    if (path === '/api/search') {
      lastSearch = body;
      return json({ results: [hit], mode: body.mode, took_ms: 8, warnings: [] });
    }
    if (path === '/api/documents/doc1')
      return json({
        id: 'doc1',
        root_id: 'root1',
        title: hit.title,
        path: hit.path,
        extension: 'md',
        modified_at: '2026-11-27T10:00:00Z',
        content: '# 项目计划\n\n' + hit.text,
      });
    if (path === '/api/providers/test') return json({ ok: true, message: '连接测试成功' });
    if (path === '/api/embeddings/rebuild') return json({ accepted: true });
    if (path === '/api/browse')
      return json({
        path: url.searchParams.get('path') || '/documents',
        parent: '/',
        directories: [{ name: 'research', path: '/documents/research' }],
      });
    if (path === '/api/chat') {
      lastChat = body;
      let conversation = conversations.find((item) => item.id === body.conversation_id);
      if (!conversation) {
        conversation = {
          id: `conversation${conversations.length + 1}`,
          title: body.message,
          updated_at: '2026-11-27T10:00:00Z',
          messages: [],
        };
        conversations.unshift(conversation);
      }
      const message = {
        id: `assistant${++messageNumber}`,
        role: 'assistant' as const,
        content: '可以通过**混合检索**查找资料。[1]',
        reasoning,
        sources: [hit],
        created_at: '2026-11-27T10:00:00Z',
        interrupted: false,
      };
      conversation.messages.push(
        {
          ...message,
          id: `user${messageNumber}`,
          role: 'user',
          content: body.message,
          reasoning: '',
          sources: [],
        },
        message,
      );
      if ('directory' in body) conversation.directory = body.directory;
      if ('root_ids' in body) conversation.root_ids = body.root_ids;
      const events = [
        ['start', { conversation_id: conversation.id }],
        ['sources', { results: [hit], mode: body.mode, took_ms: 8, warnings: [] }],
        ...(reasoning ? [['reasoning', { content: reasoning }]] : []),
        ['delta', { content: message.content }],
        ['done', { message }],
      ];
      return route.fulfill({
        contentType: 'text/event-stream',
        body: events
          .map(([event, data]) => `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`)
          .join(''),
      });
    }
    return json({ error: `Unexpected request: ${method} ${path}` }, 404);
  });
  await page.goto('/');
  await expect(
    page.getByRole('heading', { name: /从你的文件里，\s*找到更多答案。/ }),
  ).toBeVisible();
  return { search: () => lastSearch, chat: () => lastChat, config: () => config, created };
}
async function navigate(page: Page, name: string) {
  const mobile = page.getByRole('button', { name: '打开导航' });
  if (await mobile.isVisible()) await mobile.click();
  await page
    .getByRole('navigation', { name: '主导航' })
    .getByRole('button', { name, exact: true })
    .click();
}
async function noOverflow(page: Page) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(
    true,
  );
}
async function readableControl(control: Locator) {
  const ratio = await control.evaluate((element) => {
    const style = getComputedStyle(element);
    const luminance = (color: string) =>
      (color.match(/[\d.]+/g) || [])
        .slice(0, 3)
        .map(Number)
        .map((channel) => channel / 255)
        .map((channel) =>
          channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4,
        )
        .reduce((value, channel, index) => value + channel * [0.2126, 0.7152, 0.0722][index], 0);
    const foreground = luminance(style.color);
    const background = luminance(style.backgroundColor);
    return (Math.max(foreground, background) + 0.05) / (Math.min(foreground, background) + 0.05);
  });
  expect(ratio).toBeGreaterThanOrEqual(4.5);
}

test('empty workspace guides setup and has no horizontal overflow', async ({ page }, info) => {
  await setup(page, false);
  await expect(page.getByText('先添加一个文件夹，建立自己的知识库')).toBeVisible();
  await noOverflow(page);
  await page.screenshot({ animations: 'disabled', path: info.outputPath('welcome.png'), fullPage: true });
  await navigate(page, '模型与设置');
  await expect(page.getByRole('heading', { name: '模型与设置' })).toBeVisible();
  await noOverflow(page);
});

test('all three retrieval modes send filters and open source content', async ({ page }) => {
  const state = await setup(page);
  await navigate(page, '搜索文件');
  await page.getByRole('textbox', { name: '搜索内容' }).fill('中文检索');
  await page.getByLabel('资料库筛选').selectOption('root1');
  await page.getByRole('textbox', { name: '文件类型筛选' }).fill('.md, pdf');
  for (const [label, mode] of [
    ['经典搜索', 'keyword'],
    ['向量检索', 'vector'],
    ['混合检索', 'hybrid'],
  ]) {
    await page.getByRole('button', { name: label, exact: true }).click();
    await page.getByRole('button', { name: '搜索', exact: true }).click();
    await expect(page.getByRole('heading', { name: '项目计划.md' })).toBeVisible();
    expect(state.search()).toMatchObject({
      mode,
      query: '中文检索',
      root_ids: ['root1'],
      extensions: ['md', 'pdf'],
    });
  }
  await page.getByRole('button', { name: /项目计划.md/ }).click();
  await expect(page.getByRole('complementary', { name: '来源预览' })).toBeVisible();
  await expect(page.getByRole('heading', { name: '文档正文' })).toBeVisible();
  await noOverflow(page);
  await page.getByRole('button', { name: '关闭来源预览' }).click();
});

test('search validates Unicode input and submits distinct normalized file types', async ({ page }) => {
  const state = await setup(page);
  await navigate(page, '搜索文件');
  const query = page.getByRole('textbox', { name: '搜索内容' });
  const extensions = page.getByRole('textbox', { name: '文件类型筛选' });
  const submit = page.getByRole('button', { name: '搜索', exact: true });

  await query.fill('🦀'.repeat(8001));
  await submit.click();
  await expect(page.getByRole('alert')).toContainText('检索内容不能超过 8000 个字符');
  expect(state.search()).toEqual({});

  await query.fill('🦀'.repeat(8000));
  await extensions.fill(Array.from({ length: 101 }, (_, i) => 'type' + i).join(','));
  await submit.click();
  await expect(page.getByRole('alert')).toContainText('最多筛选 100 种文件类型');
  expect(state.search()).toEqual({});

  await extensions.fill([...Array(101).fill('.PDF'), '..pdf', 'md', '.MD'].join(','));
  await submit.click();
  await expect(page.getByRole('heading', { name: '项目计划.md' })).toBeVisible();
  expect(state.search()).toMatchObject({
    query: '🦀'.repeat(8000),
    extensions: ['pdf', 'md'],
  });
});

test('streamed conversation renders markdown and clickable citations', async ({ page }, info) => {
  const state = await setup(page, true, '先检查索引，再核对来源。');
  await page.getByRole('button', { name: '调整生成参数' }).click();
  await page.getByLabel('思考强度', { exact: true }).selectOption('high');
  await page.getByRole('button', { name: '关闭参数' }).click();
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('中文资料如何检索？');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect(page.getByText('可以通过', { exact: false })).toBeVisible();
  expect(state.chat()).toMatchObject({
    model_id: 'llm1',
    mode: 'hybrid',
    parameters: { reasoning_effort: 'high' },
  });
  const reasoning = page.locator('.message-assistant details.reasoning');
  await expect(reasoning).toBeVisible();
  await expect(reasoning).not.toHaveAttribute('open', '');
  await expect(reasoning.locator('p')).not.toBeVisible();
  await expect(page.locator('.message-assistant .markdown')).not.toContainText('先检查索引');
  await reasoning.locator('summary').click();
  await expect(reasoning.locator('p')).toHaveText('先检查索引，再核对来源。');
  await reasoning.locator('summary').click();
  await expect(page.getByRole('button', { name: '查看来源 1' })).toBeVisible();
  await page.getByRole('button', { name: '查看来源 1' }).click();
  await expect(page.getByRole('complementary', { name: '来源预览' })).toBeVisible();
  await page.screenshot({ animations: 'disabled', path: info.outputPath('conversation.png'), fullPage: true });
  await page.getByRole('button', { name: '关闭来源预览' }).click();
  await navigate(page, '模型与设置');
  await navigate(page, '文件对话');
  await expect(page.getByText('可以通过', { exact: false })).toBeVisible();
});

test('reasoning is visible during streaming and stays separate on completion', async ({ page }, info) => {
  const state = await setup(page);
  state.config().models.push({
    ...llm,
    id: 'responses',
    name: 'Responses 测试模型',
    protocol: 'openai_responses',
  });
  await page.reload();
  await page.getByLabel('对话模型').selectOption('responses');
  const effort = page.getByLabel('思考强度', { exact: true });
  await expect(page.locator('.composer-effort')).toHaveCSS('white-space', 'nowrap');
  for (const [value, label] of [['none', '关闭'], ['low', '低'], ['high', '高'], ['xhigh', '极高']]) {
    await expect(effort.locator(`option[value="${value}"]`)).toHaveText(label);
  }
  await effort.selectOption('xhigh');
  await page.evaluate(() => {
    const original = window.fetch.bind(window);
    window.fetch = (input, init) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      if (!url.endsWith('/api/chat')) return original(input, init);
      const stream = new ReadableStream<Uint8Array>({
        start(controller) {
          const encoder = new TextEncoder();
          const testWindow = window as Window & {
            reasoningTest?: {
              body: unknown;
              emit: (event: string, data: unknown) => void;
              finish: () => void;
            };
          };
          testWindow.reasoningTest = {
            body: JSON.parse(String(init?.body)),
            emit: (event, data) => controller.enqueue(encoder.encode(
              `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`,
            )),
            finish: () => controller.close(),
          };
        },
      });
      return Promise.resolve(new Response(stream, { headers: { 'Content-Type': 'text/event-stream' } }));
    };
  });
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('比较两种检索方式');
  await page.getByRole('button', { name: '发送问题' }).click();
  const emit = (event: string, data: unknown) => page.evaluate(
    ({ event, data }) => (window as any).reasoningTest.emit(event, data),
    { event, data },
  );
  await expect.poll(() => page.evaluate(() => (window as any).reasoningTest?.body?.parameters))
    .toEqual({ reasoning_effort: 'xhigh' });
  await emit('start', { conversation_id: 'reasoning-test' });
  await emit('sources', { results: [], mode: 'keyword', took_ms: 1, warnings: [] });
  await expect(page.getByRole('status').filter({ hasText: '正在思考' })).toBeVisible();
  await emit('reasoning', { content: '只在思考区域展示的摘要' });
  const panel = page.locator('.message-assistant details.reasoning');
  await expect(panel).toBeVisible();
  await expect(panel.locator('p')).not.toBeVisible();
  await page.screenshot({ animations: 'disabled', path: info.outputPath('reasoning-collapsed.png') });
  await panel.locator('summary').click();
  await expect(panel.locator('p')).toHaveText('只在思考区域展示的摘要');
  await emit('delta', { content: '正式回答' });
  await expect(page.locator('.message-assistant .markdown')).toHaveText('正式回答');
  await expect(page.locator('.message-assistant .markdown')).not.toContainText('摘要');
  await emit('done', { message: {
    id: 'saved-answer', role: 'assistant', content: '正式回答',
    reasoning: '只在思考区域展示的摘要', sources: [],
    created_at: '2026-11-27T10:00:00Z', interrupted: false,
  } });
  await page.evaluate(() => (window as any).reasoningTest.finish());
  await expect(page.getByRole('button', { name: '复制回答' })).toBeVisible();
  await expect(panel).toHaveAttribute('open', '');
  await expect(panel.locator('p')).toBeVisible();
  await page.screenshot({ animations: 'disabled', path: info.outputPath('reasoning-expanded.png') });
  await noOverflow(page);
});

test('connection test exposes thinking status, effort and separate response', async ({ page }, info) => {
  await setup(page);
  await navigate(page, '模型与设置');
  const card = page.locator('.model-card').filter({ has: page.getByRole('heading', { name: '测试对话模型', exact: true }) });
  await card.getByLabel('测试思考强度 测试对话模型', { exact: true }).selectOption('high');
  let release!: () => void;
  const pending = new Promise<void>((resolve) => { release = resolve; });
  await page.route('**/api/providers/test', async (route) => {
    expect(route.request().postDataJSON()).toEqual({ id: 'llm1', parameters: { reasoning_effort: 'high' } });
    await pending;
    return route.fulfill({ json: { ok: true, details: { details: { reasoning: '核对连接', content: '连接成功。' } } } });
  });
  await card.getByRole('button', { name: '测试连接', exact: true }).click();
  await expect(card.getByRole('status')).toHaveText('正在思考');
  await expect(card.getByRole('button', { name: '编辑模型 测试对话模型' })).toBeDisabled();
  await expect(card.getByRole('button', { name: '删除模型 测试对话模型' })).toBeDisabled();
  release();
  await expect(card.getByRole('region', { name: '模型测试回答' })).toHaveText('连接成功。');
  const panel = card.locator('details.reasoning');
  await expect(panel.locator('p')).not.toBeVisible();
  await panel.locator('summary').click();
  await expect(panel.locator('p')).toHaveText('核对连接');
  await page.screenshot({ animations: 'disabled', path: info.outputPath('model-reasoning-test.png') });
  await noOverflow(page);
  await card.getByRole('button', { name: '编辑模型 测试对话模型' }).click();
  await page.getByRole('dialog').getByRole('button', { name: '保存模型', exact: true }).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(card.getByRole('region', { name: '模型测试回答' })).toHaveCount(0);
  await expect(card.locator('details.reasoning')).toHaveCount(0);
  await expect(card.getByLabel('测试思考强度 测试对话模型', { exact: true })).toHaveValue('');
});

test('switching OpenAI protocols converts native generation fields and endpoint paths', async ({ page }) => {
  const state = await setup(page);
  state.config().models[0] = {
    ...llm,
    protocol: 'openai_responses',
    endpoint: 'https://example.com/v1/responses?tenant=demo',
    parameters: {
      reasoning: { effort: 'high', summary: 'auto' },
      max_output_tokens: 4096,
      temperature: 0.2,
    },
  };
  await page.reload();
  await page.getByLabel('思考强度', { exact: true }).selectOption('xhigh');
  await navigate(page, '模型与设置');
  await page.getByRole('button', { name: '编辑模型 测试对话模型' }).click();
  const dialog = page.getByRole('dialog');
  await dialog.getByLabel('接口协议').selectOption('openai_chat');
  await expect(dialog.getByRole('textbox', { name: '接口地址' })).toHaveValue('https://example.com/v1/chat/completions?tenant=demo');
  await expect(dialog.getByLabel('默认思考强度', { exact: true })).toHaveValue('high');
  await dialog.getByRole('button', { name: '保存模型', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(state.config().models[0].parameters).toEqual({
    reasoning_effort: 'high',
    max_completion_tokens: 4096,
    temperature: 0.2,
  });

  await navigate(page, '文件对话');
  await expect(page.getByLabel('思考强度', { exact: true })).toHaveValue('');
  await navigate(page, '模型与设置');
  await page.getByRole('button', { name: '编辑模型 测试对话模型' }).click();
  await dialog.getByLabel('接口协议').selectOption('openai_responses');
  await expect(dialog.getByRole('textbox', { name: '接口地址' })).toHaveValue('https://example.com/v1/responses?tenant=demo');
  await expect(dialog.getByLabel('默认思考强度', { exact: true })).toHaveValue('high');
  await dialog.getByRole('button', { name: '保存模型', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(state.config().models[0].parameters).toEqual({
    reasoning: { effort: 'high' },
    max_output_tokens: 4096,
    temperature: 0.2,
  });
});

test('Chat Completions default effort synchronizes a configured native thinking switch', async ({ page }) => {
  const state = await setup(page);
  state.config().models[0] = {
    ...llm,
    parameters: { reasoning_effort: 'high', thinking: { type: 'disabled' } },
  };
  await page.reload();
  await navigate(page, '模型与设置');
  await page.getByRole('button', { name: '编辑模型 测试对话模型' }).click();
  const dialog = page.getByRole('dialog');
  const effort = dialog.getByLabel('默认思考强度', { exact: true });
  await expect(effort).toHaveValue('none');
  await effort.selectOption('high');
  await dialog.getByRole('button', { name: '保存模型', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(state.config().models[0].parameters).toMatchObject({
    reasoning_effort: 'high',
    thinking: { type: 'enabled' },
  });
});

test('model setup preserves secrets and configures defaults', async ({ page }) => {
  const state = await setup(page, false);
  await navigate(page, '模型与设置');
  await page.getByRole('button', { name: '添加对话模型', exact: true }).click();
  await page.getByRole('textbox', { name: '模型显示名称' }).fill('本地模型');
  await page.getByLabel('接口协议').selectOption('openai_chat');
  await page
    .getByRole('textbox', { name: '接口地址' })
    .fill('http://127.0.0.1:11434/v1/chat/completions');
  await page.getByRole('textbox', { name: '模型标识' }).fill('qwen3');
  await page.getByLabel('API Key', { exact: true }).fill('test-secret-not-for-storage');
  await page.getByRole('dialog').getByLabel('默认思考强度', { exact: true }).selectOption('medium');
  await page.getByRole('button', { name: '保存模型', exact: true }).click();
  await expect(page.getByRole('heading', { name: '本地模型', exact: true })).toBeVisible();
  expect(state.config().default_llm_id).toBeTruthy();
  expect(state.config().models[0].protocol).toBe('openai_chat');
  await expect
    .poll(() => page.evaluate(() => JSON.stringify(localStorage)))
    .not.toContain('test-secret-not-for-storage');
  await page.getByRole('button', { name: '编辑模型 本地模型' }).click();
  await expect(page.getByLabel('API Key', { exact: true })).toHaveValue('');
  await expect(page.getByText('已保存密钥。留空时保留，输入新密钥后替换。')).toBeVisible();
  await page.getByRole('button', { name: '取消', exact: true }).click();
});

test('directory browser, watcher controls and removal complete a library lifecycle', async ({
  page,
}) => {
  const state = await setup(page, false);
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '添加文件夹', exact: true }).click();
  await page.getByRole('button', { name: '浏览服务器目录' }).click();
  await page.getByRole('button', { name: 'research', exact: true }).click();
  await page.getByRole('button', { name: '选择当前文件夹' }).click();
  await expect(page.getByRole('textbox', { name: '文件夹路径' })).toHaveValue(
    '/documents/research',
  );
  await page.getByRole('textbox', { name: '资料库名称' }).fill('我的资料');
  await page.getByRole('button', { name: '添加并建立索引' }).click();
  await expect(page.getByRole('heading', { name: /我的资料/ })).toBeVisible();
  expect(state.created[0]).toMatchObject({ path: '/documents/research', watch: true });
  await page.getByRole('switch', { name: '监听 我的资料' }).click();
  await expect(page.getByRole('switch', { name: '监听 我的资料' })).toHaveAttribute(
    'aria-checked',
    'false',
  );
  await page.getByRole('button', { name: '移除 我的资料' }).click();
  await page.getByRole('button', { name: '移除资料库', exact: true }).click();
  await expect(page.getByRole('heading', { name: '从一个文件夹开始' })).toBeVisible();
});

test('directory selection requires browsing the edited path and preserves spaces', async ({ page }) => {
  const state = await setup(page, false);
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '添加文件夹', exact: true }).click();
  await page.getByRole('button', { name: '浏览服务器目录' }).click();
  const select = page.getByRole('button', { name: '选择当前文件夹' });
  await expect(select).toBeEnabled();
  const location = page.getByRole('textbox', { name: '浏览目录路径' });
  await location.fill('/documents/research ');
  await expect(select).toBeDisabled();
  await page.getByRole('button', { name: '前往', exact: true }).click();
  await expect(select).toBeEnabled();
  await expect(location).toHaveValue('/documents/research ');
  await select.click();
  await expect(page.getByRole('textbox', { name: '文件夹路径' })).toHaveValue('/documents/research ');
  await page.getByRole('button', { name: '添加并建立索引' }).click();
  await expect.poll(() => state.created[0]?.path).toBe('/documents/research ');
});

test('directory browser keeps loaded pages and retries a failed page', async ({ page }) => {
  await setup(page, false);
  let attempts = 0;
  const offsets: number[] = [];
  await page.route(/\/api\/browse(?:\?|$)/, async (route) => {
    const query = new URL(route.request().url()).searchParams;
    const path = query.get('path') || '/documents';
    const offset = Number(query.get('offset'));
    offsets.push(offset);
    expect(query.get('limit')).toBe('200');
    if (offset === 2 && ++attempts === 1) {
      return route.fulfill({ status: 503, json: { error: '读取失败' } });
    }
    const names = path === '/documents' ? (offset === 0 ? ['alpha', 'beta'] : ['zulu']) : [];
    return route.fulfill({
      json: {
        path,
        parent: '/documents',
        directories: names.map((name) => ({ name, path: path + '/' + name })),
        next_offset: path === '/documents' && offset === 0 ? 2 : null,
      },
    });
  });
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '添加文件夹', exact: true }).click();
  await page.getByRole('button', { name: '浏览服务器目录' }).click();
  const dialog = page.getByRole('dialog', { name: '选择资料文件夹' });
  const first = dialog.getByRole('button', { name: 'alpha', exact: true });
  await expect(first).toBeVisible();
  await dialog.getByRole('button', { name: '加载更多子文件夹' }).click();
  await expect(dialog.getByRole('alert')).toContainText('读取失败');
  await expect(first).toBeVisible();
  await dialog.getByRole('button', { name: '重试加载子文件夹' }).click();
  const last = dialog.getByRole('button', { name: 'zulu', exact: true });
  await expect(last).toBeVisible();
  await expect(first).toBeVisible();
  await expect(dialog.getByRole('button', { name: '加载更多子文件夹' })).toHaveCount(0);
  await noOverflow(page);
  await last.click();
  await expect(dialog.getByText('这个目录没有子文件夹')).toBeVisible();
  await expect(first).toHaveCount(0);
  expect(offsets.slice(0, -3).length).toBeGreaterThan(0);
  expect(offsets.slice(0, -3).every((offset) => offset === 0)).toBe(true);
  expect(offsets.slice(-3)).toEqual([2, 2, 0]);
  await dialog.getByRole('button', { name: '选择当前文件夹' }).click();
  await expect(page.getByRole('textbox', { name: '文件夹路径' })).toHaveValue('/documents/zulu');
});

test('dark theme, MCP configuration and indexing settings fit smaller screens', async ({
  page,
}, info) => {
  await setup(page);
  if (await page.getByRole('button', { name: '打开导航' }).isVisible())
    await page.getByRole('button', { name: '打开导航' }).click();
  await page.getByRole('button', { name: '切换深色模式' }).click();
  await readableControl(page.getByRole('button', { name: /新建对话/ }));
  await page.getByRole('navigation').getByRole('button', { name: 'MCP 集成', exact: true }).click();
  await expect(page.getByRole('heading', { name: '把知识库带到其他助手' })).toBeVisible();
  await page.getByRole('button', { name: 'stdio', exact: true }).click();
  await expect(page.locator('.code-block pre')).toContainText('--server-url');
  await noOverflow(page);
  await navigate(page, '模型与设置');
  await readableControl(page.getByRole('button', { name: '添加对话模型', exact: true }));
  await readableControl(page.getByRole('button', { name: '添加嵌入模型', exact: true }));
  await readableControl(page.getByRole('button', { name: '添加重排模型', exact: true }));
  await page.getByRole('tab', { name: '索引与监听' }).click();
  await expect(page.getByRole('switch', { name: '全局文件监听' })).toBeVisible();
  await page.getByRole('switch', { name: '全局文件监听' }).click();
  await readableControl(page.getByRole('button', { name: '保存设置', exact: true }));
  await page.getByRole('button', { name: '保存设置' }).click();
  await expect(page.getByText('设置已保存', { exact: true })).toBeVisible();
  await noOverflow(page);
  await page.screenshot({ animations: 'disabled', path: info.outputPath('settings-dark.png'), fullPage: true });
});

test('model service failures are visible and do not insert a fabricated answer', async ({
  page,
}) => {
  await setup(page);
  await page.route('**/api/chat', (route) =>
    route.fulfill({
      status: 502,
      contentType: 'application/json',
      body: JSON.stringify({ error: '模型服务暂时不可用' }),
    }),
  );
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('查找项目计划');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect(page.getByRole('alert')).toContainText('模型服务暂时不可用');
  await expect(page.getByRole('button', { name: '发送问题' })).toBeVisible();
  await expect(page.locator('.message-assistant .markdown')).toHaveCount(0);
  await expect(page.locator('.message-user')).toHaveCount(0);
  await expect(page.getByRole('textbox', { name: '向资料库提问' })).toHaveValue('查找项目计划');
});

test('failed generation waits for the saved response before enabling another request', async ({ page }) => {
  await setup(page);
  await page.evaluate(() => {
    const original = window.fetch.bind(window);
    window.fetch = (input, init) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      if (!url.endsWith('/api/chat')) return original(input, init);
      const stream = new ReadableStream<Uint8Array>({
        start(controller) {
          const encoder = new TextEncoder();
          const emit = (event: string, data: unknown) => controller.enqueue(encoder.encode(
            `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`,
          ));
          emit('start', { conversation_id: 'interrupted-test' });
          emit('sources', { results: [], mode: 'keyword', took_ms: 1, warnings: [] });
          emit('reasoning', { content: '已收到的思考内容' });
          emit('delta', { content: '已生成部分正文' });
          emit('error', { error: '模型输出达到长度限制' });
          (window as Window & { finishInterrupted?: () => void }).finishInterrupted = () => {
            emit('done', { message: {
              id: 'saved-interrupted-answer',
              role: 'assistant',
              content: '已保存的完整部分正文',
              reasoning: '已保存的思考内容',
              sources: [],
              created_at: '2026-11-27T10:00:00Z',
              interrupted: true,
            } });
            controller.close();
          };
        },
      });
      return Promise.resolve(new Response(stream, { headers: { 'Content-Type': 'text/event-stream' } }));
    };
  });
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('总结检索结果');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect(page.getByRole('alert')).toContainText('模型输出达到长度限制');
  await expect(page.getByRole('button', { name: '停止生成' })).toBeVisible();
  await expect(page.locator('.message-assistant .markdown')).toHaveText('已生成部分正文');
  const panel = page.locator('.message-assistant details.reasoning');
  await panel.locator('summary').click();
  await expect(panel.locator('p')).toHaveText('已收到的思考内容');
  await page.evaluate(() => (window as Window & { finishInterrupted: () => void }).finishInterrupted());
  await expect(page.getByRole('button', { name: '发送问题' })).toBeVisible();
  await expect(page.locator('.message-assistant .markdown')).toHaveText('已保存的完整部分正文');
  await expect(panel).toHaveAttribute('open', '');
  await expect(panel.locator('p')).toHaveText('已保存的思考内容');
  await expect(page.getByText('已停止生成')).toBeVisible();
});

test('Chinese composition does not submit prematurely and partial streaming can be stopped', async ({
  page,
}) => {
  await setup(page);
  await page.evaluate(() => {
    const original = window.fetch;
    window.fetch = async (input, options) => {
      if (String(input) !== '/api/chat') return original(input, options);
      const encoder = new TextEncoder();
      const stream = new ReadableStream({
        start(controller) {
          controller.enqueue(
            encoder.encode(
              'event: start\ndata: {"conversation_id":"partial"}\n\nevent: delta\ndata: {"content":"正在整理文档内容"}\n\n',
            ),
          );
          options?.signal?.addEventListener(
            'abort',
            () => controller.error(new DOMException('Aborted', 'AbortError')),
            { once: true },
          );
        },
      });
      return new Response(stream, { headers: { 'Content-Type': 'text/event-stream' } });
    };
  });
  const input = page.getByRole('textbox', { name: '向资料库提问' });
  await input.fill('请总结资料');
  await input.dispatchEvent('keydown', { key: 'Enter', code: 'Enter', isComposing: true });
  await expect(page.locator('.message-user')).toHaveCount(0);
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect(page.getByText('正在整理文档内容')).toBeVisible();
  await page.getByRole('button', { name: '停止生成' }).click();
  await expect(page.getByText('已停止生成')).toBeVisible();
  await expect(page.getByText('正在整理文档内容')).toBeVisible();
  await expect(page.getByRole('button', { name: '发送问题' })).toBeVisible();
});

test('Anthropic thinking can be disabled without sending an effort value', async ({ page }) => {
  const state = await setup(page, false);
  await navigate(page, '模型与设置');
  await page.getByRole('button', { name: '添加对话模型', exact: true }).click();
  await page.getByRole('textbox', { name: '模型显示名称' }).fill('Claude 模型');
  await page.getByLabel('接口协议').selectOption('anthropic');
  await page.getByRole('textbox', { name: '模型标识' }).fill('claude-model');
  await page.getByRole('dialog').getByLabel('默认思考强度', { exact: true }).selectOption('none');
  await page.getByRole('button', { name: '保存模型', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Claude 模型', exact: true })).toBeVisible();
  expect(state.config().models[0].parameters).toMatchObject({ thinking: { type: 'disabled' } });
  expect(state.config().models[0].parameters.output_config).toBeUndefined();
});

test('custom embedding configuration accepts a root JSON response', async ({ page }) => {
  const state = await setup(page, false);
  await navigate(page, '模型与设置');
  await page.getByRole('button', { name: '添加嵌入模型', exact: true }).click();
  await page.getByRole('textbox', { name: '模型显示名称' }).fill('自定义嵌入');
  await page.getByLabel('接口协议').selectOption('custom');
  await page.getByRole('textbox', { name: '接口地址' }).fill('http://127.0.0.1:9999/embed');
  await page.getByRole('textbox', { name: '模型标识' }).fill('local-embedding');
  await page
    .getByRole('textbox', { name: '请求模板 JSON' })
    .fill('{"model":"{{model}}","texts":"{{input}}"}');
  await page.getByRole('textbox', { name: '响应路径' }).fill('');
  await page.getByRole('button', { name: '保存模型', exact: true }).click();
  await expect(page.getByRole('heading', { name: '自定义嵌入', exact: true })).toBeVisible();
  expect(state.config().models[0].response_path).toBe('');
  expect(state.config().models[0].request_template).toEqual({
    model: '{{model}}',
    texts: '{{input}}',
  });
});

test('document preview pages Unicode text and preserves the current page during a retry', async ({
  page,
}) => {
  await setup(page);
  const prefix = '第一页正文🌿\n';
  const firstPage = prefix + '甲'.repeat(50000 - Array.from(prefix).length);
  const secondPage = '第二页正文🌿\n这里是文档结尾。';
  const total = 50000 + Array.from(secondPage).length;
  const offsets: number[] = [];
  let failSecond = true;
  let releaseSecond: () => void = () => {};
  const secondGate = new Promise<void>((resolve) => {
    releaseSecond = resolve;
  });
  await page.route('**/api/documents/doc1**', async (route) => {
    const requestUrl = new URL(route.request().url());
    const offset = Number(requestUrl.searchParams.get('offset'));
    offsets.push(offset);
    expect(requestUrl.searchParams.get('limit')).toBe('50000');
    if (offset === 50000 && failSecond) {
      failSecond = false;
      await secondGate;
      return route.fulfill({
        status: 503,
        contentType: 'application/json',
        body: JSON.stringify({ error: '第二页暂时无法读取' }),
      });
    }
    return route.fulfill({
      contentType: 'application/json',
      body: JSON.stringify({
        id: 'doc1',
        root_id: 'root1',
        title: hit.title,
        path: hit.path,
        extension: 'md',
        modified_at: '2026-11-27T10:00:00Z',
        content: offset === 0 ? firstPage : secondPage,
        offset,
        total_characters: total,
        next_offset: offset === 0 ? 50000 : null,
      }),
    });
  });
  await navigate(page, '搜索文件');
  await page.getByRole('textbox', { name: '搜索内容' }).fill('中文');
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await page.getByRole('button', { name: /项目计划.md/ }).click();
  const preview = page.getByRole('complementary', { name: '来源预览' });
  const content = preview.locator('.document-content pre');
  await expect(content).toContainText(prefix.trim());
  await expect(preview.getByRole('status', { name: '正文显示范围' })).toContainText(
    '第 1–50,000 个字符',
  );
  await expect(preview.getByRole('button', { name: '上一页', exact: true })).toBeDisabled();
  await preview.getByRole('button', { name: '下一页', exact: true }).click();
  await expect(preview.getByText('正在读取页面…')).toBeVisible();
  await expect(preview.getByRole('button', { name: '下一页', exact: true })).toBeDisabled();
  await expect(content).toContainText(prefix.trim());
  releaseSecond();
  await expect(preview.getByRole('alert')).toContainText('第二页暂时无法读取');
  await expect(content).toContainText(prefix.trim());
  await preview.getByRole('button', { name: '重试这一页' }).click();
  await expect(content).toContainText('第二页正文🌿');
  await expect(preview.getByRole('status', { name: '正文显示范围' })).toContainText(
    `第 50,001–${total.toLocaleString()} 个字符`,
  );
  await expect(preview.getByRole('button', { name: '下一页', exact: true })).toBeDisabled();
  await expect(preview.locator('.quoted-source')).toContainText(hit.text);
  await preview.getByRole('button', { name: '上一页', exact: true }).click();
  await expect(content).toContainText(prefix.trim());
  expect(offsets).toContain(0);
  expect(offsets.filter((offset) => offset === 50000)).toHaveLength(2);
  await noOverflow(page);
});

test('document preview restarts paging when the indexed revision changes', async ({ page }) => {
  await setup(page);
  const requests: { offset: number; revision: string | null }[] = [];
  let currentRevision = 'first-revision';
  await page.route('**/api/documents/doc1**', (route) => {
    const query = new URL(route.request().url()).searchParams;
    const offset = Number(query.get('offset'));
    const revision = query.get('revision');
    requests.push({ offset, revision });
    if (revision && revision !== currentRevision)
      return route.fulfill({ status: 409, json: { error: '文档正文已更新，请从第一页重新读取' } });
    const content = offset === 0
      ? (currentRevision === 'first-revision' ? '旧版正文' : '新版正文') + '甲'.repeat(49996)
      : '第二页';
    return route.fulfill({ json: {
      id: 'doc1', root_id: 'root1', title: hit.title, path: hit.path, extension: 'md',
      modified_at: '2026-11-27T10:00:00Z', content, offset,
      total_characters: 50003, next_offset: offset === 0 ? 50000 : null, revision: currentRevision,
    } });
  });
  await navigate(page, '搜索文件');
  await page.getByRole('textbox', { name: '搜索内容' }).fill('中文');
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await page.getByRole('button', { name: /项目计划.md/ }).click();
  const preview = page.getByRole('complementary', { name: '来源预览' });
  const content = preview.locator('.document-content pre');
  await expect(content).toContainText('旧版正文');
  // Strict Mode can repeat the initial effect in development.
  expect(requests.length).toBeGreaterThanOrEqual(1);
  expect(requests.length).toBeLessThanOrEqual(2);
  for (const request of requests) expect(request).toEqual({ offset: 0, revision: null });
  const initialRequestCount = requests.length;

  currentRevision = 'second-revision';
  await preview.getByRole('button', { name: '下一页', exact: true }).click();
  await expect(preview.getByRole('alert')).toContainText('文档正文已更新');
  await expect(preview.getByRole('button', { name: '下一页', exact: true })).toBeDisabled();
  await preview.getByRole('button', { name: '重新读取正文' }).click();
  await expect(content).toContainText('新版正文');
  await preview.getByRole('button', { name: '下一页', exact: true }).click();
  await expect(content).toHaveText('第二页');
  expect(requests.slice(initialRequestCount)).toEqual([
    { offset: 50000, revision: 'first-revision' },
    { offset: 0, revision: null },
    { offset: 50000, revision: 'second-revision' },
  ]);
});

test('switching between document previews starts at the first page of each document', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 960 });
  await setup(page);
  const otherHit = {
    ...hit,
    chunk_id: 'chunk2',
    document_id: 'doc2',
    title: '其他文档.md',
    path: '/documents/research/其他文档.md',
  };
  await page.route('**/api/search', (route) =>
    route.fulfill({ json: { results: [hit, otherHit], mode: 'hybrid', took_ms: 8, warnings: [] } }),
  );
  const requests: { offset: number; revision: string | null }[] = [];
  let currentRevision = 'first-revision';
  await page.route('**/api/documents/doc1**', (route) => {
    const query = new URL(route.request().url()).searchParams;
    const offset = Number(query.get('offset'));
    const revision = query.get('revision');
    requests.push({ offset, revision });
    if (revision && revision !== currentRevision)
      return route.fulfill({ status: 409, json: { error: '文档正文已更新，请从第一页重新读取' } });
    const content = offset === 0
      ? (currentRevision === 'first-revision' ? '旧版正文' : '新版正文') + '甲'.repeat(49996)
      : '第二页';
    return route.fulfill({ json: {
      id: 'doc1', root_id: 'root1', title: hit.title, path: hit.path, extension: 'md',
      modified_at: '2026-11-27T10:00:00Z', content, offset,
      total_characters: 50003, next_offset: offset === 0 ? 50000 : null, revision: currentRevision,
    } });
  });
  await page.route('**/api/documents/doc2**', (route) =>
    route.fulfill({ json: {
      id: 'doc2', root_id: 'root1', title: otherHit.title, path: otherHit.path, extension: 'md',
      modified_at: '2026-11-27T10:00:00Z', content: '其他正文', offset: 0,
      total_characters: 4, next_offset: null, revision: 'other-revision',
    } }),
  );
  await navigate(page, '搜索文件');
  await page.getByRole('textbox', { name: '搜索内容' }).fill('中文');
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  const firstResult = page.getByRole('button', { name: /项目计划.md/ });
  const otherResult = page.getByRole('button', { name: /其他文档.md/ });
  await firstResult.click();
  const preview = page.getByRole('complementary', { name: '来源预览' });
  const content = preview.locator('.document-content pre');
  await expect(content).toContainText('旧版正文');
  await preview.getByRole('button', { name: '下一页', exact: true }).click();
  await expect(content).toHaveText('第二页');
  await otherResult.click();
  await expect(content).toHaveText('其他正文');

  currentRevision = 'second-revision';
  const priorRequestCount = requests.length;
  await firstResult.click();
  await expect(content).toContainText('新版正文');
  expect(requests.length).toBeGreaterThan(priorRequestCount);
  for (const request of requests.slice(priorRequestCount))
    expect(request).toEqual({ offset: 0, revision: null });
  await expect(preview.getByRole('button', { name: '上一页', exact: true })).toBeDisabled();
});

test('search filters and results survive navigation to other workspace pages', async ({ page }) => {
  await setup(page);
  await navigate(page, '搜索文件');
  await page.getByRole('textbox', { name: '搜索内容' }).fill('检索方案');
  await page.getByLabel('资料库筛选').selectOption('root1');
  await page.getByRole('textbox', { name: '文件类型筛选' }).fill('md');
  await page.getByRole('spinbutton', { name: '结果数量' }).fill('12');
  await page.getByRole('button', { name: '混合检索', exact: true }).click();
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await expect(page.getByRole('heading', { name: hit.title })).toBeVisible();
  await navigate(page, '模型与设置');
  await navigate(page, '搜索文件');
  await expect(page.getByRole('textbox', { name: '搜索内容' })).toHaveValue('检索方案');
  await expect(page.getByLabel('资料库筛选')).toHaveValue('root1');
  await expect(page.getByRole('textbox', { name: '文件类型筛选' })).toHaveValue('md');
  await expect(page.getByRole('spinbutton', { name: '结果数量' })).toHaveValue('12');
  await expect(page.getByRole('button', { name: '混合检索', exact: true })).toHaveAttribute(
    'aria-pressed',
    'true',
  );
  await expect(page.getByRole('heading', { name: hit.title })).toBeVisible();
});

test('a delayed history request cannot replace a newly started conversation', async ({ page }) => {
  await setup(page);
  let requested = false;
  let returned = false;
  let release: () => void = () => {};
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  const conversation = {
    id: 'history-old',
    title: '已有对话记录',
    updated_at: '2026-11-27T10:00:00Z',
    messages: [],
  };
  await page.route('**/api/conversations', (route) => route.fulfill({ json: [conversation] }));
  await page.route('**/api/conversations/history-old', async (route) => {
    requested = true;
    await gate;
    await route.fulfill({
      json: {
        ...conversation,
        messages: [
          {
            id: 'old-message',
            role: 'assistant',
            content: '之前的历史回答',
            reasoning: '',
            sources: [],
            created_at: '2026-11-27T10:00:00Z',
            interrupted: false,
          },
        ],
      },
    });
    returned = true;
  });
  await page.reload();
  if (await page.getByRole('button', { name: '打开导航' }).isVisible())
    await page.getByRole('button', { name: '打开导航' }).click();
  await page.getByRole('button', { name: '已有对话记录', exact: true }).click();
  await expect.poll(() => requested).toBe(true);
  if (
    (await page.getByRole('button', { name: '打开导航' }).isVisible()) &&
    !(await page.locator('.sidebar').getAttribute('class'))?.includes('open')
  )
    await page.getByRole('button', { name: '打开导航' }).click();
  await page.getByRole('button', { name: /新建对话/ }).click();
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('新的问题草稿');
  release();
  await expect.poll(() => returned).toBe(true);
  await page.evaluate(
    () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))),
  );
  await expect(page.getByRole('textbox', { name: '向资料库提问' })).toHaveValue('新的问题草稿');
  await expect(page.getByText('之前的历史回答')).toHaveCount(0);
});

test('opening a conversation times out and supports retry', async ({ page }) => {
  await setup(page);
  const conversation = {
    id: 'slow-history',
    title: '缓慢的历史对话',
    updated_at: '2026-11-27T10:00:00Z',
    messages: [],
  };
  await page.route('**/api/conversations', (route) => route.fulfill({ json: [conversation] }));
  let requests = 0;
  let release!: () => void;
  const pending = new Promise<void>((resolve) => { release = resolve; });
  await page.route('**/api/conversations/slow-history', async (route) => {
    if (++requests === 1) {
      await pending;
      await route.fulfill({ json: conversation }).catch(() => {});
      return;
    }
    await route.fulfill({
      json: {
        ...conversation,
        messages: [{
          id: 'restored-history',
          role: 'assistant',
          content: '重新读取的历史回答',
          reasoning: '',
          sources: [],
          created_at: conversation.updated_at,
          interrupted: false,
        }],
      },
    });
  });
  await page.reload();
  await page.clock.install();
  const openHistory = async () => {
    const mobile = page.getByRole('button', { name: '打开导航' });
    if (await mobile.isVisible()) await mobile.click();
    await page.getByRole('button', { name: conversation.title, exact: true }).click();
  };
  try {
    await openHistory();
    await expect.poll(() => requests).toBe(1);
    await page.clock.fastForward(15001);
    await expect(page.getByText('对话读取超时，请重试。', { exact: true })).toBeVisible();
    await openHistory();
    await expect(page.getByText('重新读取的历史回答', { exact: true })).toBeVisible();
    expect(requests).toBe(2);
  } finally {
    release();
  }
});

test('long conversation titles preserve the history icon size', async ({ page }) => {
  await setup(page);
  const titles = ['短标题', '很长的历史对话标题'.repeat(10)];
  await page.route('**/api/conversations', (route) => route.fulfill({
    json: titles.map((title, index) => ({
      id: 'history-' + index,
      title,
      updated_at: '2026-11-27T10:00:00Z',
      messages: [],
    })),
  }));
  await page.reload();
  const mobile = page.getByRole('button', { name: '打开导航' });
  if (await mobile.isVisible()) await mobile.click();
  for (const title of titles) {
    const button = page.getByRole('button', { name: title, exact: true });
    await expect(button).toBeVisible();
    const width = await button.locator('svg').evaluate((element) => element.getBoundingClientRect().width);
    expect(width).toBeCloseTo(14);
  }
  await noOverflow(page);
});

test('a removed library stays explicit until the chat scope is confirmed', async ({ page }) => {
  const state = await setup(page);
  await page.getByRole('button', { name: '全部资料库', exact: true }).click();
  await page.getByRole('checkbox', { name: /研究资料/ }).check();
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '移除 研究资料' }).click();
  await page.getByRole('button', { name: '移除资料库', exact: true }).click();
  await expect(page.getByRole('heading', { name: '从一个文件夹开始' })).toBeVisible();
  await navigate(page, '文件对话');
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('总结资料');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect(
    page.getByText('所选资料库已被移除，请确认检索范围。', { exact: true }).first(),
  ).toBeVisible();
  expect(state.chat()).toEqual({});
  await page
    .locator('.scope-panel')
    .getByRole('button', { name: '全部资料库', exact: true })
    .click();
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect.poll(() => state.chat().root_ids).toEqual([]);
});

test('Ollama model controls edit native thinking and generation options', async ({ page }) => {
  const state = await setup(page);
  state.config().models[0] = {
    ...llm,
    protocol: 'ollama',
    endpoint: 'http://127.0.0.1:11434/api/chat',
    parameters: {
      think: false,
      reasoning_effort: 'high',
      options: { temperature: 0.3, top_p: 0.8, num_predict: 2048, num_ctx: 8192 },
    },
  };
  await page.reload();
  await navigate(page, '模型与设置');
  await page.getByRole('button', { name: '编辑模型 测试对话模型' }).click();
  await expect(page.getByRole('dialog').getByLabel('默认思考强度', { exact: true })).toHaveValue('none');
  await expect(page.getByRole('spinbutton', { name: '模型温度' })).toHaveValue('0.3');
  await expect(page.getByRole('spinbutton', { name: '最大输出长度' })).toHaveValue('2048');
  await page.getByRole('dialog').getByLabel('默认思考强度', { exact: true }).selectOption('low');
  await page.getByRole('spinbutton', { name: '模型温度' }).fill('0.6');
  await page.getByRole('spinbutton', { name: '最大输出长度' }).fill('3072');
  await page.getByRole('button', { name: '保存模型', exact: true }).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  expect(state.config().models[0].parameters).toEqual({
    think: 'low',
    options: { temperature: 0.6, top_p: 0.8, num_predict: 3072, num_ctx: 8192 },
  });
});

test('official OpenAI reasoning protects saved and temporary sampling settings', async ({ page }) => {
  const state = await setup(page);
  state.config().models[0] = {
    ...llm,
    protocol: 'openai_responses',
    endpoint: 'https://api.openai.com/v1/responses',
    model: 'gpt-5.4',
    parameters: { reasoning: { effort: 'none' }, temperature: 0.4, top_p: 0.8 },
  };
  await page.reload();
  await page.getByRole('button', { name: '调整生成参数' }).click();
  const temperature = page.getByRole('spinbutton', { name: '温度', exact: true });
  const topP = page.getByRole('spinbutton', { name: 'Top P', exact: true });
  const effort = page.getByLabel('思考强度', { exact: true });
  await temperature.fill('0.3');
  await topP.fill('0.7');
  await effort.selectOption('high');
  await expect(temperature).toBeDisabled();
  await expect(topP).toBeDisabled();
  await page.getByRole('button', { name: '关闭参数' }).click();
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('启用思考');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect.poll(() => state.chat().parameters).toEqual({ reasoning_effort: 'high' });
  await expect(page.getByRole('button', { name: '发送问题' })).toBeVisible();
  await effort.selectOption('none');
  await page.getByRole('button', { name: '调整生成参数' }).click();
  await expect(temperature).toBeEnabled();
  await expect(temperature).toHaveValue('0.3');
  await expect(topP).toHaveValue('0.7');
  await page.getByRole('button', { name: '关闭参数' }).click();
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('关闭思考');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect.poll(() => state.chat().parameters).toEqual({
    reasoning_effort: 'none', temperature: 0.3, top_p: 0.7,
  });
  await expect(page.getByRole('button', { name: '发送问题' })).toBeVisible();
  await navigate(page, '模型与设置');
  await page.getByRole('button', { name: '编辑模型 测试对话模型' }).click();
  const dialog = page.getByRole('dialog');
  const modelEffort = dialog.getByLabel('默认思考强度', { exact: true });
  await dialog.getByRole('textbox', { name: '模型标识', exact: true }).fill('gpt-6.2-astra');
  await expect(modelEffort.locator('option[value="none"]')).toHaveJSProperty('disabled', true);
  await expect(modelEffort.locator('option[value="minimal"]')).toHaveJSProperty('disabled', true);
  await modelEffort.selectOption('high');
  await expect(dialog.getByRole('spinbutton', { name: '模型温度' })).toBeDisabled();
  await dialog.getByRole('button', { name: '保存模型', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(state.config().models[0].parameters).toEqual({
    reasoning: { effort: 'high' }, temperature: 0.4, top_p: 0.8,
  });
  await navigate(page, '文件对话');
  await expect(page.getByLabel('思考强度', { exact: true }).locator('option[value="none"]')).toHaveJSProperty('disabled', true);
});

test('temporary generation parameters are kept separately for each selected model', async ({
  page,
}) => {
  const state = await setup(page);
  state.config().models.push({
    ...llm,
    id: 'llm2',
    name: 'Responses 对话模型',
    protocol: 'openai_responses',
    parameters: { reasoning: { effort: 'low', summary: 'auto' }, max_output_tokens: 4096 },
  });
  await page.reload();
  await page.getByRole('button', { name: '调整生成参数' }).click();
  await page.getByLabel('思考强度', { exact: true }).selectOption('high');
  await page.getByRole('spinbutton', { name: '温度', exact: true }).fill('0.2');
  await page.getByRole('spinbutton', { name: '输出长度' }).fill('1000');
  await page.getByLabel('对话模型').selectOption('llm2');
  await expect(page.getByLabel('思考强度', { exact: true })).toHaveValue('');
  await expect(page.getByRole('spinbutton', { name: '温度', exact: true })).toHaveValue('');
  await page.getByRole('button', { name: '关闭参数' }).click();
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('使用第二个模型');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect.poll(() => state.chat().model_id).toBe('llm2');
  expect(state.chat().parameters).toEqual({});
  await expect(page.getByRole('button', { name: '发送问题' })).toBeVisible();
  await page.getByLabel('对话模型').selectOption('llm1');
  await page.getByRole('button', { name: '调整生成参数' }).click();
  await expect(page.getByLabel('思考强度', { exact: true })).toHaveValue('high');
  await expect(page.getByRole('spinbutton', { name: '输出长度' })).toHaveValue('1000');
  await page.getByRole('button', { name: '关闭参数' }).click();
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('返回第一个模型');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect.poll(() => state.chat().model_id).toBe('llm1');
  expect(state.chat().parameters).toEqual({
    reasoning_effort: 'high',
    temperature: 0.2,
    max_completion_tokens: 1000,
  });
});

test('saved history reopens after a reload and follow-up questions keep the conversation id', async ({
  page,
}) => {
  const state = await setup(page, true, '历史思考内容');
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('需要保留的研究对话');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect(page.getByRole('button', { name: '复制回答' })).toBeVisible();
  await page.locator('.message-assistant details.reasoning summary').click();
  await expect(page.locator('.message-assistant details.reasoning p')).toBeVisible();
  await page.reload();
  if (await page.getByRole('button', { name: '打开导航' }).isVisible())
    await page.getByRole('button', { name: '打开导航' }).click();
  await page
    .locator('.history-list')
    .getByRole('button', { name: '需要保留的研究对话', exact: true })
    .click();
  await expect(page.locator('.message-user')).toContainText('需要保留的研究对话');
  await expect(page.locator('.message-assistant details.reasoning p')).not.toBeVisible();
  await expect(page.locator('.message-assistant .markdown')).not.toContainText('历史思考内容');
  await expect(page.getByRole('button', { name: '查看来源 1' })).toBeVisible();
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('继续说明技术细节');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect.poll(() => state.chat().conversation_id).toBe('conversation1');
  await expect(page.getByRole('button', { name: '复制回答' })).toHaveCount(2);
  if (await page.getByRole('button', { name: '打开导航' }).isVisible())
    await page.getByRole('button', { name: '打开导航' }).click();
  await page.getByRole('button', { name: '删除对话 需要保留的研究对话' }).click();
  await page.getByRole('dialog').getByRole('button', { name: '删除对话', exact: true }).click();
  await expect(page.locator('.message-user')).toHaveCount(0);
  await expect(page.getByRole('heading', { name: /从你的文件里/ })).toBeVisible();
});

test('history search and older messages preserve the selected libraries', async ({ page }, info) => {
  const state = await setup(page);
  const messages = Array.from({ length: 60 }, (_, index) => ({
    id: 'saved-' + index, role: 'user', content: '历史消息 ' + index,
    reasoning: '', sources: [], created_at: '2026-11-27T10:00:00Z', interrupted: false,
  }));
  const saved = {
    id: 'conversation1', title: '历史范围测试', updated_at: '2026-11-27T10:00:00Z',
    root_ids: ['root1'], directory: null,
  };
  await page.route(/\/api\/conversations(?:\?.*)?$/, (route) => route.fulfill({
    json: new URL(route.request().url()).searchParams.get('q') === '历史' ? [{ ...saved, messages: [] }] : [],
  }));
  await page.route(/\/api\/conversations\/conversation1(?:\?.*)?$/, (route) => {
    const before = new URL(route.request().url()).searchParams.get('before');
    return route.fulfill({ json: {
      ...saved, messages: before ? messages.slice(0, 10) : messages.slice(10),
      has_older_messages: !before,
    } });
  });
  if (await page.getByRole('button', { name: '打开导航' }).isVisible())
    await page.getByRole('button', { name: '打开导航' }).click();
  await page.getByRole('textbox', { name: '搜索历史对话' }).fill('历史');
  await page.getByRole('button', { name: '查找历史对话' }).click();
  await expect(page.getByText('关键词：历史', { exact: true })).toBeVisible();
  await expect(page.locator('.sidebar-label')).toContainText('搜索结果');
  await page.screenshot({ path: info.outputPath('history-search.png'), animations: 'disabled' });
  await page.getByRole('button', { name: '历史范围测试', exact: true }).click();
  await expect(page.locator('.message-user')).toHaveCount(50);
  await page.getByRole('button', { name: '加载更早消息' }).click();
  await expect(page.locator('.message-user')).toHaveCount(60);
  await expect(page.getByRole('button', { name: '加载更早消息' })).toHaveCount(0);
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('保留资料库范围');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect.poll(() => state.chat().root_ids).toEqual(['root1']);
  if (await page.getByRole('button', { name: '打开导航' }).isVisible())
    await page.getByRole('button', { name: '打开导航' }).click();
  await page.getByRole('button', { name: '清除历史搜索' }).click();
  await expect(page.getByRole('textbox', { name: '搜索历史对话' })).toHaveValue('');
  await expect(page.getByText('关键词：历史', { exact: true })).toHaveCount(0);
});

test('history retries the failed page without replacing or skipping other pages', async ({ page }) => {
  await setup(page);
  const entries = Array.from({ length: 101 }, (_, index) => ({
    id: 'history-' + index, title: '历史对话 ' + index,
    updated_at: '2026-11-27T10:00:00Z', messages: [],
    root_ids: [], directory: null, has_older_messages: false,
  }));
  const offsets: number[] = [];
  let failRefresh = false;
  let failAppend = true;
  await page.route(/\/api\/conversations(?:\?.*)?$/, (route) => {
    const params = new URL(route.request().url()).searchParams;
    if (params.get('q') !== '历史') return route.fallback();
    const offset = Number(params.get('offset') || 0);
    offsets.push(offset);
    if (offset === 0 && failRefresh) {
      failRefresh = false;
      return route.fulfill({ status: 503, json: { error: '首页读取失败' } });
    }
    if (offset === 100 && failAppend) {
      failAppend = false;
      return route.fulfill({ status: 503, json: { error: '下一页读取失败' } });
    }
    return route.fulfill({ json: entries.slice(offset, offset + 100) });
  });
  if (await page.getByRole('button', { name: '打开导航' }).isVisible())
    await page.getByRole('button', { name: '打开导航' }).click();
  await page.getByRole('textbox', { name: '搜索历史对话' }).fill('历史');
  const search = page.getByRole('button', { name: '查找历史对话' });
  const error = page.locator('.history-error');
  const rows = page.locator('.history-item');
  await search.click();
  await expect(rows).toHaveCount(100);
  failRefresh = true;
  entries[0] = { ...entries[0], title: '已更新的历史对话' };
  await search.click();
  await expect(error).toContainText('首页读取失败');
  await expect(rows).toHaveCount(100);
  await error.getByRole('button', { name: '重试', exact: true }).click();
  await expect(rows.first()).toContainText('已更新的历史对话');
  expect(offsets).toEqual([0, 0, 0]);

  await page.getByRole('button', { name: '加载更多对话' }).click();
  await expect(error).toContainText('下一页读取失败');
  await expect(rows).toHaveCount(100);
  await error.getByRole('button', { name: '重试', exact: true }).click();
  await expect(rows).toHaveCount(101);
  await expect(rows.first()).toContainText('已更新的历史对话');
  await expect(rows.last()).toContainText('历史对话 100');
  expect(offsets).toEqual([0, 0, 0, 100, 100]);
});

test('folder creation can be retried without losing the path and watcher setting', async ({
  page,
}) => {
  const state = await setup(page, false);
  let attempts = 0;
  await page.route('**/api/roots', async (route) => {
    if (route.request().method() !== 'POST' || attempts++ > 0) return route.fallback();
    return route.fulfill({ status: 503, json: { error: '目录暂时不可用，请稍后重试' } });
  });
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '添加文件夹', exact: true }).click();
  await page.getByRole('textbox', { name: '文件夹路径' }).fill('/documents/research');
  await page.getByRole('textbox', { name: '资料库名称' }).fill('可重试的资料库');
  await page.getByRole('switch', { name: '自动监听文件变更' }).click();
  await page.getByRole('button', { name: '添加并建立索引' }).click();
  await expect(page.getByRole('dialog').getByRole('alert')).toContainText('目录暂时不可用');
  await expect(page.getByRole('textbox', { name: '文件夹路径' })).toHaveValue(
    '/documents/research',
  );
  await expect(page.getByRole('switch', { name: '自动监听文件变更' })).toHaveAttribute(
    'aria-checked',
    'false',
  );
  await page.getByRole('button', { name: '添加并建立索引' }).click();
  await expect(page.getByRole('heading', { name: /可重试的资料库/ })).toBeVisible();
  expect(state.created).toHaveLength(1);
  expect(state.created[0]).toMatchObject({
    path: '/documents/research',
    name: '可重试的资料库',
    watch: false,
  });
});

test('adding a library locks its form until the server replies', async ({ page }) => {
  const state = await setup(page, false);
  let release!: () => void;
  let attempts = 0;
  const pending = new Promise<void>((resolve) => { release = resolve; });
  await page.route('**/api/roots', async (route) => {
    if (route.request().method() !== 'POST') return route.fallback();
    attempts++;
    await pending;
    return route.fallback();
  });
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '添加文件夹', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: '添加资料文件夹' });
  await dialog.getByRole('textbox', { name: '文件夹路径' }).fill('/documents/research');
  await dialog.getByRole('textbox', { name: '资料库名称' }).fill('待保存的资料库');
  await dialog.getByRole('button', { name: '添加并建立索引' }).click();
  await expect.poll(() => attempts).toBe(1);
  await expect(dialog.getByRole('textbox', { name: '文件夹路径' })).toBeDisabled();
  await expect(dialog.getByRole('textbox', { name: '资料库名称' })).toBeDisabled();
  await expect(dialog.getByRole('button', { name: '浏览服务器目录' })).toBeDisabled();
  await expect(dialog.getByRole('switch', { name: '自动监听文件变更' })).toBeDisabled();
  await dialog.locator('form').dispatchEvent('submit');
  release();
  await expect(page.getByRole('heading', { name: /待保存的资料库/ })).toBeVisible();
  expect(attempts).toBe(1);
  expect(state.created).toHaveLength(1);
});

test('a failed library removal shows the server error and supports retry', async ({ page }) => {
  await setup(page);
  let attempts = 0;
  await page.route('**/api/roots/root1', (route) => {
    if (route.request().method() !== 'DELETE' || attempts++ > 0) return route.fallback();
    return route.fulfill({ status: 503, json: { error: '资料库暂时无法移除' } });
  });
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '移除 研究资料' }).click();
  const dialog = page.getByRole('dialog', { name: '移除这个资料库？' });
  await dialog.getByRole('button', { name: '移除资料库', exact: true }).click();
  await expect(dialog.getByRole('alert')).toHaveText('资料库暂时无法移除');
  await expect(dialog.getByRole('button', { name: '移除资料库', exact: true })).toBeEnabled();
  await dialog.getByRole('button', { name: '移除资料库', exact: true }).click();
  await expect(page.getByRole('heading', { name: '从一个文件夹开始' })).toBeVisible();
  expect(attempts).toBe(2);
});

test('configuration conflicts merge different fields and keep competing edits visible', async ({ page }, info) => {
  const state = await setup(page);
  let saved = { ...structuredClone(state.config()), revision: 'revision-1' };
  await page.route('**/api/config', async (route) => {
    if (route.request().method() === 'PUT') {
      const next = route.request().postDataJSON() as AppConfig;
      if (next.revision !== saved.revision) return route.fulfill({ status: 409, json: { error: '配置版本冲突' } });
      saved = { ...next, revision: 'revision-' + (Number(saved.revision.split('-')[1]) + 1) };
    }
    return route.fulfill({ json: saved });
  });
  await page.reload();
  await navigate(page, '模型与设置');
  await page.getByRole('tab', { name: '检索与 RAG' }).click();
  const count = page.getByRole('spinbutton', { name: /返回结果数量/ });
  await count.fill('9');
  saved = { ...saved, revision: 'revision-2', rag: { ...saved.rag, candidate_k: 80 } };
  await page.getByRole('button', { name: '保存设置', exact: true }).click();
  await expect.poll(() => saved.rag.top_k).toBe(9);
  expect(saved.rag.candidate_k).toBe(80);
  await expect(page.getByText('设置已同步', { exact: true })).toBeVisible();
  await count.fill('11');
  saved = { ...saved, revision: 'revision-4', rag: { ...saved.rag, top_k: 12 } };
  await page.getByRole('button', { name: '保存设置', exact: true }).click();
  await expect(page.locator('.settings-save').getByRole('alert')).toContainText('当前修改仍保留');
  await expect(page.getByRole('status').filter({ hasText: '设置已保存' })).toHaveCount(0);
  await expect(count).toHaveValue('11');
  expect(saved.rag.top_k).toBe(12);
  await page.setViewportSize({ width: 320, height: 568 });
  await page.screenshot({ path: info.outputPath('configuration-conflict-320.png'), animations: 'disabled' });
  await page.getByRole('button', { name: '放弃修改并重新读取', exact: true }).click();
  await expect(count).toHaveValue('12');
  await expect(page.locator('.settings-save').getByRole('alert')).toHaveCount(0);
});

test('saving a model prevents edits and duplicate submissions during the request', async ({ page }) => {
  const state = await setup(page);
  let release!: () => void;
  let attempts = 0;
  const pending = new Promise<void>((resolve) => { release = resolve; });
  await page.route('**/api/config', async (route) => {
    if (route.request().method() !== 'PUT') return route.fallback();
    attempts++;
    await pending;
    return route.fallback();
  });
  await navigate(page, '模型与设置');
  await page.getByRole('button', { name: '编辑模型 测试对话模型' }).click();
  const dialog = page.getByRole('dialog');
  await dialog.getByRole('spinbutton', { name: '请求超时' }).fill('1');
  await dialog.getByRole('textbox', { name: '模型标识' }).fill('updated-model');
  await dialog.getByRole('button', { name: '保存模型', exact: true }).click();
  await expect.poll(() => attempts).toBe(1);
  await expect(dialog.getByRole('textbox', { name: '模型标识' })).toBeDisabled();
  await expect(dialog.getByLabel('接口协议')).toBeDisabled();
  await dialog.locator('form').dispatchEvent('submit');
  release();
  await expect(dialog).toHaveCount(0);
  expect(attempts).toBe(1);
  expect(state.config().models.find((model) => model.id === 'llm1')?.model).toBe('updated-model');
  expect(state.config().models.find((model) => model.id === 'llm1')?.timeout_secs).toBe(1);
});

test('search results are cleared after changing the configured model without changing its id', async ({ page }) => {
  await setup(page);
  await navigate(page, '搜索文件');
  await page.getByRole('button', { name: '向量检索', exact: true }).click();
  await page.getByRole('textbox', { name: '搜索内容' }).fill('项目计划');
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await expect(page.getByRole('heading', { name: hit.title, exact: true })).toBeVisible();
  await navigate(page, '模型与设置');
  await page.getByRole('button', { name: '编辑模型 测试嵌入模型' }).click();
  await page.getByRole('dialog').getByRole('textbox', { name: '模型标识' }).fill('different-embedding-model');
  await page.getByRole('dialog').getByRole('button', { name: '保存模型', exact: true }).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await navigate(page, '搜索文件');
  await expect(page.getByRole('heading', { name: hit.title, exact: true })).toHaveCount(0);
  await expect(page.getByRole('textbox', { name: '搜索内容' })).toHaveValue('项目计划');
});

test('removing a selected library cancels an in-flight search', async ({ page }) => {
  await setup(page);
  let release!: () => void;
  let requested = false;
  const pending = new Promise<void>((resolve) => { release = resolve; });
  await page.route('**/api/search', async (route) => {
    requested = true;
    await pending;
    await route.fulfill({ json: { results: [hit], mode: 'keyword', took_ms: 10, warnings: [] } }).catch(() => {});
  });
  await navigate(page, '搜索文件');
  await page.getByLabel('资料库筛选').selectOption('root1');
  await page.getByRole('textbox', { name: '搜索内容' }).fill('项目计划');
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await expect.poll(() => requested).toBe(true);
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '移除 研究资料' }).click();
  await page.getByRole('button', { name: '移除资料库', exact: true }).click();
  await expect(page.getByRole('heading', { name: '从一个文件夹开始' })).toBeVisible();
  release();
  await navigate(page, '搜索文件');
  await expect(page.getByLabel('资料库筛选').locator('option:checked')).toHaveText('已移除的资料库');
  await expect(page.getByRole('heading', { name: hit.title, exact: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: '搜索', exact: true })).toBeEnabled();
});

test('a deleted search scope is visible and must be replaced before submitting', async ({
  page,
}) => {
  const state = await setup(page);
  await navigate(page, '搜索文件');
  await page.getByRole('textbox', { name: '搜索内容' }).fill('文档内容');
  await page.getByLabel('资料库筛选').selectOption('root1');
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '移除 研究资料' }).click();
  await page.getByRole('button', { name: '移除资料库', exact: true }).click();
  await expect(page.getByRole('heading', { name: '从一个文件夹开始' })).toBeVisible();
  await navigate(page, '搜索文件');
  await expect(page.getByLabel('资料库筛选').locator('option:checked')).toHaveText(
    '已移除的资料库',
  );
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await expect(page.getByRole('alert')).toContainText('请重新选择检索范围');
  expect(state.search()).toEqual({});
  await page.getByLabel('资料库筛选').selectOption('');
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await expect.poll(() => state.search().root_ids).toEqual([]);
});

test('automatic reconnection loads configuration and saved history after a startup failure', async ({
  page,
}) => {
  await setup(page);
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('恢复后继续的对话');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect(page.getByRole('button', { name: '复制回答' })).toBeVisible();
  let unavailable = true;
  await page.route('**/api/status', (route) =>
    unavailable
      ? route.fulfill({ status: 503, json: { error: '服务正在重新启动' } })
      : route.fallback(),
  );
  await page.reload();
  await expect(page.getByRole('alert')).toContainText('服务正在重新启动');
  unavailable = false;
  await expect(page.getByLabel('对话模型', { exact: true })).toHaveValue('llm1', {
    timeout: 10000,
  });
  await expect(page.getByRole('button', { name: '混合检索', exact: true })).toHaveAttribute(
    'aria-pressed',
    'true',
  );
  await expect(
    page.locator('.history-list').getByRole('button', { name: '恢复后继续的对话', exact: true }),
  ).toHaveCount(1);
  await expect(page.getByRole('alert')).toHaveCount(0);
});

test('history service failure does not block workspace startup', async ({ page }) => {
  await setup(page);
  let unavailable = true;
  await page.route(/\/api\/conversations(?:\?.*)?$/, (route) =>
    unavailable
      ? route.fulfill({ status: 503, json: { error: '历史记录暂时不可用' } })
      : route.fallback(),
  );
  await page.reload();
  await expect(page.getByLabel('对话模型', { exact: true })).toHaveValue('llm1');
  await expect(page.locator('.history-error')).toContainText('历史记录暂时不可用');
  await navigate(page, '搜索文件');
  await page.getByRole('textbox', { name: '搜索内容' }).fill('项目');
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await expect(page.getByRole('heading', { name: hit.title })).toBeVisible();
  unavailable = false;
  if (await page.getByRole('button', { name: '打开导航' }).isVisible())
    await page.getByRole('button', { name: '打开导航' }).click();
  await page.locator('.history-error').getByRole('button', { name: '重试' }).click();
  await expect(page.locator('.history-error')).toHaveCount(0);
});

async function directorySetup(page: Page) {
  const state = await setup(page);
  const secondRoot = { ...root, id: 'root2', name: '其他资料', path: '/documents/other' };
  await page.route('**/api/roots', (route) =>
    route.request().method() === 'GET'
      ? route.fulfill({ json: [root, secondRoot] })
      : route.fallback(),
  );
  let failRefresh = false;
  const requests: { path: string; offset: number }[] = [];
  const directory = (name: string, path: string) => ({
    name,
    path,
    absolute_path: `${root.path}/${path}`,
    kind: 'directory',
    document_id: null,
    extension: '',
    size: null,
    modified_at: null,
  });
  const file = (name: string, path: string, id: string | null = null) => ({
    name,
    path,
    absolute_path: `${root.path}/${path}`,
    kind: 'file',
    document_id: id,
    extension: name.split('.').at(-1),
    size: 120,
    modified_at: '2026-11-27T10:00:00Z',
  });
  await page.route('**/api/roots/root1/entries?**', async (route) => {
    const url = new URL(route.request().url());
    const path = url.searchParams.get('path') || '';
    const offset = Number(url.searchParams.get('offset'));
    requests.push({ path, offset });
    expect(url.searchParams.get('limit')).toBe('200');
    if (failRefresh) {
      failRefresh = false;
      return route.fulfill({ status: 503, json: { error: '目录暂时无法读取' } });
    }
    const entries =
      path === ''
        ? offset === 0
          ? [directory('项目', '项目'), file(hit.title, hit.title, 'doc1')]
          : [file('待索引.pdf', '待索引.pdf')]
        : path === '项目'
          ? [directory('子目录', '项目/子目录'), file('方案.md', '项目/方案.md', 'project-doc')]
          : [file('详细说明.txt', '项目/子目录/详细说明.txt', 'nested-doc')];
    return route.fulfill({
      json: {
        root_id: 'root1',
        path,
        parent: path === '' ? null : path === '项目' ? '' : '项目',
        entries,
        total: path === '' ? 3 : entries.length,
        offset,
        next_offset: path === '' && offset === 0 ? 2 : null,
      },
    });
  });
  await page.route('**/api/documents/project-doc?**', (route) =>
    route.fulfill({
      json: {
        id: 'project-doc',
        root_id: 'root1',
        title: '方案.md',
        path: `${root.path}/项目/方案.md`,
        extension: 'md',
        modified_at: '2026-11-27T10:00:00Z',
        content: '当前目录中的技术方案正文。',
        offset: 0,
        total_characters: 15,
        next_offset: null,
      },
    }),
  );
  await page.reload();
  return {
    ...state,
    requests,
    failNext: () => {
      failRefresh = true;
    },
  };
}
async function openProjectDirectory(page: Page) {
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '浏览目录 研究资料', exact: true }).click();
  await page.getByRole('button', { name: '打开目录 项目', exact: true }).click();
  await expect(page.getByRole('button', { name: '查看文档 方案.md', exact: true })).toBeVisible();
}

test('library directories paginate, recover from errors, and open documents without source metadata', async ({
  page,
}, info) => {
  const state = await directorySetup(page);
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '浏览目录 研究资料', exact: true }).click();
  await expect(page.getByRole('heading', { name: '文件目录', exact: true })).toBeVisible();
  await expect(page.getByRole('list', { name: '目录内容' }).getByRole('listitem')).toHaveCount(2);
  await page.getByRole('button', { name: '加载更多', exact: true }).click();
  await expect(page.getByRole('list', { name: '目录内容' }).getByRole('listitem')).toHaveCount(3);
  await expect(
    page.getByRole('button', { name: '查看文档 待索引.pdf', exact: true }),
  ).toBeEnabled();
  await expect(page.getByText('尚未索引 · 文档预览', { exact: true })).toBeVisible();
  await page.screenshot({
    path: info.outputPath('directory-browser.png'),
    fullPage: true,
    animations: 'disabled',
  });
  await noOverflow(page);
  await page.getByRole('button', { name: `查看文档 ${hit.title}`, exact: true }).click();
  const viewer = page.getByRole('complementary', { name: '文档查看' });
  await expect(viewer.locator('.document-content pre')).toContainText(hit.text);
  await expect(viewer.locator('.quoted-source')).toHaveCount(0);
  await expect(viewer.locator('.source-scores')).toHaveCount(0);
  await expect(viewer.getByText('第 1 个片段', { exact: true })).toHaveCount(0);
  await page.screenshot({
    path: info.outputPath('directory-document.png'),
    fullPage: true,
    animations: 'disabled',
  });
  await noOverflow(page);
  await viewer.getByRole('button', { name: '关闭文档查看', exact: true }).click();
  await page.getByRole('button', { name: '打开目录 项目', exact: true }).click();
  await page.getByRole('button', { name: '打开目录 子目录', exact: true }).click();
  await expect(page.getByRole('navigation', { name: '目录路径' })).toContainText('项目');
  await page.getByRole('button', { name: '上一级', exact: true }).click();
  await expect(page.getByRole('button', { name: '查看文档 方案.md', exact: true })).toBeVisible();
  await page
    .getByRole('navigation', { name: '目录路径' })
    .getByRole('button', { name: '研究资料', exact: true })
    .click();
  await expect(
    page.getByRole('button', { name: `查看文档 ${hit.title}`, exact: true }),
  ).toBeVisible();
  state.failNext();
  await page.getByRole('button', { name: '刷新目录', exact: true }).click();
  await expect(page.getByRole('alert')).toContainText('目录暂时无法读取');
  await page.getByRole('button', { name: '重试', exact: true }).click();
  await expect(page.getByRole('button', { name: '打开目录 项目', exact: true })).toBeVisible();
  expect(state.requests).toContainEqual({ path: '', offset: 2 });
  expect(state.requests).toContainEqual({ path: '项目/子目录', offset: 0 });
  if (await page.getByRole('button', { name: '打开导航' }).isVisible())
    await page.getByRole('button', { name: '打开导航' }).click();
  await page.getByRole('button', { name: '切换深色模式' }).click();
  if (await page.getByRole('button', { name: '关闭导航' }).isVisible())
    await page.getByRole('button', { name: '关闭导航' }).click({
      position: { x: page.viewportSize()!.width - 10, y: 10 },
    });
  await readableControl(page.getByRole('button', { name: '在此目录搜索', exact: true }));
  await readableControl(page.getByRole('button', { name: '在此目录对话', exact: true }));
  await page.screenshot({
    path: info.outputPath('directory-dark.png'),
    fullPage: true,
    animations: 'disabled',
  });
  await noOverflow(page);
});

test('current directory search replaces another library scope and applies to every retrieval mode', async ({
  page,
}, info) => {
  const state = await directorySetup(page);
  await navigate(page, '搜索文件');
  await page.getByLabel('资料库筛选').selectOption('root2');
  await openProjectDirectory(page);
  await page.getByRole('button', { name: '在此目录搜索', exact: true }).click();
  await expect(page.getByRole('region', { name: '目录检索范围' })).toContainText('研究资料 / 项目');
  await expect(page.getByLabel('资料库筛选')).toHaveValue('root1');
  await expect(page.getByRole('checkbox', { name: '包含子目录', exact: true })).not.toBeChecked();
  await page.getByRole('textbox', { name: '搜索内容' }).fill('技术方案');
  for (const [label, mode] of [
    ['经典搜索', 'keyword'],
    ['向量检索', 'vector'],
    ['混合检索', 'hybrid'],
  ]) {
    await page.getByRole('button', { name: label, exact: true }).click();
    await page.getByRole('button', { name: '搜索', exact: true }).click();
    await expect(page.getByRole('heading', { name: hit.title })).toBeVisible();
    expect(state.search()).toMatchObject({
      mode,
      root_ids: ['root1'],
      directory: { root_id: 'root1', path: '项目', recursive: false },
    });
  }
  await page.getByRole('checkbox', { name: '包含子目录', exact: true }).check();
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await expect
    .poll(() => (state.search().directory as { recursive: boolean }).recursive)
    .toBe(true);
  await page.screenshot({
    path: info.outputPath('directory-search.png'),
    fullPage: true,
    animations: 'disabled',
  });
  await noOverflow(page);
  await page.getByRole('button', { name: '清除目录范围', exact: true }).click();
  await expect(page.getByLabel('资料库筛选')).toHaveValue('');
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await expect.poll(() => state.search().directory).toBeNull();
  expect(state.search().root_ids).toEqual([]);
  await openProjectDirectory(page);
  await page.getByRole('button', { name: '在此目录搜索', exact: true }).click();
  await page.getByLabel('资料库筛选').selectOption('root2');
  await expect(page.getByRole('region', { name: '目录检索范围' })).toHaveCount(0);
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await expect.poll(() => state.search().root_ids).toEqual(['root2']);
  expect(state.search().directory).toBeNull();
});

test('clearing filters from empty search results also clears the directory scope', async ({
  page,
}) => {
  const state = await directorySetup(page);
  let emptyRequest: Record<string, unknown> = {};
  await page.route(
    '**/api/search',
    (route) => {
      emptyRequest = route.request().postDataJSON();
      return route.fulfill({
        json: { results: [], mode: emptyRequest.mode, took_ms: 8, warnings: [] },
      });
    },
    { times: 1 },
  );
  await openProjectDirectory(page);
  await page.getByRole('button', { name: '在此目录搜索', exact: true }).click();
  await page.getByRole('checkbox', { name: '包含子目录', exact: true }).check();
  await page.getByRole('textbox', { name: '文件类型筛选' }).fill('pdf');
  await page.getByRole('textbox', { name: '搜索内容' }).fill('其他资料');
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await expect(
    page.getByRole('heading', { name: '暂时没有找到相关内容', exact: true }),
  ).toBeVisible();
  await expect(page.getByRole('region', { name: '目录检索范围' })).toContainText('研究资料 / 项目');
  expect(emptyRequest).toMatchObject({
    root_ids: ['root1'],
    directory: { root_id: 'root1', path: '项目', recursive: true },
    extensions: ['pdf'],
  });
  await page.getByRole('button', { name: '清除筛选', exact: true }).click();
  await expect(page.getByRole('region', { name: '目录检索范围' })).toHaveCount(0);
  await expect(page.getByLabel('资料库筛选')).toHaveValue('');
  await expect(page.getByRole('textbox', { name: '文件类型筛选' })).toHaveValue('');
  await expect(page.getByRole('textbox', { name: '搜索内容' })).toHaveValue('其他资料');
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await expect(page.getByRole('heading', { name: hit.title })).toBeVisible();
  expect(state.search()).toMatchObject({
    query: '其他资料',
    root_ids: [],
    directory: null,
    extensions: [],
  });
});

test('directory conversations retain their scope in history and clear it only on request', async ({
  page,
}, info) => {
  const state = await directorySetup(page);
  await page.getByRole('button', { name: '全部资料库', exact: true }).click();
  await page.getByRole('checkbox', { name: /其他资料/ }).check();
  await openProjectDirectory(page);
  await page.getByRole('button', { name: '在此目录对话', exact: true }).click();
  await expect(page.getByRole('region', { name: '目录检索范围' })).toContainText('研究资料 / 项目');
  await expect(page.getByRole('checkbox', { name: '包含子目录', exact: true })).not.toBeChecked();
  let count = 0;
  for (const [label, mode] of [
    ['经典搜索', 'keyword'],
    ['向量检索', 'vector'],
    ['混合检索', 'hybrid'],
  ]) {
    await page.getByRole('button', { name: label, exact: true }).click();
    await page.getByRole('textbox', { name: '向资料库提问' }).fill(`目录对话 ${mode}`);
    await page.getByRole('button', { name: '发送问题' }).click();
    await expect(page.getByRole('button', { name: '复制回答' })).toHaveCount(++count);
    expect(state.chat()).toMatchObject({
      mode,
      root_ids: ['root1'],
      directory: { root_id: 'root1', path: '项目', recursive: false },
    });
  }
  await page.getByRole('checkbox', { name: '包含子目录', exact: true }).check();
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('包含子目录继续提问');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect(page.getByRole('button', { name: '复制回答' })).toHaveCount(4);
  expect(state.chat().directory).toMatchObject({ recursive: true });
  await page.reload();
  if (await page.getByRole('button', { name: '打开导航' }).isVisible())
    await page.getByRole('button', { name: '打开导航' }).click();
  await page
    .locator('.history-list')
    .getByRole('button', { name: '目录对话 keyword', exact: true })
    .click();
  await expect(page.getByRole('region', { name: '目录检索范围' })).toContainText('研究资料 / 项目');
  await expect(page.getByRole('checkbox', { name: '包含子目录', exact: true })).toBeChecked();
  await page.screenshot({
    path: info.outputPath('directory-conversation.png'),
    fullPage: true,
    animations: 'disabled',
  });
  await noOverflow(page);
  await page.getByRole('button', { name: '清除目录范围', exact: true }).click();
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('明确恢复全部资料库');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect.poll(() => state.chat().directory).toBeNull();
  expect(state.chat().root_ids).toEqual([]);
});


async function fileAction(page: Page, label: string) {
  const manager = page.getByRole('region', { name: '文件管理' });
  const direct = manager.getByRole('button', { name: label, exact: true });
  if (await direct.isVisible()) return direct.click();
  const more = manager.getByRole('button', { name: '更多操作', exact: true });
  if (await more.isVisible() && await more.isEnabled()) await more.click();
  else await page.getByRole('button', { name: '当前目录操作', exact: true }).click();
  await page.getByRole('menuitem', { name: label === '删除' ? '永久删除' : label, exact: true }).click();
}

test('file management creates, renames, edits, transfers and confirms deletion', async ({ page }) => {
  await directorySetup(page);
  const requests: Record<string, unknown>[] = [];
  const respond = (path: string, error: string | null = null) => ({
    items: [{ path, error }], index_errors: [],
  });
  await page.route('**/api/roots/*/operations', async (route) => {
    const body = route.request().postDataJSON();
    requests.push(body);
    return route.fulfill({ json: respond(body.name || body.path || body.paths[0]) });
  });
  await page.route('**/api/roots/root1/text**', async (route) => {
    if (route.request().method() === 'GET') return route.fulfill({ json: { content: '原始文本', revision: 'revision1' } });
    const body = route.request().postDataJSON();
    requests.push(body);
    return route.fulfill({ json: respond(body.path) });
  });
  await openProjectDirectory(page);
  await page.getByRole('button', { name: '新建文件夹', exact: true }).click();
  await page.getByRole('textbox', { name: '文件名称' }).fill('新增目录');
  await page.getByRole('dialog').getByRole('button', { name: '确认', exact: true }).click();
  await expect.poll(() => requests.at(-1)).toMatchObject({ action: 'create', directory: '项目', name: '新增目录', folder: true });
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await page.getByRole('checkbox', { name: '选择 方案.md', exact: true }).check();
  await fileAction(page, '重命名');
  await page.getByRole('textbox', { name: '文件名称' }).fill('更新方案.md');
  await page.getByRole('dialog').getByRole('button', { name: '确认', exact: true }).click();
  await expect.poll(() => requests.at(-1)).toMatchObject({ action: 'rename', path: '项目/方案.md', name: '更新方案.md' });
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await page.getByRole('checkbox', { name: '选择 方案.md', exact: true }).check();
  await fileAction(page, '编辑文本');
  await expect(page.getByRole('textbox', { name: '原始文件内容' })).toHaveValue('原始文本');
  await page.getByRole('textbox', { name: '原始文件内容' }).fill('新文本');
  await page.getByRole('button', { name: '保存文件', exact: true }).click();
  await expect.poll(() => requests.at(-1)).toMatchObject({ path: '项目/方案.md', revision: 'revision1', content: '新文本' });
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await page.getByRole('checkbox', { name: '选择 方案.md', exact: true }).check();
  await fileAction(page, '剪切');
  await page.getByRole('button', { name: '打开目录 子目录', exact: true }).click();
  await page.getByRole('button', { name: '粘贴 1 项', exact: true }).click();
  await expect.poll(() => requests.at(-1)).toMatchObject({ action: 'transfer', paths: ['项目/方案.md'], destination_root: 'root1', directory: '项目/子目录', move_files: true });
  await expect(page.getByRole('button', { name: '粘贴 1 项', exact: true })).toHaveCount(0);
  await page.getByRole('checkbox', { name: '选择 详细说明.txt', exact: true }).check();
  await fileAction(page, '删除');
  await expect(page.getByRole('dialog', { name: '永久删除' })).toBeVisible();
  await expect(page.getByRole('dialog')).toContainText('详细说明.txt');
  await page.getByRole('button', { name: '取消', exact: true }).click();
  expect(requests.at(-1)?.action).toBe('transfer');
  await fileAction(page, '删除');
  await page.getByRole('button', { name: '确认永久删除', exact: true }).click();
  await expect.poll(() => requests.at(-1)).toMatchObject({ action: 'delete', paths: ['项目/子目录/详细说明.txt'] });
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await noOverflow(page);
});


test('file manager handles cross-library selection, directory upload, replacement and batch download', async ({ page }, info) => {
  await directorySetup(page);
  const operations: Record<string, unknown>[] = [];
  const uploads: { path: string | null; replace: string | null; body: Buffer | null }[] = [];
  let archivePaths: string[] = [];
  const report = (path: string) => ({ items: [{ path, error: null }], index_errors: [] });
  await page.route('**/api/roots/*/operations', async (route) => {
    const body = route.request().postDataJSON();
    operations.push(body);
    return route.fulfill({ json: report(body.name || body.path || body.paths[0]) });
  });
  await page.route('**/api/roots/root2/entries?**', async (route) => {
    const path = new URL(route.request().url()).searchParams.get('path') || '';
    return route.fulfill({
      json: {
        root_id: 'root2', path, parent: path ? '' : null, offset: 0, next_offset: null,
        entries: path ? [] : [{ name: '接收目录', path: '接收目录', absolute_path: '/other/接收目录', kind: 'directory', document_id: null, extension: '', size: null, modified_at: null }],
        total: path ? 0 : 1,
      },
    });
  });
  await page.route('**/api/roots/root1/file?**', async (route) => {
    const params = new URL(route.request().url()).searchParams;
    uploads.push({ path: params.get('path'), replace: params.get('replace'), body: route.request().postDataBuffer() });
    return route.fulfill({ json: report(params.get('path') || '') });
  });
  await page.route('**/api/roots/root1/download-ticket', async (route) => {
    archivePaths = route.request().postDataJSON().paths;
    return route.fulfill({ json: { id: '12345678-1234-4234-8234-123456789ab1' } });
  });
  await openProjectDirectory(page);
  const manager = page.getByRole('region', { name: '文件管理' });
  for (const [label, move] of [['复制到…', false], ['移动到…', true]] as const) {
    await page.getByRole('checkbox', { name: '选择 方案.md', exact: true }).check();
    await fileAction(page, label);
    const dialog = page.getByRole('dialog');
    await dialog.getByLabel('目标资料库', { exact: true }).selectOption('root2');
    await dialog.getByRole('button', { name: '接收目录', exact: true }).click();
    await dialog.getByRole('button', { name: '确认', exact: true }).click();
    await expect.poll(() => operations.at(-1)).toMatchObject({
      action: 'transfer', destination_root: 'root2', directory: '接收目录', paths: ['项目/方案.md'], move_files: move,
    });
    await expect(dialog).toHaveCount(0);
  }
  await page.getByRole('checkbox', { name: '选择 方案.md', exact: true }).check();
  await fileAction(page, '替换文件');
  await page.getByRole('dialog').locator('input[type=file]').setInputFiles({
    name: 'replacement.bin', mimeType: 'application/octet-stream', buffer: Buffer.from([0, 255, 32]),
  });
  await page.getByRole('button', { name: '确认替换', exact: true }).click();
  await expect.poll(() => uploads.at(-1)?.path).toBe('项目/方案.md');
  expect(uploads.at(-1)?.replace).toBe('true');
  expect(uploads.at(-1)?.body).toEqual(Buffer.from([0, 255, 32]));
  await expect(page.getByRole('dialog')).toHaveCount(0);

  const folder = info.outputPath('upload-folder');
  await mkdir(join(folder, 'nested'), { recursive: true });
  await writeFile(join(folder, 'nested', 'sample.txt'), 'folder upload');
  await page.getByLabel('选择上传文件夹', { exact: true }).setInputFiles(folder);
  await expect.poll(() => uploads.at(-1)?.path).toBe('项目/upload-folder/nested/sample.txt');
  expect(uploads.at(-1)?.replace).toBe('false');
  expect(operations).toContainEqual({ action: 'create', directory: '项目', name: 'upload-folder', folder: true, exist_ok: true });
  expect(operations).toContainEqual({ action: 'create', directory: '项目/upload-folder', name: 'nested', folder: true, exist_ok: true });
  await expect(manager.getByRole('button', { name: '新建文件', exact: true })).toBeEnabled();

  await manager.getByRole('checkbox', { name: /选择已显示的文件/ }).check();
  await page.evaluate(() => Object.defineProperty(window, 'showSaveFilePicker', { configurable: true, value: undefined }));
  const downloading = page.waitForEvent('download');
  await manager.getByRole('button', { name: '下载', exact: true }).click();
  const downloaded = await downloading;
  expect(downloaded.suggestedFilename()).toBe('files.zip');
  expect(await readFile((await downloaded.path())!, 'utf8')).toBe('zip content');
  expect(archivePaths).toEqual(['项目/子目录', '项目/方案.md']);
  await noOverflow(page);
});


test('recycle bin, links and file properties can be managed from the directory page', async ({ page }) => {
  await directorySetup(page);
  let trash: Record<string, unknown>[] = [];
  let readonly = false;
  let acl = 'user::rw-\ngroup::r--\nother::r--';
  const requests: Record<string, unknown>[] = [];
  await page.route('**/api/roots/root1/trash', (route) => route.fulfill({ json: trash }));
  await page.route('**/api/roots/root1/properties?**', (route) => route.fulfill({
    json: { kind: 'file', size: 128, readonly, created_at: null, modified_at: null, accessed_at: null, link_target: null, mode: 420, uid: 1000, gid: 1000, hard_links: 1, acl_format: 'POSIX ACL', acl, acl_error: null },
  }));
  await page.route('**/api/roots/root1/operations', async (route) => {
    const body = route.request().postDataJSON();
    requests.push(body);
    if (body.action === 'recycle') {
      trash = [{ id: 'trash1', original_path: '项目/方案.md', original_name: '方案.md', kind: 'file', deleted_at: '2026-01-01T00:00:00Z' }];
    }
    if (body.action === 'restore' || body.action === 'purge') trash = [];
    if (body.action === 'permissions') {
      if (body.readonly !== undefined) readonly = body.readonly;
      if (body.acl !== undefined) acl = body.acl;
    }
    return route.fulfill({ json: { items: [{ path: body.path || body.name || body.ids?.[0] || body.paths?.[0], error: null }], index_errors: [] } });
  });
  page.on('dialog', (dialog) => dialog.accept());
  await openProjectDirectory(page);
  const manager = page.getByRole('region', { name: '文件管理' });
  await page.getByRole('checkbox', { name: '选择 方案.md', exact: true }).check();
  await fileAction(page, '属性与权限');
  const properties = page.getByRole('dialog', { name: '文件属性与权限' });
  await expect(properties).toContainText('128 B');
  await properties.getByRole('button', { name: '设为只读' }).click();
  await expect(properties.getByRole('button', { name: '取消只读' })).toBeVisible();
  await expect.poll(() => requests.at(-1)).toMatchObject({ action: 'permissions', path: '项目/方案.md', readonly: true });
  await properties.getByRole('textbox', { name: 'Unix 权限（八进制）' }).fill('0600');
  await properties.getByRole('button', { name: '保存权限', exact: true }).click();
  await expect.poll(() => requests.at(-1)).toMatchObject({ action: 'permissions', mode: 384 });
  await expect(properties.getByRole('button', { name: '保存权限', exact: true })).toBeEnabled();
  await properties.getByRole('textbox', { name: '访问控制列表', exact: true }).fill('user::rw-\ngroup::---\nother::---');
  await properties.getByRole('button', { name: '保存访问控制列表', exact: true }).click();
  await expect.poll(() => requests.at(-1)).toMatchObject({ action: 'permissions', acl: 'user::rw-\ngroup::---\nother::---' });
  await properties.getByRole('button', { name: '关闭', exact: true }).last().click();
  await fileAction(page, '创建链接');
  const link = page.getByRole('dialog', { name: '创建链接' });
  await link.getByRole('textbox', { name: '文件名称' }).fill('方案链接.md');
  await link.getByRole('textbox', { name: /链接目标/ }).fill('项目/方案.md');
  await link.getByRole('combobox', { name: '链接类型' }).selectOption('hard');
  await link.getByRole('button', { name: '确认', exact: true }).click();
  await expect.poll(() => requests.at(-1)).toMatchObject({ action: 'link', directory: '项目', name: '方案链接.md', target: '项目/方案.md', hard: true });
  await expect(link).toHaveCount(0);
  await page.getByRole('checkbox', { name: '选择 方案.md', exact: true }).check();
  await fileAction(page, '移入回收站');
  await page.getByRole('button', { name: '确认移入回收站', exact: true }).click();
  await expect.poll(() => requests.at(-1)).toMatchObject({ action: 'recycle', paths: ['项目/方案.md'] });
  await manager.getByRole('button', { name: '回收站', exact: true }).click();
  const recycle = page.getByRole('dialog', { name: '回收站' });
  await recycle.getByRole('checkbox', { name: '选择已删除项 项目/方案.md' }).check();
  await recycle.getByRole('button', { name: '恢复到原位置', exact: true }).click();
  await expect.poll(() => requests.at(-1)).toMatchObject({ action: 'restore', ids: ['trash1'] });
  await expect(recycle).toContainText('回收站为空。');
  await recycle.getByRole('button', { name: '关闭', exact: true }).last().click();
  await noOverflow(page);
});


test('file manager supports batch renaming and server-side ZIP operations', async ({ page }) => {
  await directorySetup(page);
  const requests: Record<string, unknown>[] = [];
  await page.route('**/api/roots/root1/operations', async (route) => {
    const body = route.request().postDataJSON();
    requests.push(body);
    return route.fulfill({ json: { items: [{ path: body.name || body.entries?.[0]?.path, error: null }], index_errors: [] } });
  });
  await openProjectDirectory(page);
  const manager = page.getByRole('region', { name: '文件管理' });
  await manager.getByRole('checkbox', { name: /选择已显示的文件/ }).check();
  await fileAction(page, '批量重命名');
  const rename = page.getByRole('dialog', { name: '批量重命名' });
  await rename.getByRole('textbox', { name: '查找名称中的文本' }).fill('方案');
  await rename.getByRole('textbox', { name: '替换为' }).fill('新方案');
  await rename.getByRole('button', { name: '应用替换' }).click();
  await expect(rename.getByRole('textbox', { name: '新名称 方案.md' })).toHaveValue('新方案.md');
  await rename.getByRole('button', { name: '确认', exact: true }).click();
  await expect.poll(() => requests.at(-1)).toMatchObject({
    action: 'batch_rename', entries: [{ path: '项目/子目录', name: '子目录' }, { path: '项目/方案.md', name: '新方案.md' }],
  });
  await expect(rename).toHaveCount(0);
  await manager.getByRole('checkbox', { name: /选择已显示的文件/ }).check();
  await fileAction(page, '压缩为 ZIP');
  const compress = page.getByRole('dialog', { name: '压缩为 ZIP' });
  await compress.getByRole('textbox', { name: '文件名称' }).fill('资料.zip');
  await compress.getByRole('button', { name: '确认', exact: true }).click();
  await expect.poll(() => requests.at(-1)).toMatchObject({
    action: 'compress', paths: ['项目/子目录', '项目/方案.md'], directory: '项目', name: '资料.zip',
  });
  await expect(compress).toHaveCount(0);
  await noOverflow(page);
});


test('Office previews render rich Word content, explicit and automatic pages, slides, notes and workbook cells', async ({ page }, info) => {
  await directorySetup(page);
  const files = [
    { name: '旧版报告.doc', id: null },
    { name: '现代报告.docx', id: 'office-docx' },
    { name: '旧版预算.xls', id: null },
    { name: '现代预算.xlsx', id: 'office-xlsx' },
    { name: '旧版演示.ppt', id: null },
    { name: '现代演示.pptx', id: 'office-pptx' },
  ];
  await page.route('**/api/roots/root1/entries?**', async (route) => {
    const path = new URL(route.request().url()).searchParams.get('path') || '';
    if (path !== '项目') return route.fallback();
    const entries = [
      { name: '方案.md', path: '项目/方案.md', absolute_path: root.path + '/项目/方案.md', kind: 'file', document_id: 'project-doc', extension: 'md', size: 120, modified_at: null },
      ...files.map((file) => ({ name: file.name, path: '项目/' + file.name, absolute_path: root.path + '/项目/' + file.name, kind: 'file', document_id: file.id, extension: file.name.split('.').at(-1), size: 1024, modified_at: null })),
    ];
    return route.fulfill({ json: { root_id: 'root1', path, parent: '', entries, total: entries.length, offset: 0, next_offset: null } });
  });
  const requests: URL[] = [];
  let failFormattedRequest = false;
  const paragraph = (text: string) => ({ type: 'paragraph', content: [{ type: 'text', text }] });
  const sampleImage = { type: 'image', format: 'png', alt_text: '内嵌示意图', data: 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jI1sAAAAASUVORK5CYII=', display_width_emu: 952500 };
  const table = { type: 'table', rows: [{ cells: [{ content: [paragraph('表格内容')], col_span: 2, row_span: 1, background_color: [200, 220, 240] }] }] };
  await page.route('**/api/roots/root1/office?**', (route) => {
    const url = new URL(route.request().url());
    requests.push(url);
    const title = url.searchParams.get('path')!.split('/').at(-1)!;
    const format = title.split('.').at(-1)!;
    const common = { format, title, revision: 'preview-revision', author: '测试作者', warnings: [], sheets: [], sheet: null, sections: [], formatted_available: false, formatted_section: null };
    if (format.startsWith('doc')) return route.fulfill({ json: { ...common, kind: 'word', sections: [{ elements: [
      { type: 'heading', level: 1, content: [{ type: 'text', text: '研究报告', bold: true, color: [20, 50, 80] }] },
      { type: 'paragraph', content: [{ type: 'text', text: '加粗正文', bold: true }, { type: 'text', text: '<script>alert(1)</script>', italic: true }] },
      sampleImage, table, ...Array.from({ length: 100 }, (_, i) => paragraph('第 ' + (i + 1) + ' 段详细报告正文，用于浏览器自动分页。'.repeat(4))),
      { type: 'page_break' }, paragraph('显式分页后的内容'),
    ] }] } });
    if (format.startsWith('ppt')) return route.fulfill({ json: { ...common, kind: 'slides', sections: [
      { title: '第一页', elements: [paragraph('演示第一页'), sampleImage, { type: 'text_box', x_emu: 952500, y_emu: 1905000, width_emu: 1905000, height_emu: 952500, content: [paragraph('定位文本框')] }], speaker_notes: [paragraph('演讲者专用备注')] },
      { title: '第二页', elements: [paragraph('演示第二页')], background_rgb: [225, 240, 255] },
    ] } });
    const index = Number(url.searchParams.get('sheet') || '0');
    const row = Number(url.searchParams.get('row') || '0');
    const column = Number(url.searchParams.get('column') || '0');
    if (failFormattedRequest && url.searchParams.get('formatted') === 'true')
      return route.fulfill({ status: 500, json: { error: '格式预览暂时不可用' } });
    return route.fulfill({ json: { ...common, kind: 'workbook', formatted_available: true,
      sheets: [{ name: '预算明细', hidden: false }, { name: '汇总表', hidden: false }],
      sheet: { index, row, column, rows: 2, columns: 2, total_rows: 200, total_columns: 30,
        cells: [[{ value: index === 0 ? '研发预算' : '汇总金额', formula: null, kind: 'text' }, { value: '42', formula: 'SUM(A1:A2)', kind: 'number' }],
          [{ value: '中文项目', formula: null, kind: 'text' }, { value: '84', formula: null, kind: 'number' }]] },
      formatted_section: url.searchParams.get('formatted') === 'true' ? { elements: [table] } : null,
    } });
  });
  await openProjectDirectory(page);
  const viewer = page.getByRole('dialog', { name: 'Office 文档预览', exact: true });
  await page.getByRole('button', { name: '查看文档 旧版报告.doc', exact: true }).click();
  await expect(viewer).toBeVisible();
  await expect(viewer.getByRole('heading', { name: '研究报告' })).toBeVisible();
  await expect(viewer.getByText('加粗正文', { exact: true })).toHaveCSS('font-weight', '700');
  await expect(viewer.getByText('<script>alert(1)</script>', { exact: true })).toBeAttached();
  await expect(viewer.locator('script')).toHaveCount(0);
  await expect(viewer.getByRole('img', { name: '内嵌示意图' })).toBeAttached();
  await expect(viewer.getByRole('table')).toContainText('表格内容');
  const paperScale = () => viewer.locator('.office-paper').evaluate((paper: HTMLElement) => paper.getBoundingClientRect().width / paper.offsetWidth);
  const fitScale = await paperScale();
  const shrink = viewer.getByRole('button', { name: '缩小预览', exact: true });
  if (fitScale > 0.25) {
    await shrink.click();
    await expect.poll(paperScale).toBeLessThan(fitScale);
  } else {
    await expect(shrink).toBeDisabled();
  }
  await viewer.getByRole('button', { name: '适应窗口', exact: true }).click();
  await viewer.getByRole('button', { name: '放大预览', exact: true }).click();
  await expect.poll(paperScale).toBeGreaterThan(fitScale);
  await viewer.getByRole('button', { name: '适应窗口', exact: true }).click();
  await expect(viewer.getByRole('button', { name: '下一阅读页' })).toBeEnabled();
  await expect(viewer.getByLabel('Word 阅读分页')).toContainText(/1 \/ [2-9][0-9]* 页/);
  await viewer.getByRole('button', { name: '下一阅读页' }).click();
  await expect(viewer.getByLabel('Word 阅读分页')).toContainText('2 /');
  await viewer.getByLabel('文档节', { exact: true }).selectOption('1');
  await expect(viewer.getByText('显式分页后的内容', { exact: true })).toBeVisible();
  await viewer.getByRole('button', { name: '上一阅读页' }).click();
  await expect(viewer.getByLabel('文档节', { exact: true })).toHaveValue('0');
  await viewer.getByRole('button', { name: '适应窗口' }).click();
  await page.screenshot({ animations: 'disabled', path: info.outputPath('office-word.png'), fullPage: true, animations: 'disabled' });
  await noOverflow(page);
  await page.keyboard.press('Escape');
  await expect(viewer).toHaveCount(0);

  await page.getByRole('button', { name: '查看文档 现代演示.pptx', exact: true }).click();
  await expect(viewer.locator('.office-slide-paper')).toBeVisible();
  await expect(viewer.getByText('定位文本框', { exact: true })).toBeVisible();
  await expect(viewer.locator('.office-slide-object').first()).toHaveCSS('left', '100px');
  await viewer.getByRole('button', { name: '演讲者备注' }).click();
  await expect(viewer.getByText('演讲者专用备注')).toBeVisible();
  await viewer.getByRole('button', { name: '下一张幻灯片' }).click();
  await expect(viewer.getByText('演示第二页')).toBeVisible();
  await expect(viewer.getByLabel('幻灯片页码')).toHaveText('2 / 2');
  await viewer.getByRole('button', { name: '内容视图' }).click();
  await expect(viewer.locator('.office-flow-view')).toBeVisible();
  await viewer.getByRole('button', { name: '放大预览', exact: true }).click();
  await expect(viewer.locator('.office-flow-view')).toHaveCSS('zoom', '1.25');
  await viewer.getByRole('button', { name: '适应窗口', exact: true }).click();
  await expect(viewer.locator('.office-flow-view')).toHaveCSS('zoom', '1');
  await viewer.getByRole('button', { name: '幻灯片视图' }).click();
  await page.screenshot({ animations: 'disabled', path: info.outputPath('office-slides.png'), fullPage: true, animations: 'disabled' });
  await noOverflow(page);
  await viewer.getByRole('button', { name: '关闭 Office 预览' }).click();

  await page.getByRole('button', { name: '查看文档 旧版预算.xls', exact: true }).click();
  await expect(viewer.getByRole('table', { name: '工作表单元格' })).toBeVisible();
  await viewer.getByRole('button', { name: '放大预览', exact: true }).click();
  await expect(viewer.getByLabel('缩放比例')).toHaveText('125%');
  await viewer.getByRole('button', { name: '实际大小', exact: true }).click();
  await expect(viewer.getByLabel('缩放比例')).toHaveText('100%');
  const firstCell = viewer.getByRole('button', { name: 'A1', exact: true });
  const widths = await firstCell.evaluate((button) => ({
    cell: button.parentElement!.getBoundingClientRect().width,
    button: button.getBoundingClientRect().width,
  }));
  expect(widths.cell - widths.button).toBeLessThanOrEqual(2);
  await firstCell.click({ position: { x: widths.button - 5, y: 10 } });
  await expect(viewer.getByRole('textbox', { name: '单元格公式或值' })).toHaveValue('研发预算');
  await viewer.getByRole('button', { name: 'B1', exact: true }).click();
  await expect(viewer.getByRole('textbox', { name: '单元格公式或值' })).toHaveValue('=SUM(A1:A2)');
  await viewer.getByRole('textbox', { name: '跳转到单元格' }).fill('ZZ99999');
  await viewer.getByRole('button', { name: '跳转', exact: true }).click();
  await expect(viewer.getByRole('alert')).toContainText('单元格超出数据范围');
  await viewer.getByRole('navigation', { name: '工作表列表' }).getByRole('button', { name: '汇总表' }).click();
  await expect(viewer.getByRole('button', { name: 'A1', exact: true })).toHaveText('汇总金额');
  await expect(viewer.getByRole('alert')).toHaveCount(0);
  await viewer.getByRole('textbox', { name: '跳转到单元格' }).fill('Z120');
  await viewer.getByRole('button', { name: '跳转', exact: true }).click();
  await expect(viewer.getByRole('button', { name: 'Z120', exact: true })).toBeVisible();
  expect(requests.at(-1)?.searchParams.get('revision')).toBe('preview-revision');
  await viewer.getByRole('button', { name: 'Z120', exact: true }).click();
  await expect(viewer.getByRole('textbox', { name: '单元格公式或值' })).toHaveValue('汇总金额');
  failFormattedRequest = true;
  await viewer.getByRole('button', { name: '格式视图' }).click();
  await expect(viewer.getByRole('alert')).toContainText('格式预览暂时不可用');
  await expect(viewer.getByRole('button', { name: '格式视图' })).toBeEnabled();
  await expect(viewer.getByRole('textbox', { name: '单元格公式或值' })).toHaveValue('汇总金额');
  failFormattedRequest = false;
  await viewer.getByRole('button', { name: '格式视图' }).click();
  await expect(viewer.locator('.office-formatted-sheet')).toContainText('表格内容');
  await viewer.getByRole('button', { name: '单元格视图' }).click();
  await expect(viewer.getByRole('table', { name: '工作表单元格' })).toBeVisible();
  await page.screenshot({ animations: 'disabled', path: info.outputPath('office-workbook.png'), fullPage: true, animations: 'disabled' });
  await noOverflow(page);
  await viewer.getByRole('button', { name: '关闭 Office 预览' }).click();
  for (const name of ['现代报告.docx', '现代预算.xlsx', '旧版演示.ppt']) {
    await page.getByRole('button', { name: '查看文档 ' + name, exact: true }).click();
    await expect(viewer).toBeVisible();
    await expect(viewer.getByRole('heading', { name, exact: true })).toBeVisible();
    await viewer.getByRole('button', { name: '关闭 Office 预览' }).click();
  }
});


test('Office preview opens from an indexed source and returns to its text', async ({ page }) => {
  await setup(page);
  const officeHit = { ...hit, document_id: 'office-legacy-doc', title: '旧版 Word.doc', extension: 'doc' };
  await page.route('**/api/search', (route) => route.fulfill({ json: { results: [officeHit], mode: 'keyword', took_ms: 3, warnings: [] } }));
  await page.route('**/api/documents/office-legacy-doc?**', (route) => route.fulfill({ json: { ...officeHit, id: officeHit.document_id, content: '已索引的旧版 Word 正文', modified_at: null, offset: 0, total_characters: 17, next_offset: null } }));
  await page.route('**/api/documents/office-legacy-doc/office?**', (route) => route.fulfill({ json: { kind: 'word', format: 'doc', revision: 'r1', title: officeHit.title, author: null, warnings: [], sheets: [], sheet: null, formatted_available: false, formatted_section: null, sections: [{ elements: [{ type: 'paragraph', content: [{ type: 'text', text: '原始 Word 正文' }] }] }] } }));
  await navigate(page, '搜索文件');
  await page.getByRole('textbox', { name: '搜索内容' }).fill('旧版');
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await page.getByRole('heading', { name: officeHit.title, exact: true }).click();
  const source = page.getByRole('complementary', { name: '来源预览' });
  await expect(source).toBeVisible();
  await source.getByRole('button', { name: 'Office 预览', exact: true }).click();
  const viewer = page.getByRole('dialog', { name: 'Office 文档预览' });
  await expect(viewer.getByText('原始 Word 正文', { exact: true })).toBeVisible();
  await viewer.getByRole('button', { name: '索引正文', exact: true }).click();
  await expect(viewer).toHaveCount(0);
  await expect(source.locator('.document-content pre')).toContainText('已索引的旧版 Word 正文');
});


test('PDF reader opens unindexed files, renders pages, selects text, rotates and exports PDF', async ({ page }, info) => {
  await directorySetup(page);
  const fixture = await readFile(join(process.cwd(), '..', 'backend', 'test-data', 'sample.pdf'));
  const ticket = { id: 'pdf-preview-ticket', length: fixture.length, revision: 'pdf-revision' };
  let prepared = 0;
  let released = 0;
  await page.route('**/api/preview/capabilities', (route) => route.fulfill({ json: { pdf: true, office_layout: false, max_file_size_mb: 256 } }));
  await page.route('**/api/roots/root1/layout?**', (route) => {
    expect(route.request().method()).toBe('POST');
    expect(new URL(route.request().url()).searchParams.get('path')).toBe('待索引.pdf');
    prepared++;
    return route.fulfill({ json: ticket });
  });
  await page.route('**/api/layout/pdf-preview-ticket', async (route) => {
    if (route.request().method() === 'DELETE') {
      released++;
      return route.fulfill({ status: 204 });
    }
    const header = route.request().headers().range;
    if (header) {
      const match = /^bytes=(\d+)-(\d*)$/.exec(header)!;
      const start = Number(match[1]);
      const end = Math.min(fixture.length - 1, match[2] ? Number(match[2]) : fixture.length - 1);
      const body = fixture.subarray(start, end + 1);
      return route.fulfill({ status: 206, contentType: 'application/pdf', headers: { 'accept-ranges': 'bytes', 'content-length': String(body.length), 'content-range': 'bytes ' + start + '-' + end + '/' + fixture.length }, body });
    }
    return route.fulfill({ contentType: 'application/pdf', headers: { 'accept-ranges': 'bytes', 'content-length': String(fixture.length) }, body: fixture });
  });
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '浏览目录 研究资料', exact: true }).click();
  await page.getByRole('button', { name: '加载更多', exact: true }).click();
  await page.getByRole('button', { name: '查看文档 待索引.pdf', exact: true }).click();
  const viewer = page.getByRole('dialog', { name: 'PDF 文档预览', exact: true });
  await expect(viewer.locator('.layout-canvas')).toBeVisible({ timeout: 30000 });
  await expect(viewer.getByLabel('PDF 总页数')).toContainText('/ 3');
  await expect(viewer.locator('.layout-text-layer')).toContainText('DocumentIndexer PDF extraction');
  const ink = await viewer.locator('canvas.layout-canvas').evaluate((canvas: HTMLCanvasElement) => {
    const ctx = canvas.getContext('2d')!;
    return ctx.getImageData(0, 0, canvas.width, canvas.height).data.some((value, i) => i % 4 !== 3 && value < 230);
  });
  expect(ink).toBe(true);
  await viewer.locator('.layout-page-host').evaluate((element) => {
    element.setAttribute('data-render-test', 'first-page');
  });
  await viewer.getByRole('button', { name: '下一 PDF 页', exact: true }).click();
  await expect(viewer.locator('.layout-page')).toHaveAttribute('data-page', '2');
  await expect(viewer.locator('.layout-page-host')).not.toHaveAttribute('data-render-test', 'first-page');
  await viewer.getByRole('textbox', { name: 'PDF 页码', exact: true }).fill('3');
  await viewer.getByRole('textbox', { name: 'PDF 页码', exact: true }).press('Enter');
  await expect(viewer.locator('.layout-page')).toHaveAttribute('data-page', '3');
  await expect(viewer.getByRole('button', { name: '下一 PDF 页', exact: true })).toBeDisabled();
  const canvas = viewer.locator('.layout-canvas');
  await canvas.evaluate((element) => element.setAttribute('data-render-test', 'fit'));
  await viewer.getByRole('combobox', { name: 'PDF 缩放' }).selectOption('150');
  await expect(viewer.getByRole('combobox', { name: 'PDF 缩放' })).toHaveValue('150');
  await expect(canvas).not.toHaveAttribute('data-render-test', 'fit');
  await canvas.evaluate((element) => element.setAttribute('data-render-test', 'fixed'));
  const viewport = page.viewportSize()!;
  const stage = viewer.locator('.layout-stage');
  const stageWidth = await stage.evaluate((element) => element.clientWidth);
  await page.setViewportSize({ ...viewport, width: viewport.width > 1000 ? 1000 : viewport.width + 100 });
  await expect.poll(() => stage.evaluate((element) => element.clientWidth)).not.toBe(stageWidth);
  await page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  await expect(viewer.locator('.layout-loading')).toHaveCount(0);
  await expect(canvas).toHaveAttribute('data-render-test', 'fixed');
  await page.setViewportSize(viewport);
  await viewer.getByRole('button', { name: '旋转 PDF', exact: true }).click();
  await expect(viewer).toContainText('旋转 90°');
  await viewer.getByRole('button', { name: '适应页面', exact: true }).click();
  await expect(viewer.getByRole('combobox', { name: 'PDF 缩放' })).toHaveValue('page');
  await page.evaluate(() => Object.defineProperty(window, 'showSaveFilePicker', { configurable: true, value: undefined }));
  await page.route('**/api/layout/*/download-ticket', (route) => route.fulfill({
    json: { id: '12345678-1234-4234-8234-123456789ab2' },
  }));
  const downloadPromise = page.waitForEvent('download');
  await viewer.getByRole('button', { name: '下载预览 PDF', exact: true }).click();
  const download = await downloadPromise;
  expect(download.suggestedFilename()).toBe('待索引.pdf');
  expect(await readFile((await download.path())!)).toEqual(fixture);
  await page.screenshot({ animations: 'disabled', path: info.outputPath('pdf-reader.png'), fullPage: true, animations: 'disabled' });
  await noOverflow(page);
  await viewer.getByRole('button', { name: '关闭 PDF 预览', exact: true }).click();
  await expect(viewer).toHaveCount(0);
  await expect.poll(() => released).toBe(1);
  expect(prepared).toBe(1);
});

test('Office layout mode is optional and can return to structured preview', async ({ page }) => {
  await directorySetup(page);
  const fixture = await readFile(join(process.cwd(), '..', 'backend', 'test-data', 'sample.pdf'));
  const name = '包含长文件名称的复杂表格文档.docx';
  const file = { name, path: '项目/' + name, absolute_path: root.path + '/项目/' + name, kind: 'file', document_id: 'layout-doc', extension: 'docx', size: 2048, modified_at: null };
  await page.route('**/api/roots/root1/entries?**', (route) => {
    const path = new URL(route.request().url()).searchParams.get('path') || '';
    if (path !== '项目') return route.fallback();
    return route.fulfill({ json: { root_id: 'root1', path, parent: '', entries: [file], total: 1, offset: 0, next_offset: null } });
  });
  await page.route('**/api/preview/capabilities', (route) => route.fulfill({ json: { pdf: true, office_layout: true, max_file_size_mb: 256 } }));
  await page.route('**/api/roots/root1/office?**', (route) => route.fulfill({ json: { kind: 'word', format: 'docx', revision: 'native-r1', title: file.name, author: null, warnings: [], sections: [{ elements: [{ type: 'paragraph', content: [{ type: 'text', text: '结构化文档内容' }] }] }], sheets: [], sheet: null, formatted_available: false, formatted_section: null } }));
  await page.route('**/api/roots/root1/layout?**', (route) => route.fulfill({ json: { id: 'layout-ticket', length: fixture.length, revision: 'layout-r1' } }));
  await page.route('**/api/layout/layout-ticket', (route) => route.request().method() === 'DELETE' ? route.fulfill({ status: 204 }) : route.fulfill({ contentType: 'application/pdf', body: fixture }));
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '浏览目录 研究资料', exact: true }).click();
  await page.getByRole('button', { name: '打开目录 项目', exact: true }).click();
  await page.getByRole('button', { name: '查看文档 ' + file.name, exact: true }).click();
  const viewer = page.getByRole('dialog', { name: 'Office 文档预览', exact: true });
  await expect(viewer.locator('.office-word-paper')).toBeVisible();
  const viewport = page.viewportSize()!;
  await page.setViewportSize({ width: 320, height: viewport.height });
  await expect(viewer.getByRole('button', { name: '版式预览', exact: true })).toBeVisible();
  await expect(viewer.getByRole('button', { name: '索引正文', exact: true })).toBeVisible();
  const titleBox = await viewer.getByRole('heading', { name, exact: true }).boundingBox();
  const closeBox = await viewer.getByRole('button', { name: '关闭 Office 预览' }).boundingBox();
  expect(titleBox!.width).toBeGreaterThanOrEqual(80);
  expect(closeBox!.x + closeBox!.width).toBeLessThanOrEqual(320);
  await page.setViewportSize(viewport);
  await viewer.getByRole('button', { name: '版式预览', exact: true }).click();
  await expect(viewer.locator('.layout-canvas')).toBeVisible({ timeout: 30000 });
  await viewer.getByRole('button', { name: '结构化预览', exact: true }).click();
  await expect(viewer.locator('.office-word-flow')).toContainText('结构化文档内容');
  await viewer.getByRole('button', { name: '关闭 Office 预览', exact: true }).click();
  await noOverflow(page);
});


test('encrypted PDF previews reject incorrect passwords and open with the correct password', async ({ page }) => {
  await directorySetup(page);
  const fixture = await readFile(join(process.cwd(), '..', 'backend', 'test-data', 'encrypted.pdf'));
  const ticket = { id: 'encrypted-preview', length: fixture.length, revision: 'encrypted-fixture' };
  let heartbeats = 0;
  let released = 0;
  await page.clock.install();
  await page.route('**/api/preview/capabilities', (route) => route.fulfill({ json: { pdf: true, office_layout: false, max_file_size_mb: 256 } }));
  await page.route('**/api/roots/root1/layout?**', (route) => route.fulfill({ json: ticket }));
  await page.route('**/api/layout/encrypted-preview', (route) => {
    if (route.request().method() === 'DELETE') {
      released++;
      return route.fulfill({ status: 204 });
    }
    if (route.request().method() === 'HEAD') {
      heartbeats++;
      return route.fulfill({ status: 200, contentType: 'application/pdf', headers: { 'content-length': String(fixture.length) } });
    }
    return route.fulfill({ contentType: 'application/pdf', body: fixture });
  });
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '浏览目录 研究资料', exact: true }).click();
  await page.getByRole('button', { name: '加载更多', exact: true }).click();
  await page.getByRole('button', { name: '查看文档 待索引.pdf', exact: true }).click();
  const viewer = page.getByRole('dialog', { name: 'PDF 文档预览', exact: true });
  const password = viewer.getByLabel('PDF 密码', { exact: true });
  await expect(password).toBeVisible();
  await expect(viewer.getByRole('button', { name: '下载预览 PDF', exact: true })).toBeDisabled();
  await page.clock.fastForward(5 * 60 * 1000);
  await expect.poll(() => heartbeats).toBeGreaterThan(0);
  await password.fill('incorrect-test-password');
  await viewer.getByRole('button', { name: '打开 PDF', exact: true }).click();
  await expect(viewer.getByText('密码错误，请重新输入。', { exact: true })).toBeVisible();
  await password.fill('layout-preview-password');
  await viewer.getByRole('button', { name: '打开 PDF', exact: true }).click();
  await expect(viewer.locator('.layout-canvas')).toBeVisible();
  await expect(viewer.locator('.layout-text-layer')).toContainText('Protected preview verification');
  await expect(password).toHaveCount(0);
  await viewer.getByRole('button', { name: '关闭 PDF 预览', exact: true }).click();
  await expect(viewer).toHaveCount(0);
  await expect.poll(() => released).toBe(1);
});


test('failed PDF loading releases its preview session without closing the viewer', async ({ page }) => {
  await directorySetup(page);
  let released = 0;
  await page.route('**/api/preview/capabilities', (route) => route.fulfill({ json: { pdf: true, office_layout: false, max_file_size_mb: 256 } }));
  await page.route('**/api/roots/root1/layout?**', (route) => route.fulfill({ json: { id: 'broken-preview', length: 12, revision: 'broken' } }));
  await page.route('**/api/layout/broken-preview', (route) => {
    if (route.request().method() === 'DELETE') {
      released++;
      return route.fulfill({ status: 204 });
    }
    return route.fulfill({ status: 410, contentType: 'text/plain', body: 'expired' });
  });
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '浏览目录 研究资料', exact: true }).click();
  await page.getByRole('button', { name: '加载更多', exact: true }).click();
  await page.getByRole('button', { name: '查看文档 待索引.pdf', exact: true }).click();
  const viewer = page.getByRole('dialog', { name: 'PDF 文档预览', exact: true });
  await expect(viewer.getByRole('button', { name: '重新读取版式', exact: true })).toBeVisible();
  await expect.poll(() => released).toBe(1);
  await expect(viewer.getByRole('button', { name: '下载预览 PDF', exact: true })).toBeDisabled();
  await viewer.getByRole('button', { name: '关闭 PDF 预览', exact: true }).click();
  await expect(viewer).toHaveCount(0);
  expect(released).toBe(1);
});


test('vision settings persist model and per-document limit', async ({ page }) => {
  const state = await setup(page);
  await navigate(page, '模型与设置');
  await page.getByRole('tab', { name: '索引与监听' }).click();
  await page.getByRole('combobox', { name: '视觉模型', exact: true }).selectOption('llm1');
  await page.getByLabel('视觉模型测试思考强度', { exact: true }).selectOption('low');
  let release!: () => void;
  const pending = new Promise<void>((resolve) => { release = resolve; });
  await page.route('**/api/providers/test', async (route) => {
    expect(route.request().postDataJSON()).toEqual({ id: 'llm1', vision: true, parameters: { reasoning_effort: 'low' } });
    await pending;
    return route.fulfill({ json: { ok: true, description: '浅蓝色背景中央有红色矩形。', reasoning: '检查图片颜色和形状。' } });
  });
  await page.getByRole('button', { name: '测试视觉模型', exact: true }).click();
  await expect(page.getByRole('status').filter({ hasText: '正在思考' })).toBeVisible();
  release();
  await expect(page.getByText('浅蓝色背景中央有红色矩形。', { exact: true })).toBeVisible();
  const reasoning = page.locator('details.reasoning');
  await expect(reasoning.locator('p')).not.toBeVisible();
  await reasoning.locator('summary').click();
  await expect(reasoning.locator('p')).toHaveText('检查图片颜色和形状。');
  await expect(page.getByRole('region', { name: '视觉模型测试结果' })).not.toContainText('检查图片');
  await page.getByRole('spinbutton', { name: /每份文档分析数量上限/ }).fill('12');
  await page.getByRole('button', { name: '保存设置', exact: true }).click();
  await expect.poll(() => state.config().indexing.vision).toEqual({ model_id: 'llm1', max_images: 12 });
  await page.reload();
  await navigate(page, '模型与设置');
  await page.getByRole('tab', { name: '索引与监听' }).click();
  await expect(page.getByRole('combobox', { name: '视觉模型', exact: true })).toHaveValue('llm1');
  await expect(page.getByRole('spinbutton', { name: /每份文档分析数量上限/ })).toHaveValue('12');
});

test('restoring vision settings cancels obsolete tests and clears results', async ({ page }) => {
  await setup(page);
  await navigate(page, '模型与设置');
  await page.getByRole('tab', { name: '索引与监听' }).click();
  const select = page.getByRole('combobox', { name: '视觉模型', exact: true });
  const testButton = page.getByRole('button', { name: '测试视觉模型', exact: true });
  const restore = page.getByRole('button', { name: '还原未保存修改' });
  const result = page.getByRole('region', { name: '视觉模型测试结果' });
  let calls = 0;
  let release!: () => void;
  const pending = new Promise<void>((resolve) => { release = resolve; });
  await page.route('**/api/providers/test', async (route) => {
    const call = ++calls;
    expect(route.request().postDataJSON()).toMatchObject({ id: 'llm1', vision: true });
    if (call === 2) await pending;
    await route.fulfill({ json: { ok: true, description: call === 2 ? '过期测试结果' : '有效测试结果', reasoning: '图片分析' } }).catch(() => {});
  });
  try {
    await select.selectOption('llm1');
    await testButton.click();
    await expect(result).toHaveText('有效测试结果');
    await restore.click();
    await expect(select).toHaveValue('');
    await expect(result).toHaveCount(0);

    await select.selectOption('llm1');
    await testButton.click();
    await expect.poll(() => calls).toBe(2);
    await restore.click();
    await expect(select).toHaveValue('');
    await expect(select).toBeEnabled();
    await select.selectOption('llm1');
    await testButton.click();
    await expect(result).toHaveText('有效测试结果');
    expect(calls).toBe(3);
    release();
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    await expect(result).toHaveText('有效测试结果');
  } finally {
    release();
  }
});

test('visual search result displays the exact embedded image', async ({ page }, info) => {
  await setup(page);
  const visual = { ...hit, document_id: 'visual-doc', title: '插图.docx', extension: 'docx', visual_source: 'word/media/' + 'nested-directory/'.repeat(40) + 'image1.png', text: '森林和山脉', snippet: '森林和山脉' };
  const png = await readFile(join(process.cwd(), '..', 'backend', 'test-data', 'ocr-sample.png'));
  await page.route('**/api/search', (route) => route.fulfill({ json: { results: [visual], mode: 'hybrid', took_ms: 5, warnings: [] } }));
  await page.route('**/api/documents/visual-doc?**', (route) => route.fulfill({ json: { ...visual, id: visual.document_id, content: visual.text, modified_at: null, offset: 0, total_characters: 5, next_offset: null } }));
  await page.route('**/api/documents/visual-doc/image?**', (route) => {
    const params = new URL(route.request().url()).searchParams;
    expect(params.get('chunk')).toBe(visual.chunk_id);
    expect(params.has('asset')).toBe(false);
    return route.fulfill({ body: png, contentType: 'image/png' });
  });
  await navigate(page, '搜索文件');
  await page.getByRole('textbox', { name: '搜索内容' }).fill('山地自然景观');
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await page.getByRole('heading', { name: visual.title, exact: true }).click();
  const source = page.getByRole('complementary', { name: '来源预览' });
  await expect(source.getByText('图片语义 · …/image1.png', { exact: true })).toBeVisible();
  await expect(source.getByText('图片语义 · …/image1.png', { exact: true })).toHaveAttribute('title', visual.visual_source);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath('embedded-image-source.png'), fullPage: true, animations: 'disabled' });
  await source.getByRole('button', { name: '查看内嵌图片' }).click();
  const viewer = page.getByRole('dialog', { name: '图片预览' });
  await expect(viewer.getByRole('img', { name: 'image1.png' })).toBeVisible();
  await expect.poll(() => viewer.getByRole('img', { name: 'image1.png' }).evaluate((image) => (image as HTMLImageElement).naturalWidth)).toBeGreaterThan(0);
  await page.screenshot({ path: info.outputPath('embedded-image-preview.png'), fullPage: true, animations: 'disabled' });
  await page.keyboard.press('Escape');
  await expect(viewer).toHaveCount(0);
  await expect(source).toBeVisible();
});

test('OCR settings check installed engines and persist languages and page limits', async ({ page }) => {
  const state = await setup(page);
  await navigate(page, '模型与设置');
  await page.getByRole('tab', { name: '索引与监听' }).click();
  await expect(page.getByText('图片与 PDF OCR 可用', { exact: true })).toBeVisible();
  await page.getByRole('switch', { name: '启用 OCR', exact: true }).click();
  await page.getByRole('textbox', { name: 'OCR 语言', exact: true }).fill('eng');
  await page.getByRole('spinbutton', { name: /PDF OCR 页数上限/ }).fill('12');
  await page.getByRole('button', { name: '保存设置', exact: true }).click();
  await expect.poll(() => state.config().indexing.ocr).toEqual({ enabled: true, languages: 'eng', max_pages: 12, pdf_all_pages: false });
  await expect(page.getByRole('switch', { name: '启用 OCR', exact: true })).toBeChecked();
  await page.getByRole('switch', { name: '识别含文本层的 PDF 页面', exact: true }).click();
  await page.getByRole('button', { name: '保存设置', exact: true }).click();
  await expect.poll(() => state.config().indexing.ocr.pdf_all_pages).toBe(true);
  await page.getByRole('button', { name: '重新检查', exact: true }).click();
  await expect(page.getByText('图片与 PDF OCR 可用', { exact: true })).toBeVisible();
  await noOverflow(page);
});


test('recovery panel lists backups and downloads verified original content', async ({ page }) => {
  await setup(page);
  await page.route('**/api/recovery', (route) => route.fulfill({
    json: {
      entries: [{ id: 'hardlink-recovery-Valid1', original_path: '/documents/报告.txt', original_name: '报告.txt', size: 12, created_at: '2026-01-01T00:00:00Z' }],
      unreadable: 1,
    },
  }));
  await page.route('**/api/recovery/hardlink-recovery-Valid1', (route) => route.fulfill({
    contentType: 'application/octet-stream', body: 'old contents',
  }));
  await navigate(page, '模型与设置');
  await page.getByRole('tab', { name: '文件恢复', exact: true }).click();
  await expect(page.getByText('/documents/报告.txt', { exact: true })).toBeVisible();
  await expect(page.getByText('有 1 个备份目录无法读取，已保留供管理员检查。')).toBeVisible();
  await page.getByRole('button', { name: '刷新备份' }).click();
  await expect(page.getByRole('button', { name: '下载备份 报告.txt' })).toBeEnabled();
  await expect(page.getByRole('button', { name: '保存设置', exact: true })).toHaveCount(0);
  await page.evaluate(() => Object.defineProperty(window, 'showSaveFilePicker', { configurable: true, value: undefined }));
  await page.route('**/api/recovery/hardlink-recovery-Valid1/download-ticket', (route) => route.fulfill({
    json: { id: '12345678-1234-4234-8234-123456789ab3' },
  }));
  const pending = page.waitForEvent('download');
  await page.getByRole('button', { name: '下载备份 报告.txt' }).click();
  const downloaded = await pending;
  expect(downloaded.suggestedFilename()).toBe('报告.txt');
  expect(await readFile((await downloaded.path())!, 'utf8')).toBe('old contents');
  await noOverflow(page);
});


test('narrow settings retain visible controls, readable text and compact OCR language list', async ({ page }, info) => {
  await page.setViewportSize({ width: 320, height: 568 });
  await setup(page);
  await page.route('**/api/ocr/capabilities', (route) => route.fulfill({
    json: { image_ocr: true, pdf_ocr: true, languages: ['chi_sim', 'eng', ...Array.from({ length: 120 }, (_, i) => 'language_' + i)], error: null },
  }));
  await navigate(page, '模型与设置');
  const tabs = page.getByRole('tablist', { name: '设置分类' });
  for (const name of ['模型服务', '检索与 RAG', '索引与监听', '文件恢复']) {
    const tab = tabs.getByRole('tab', { name, exact: true });
    const box = await tab.boundingBox();
    expect(box).not.toBeNull();
    expect(box!.x + box!.width).toBeLessThanOrEqual(320);
  }
  const contrast = await page.evaluate(() => {
    const style = getComputedStyle(document.documentElement);
    const luminance = (hex: string) => {
      const color = hex.trim().replace('#', '');
      const channels = (color.length === 3 ? color.split('').map((c) => c + c) : color.match(/../g)!).map((c) => parseInt(c, 16) / 255);
      return channels.reduce((sum, c, i) => sum + (c <= .04045 ? c / 12.92 : ((c + .055) / 1.055) ** 2.4) * [.2126, .7152, .0722][i], 0);
    };
    const foreground = luminance(style.getPropertyValue('--muted'));
    return ['--bg', '--surface', '--sidebar', '--hover'].map((name) => {
      const background = luminance(style.getPropertyValue(name));
      return (Math.max(foreground, background) + .05) / (Math.min(foreground, background) + .05);
    });
  });
  for (const ratio of contrast) expect(ratio).toBeGreaterThanOrEqual(4.5);
  await tabs.getByRole('tab', { name: '索引与监听', exact: true }).click();
  await expect(page.getByText('图片与 PDF OCR 可用', { exact: true })).toBeVisible();
  await page.getByRole('switch', { name: '全局文件监听' }).click();
  const save = page.getByRole('button', { name: '保存设置', exact: true });
  await save.click();
  const toast = page.getByText('设置已保存', { exact: true });
  await expect(toast).toBeVisible();
  const noticeBounds = await toast.boundingBox();
  const saveBounds = await save.boundingBox();
  expect(noticeBounds!.y + noticeBounds!.height).toBeLessThan(saveBounds!.y);
  expect(saveBounds!.y + saveBounds!.height).toBeLessThanOrEqual(568);
  await page.screenshot({ animations: 'disabled', path: info.outputPath('settings-narrow-saved.png') });
  const languageList = page.locator('.ocr-language-list');
  await expect(languageList).toHaveJSProperty('open', false);
  await languageList.locator('summary').click();
  await expect(languageList).toHaveJSProperty('open', true);
  await expect(languageList.getByText(/language_119/)).toBeVisible();
  await languageList.locator('summary').scrollIntoViewIfNeeded();
  await page.screenshot({ animations: 'disabled', path: info.outputPath('ocr-language-list.png') });
  await noOverflow(page);
});

test('recovery loading errors are distinct from an empty recovery list', async ({ page }, info) => {
  await setup(page);
  let failing = true;
  await page.route('**/api/recovery', (route) => failing
    ? route.fulfill({ status: 503, json: { error: '无法读取恢复备份' } })
    : route.fulfill({ json: { entries: [], unreadable: 0 } }));
  await navigate(page, '模型与设置');
  await page.getByRole('tab', { name: '文件恢复', exact: true }).click();
  await expect(page.getByText('备份列表不可用', { exact: true })).toBeVisible();
  await expect(page.getByRole('alert')).toContainText('无法读取恢复备份');
  await expect(page.getByText('0 份恢复备份', { exact: true })).toHaveCount(0);
  await page.screenshot({ animations: 'disabled', path: info.outputPath('recovery-error.png') });
  failing = false;
  await page.getByRole('button', { name: '刷新备份' }).click();
  await expect(page.getByText('没有可下载的恢复备份。')).toBeVisible();
  await expect(page.getByRole('alert')).toHaveCount(0);
  await page.screenshot({ animations: 'disabled', path: info.outputPath('recovery-empty.png') });
  await noOverflow(page);
});
