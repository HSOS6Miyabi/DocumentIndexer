import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, expect } from '@playwright/test';

const frontend = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const repository = resolve(frontend, '..');
const executable =
  process.env.DOCUMENT_INDEXER_BINARY ||
  join(
    repository,
    'target',
    'release',
    `document-indexer${process.platform === 'win32' ? '.exe' : ''}`,
  );
const temporary = await mkdtemp(join(tmpdir(), 'document-indexer-live-'));
const folder = join(temporary, 'documents');
await mkdir(folder);
await writeFile(
  join(folder, '检索方案.md'),
  '# 文档检索方案\n\n中文全文检索使用分词和 BM25。向量检索使用文本嵌入与余弦相似度。混合检索通过 RRF 合并两种排序，重排模型可以单独开启。\n',
);
await writeFile(
  join(folder, '文件监听.md'),
  '# 文件变更监听\n\n新增、修改、重命名与删除会自动更新索引。事件合并后处理变化文件，定期核对目录。网络目录暂时离线时保留已有索引，恢复后继续更新。\n',
);
await writeFile(
  join(folder, '模型配置.md'),
  '# 模型配置\n\nLLM、Embedding 与 Reranker 分别配置接口地址、模型标识和密钥。对话中可以选择模型与思考强度。资料来源可以点击预览，生成过程可以停止。\n',
);

const terms = ['中文', '全文', '向量', '混合', '监听', '目录', '模型', '资料'];
const embed = (text) => [1, ...terms.map((term) => (text.includes(term) ? 1 : 0))];
const provider = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  const body = JSON.parse(raw || '{}');
  if (request.url === '/embeddings') {
    response.setHeader('Content-Type', 'application/json');
    response.end(
      JSON.stringify({
        data: body.input.map((text, index) => ({ index, embedding: embed(text) })),
      }),
    );
  } else if (request.url === '/rerank') {
    response.setHeader('Content-Type', 'application/json');
    response.end(
      JSON.stringify({
        results: body.documents.map((_, index) => ({ index, relevance_score: 1 - index / 100 })),
      }),
    );
  } else if (request.url === '/chat') {
    response.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache' });
    const slow = body.messages.at(-1).content.includes('慢速');
    const content = slow
      ? '正在整理文档内容。'.repeat(200)
      : '## 文档检索方案\n\n资料库支持三种检索方式，可根据问题选择。[1]\n\n- **经典搜索**：按中文关键词、文件名与原文表达查找。\n- **向量检索**：用自然语言描述需要的内容。\n- **混合检索**：合并两种检索的排序，按需使用 Reranker。\n\n### 资料更新与来源\n\n文件变化后会自动更新索引，并定期核对目录。回答中的来源可以直接打开预览。[2]\n\n在模型设置中可以分别配置对话、嵌入和重排接口，也可以调整思考强度。[3]';
    const chunks = content.match(/.{1,16}|\n/g) || [];
    let position = 0;
    const timer = setInterval(
      () => {
        if (position >= chunks.length) {
          response.write('data: {"choices":[{"delta":{},"finish_reason":"stop"}]}\n\n');
          response.end('data: [DONE]\n\n');
          clearInterval(timer);
        } else {
          response.write(
            `data: ${JSON.stringify({ choices: [{ delta: { content: chunks[position++] } }] })}\n\n`,
          );
        }
      },
      slow ? 80 : 8,
    );
    response.on('close', () => clearInterval(timer));
  } else {
    response.writeHead(404).end();
  }
});
provider.listen(0, '127.0.0.1');
await once(provider, 'listening');
const providerUrl = `http://127.0.0.1:${provider.address().port}`;
const backendEnvironment = { ...process.env };
delete backendEnvironment.DOCUMENT_INDEXER_TOKEN;
backendEnvironment.RUST_LOG = 'document_indexer=info';
const backend = spawn(
  executable,
  ['serve', '--listen', '127.0.0.1:0', '--data-dir', join(temporary, 'data')],
  { stdio: ['ignore', 'pipe', 'pipe'], env: backendEnvironment },
);
let logs = '';
backend.stderr.on('data', (chunk) => {
  logs += chunk.toString();
});
backend.stdout.on('data', (chunk) => {
  logs += chunk.toString();
});
let browser;
const screenshots =
  process.env.DOCUMENT_INDEXER_SCREENSHOTS || join(frontend, 'test-results', 'live-application');
await mkdir(screenshots, { recursive: true });

async function eventually(callback, timeout = 20000) {
  const deadline = Date.now() + timeout;
  let error;
  while (Date.now() < deadline) {
    try {
      const result = await callback();
      if (result) return result;
    } catch (caught) {
      error = caught;
    }
    await new Promise((done) => setTimeout(done, 100));
  }
  throw error || new Error(`Timed out waiting for application. ${logs}`);
}

