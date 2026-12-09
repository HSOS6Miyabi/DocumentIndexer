import { expect, test, type Page } from '@playwright/test';
import { emptyConfig, type AppConfig, type ModelConfig, type SearchHit } from '../src/types';

const model: ModelConfig = {
  id: 'vision', name: '视觉模型', kind: 'llm', protocol: 'openai_chat',
  endpoint: 'http://localhost/model', model: 'test', api_key: '', has_api_key: false,
  clear_api_key: false, headers: {}, parameters: {}, request_template: null,
  response_path: null, timeout_secs: 30,
};
const roots = [
  { id: 'a', name: '研究资料', path: '/research', watch: false, status: 'ready', last_scan: null, file_count: 1, error: null },
  { id: 'b', name: '项目归档', path: '/archive', watch: false, status: 'ready', last_scan: null, file_count: 1, error: null },
];
const hit: SearchHit = {
  chunk_id: 'chunk', document_id: 'doc', root_id: 'a', title: '研究图册.docx',
  path: '/research/研究图册.docx', extension: 'docx', text: '森林与湖泊', snippet: '森林与湖泊',
  chunk_index: 0, score: 1, lexical_score: 1, vector_score: null, rerank_score: null,
  visual_source: 'word/media/image.png',
};
async function setup(page: Page, configured = true, keywordHybrid = false) {
  let config: AppConfig = structuredClone(emptyConfig);
  if (configured) {
    config.models = [model, { ...model, id: 'embedding', name: '嵌入模型', kind: 'embedding', protocol: 'openai_embeddings' }];
    config.rag.embedding_model_id = 'embedding';
    config.indexing.vision.model_id = 'vision';
    config.default_llm_id = 'vision';
  }
  if (keywordHybrid) {
    config.models = [model];
    config.rag.embedding_model_id = null;
    config.rag.vector_weight = 0;
    config.default_llm_id = model.id;
  }
  await page.route('**/api/**', async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === '/api/config') {
      if (route.request().method() === 'PUT') config = route.request().postDataJSON();
      return route.fulfill({ json: config });
    }
    if (path === '/api/status') return route.fulfill({ json: { version: 'test', documents: 2, chunks: 2, embedded_chunks: 2, roots: 2, watcher_running: false, queue_depth: 0, indexing: false, last_error: null } });
    if (path === '/api/roots') return route.fulfill({ json: roots });
    if (path === '/api/jobs' || path === '/api/conversations') return route.fulfill({ json: [] });
    if (path === '/api/recovery') return route.fulfill({ json: { entries: [], unreadable: 0 } });
    if (path === '/api/ocr/capabilities') return route.fulfill({ json: { image_ocr: true, pdf_ocr: true, languages: ['chi_sim', 'eng'], error: null } });
    if (path === '/api/providers/test') return route.fulfill({ json: { ok: true, description: '图片中央有一片湖泊，远处是雪山和森林。'.repeat(60) } });
    if (path === '/api/search') return route.fulfill({ json: { results: [hit], mode: route.request().postDataJSON().mode, took_ms: 3, warnings: [] } });
    if (path === '/api/documents/doc') return route.fulfill({ json: { ...hit, id: 'doc', content: hit.text, offset: 0, total_characters: hit.text.length, next_offset: null, modified_at: null } });
    return route.fulfill({ status: 404, json: { error: path } });
  });
  await page.goto('/');
  await expect(page.getByRole('heading', { name: /从你的文件里/ })).toBeVisible();
}
async function navigate(page: Page, name: string) {
  const toggle = page.getByRole('button', { name: '打开导航' });
  if (await toggle.isVisible()) await toggle.click();
  await page.getByRole('navigation', { name: '主导航' }).getByRole('button', { name, exact: true }).click();
}
async function search(page: Page) {
  await navigate(page, '搜索文件');
  await page.getByRole('textbox', { name: '搜索内容' }).fill('森林');
  await page.getByRole('button', { name: '搜索', exact: true }).click();
}
async function noOverflow(page: Page) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual((await page.viewportSize())!.width);
}

test('search starts with the saved retrieval mode and remains usable without embeddings', async ({ page }) => {
  await setup(page);
  await navigate(page, '搜索文件');
  await expect(page.getByRole('button', { name: '混合检索', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await page.reload();
  await setup(page, false);
  await navigate(page, '搜索文件');
  await expect(page.getByRole('button', { name: '经典搜索', exact: true })).toHaveAttribute('aria-pressed', 'true');
});

test('keyword-only hybrid retrieval works in search and chat without an embedding model', async ({ page }) => {
  await setup(page, true, true);
  await expect(page.getByRole('button', { name: '混合检索', exact: true })).toHaveAttribute('aria-pressed', 'true');
  const chatRequest = page.waitForRequest((request) => request.url().endsWith('/api/chat') && request.method() === 'POST');
  await page.route('**/api/chat', (route) => route.fulfill({
    contentType: 'text/event-stream',
    body: 'event: start\ndata: {"conversation_id":"hybrid-keyword"}\n\n' +
      'event: done\ndata: ' + JSON.stringify({ message: {
        id: 'answer-keyword', role: 'assistant', content: '关键词检索结果', reasoning: '',
        sources: [], created_at: '2026-11-27T10:00:00Z', interrupted: false,
      } }) + '\n\n',
  }));
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('森林');
  await page.getByRole('button', { name: '发送问题' }).click();
  expect((await chatRequest).postDataJSON().mode).toBe('hybrid');
  await expect(page.getByText('关键词检索结果', { exact: true })).toBeVisible();
  const searchRequest = page.waitForRequest((request) => request.url().endsWith('/api/search') && request.method() === 'POST');
  await search(page);
  expect((await searchRequest).postDataJSON().mode).toBe('hybrid');
  await expect(page.getByRole('heading', { name: hit.title, exact: true })).toBeVisible();
  await expect(page.getByText('配置嵌入模型后，即可按语义检索资料。')).toHaveCount(0);
  await page.getByRole('button', { name: '向量检索', exact: true }).click();
  await expect(page.getByText('配置嵌入模型后，即可按语义检索资料。')).toBeVisible();
});

test('earlier messages preserve expanded reasoning and citation targets after a follow-up', async ({ page }) => {
  await setup(page);
  const olderMessage = {
    id: 'old-answer', role: 'assistant', content: '已有回答 [1]', reasoning: '已有思考过程',
    sources: [hit], created_at: '2026-11-27T10:00:00Z', interrupted: false,
  };
  const conversation = {
    id: 'saved-follow-up', title: '保留引用的对话', updated_at: '2026-11-27T10:00:00Z',
    messages: [olderMessage], root_ids: [], directory: null, has_older_messages: false,
  };
  const newHit = { ...hit, chunk_id: 'new-chunk', document_id: 'other-doc', title: '另一份文档.docx',
    text: '新的来源内容', snippet: '新的来源内容' };
  await page.route('**/api/conversations', (route) => route.fulfill({ json: [conversation] }));
  await page.route('**/api/conversations/saved-follow-up', (route) => route.fulfill({ json: conversation }));
  await page.route('**/api/documents/other-doc?**', (route) => route.fulfill({ json: {
    ...newHit, content: newHit.text, offset: 0, total_characters: newHit.text.length, next_offset: null, modified_at: null,
  } }));
  await page.route('**/api/chat', (route) => route.fulfill({
    contentType: 'text/event-stream',
    body: 'event: start\ndata: {"conversation_id":"saved-follow-up"}\n\n' +
      'event: sources\ndata: ' + JSON.stringify({ results: [newHit], mode: 'hybrid', took_ms: 1, warnings: [] }) + '\n\n' +
      'event: delta\ndata: {"content":"后续回答 [1]"}\n\n' +
      'event: done\ndata: ' + JSON.stringify({ message: {
        id: 'new-answer', role: 'assistant', content: '后续回答 [1]', reasoning: '',
        sources: [newHit], created_at: '2026-11-27T10:01:00Z', interrupted: false,
      } }) + '\n\n',
  }));
  await page.reload();
  const toggle = page.getByRole('button', { name: '打开导航' });
  if (await toggle.isVisible()) await toggle.click();
  await page.getByRole('button', { name: conversation.title, exact: true }).click();
  const older = page.locator('.message-assistant').first();
  const reasoning = older.locator('details.reasoning');
  await reasoning.locator('summary').click();
  await expect(reasoning.locator('p')).toHaveText(olderMessage.reasoning);
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('继续查询');
  await page.getByRole('button', { name: '发送问题' }).click();
  const newer = page.locator('.message-assistant').last();
  await expect(newer.getByRole('button', { name: '复制回答' })).toBeVisible();
  await expect(newer.locator('.markdown')).toContainText('后续回答');
  await expect(reasoning).toHaveAttribute('open', '');
  await older.getByRole('button', { name: '查看来源 1' }).click();
  const preview = page.getByRole('complementary', { name: '来源预览' });
  await expect(preview.getByRole('heading', { name: hit.title, exact: true })).toBeVisible();
  await page.getByRole('button', { name: '关闭来源预览' }).click();
  await newer.getByRole('button', { name: '查看来源 1' }).click();
  await expect(preview.getByRole('heading', { name: newHit.title, exact: true })).toBeVisible();
});

test('deleting the active conversation from another page preserves navigation', async ({ page }) => {
  await setup(page);
  const conversation = { id: 'saved', title: '历史研究对话', updated_at: '2026-11-27T10:00:00Z', messages: [] };
  let deleted = false;
  await page.route('**/api/conversations', (route) => route.fulfill({ json: deleted ? [] : [conversation] }));
  await page.route('**/api/conversations/saved', (route) => {
    if (route.request().method() === 'DELETE') {
      deleted = true;
      return route.fulfill({ status: 204 });
    }
    return route.fulfill({ json: conversation });
  });
  await page.reload();
  const toggle = page.getByRole('button', { name: '打开导航' });
  if (await toggle.isVisible()) await toggle.click();
  await page.getByRole('button', { name: conversation.title, exact: true }).click();
  await expect(page.locator('.history-item.selected')).toContainText(conversation.title);
  await navigate(page, '搜索文件');
  await page.getByRole('textbox', { name: '搜索内容' }).fill('保留搜索草稿');
  if (await toggle.isVisible()) await toggle.click();
  await page.getByRole('button', { name: '删除对话 ' + conversation.title }).click();
  await page.getByRole('dialog').getByRole('button', { name: '删除对话', exact: true }).click();
  await expect(page.getByRole('button', { name: conversation.title, exact: true })).toHaveCount(0);
  await expect(page.getByRole('textbox', { name: '搜索内容' })).toHaveValue('保留搜索草稿');
  await expect(page.getByRole('textbox', { name: '搜索内容' })).toBeVisible();
});

test('a superseded authentication refresh cannot reopen the connection dialog', async ({ page }) => {
  await setup(page);
  await page.evaluate(() => {
    const original = window.fetch;
    window.fetch = async (input, options) => {
      if (String(input) !== '/api/status') return original(input, options);
      const authorization = new Headers(options?.headers).get('Authorization');
      if (authorization === 'Bearer updated-token') {
        document.documentElement.dataset.currentRefresh = 'requested';
        return original(input, options);
      }
      document.documentElement.dataset.staleRefresh = 'pending';
      return new Promise<Response>((resolve) => {
        window.addEventListener('release-stale-refresh', () => {
          resolve(new Response(JSON.stringify({ error: '旧令牌已失效' }), {
            status: 401, headers: { 'Content-Type': 'application/json' },
          }));
        }, { once: true });
      });
    };
  });
  await expect(page.locator('html')).toHaveAttribute('data-stale-refresh', 'pending', { timeout: 10000 });
  const toggle = page.getByRole('button', { name: '打开导航' });
  if (await toggle.isVisible()) await toggle.click();
  await page.getByRole('button', { name: '连接认证', exact: true }).click();
  await page.getByLabel('服务访问令牌').fill('updated-token');
  await page.getByRole('button', { name: '保存并连接', exact: true }).click();
  await expect(page.locator('html')).toHaveAttribute('data-current-refresh', 'requested');
  await page.evaluate(async () => {
    window.dispatchEvent(new Event('release-stale-refresh'));
    await new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
  });
  await expect(page.locator('.connection-banner')).toHaveCount(0);
  await expect(page.getByRole('dialog', { name: '连接认证' })).toHaveCount(0);
});

for (const filter of ['root', 'mode', 'extension', 'count'] as const) {
  test(`changing the ${filter} filter cancels an earlier search`, async ({ page }) => {
    await setup(page);
    let release!: () => void;
    let requested = false;
    const pending = new Promise<void>((resolve) => { release = resolve; });
    await page.route('**/api/search', async (route) => {
      requested = true;
      await pending;
      await route.fulfill({ json: { results: [hit], mode: 'keyword', took_ms: 4, warnings: [] } }).catch(() => {});
    });
    await search(page);
    await expect.poll(() => requested).toBe(true);
    if (filter === 'root') await page.getByLabel('资料库筛选').selectOption('b');
    if (filter === 'mode') await page.getByRole('button', { name: '向量检索', exact: true }).click();
    if (filter === 'extension') await page.getByRole('textbox', { name: '文件类型筛选' }).fill('pdf');
    if (filter === 'count') await page.getByRole('spinbutton', { name: '结果数量' }).fill('3');
    release();
    await expect(page.getByLabel('正在搜索', { exact: true })).toHaveCount(0);
    await expect(page.getByRole('heading', { name: '答案，就在你的资料里' })).toBeVisible();
    await expect(page.getByRole('heading', { name: hit.title, exact: true })).toHaveCount(0);
  });
}

test('completed search is cleared when its filters change', async ({ page }) => {
  await setup(page);
  await search(page);
  await expect(page.getByRole('heading', { name: hit.title, exact: true })).toBeVisible();
  await page.getByLabel('资料库筛选').selectOption('b');
  await expect(page.getByRole('heading', { name: hit.title, exact: true })).toHaveCount(0);
});

for (const width of [320, 768, 1440]) {
  test(`source preview actions remain readable at ${width}px`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 960 });
    await setup(page);
    await search(page);
    await page.getByRole('heading', { name: hit.title, exact: true }).click();
    const preview = page.getByRole('complementary', { name: '来源预览' });
    const actions = preview.locator('.preview-actions');
    await expect(actions.getByRole('button')).toHaveCount(4);
    for (const name of ['复制路径', 'Office 预览', '查看内嵌图片', '查看正文']) {
      await expect(actions.getByRole('button', { name, exact: true })).toBeVisible();
    }
    const geometry = await actions.evaluate((container) => {
      const area = container.getBoundingClientRect();
      const buttons = Array.from(container.querySelectorAll('button'));
      return buttons.every((button) => {
        const rect = button.getBoundingClientRect();
        const style = getComputedStyle(button);
        return rect.height >= 36 && rect.left >= area.left - 1 &&
          rect.right <= area.right + 1 && button.scrollWidth <= button.clientWidth + 1 &&
          style.whiteSpace === 'nowrap';
      });
    });
    expect(geometry).toBe(true);
    await noOverflow(page);
    await page.screenshot({ path: info.outputPath(`source-preview-${width}.png`), animations: 'disabled', fullPage: true });
  });
}