try {
  const url = await eventually(() => logs.match(/http:\/\/127\.0\.0\.1:\d+/)?.[0]);
  async function api(path, body, method = body ? 'POST' : 'GET') {
    const response = await fetch(`${url}/api${path}`, {
      method,
      headers: { 'Content-Type': 'application/json' },
      body: body ? JSON.stringify(body) : undefined,
    });
    assert.equal(response.ok, true, `${path}: ${await response.clone().text()}`);
    return response.status === 204 ? null : response.json();
  }
  const config = await api('/config');
  const model = (id, name, kind, protocol, endpoint) => ({
    id,
    name,
    kind,
    protocol,
    endpoint: `${providerUrl}${endpoint}`,
    model: 'local-test',
    api_key: '',
    headers: {},
    parameters: {},
    timeout_secs: 15,
  });
  config.models = [
    model('chat', '本地接口测试', 'llm', 'openai_chat', '/chat'),
    model('embedding', '本地嵌入测试', 'embedding', 'openai_embeddings', '/embeddings'),
    model('reranker', '本地重排测试', 'reranker', 'cohere', '/rerank'),
  ];
  config.default_llm_id = 'chat';
  config.rag.embedding_model_id = 'embedding';
  config.rag.reranker_model_id = 'reranker';
  await api('/config', config, 'PUT');
  browser = await chromium.launch({
    executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH || undefined,
  });
  const page = await browser.newPage({ viewport: { width: 1440, height: 960 }, locale: 'zh-CN' });
  const pageErrors = [];
  page.on('pageerror', (error) => pageErrors.push(error.message));
  await page.goto(url);
  await page.getByRole('navigation').getByRole('button', { name: '资料库', exact: true }).click();
  await page.getByRole('button', { name: '添加文件夹', exact: true }).click();
  await page.getByRole('textbox', { name: '文件夹路径' }).fill(folder);
  await page.getByRole('textbox', { name: '资料库名称' }).fill('项目资料');
  await page.getByRole('button', { name: '添加并建立索引' }).click();
  await eventually(async () => {
    const status = await api('/status');
    return status.documents === 3 && status.embedded_chunks === 3;
  });
  const dismissNotification = page.getByRole('button', { name: '关闭通知' });
  if (await dismissNotification.isVisible()) await dismissNotification.click();
  await page.getByRole('navigation').getByRole('button', { name: '搜索文件', exact: true }).click();
  await page.getByRole('textbox', { name: '搜索内容' }).fill('中文全文检索');
  for (const name of ['经典搜索', '向量检索', '混合检索']) {
    await page.getByRole('button', { name, exact: true }).click();
    await page.getByRole('button', { name: '搜索', exact: true }).click();
    await expect(page.getByRole('heading', { name: '检索方案.md' })).toBeVisible();
  }
  await page.screenshot({ path: join(screenshots, 'search.png'), fullPage: true });
  await page.getByRole('navigation').getByRole('button', { name: '文件对话', exact: true }).click();
  await page
    .getByRole('textbox', { name: '向资料库提问' })
    .fill('总结资料中的中文全文、向量与混合检索方案，并说明文件监听与模型配置。');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect(
    page.getByText('资料库支持三种检索方式，可根据问题选择。', { exact: false }),
  ).toBeVisible();
  await expect(page.getByRole('button', { name: '停止生成' })).toHaveCount(0);
  await page.getByRole('button', { name: '查看来源 1' }).click();
  await expect(page.getByRole('complementary', { name: '来源预览' })).toBeVisible();
  await page.screenshot({ path: join(screenshots, 'conversation.png'), fullPage: true });
  await page.getByRole('button', { name: '关闭来源预览' }).click();
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('慢速整理资料');
  await page.getByRole('button', { name: '发送问题' }).click();
  await expect(page.getByText('正在整理文档内容。', { exact: false }).last()).toBeVisible();
  await page.getByRole('button', { name: '停止生成' }).click();
  await eventually(async () => {
    const chats = await api('/conversations');
    const chat = await api(`/conversations/${chats[0].id}`);
    return chat.messages.at(-1)?.interrupted;
  });
  await writeFile(
    join(folder, '文件监听.md'),
    '# 文件监听\n\n变更验证专用词：银杏山谷。自动更新后可以检索新的正文。',
  );
  await eventually(
    async () =>
      (await api('/search', { query: '银杏山谷', mode: 'keyword', top_k: 5 })).results.length === 1,
  );
  await page
    .getByRole('navigation')
    .getByRole('button', { name: '模型与设置', exact: true })
    .click();
  await page.getByRole('button', { name: '切换深色模式' }).click();
  await page.screenshot({ path: join(screenshots, 'models-dark.png'), fullPage: true });
  const mobile = await browser.newPage({
    viewport: { width: 390, height: 844 },
    isMobile: true,
    deviceScaleFactor: 1,
    locale: 'zh-CN',
  });
  await mobile.goto(url);
  await expect(mobile.getByRole('textbox', { name: '向资料库提问' })).toBeVisible();
  assert.equal(
    await mobile.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth),
    true,
  );
  await mobile.screenshot({ path: join(screenshots, 'mobile.png'), fullPage: true });
  assert.deepEqual(pageErrors, []);
  console.log(
    JSON.stringify(
      {
        ok: true,
        checks: [
          'embedded UI',
          'directory creation',
          'Chinese keyword search',
          'vector search',
          'hybrid search',
          'RAG streaming and citations',
          'upstream cancellation and saved partial reply',
          'native file change',
          'dark theme',
          'mobile layout',
        ],
        screenshots,
      },
      null,
      2,
    ),
  );
} finally {
  if (browser) await browser.close();
  backend.kill('SIGTERM');
  await Promise.race([once(backend, 'exit'), new Promise((done) => setTimeout(done, 5000))]);
  if (backend.exitCode === null) backend.kill('SIGKILL');
  provider.closeAllConnections();
  await new Promise((done) => provider.close(done));
  await rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