for (const shape of ['portrait', 'panorama'] as const) {
  test(`image viewer fits a ${shape} and supports keyboard scrolling`, async ({ page }, info) => {
    await setup(page);
    const dimensions = shape === 'portrait' ? [320, 2400] : [3000, 250];
    const data = await page.evaluate(([width, height]) => {
      const canvas = document.createElement('canvas'); canvas.width = width; canvas.height = height;
      const context = canvas.getContext('2d')!;
      context.fillStyle = '#d1e8f5'; context.fillRect(0, 0, width, height);
      context.fillStyle = '#194d68'; context.font = '28px sans-serif';
      context.fillText('图片尺寸检查', 10, 50);
      for (let y = 100; y < height; y += 200) context.fillRect(10, y, width - 20, 30);
      return canvas.toDataURL('image/png').split(',')[1];
    }, dimensions);
    await page.route('**/api/documents/doc/image?**', (route) => route.fulfill({ contentType: 'image/png', body: Buffer.from(data, 'base64') }));
    await search(page);
    await page.getByRole('heading', { name: hit.title, exact: true }).click();
    await page.getByRole('button', { name: '查看内嵌图片' }).click();
    const viewer = page.getByRole('dialog', { name: '图片预览' });
    const image = viewer.getByRole('img', { name: 'image.png', exact: true });
    await expect.poll(() => image.evaluate((node) => (node as HTMLImageElement).naturalHeight)).toBe(dimensions[1]);
    await page.screenshot({ path: info.outputPath(`${shape}-fit.png`), animations: 'disabled', fullPage: true });
    const fits = await image.evaluate((node) => {
      const image = node.getBoundingClientRect(), stage = node.parentElement!.getBoundingClientRect();
      return image.height <= stage.height && image.width <= stage.width && image.top >= stage.top && image.left >= stage.left;
    });
    expect(fits).toBe(true);
    await noOverflow(page);
    await viewer.getByRole('button', { name: '原始大小', exact: true }).click();
    const stage = viewer.locator('.image-preview-stage');
    await expect(stage).toHaveAttribute('tabindex', '0');
    await viewer.getByRole('button', { name: '关闭图片预览', exact: true }).focus();
    await page.keyboard.press('Tab');
    await expect(stage).toBeFocused();
    await page.keyboard.press(shape === 'portrait' ? 'ArrowDown' : 'ArrowRight');
    await expect.poll(() => stage.evaluate((node, vertical) => vertical ? node.scrollTop : node.scrollLeft, shape === 'portrait')).toBeGreaterThan(0);
    await page.screenshot({ path: info.outputPath(`${shape}-original.png`), animations: 'disabled', fullPage: true });
    await page.keyboard.press('Escape');
    await expect(viewer).toHaveCount(0);
    await expect(page.getByRole('button', { name: '查看内嵌图片' })).toBeFocused();
  });
}

for (const width of [320, 768, 1440]) {
  test(`settings and visual descriptions remain readable at ${width}px`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 960 });
    await setup(page);
    await navigate(page, '模型与设置');
    await page.screenshot({ path: info.outputPath(`models-${width}.png`), animations: 'disabled', fullPage: true });
    await page.getByRole('tab', { name: '索引与监听' }).click();
    await page.getByRole('button', { name: '测试视觉模型', exact: true }).click();
    const result = page.locator('.vision-test-result');
    await expect(result).not.toBeEmpty();
    await result.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath(`vision-settings-${width}.png`), animations: 'disabled', fullPage: true });
    await noOverflow(page);
    const bounds = await result.boundingBox();
    expect(bounds!.height).toBeLessThanOrEqual(224);
    const button = await page.getByRole('button', { name: '测试视觉模型', exact: true }).boundingBox();
    expect(button!.height).toBeLessThanOrEqual(48);
    expect(button!.width).toBeGreaterThanOrEqual(100);
    await result.focus();
    await page.keyboard.press('ArrowDown');
    await expect.poll(() => result.evaluate((node) => node.scrollTop)).toBeGreaterThan(0);
    expect(bounds!.x).toBeGreaterThanOrEqual(0);
    expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(width);
    await page.getByRole('tab', { name: '检索与 RAG' }).click();
    await page.screenshot({ path: info.outputPath(`retrieval-settings-${width}.png`), animations: 'disabled', fullPage: true });
    await noOverflow(page);
    await page.getByRole('tab', { name: '文件恢复' }).click();
    await page.screenshot({ path: info.outputPath(`recovery-settings-${width}.png`), animations: 'disabled', fullPage: true });
    await noOverflow(page);
  });
}
