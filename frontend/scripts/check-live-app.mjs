import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, readFile, copyFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { chromium, expect } from '@playwright/test';

async function fileAction(page, label) {
  const manager = page.getByRole('region', { name: '文件管理', exact: true });
  const direct = manager.getByRole('button', { name: label, exact: true });
  if (await direct.isVisible()) return direct.click();
  const more = manager.getByRole('button', { name: '更多操作', exact: true });
  if (await more.isVisible() && await more.isEnabled()) await more.click();
  else await page.getByRole('button', { name: '当前目录操作', exact: true }).click();
  await page.getByRole('menuitem', { name: label === '删除' ? '永久删除' : label, exact: true }).click();
}

const frontend = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const repository = resolve(frontend, '..');
const containerImage = process.env.DOCUMENT_INDEXER_CONTAINER_IMAGE;
const containerName = `document-indexer-live-${randomUUID()}`;
const volumeName = `${containerName}-data`;
const accessToken = randomUUID();
const runCommand = promisify(execFile);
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
await mkdir(join(folder, '研发', '归档'), { recursive: true });
await mkdir(join(folder, '研发备份'));
for (const [path, content] of [
  [['研发', '当前目录.md'], '# 当前目录资料\n\n青竹星河：当前目录中的项目方案。'],
  [['研发', '归档', '子目录.md'], '# 子目录资料\n\n青竹星河：归档目录中的历史方案。'],
  [['研发备份', '相邻目录.md'], '# 相邻目录资料\n\n青竹星河：独立备份目录中的方案。'],
]) {
  await writeFile(join(folder, ...path), content);
}
const documentCount = 6;
const officeFolder = join(temporary, 'office-documents');
const ocrFolder = join(temporary, 'ocr-documents');
await mkdir(ocrFolder, { recursive: true });
for (const name of ['ocr-sample.png', 'ocr-mixed.pdf']) {
  await copyFile(join(repository, 'backend', 'test-data', name), join(ocrFolder, name));
}
await mkdir(officeFolder);
const officeFixtures = ['legacy.doc', 'legacy.xls', 'legacy.ppt', 'sample.docx', 'sample.xlsx', 'sample.pptx'];
for (const name of [...officeFixtures, 'sample.pdf', 'image-only.pdf']) await copyFile(join(repository, 'backend', 'test-data', name), join(officeFolder, name));

const terms = ['中文', '全文', '向量', '混合', '监听', '目录', '模型', '资料'];
const embed = (text) => [1, ...terms.map((term) => (text.includes(term) ? 1 : 0))];
const reasoningRequests = [];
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
  } else if (request.url === '/vision') {
    const image = body.messages?.[0]?.content?.find((item) => item.type === 'image_url');
    assert.match(image?.image_url?.url || '', /^data:image\/(png|jpeg|gif|webp);base64,/);
    assert.equal(body.stream, false);
    response.setHeader('Content-Type', 'application/json');
    response.end(JSON.stringify({ choices: [{ message: { content: '图片展示了示例图形和可辨认的文字。' }, finish_reason: 'stop' }] }));
  } else if (request.url === '/reasoning-chat' || request.url === '/reasoning-responses') {
    const responses = request.url === '/reasoning-responses';
    const effort = responses ? body.reasoning?.effort : body.reasoning_effort;
    const reasoning = effort === 'none' ? '' : '检索范围已核对。';
    const content = '正式检索回答。';
    reasoningRequests.push({ path: request.url, body });
    if (!body.stream) {
      response.setHeader('Content-Type', 'application/json');
      const output = responses
        ? { status: 'completed', output: [
            ...(reasoning ? [{ type: 'reasoning', summary: [{ type: 'summary_text', text: reasoning }] }] : []),
            { type: 'message', content: [{ type: 'output_text', text: content }] },
          ] }
        : { choices: [{ message: { content, reasoning_content: reasoning }, finish_reason: 'stop' }] };
      response.end(JSON.stringify(output));
    } else {
      response.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache' });
      const frame = (value) => 'data: ' + JSON.stringify(value) + '\n\n';
      const events = responses
        ? [
            ...(reasoning ? [frame({ type: 'response.reasoning_summary_text.delta', delta: reasoning.slice(0, 3) })] : []),
            frame({ type: 'response.output_text.delta', delta: content.slice(0, 3) }),
            frame({ type: 'response.completed', response: { status: 'completed', output: [
              ...(reasoning ? [{ type: 'reasoning', summary: [{ type: 'summary_text', text: reasoning }] }] : []),
              { type: 'message', content: [{ type: 'output_text', text: content }] },
            ] } }),
          ]
        : [
            ...(reasoning ? ['<thi', 'nk>' + reasoning + '</th', 'ink>'].map((part) =>
              frame({ choices: [{ delta: { content: part } }] })) : []),
            frame({ choices: [{ delta: { content } }] }),
            'data: [DONE]\n\n',
          ];
      const timer = setInterval(() => {
        const event = events.shift();
        if (event) response.write(event);
        else { clearInterval(timer); response.end(); }
      }, 45);
      response.on('close', () => clearInterval(timer));
    }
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
if (accessToken) backendEnvironment.DOCUMENT_INDEXER_TOKEN = accessToken;
let backend;
let logs = '';
let processError;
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

async function startBackend() {
  logs = '';
  processError = undefined;
  const command = containerImage ? 'docker' : executable;
  const args = containerImage
    ? [
        'run',
        '--rm',
        '--name',
        containerName,
        '--network',
        'host',
        '-e',
        'DOCUMENT_INDEXER_TOKEN',
        '-e',
        'RUST_LOG',
        '-e',
        'DOCUMENT_INDEXER_OFFICE_RENDERER',
        '--mount',
        `type=volume,source=${volumeName},target=/home/indexer/data`,
        '--mount',
        `type=bind,source=${folder},target=/documents,readonly`,
        '--mount',
        `type=bind,source=${officeFolder},target=/office-documents,readonly`,
        '--mount',
        `type=bind,source=${ocrFolder},target=/ocr-documents,readonly`,
        containerImage,
      ]
    : ['serve', '--listen', '127.0.0.1:0', '--data-dir', join(temporary, 'data')];
  backend = spawn(command, args, {
    stdio: ['ignore', 'pipe', 'pipe'],
    env: backendEnvironment,
  });
  backend.on('error', (error) => {
    processError = error;
  });
  for (const output of [backend.stderr, backend.stdout]) {
    output.on('data', (chunk) => {
      logs += chunk.toString();
    });
  }
  return eventually(() => {
    if (processError) throw processError;
    if (backend.exitCode !== null) {
      throw new Error(`Application exited with ${backend.exitCode}. ${logs}`);
    }
    return logs.match(/http:\/\/127\.0\.0\.1:\d+/)?.[0];
  });
}

async function stopBackend() {
  if (!backend) return;
  const stopped =
    backend.exitCode === null && backend.signalCode === null
      ? once(backend, 'exit').catch(() => {})
      : Promise.resolve();
  if (containerImage) {
    await runCommand('docker', ['stop', '--time', '10', containerName], { timeout: 15000 }).catch(
      () => {},
    );
  } else if (backend.exitCode === null) {
    backend.kill('SIGTERM');
  }
  await Promise.race([stopped, new Promise((done) => setTimeout(done, 5000))]);
  if (backend.exitCode === null && backend.signalCode === null && !processError) {
    backend.kill('SIGKILL');
    await Promise.race([
      stopped,
      new Promise((_, reject) =>
        setTimeout(() => reject(new Error('Application process did not exit')), 5000),
      ),
    ]);
  }
  if (containerImage) {
    await runCommand('docker', ['rm', '--force', containerName], { timeout: 15000 }).catch(
      () => {},
    );
  }
  backend = undefined;
}

try {
  if (containerImage) {
    assert.equal(
      process.platform,
      'linux',
      'Container application tests use Linux host networking',
    );
    await runCommand('docker', ['volume', 'create', volumeName]);
  }
  let url = await startBackend();
  async function api(path, body, method = body ? 'POST' : 'GET') {
    const response = await fetch(`${url}/api${path}`, {
      method,
      headers: {
        'Content-Type': 'application/json',
        ...(accessToken ? { Authorization: `Bearer ${accessToken}` } : {}),
      },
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
    model('vision', '本地视觉测试', 'llm', 'openai_chat', '/vision'),
    model('reasoning-chat', '本地思考对话测试', 'llm', 'openai_chat', '/reasoning-chat'),
    model('reasoning-responses', '本地 Responses 测试', 'llm', 'openai_responses', '/reasoning-responses'),
  ];
  config.default_llm_id = 'chat';
  config.rag.embedding_model_id = 'embedding';
  config.rag.reranker_model_id = 'reranker';
  config.rag.top_k = 3;
  await api('/config', config, 'PUT');
  assert.equal((await api('/providers/test', { id: 'vision', vision: true })).ok, true);
  browser = await chromium.launch({
    executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH || undefined,
  });
  const page = await browser.newPage({ viewport: { width: 1440, height: 960 }, locale: 'zh-CN' });
  await page.addInitScript(() => Object.defineProperty(window, 'showSaveFilePicker', { configurable: true, value: undefined }));
  const pageErrors = [];
  page.on('pageerror', (error) => pageErrors.push(error.message));
  async function openApplication() {
    await page.goto(url);
    if (!(await page.evaluate(() => sessionStorage.getItem('document-indexer-token')))) {
      await expect(page.getByRole('dialog', { name: '连接认证', exact: true })).toBeVisible();
      await page.getByLabel('服务访问令牌', { exact: true }).fill(accessToken);
      await page.getByRole('button', { name: '保存并连接', exact: true }).click();
    }
  }
  const unauthorized = await fetch(`${url}/api/status`);
  assert.equal(unauthorized.status, 401);
  await openApplication();
  await page.getByRole('navigation').getByRole('button', { name: '资料库', exact: true }).click();
  await page.getByRole('button', { name: '添加文件夹', exact: true }).click();
  await page
    .getByRole('textbox', { name: '文件夹路径' })
    .fill(containerImage ? '/documents' : folder);
  await page.getByRole('textbox', { name: '资料库名称' }).fill('项目资料');
  await page.getByRole('button', { name: '添加并建立索引' }).click();
  await eventually(async () => {
    const status = await api('/status');
    return status.documents === documentCount && status.embedded_chunks === documentCount;
  });
  const dismissNotification = page.getByRole('button', { name: '关闭通知' });
  if (await dismissNotification.isVisible()) await dismissNotification.click();
  await page.getByRole('button', { name: '浏览目录 项目资料', exact: true }).click();
  await page.getByRole('button', { name: '打开目录 研发', exact: true }).click();
  await page.getByRole('button', { name: '查看文档 当前目录.md', exact: true }).click();
  const documentViewer = page.getByRole('complementary', { name: '文档查看', exact: true });
  await expect(documentViewer).toBeVisible();
  await expect(
    documentViewer.getByText('青竹星河：当前目录中的项目方案。', { exact: false }),
  ).toBeVisible();
  await page.screenshot({ animations: 'disabled', path: join(screenshots, 'directory.png'), fullPage: true });
  await page.getByRole('button', { name: '关闭文档查看', exact: true }).click();
  // Exercise the original file operations through the running application's UI.
  const manager = page.getByRole('region', { name: '文件管理', exact: true });
  await expect(manager).toBeVisible();
  await page.getByRole('checkbox', { name: '选择 当前目录.md', exact: true }).check();
  await page.screenshot({ animations: 'disabled', path: join(screenshots, 'file-manager-selection.png') });
  const downloadPromise = page.waitForEvent('download');
  await manager.getByRole('button', { name: '下载', exact: true }).click();
  const downloaded = await downloadPromise;
  assert.equal(downloaded.suggestedFilename(), '当前目录.md');
  assert.match(await readFile(await downloaded.path(), 'utf8'), /青竹星河/);
  await expect(manager.getByRole('button', { name: '新建文件夹', exact: true })).toBeEnabled();
  await page.getByRole('checkbox', { name: '选择 当前目录.md', exact: true }).uncheck();
  await manager.getByRole('button', { name: '新建文件夹', exact: true }).click();
  await page.getByRole('textbox', { name: '文件名称' }).fill('文件管理测试');
  await page.getByRole('dialog').getByRole('button', { name: '确认', exact: true }).click();
  if (containerImage) {
    await expect(page.getByRole('dialog').getByRole('alert')).toBeVisible();
    await page.getByRole('dialog').getByRole('button', { name: '取消', exact: true }).click();
    await expect(page.getByRole('button', { name: '打开目录 文件管理测试', exact: true })).toHaveCount(0);
  } else {
    await page.getByRole('button', { name: '打开目录 文件管理测试', exact: true }).click();
    await manager.getByRole('button', { name: '新建文件', exact: true }).click();
    await page.getByRole('textbox', { name: '文件名称' }).fill('编辑.md');
    await page.getByRole('dialog').getByRole('button', { name: '确认', exact: true }).click();
    await page.getByRole('checkbox', { name: '选择 编辑.md', exact: true }).check();
    await fileAction(page, '编辑文本');
    await page.getByRole('textbox', { name: '原始文件内容' }).fill('FileManagementLive 原始文件编辑');
    await page.screenshot({ animations: 'disabled', path: join(screenshots, 'file-editor.png') });
    await page.getByRole('button', { name: '保存文件', exact: true }).click();
    await expect(page.getByRole('dialog')).toHaveCount(0);
    assert.equal(await readFile(join(folder, '研发', '文件管理测试', '编辑.md'), 'utf8'), 'FileManagementLive 原始文件编辑');
    await page.getByRole('checkbox', { name: '选择 编辑.md', exact: true }).check();
    await fileAction(page, '重命名');
    await page.getByRole('textbox', { name: '文件名称' }).fill('重命名.md');
    await page.getByRole('dialog').getByRole('button', { name: '确认', exact: true }).click();
    await page.getByRole('checkbox', { name: '选择 重命名.md', exact: true }).check();
    await fileAction(page, '创建副本');
    await page.getByRole('dialog').getByRole('button', { name: '确认', exact: true }).click();
    await expect(page.getByRole('checkbox', { name: '选择 重命名 副本.md', exact: true })).toBeVisible();
    assert.equal(await readFile(join(folder, '研发', '文件管理测试', '重命名 副本.md'), 'utf8'), 'FileManagementLive 原始文件编辑');
    await page.getByRole('checkbox', { name: '选择 重命名 副本.md', exact: true }).check();
    await page.getByRole('checkbox', { name: '选择 重命名.md', exact: true }).check();
    await fileAction(page, '批量重命名');
    await page.getByRole('textbox', { name: '新名称 重命名 副本.md', exact: true }).fill('批量改名.md');
    await page.getByRole('dialog').getByRole('button', { name: '确认', exact: true }).click();
    await expect(page.getByRole('checkbox', { name: '选择 批量改名.md', exact: true })).toBeVisible();
    await page.getByRole('checkbox', { name: '选择 批量改名.md', exact: true }).check();
    await page.getByRole('checkbox', { name: '选择 重命名.md', exact: true }).check();
    await fileAction(page, '压缩为 ZIP');
    await page.getByRole('textbox', { name: '文件名称' }).fill('归档.zip');
    await page.getByRole('dialog').getByRole('button', { name: '确认', exact: true }).click();
    await page.getByRole('checkbox', { name: '选择 归档.zip', exact: true }).check();
    await fileAction(page, '解压 ZIP');
    await page.getByRole('textbox', { name: '文件名称' }).fill('展开');
    await page.getByRole('dialog').getByRole('button', { name: '确认', exact: true }).click();
    await expect(page.getByRole('button', { name: '打开目录 展开', exact: true })).toBeVisible();
    assert.equal(await readFile(join(folder, '研发', '文件管理测试', '展开', '批量改名.md'), 'utf8'), 'FileManagementLive 原始文件编辑');
    await page.getByRole('checkbox', { name: '选择 归档.zip', exact: true }).check();
    await fileAction(page, '移入回收站');
    await page.getByRole('button', { name: '确认移入回收站', exact: true }).click();
    await expect(page.getByRole('checkbox', { name: '选择 归档.zip', exact: true })).toHaveCount(0);
    await manager.getByRole('button', { name: '回收站', exact: true }).click();
    const recycleBin = page.getByRole('dialog', { name: '回收站', exact: true });
    await recycleBin.getByRole('checkbox', { name: '选择已删除项 研发/文件管理测试/归档.zip', exact: true }).check();
    await recycleBin.getByRole('button', { name: '恢复到原位置', exact: true }).click();
    await expect(recycleBin).toContainText('回收站为空。');
    await recycleBin.getByRole('button', { name: '关闭', exact: true }).last().click();
    await expect(page.getByRole('checkbox', { name: '选择 归档.zip', exact: true })).toBeVisible();
    await page.getByRole('checkbox', { name: '选择 归档.zip', exact: true }).check();
    await fileAction(page, '移入回收站');
    await page.getByRole('button', { name: '确认移入回收站', exact: true }).click();
    await manager.getByRole('button', { name: '回收站', exact: true }).click();
    await recycleBin.getByRole('checkbox', { name: '选择已删除项 研发/文件管理测试/归档.zip', exact: true }).check();
    page.once('dialog', (dialog) => dialog.accept());
    await recycleBin.getByRole('button', { name: '永久清除', exact: true }).click();
    await expect(recycleBin).toContainText('回收站为空。');
    await recycleBin.getByRole('button', { name: '关闭', exact: true }).last().click();
    await page.getByRole('checkbox', { name: '选择 重命名.md', exact: true }).check();
    await fileAction(page, '属性与权限');
    const properties = page.getByRole('dialog', { name: '文件属性与权限', exact: true });
    page.once('dialog', (dialog) => dialog.accept());
    await properties.getByRole('button', { name: '设为只读', exact: true }).click();
    await expect(properties.getByRole('button', { name: '取消只读', exact: true })).toBeVisible();
    page.once('dialog', (dialog) => dialog.accept());
    await properties.getByRole('button', { name: '取消只读', exact: true }).click();
    await expect(properties.getByRole('button', { name: '设为只读', exact: true })).toBeVisible();
    await properties.getByRole('button', { name: '关闭', exact: true }).last().click();
    await fileAction(page, '创建链接');
    const link = page.getByRole('dialog', { name: '创建链接', exact: true });
    await link.getByRole('textbox', { name: '文件名称', exact: true }).fill('硬链接.md');
    await link.getByRole('textbox', { name: /链接目标/ }).fill('研发/文件管理测试/重命名.md');
    await link.getByRole('combobox', { name: '链接类型', exact: true }).selectOption('hard');
    await link.getByRole('button', { name: '确认', exact: true }).click();
    await expect(page.getByRole('checkbox', { name: '选择 硬链接.md', exact: true })).toBeVisible();
    assert.equal(await readFile(join(folder, '研发', '文件管理测试', '硬链接.md'), 'utf8'), 'FileManagementLive 原始文件编辑');
    await page.getByLabel('选择上传文件', { exact: true }).setInputFiles({
      name: '二进制.bin', mimeType: 'application/octet-stream', buffer: Buffer.from([0, 1, 255, 12]),
    });
    await expect(page.getByRole('checkbox', { name: '选择 二进制.bin', exact: true })).toBeVisible();
    assert.deepEqual(await readFile(join(folder, '研发', '文件管理测试', '二进制.bin')), Buffer.from([0, 1, 255, 12]));
    const uploadFolder = join(temporary, '上传资料');
    await mkdir(join(uploadFolder, '子目录'), { recursive: true });
    await writeFile(join(uploadFolder, '子目录', '说明.txt'), '真实文件夹上传内容');
    await page.getByLabel('选择上传文件夹', { exact: true }).setInputFiles(uploadFolder);
    await expect(page.getByRole('button', { name: '打开目录 上传资料', exact: true })).toBeVisible();
    assert.equal(await readFile(join(folder, '研发', '文件管理测试', '上传资料', '子目录', '说明.txt'), 'utf8'), '真实文件夹上传内容');
    const externalFiles = await page.evaluateHandle(() => {
      const data = new DataTransfer();
      data.items.add(new File([new Uint8Array([0, 42, 255])], '拖曳.bin'));
      return data;
    });
    await page.locator('.explorer-list').dispatchEvent('drop', { dataTransfer: externalFiles });
    await externalFiles.dispose();
    await expect(page.getByRole('checkbox', { name: '选择 拖曳.bin', exact: true })).toBeVisible();
    const draggedRow = page.locator('[data-file-path]').filter({ has: page.getByRole('checkbox', { name: '选择 拖曳.bin', exact: true }) });
    const destinationRow = page.locator('[data-file-path]').filter({ has: page.getByRole('checkbox', { name: '选择 上传资料', exact: true }) });
    await draggedRow.dragTo(destinationRow);
    await expect(page.getByRole('checkbox', { name: '选择 拖曳.bin', exact: true })).toHaveCount(0);
    assert.deepEqual(await readFile(join(folder, '研发', '文件管理测试', '上传资料', '拖曳.bin')), Buffer.from([0, 42, 255]));
    await expect(manager.getByRole('button', { name: '新建文件夹', exact: true })).toBeEnabled();
    await destinationRow.click({ button: 'right' });
    await page.screenshot({ animations: 'disabled', path: join(screenshots, 'file-manager-folder-menu.png') });
    const folderDownload = page.waitForEvent('download');
    await page.getByRole('menuitem', { name: '下载文件夹（ZIP）', exact: true }).click();
    const downloadedFolder = await folderDownload;
    assert.equal(downloadedFolder.suggestedFilename(), '上传资料.zip');
    await runCommand('python', ['-c', 'import sys,zipfile; z=zipfile.ZipFile(sys.argv[1]); assert z.read("上传资料/拖曳.bin")==bytes([0,42,255]); assert z.read("上传资料/子目录/说明.txt").decode("utf-8")=="真实文件夹上传内容"', await downloadedFolder.path()]);
    await expect(manager.getByRole('button', { name: '新建文件夹', exact: true })).toBeEnabled();
    await page.getByRole('checkbox', { name: '选择 上传资料', exact: true }).uncheck();
    await page.getByRole('checkbox', { name: '选择 二进制.bin', exact: true }).check();
    await fileAction(page, '剪切');
    await page.getByRole('button', { name: '上一级', exact: true }).click();
    await page.getByRole('button', { name: '打开目录 归档', exact: true }).click();
    await manager.getByRole('button', { name: '粘贴 1 项', exact: true }).click();
    await expect(page.getByRole('checkbox', { name: '选择 二进制.bin', exact: true })).toBeVisible();
    await page.getByRole('checkbox', { name: '选择 二进制.bin', exact: true }).check();
    await fileAction(page, '删除');
    await page.getByRole('button', { name: '确认永久删除', exact: true }).click();
    await expect(page.getByRole('checkbox', { name: '选择 二进制.bin', exact: true })).toHaveCount(0);
    await page.getByRole('button', { name: '上一级', exact: true }).click();
    await page.getByRole('checkbox', { name: '选择 文件管理测试', exact: true }).check();
    await fileAction(page, '删除');
    await page.getByRole('button', { name: '确认永久删除', exact: true }).click();
    await expect(page.getByRole('button', { name: '打开目录 文件管理测试', exact: true })).toHaveCount(0);
    await eventually(async () => (await api('/status')).documents === documentCount);
  }
  await page.getByRole('button', { name: '在此目录搜索', exact: true }).click();
  await expect(page.getByRole('checkbox', { name: '包含子目录', exact: true })).not.toBeChecked();
  await page.getByRole('textbox', { name: '搜索内容' }).fill('青竹星河');
  for (const name of ['经典搜索', '向量检索', '混合检索']) {
    await page.getByRole('button', { name, exact: true }).click();
    await page.getByRole('button', { name: '搜索', exact: true }).click();
    await expect(page.getByRole('heading', { name: '当前目录.md', exact: true })).toBeVisible();
    await expect(page.getByRole('heading', { name: '子目录.md', exact: true })).toHaveCount(0);
    await expect(page.getByRole('heading', { name: '相邻目录.md', exact: true })).toHaveCount(0);
  }
  await page.getByRole('checkbox', { name: '包含子目录', exact: true }).check();
  await page.getByRole('button', { name: '搜索', exact: true }).click();
  await expect(page.getByRole('heading', { name: '子目录.md', exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: '相邻目录.md', exact: true })).toHaveCount(0);
  await page.getByRole('button', { name: '浏览目录', exact: true }).click();
  await page.getByRole('button', { name: '在此目录对话', exact: true }).click();
  await page.getByRole('textbox', { name: '向资料库提问' }).fill('青竹星河的当前目录方案是什么？');
  const scopedRequest = page.waitForRequest(
    (request) => request.url().endsWith('/api/chat') && request.method() === 'POST',
  );
  await page.getByRole('button', { name: '发送问题' }).click();
  assert.equal((await scopedRequest).postDataJSON().directory.path, '研发');
  await expect(
    page.getByText('资料库支持三种检索方式，可根据问题选择。', { exact: false }),
  ).toBeVisible();
  await expect(page.getByRole('button', { name: '停止生成' })).toHaveCount(0);
  const scopedConversation = await eventually(async () => {
    const conversations = await api('/conversations');
    const conversation =
      conversations.length && (await api(`/conversations/${conversations[0].id}`));
    return conversation?.messages.at(-1)?.role === 'assistant' ? conversation : undefined;
  });
  assert.equal(scopedConversation.directory.path, '研发');
  assert.equal(scopedConversation.directory.recursive, false);
  assert.equal(scopedConversation.messages.at(-1).sources.length, 1);
  assert.equal(scopedConversation.messages.at(-1).sources[0].title, '当前目录.md');
  await page.getByRole('button', { name: '清除目录范围', exact: true }).click();
  await page.getByRole('button', { name: /^新建对话/ }).click();
  await page.getByRole('navigation').getByRole('button', { name: '搜索文件', exact: true }).click();
  await page.getByRole('button', { name: '清除目录范围', exact: true }).click();
  await page.getByRole('textbox', { name: '搜索内容' }).fill('中文全文检索');
  for (const name of ['经典搜索', '向量检索', '混合检索']) {
    await page.getByRole('button', { name, exact: true }).click();
    await page.getByRole('button', { name: '搜索', exact: true }).click();
    await expect(page.getByRole('heading', { name: '检索方案.md' })).toBeVisible();
  }
  await page.screenshot({ animations: 'disabled', path: join(screenshots, 'search.png'), fullPage: true });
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
  await page.screenshot({ animations: 'disabled', path: join(screenshots, 'conversation.png'), fullPage: true });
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
  await page.screenshot({ animations: 'disabled', path: join(screenshots, 'models-dark.png'), fullPage: true });
  const mobile = await browser.newPage({
    viewport: { width: 390, height: 844 },
    isMobile: true,
    deviceScaleFactor: 1,
    locale: 'zh-CN',
  });
  if (accessToken) {
    await mobile.addInitScript((token) => {
      sessionStorage.setItem('document-indexer-token', token);
    }, accessToken);
  }
  await mobile.goto(url);
  await expect(mobile.getByRole('textbox', { name: '向资料库提问' })).toBeVisible();
  assert.equal(
    await mobile.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth),
    true,
  );
  await mobile.screenshot({ animations: 'disabled', path: join(screenshots, 'mobile.png'), fullPage: true });
  await mobile.getByRole('button', { name: '打开导航' }).click();
  await mobile.getByRole('navigation').getByRole('button', { name: '资料库', exact: true }).click();
  await mobile.getByRole('button', { name: '浏览目录 项目资料', exact: true }).click();
  await mobile.getByRole('button', { name: '打开目录 研发', exact: true }).click();
  await mobile.getByRole('checkbox', { name: '选择 当前目录.md', exact: true }).check();
  await mobile.getByRole('region', { name: '文件管理', exact: true }).scrollIntoViewIfNeeded();
  await mobile.screenshot({ animations: 'disabled', path: join(screenshots, 'file-manager-mobile.png') });
  await fileAction(mobile, '编辑文本');
  await expect(mobile.getByRole('textbox', { name: '原始文件内容' })).toBeVisible();
  await mobile.screenshot({ animations: 'disabled', path: join(screenshots, 'file-editor-mobile.png') });
  await mobile.getByRole('dialog').getByRole('button', { name: '取消', exact: true }).click();
  await mobile.setViewportSize({ width: 320, height: 568 });
  await mobile.getByRole('button', { name: '打开导航' }).click();
  await mobile.getByRole('navigation').getByRole('button', { name: '模型与设置', exact: true }).click();
  await mobile.getByRole('tab', { name: '索引与监听', exact: true }).click();
  await mobile.getByRole('switch', { name: '全局文件监听', exact: true }).scrollIntoViewIfNeeded();
  await mobile.screenshot({ animations: 'disabled', path: join(screenshots, 'settings-narrow.png') });
  await mobile.getByRole('switch', { name: '启用 OCR', exact: true }).scrollIntoViewIfNeeded();
  await mobile.screenshot({ animations: 'disabled', path: join(screenshots, 'ocr-settings-narrow.png') });
  await mobile.getByRole('tab', { name: '文件恢复', exact: true }).click();
  await expect(mobile.getByText('没有可下载的恢复备份。', { exact: true })).toBeVisible();
  await mobile.screenshot({ animations: 'disabled', path: join(screenshots, 'recovery-narrow.png') });
  assert.equal(await mobile.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true);
  await mobile.close();

  const reasoningConversations = [];
  await page.getByRole('navigation').getByRole('button', { name: '文件对话', exact: true }).click();
  for (const modelId of ['reasoning-chat', 'reasoning-responses']) {
    for (const effort of ['none', 'low', 'high', 'xhigh']) {
      await page.getByRole('button', { name: /^新建对话/ }).click();
      await page.getByLabel('对话模型').selectOption(modelId);
      await page.getByLabel('思考强度', { exact: true }).selectOption(effort);
      const question = '思考强度验证 ' + modelId + ' ' + effort;
      await page.getByRole('textbox', { name: '向资料库提问' }).fill(question);
      await page.getByRole('button', { name: '发送问题' }).click();
      await expect(page.locator('.message-assistant .markdown')).toHaveText('正式检索回答。');
      await expect(page.getByRole('button', { name: '停止生成' })).toHaveCount(0);
      const reasoning = page.locator('.message-assistant details.reasoning');
      if (effort === 'none') {
        await expect(reasoning).toHaveCount(0);
      } else {
        await expect(reasoning).toBeVisible();
        await expect(reasoning.locator('p')).not.toBeVisible();
        await reasoning.locator('summary').click();
        await expect(reasoning.locator('p')).toHaveText('检索范围已核对。');
        if (effort === 'high') await page.screenshot({
          animations: 'disabled', path: join(screenshots, modelId + '-expanded.png'),
        });
      }
      const request = reasoningRequests.at(-1);
      assert.equal(request.path, '/' + modelId);
      assert.equal(modelId === 'reasoning-responses' ? request.body.reasoning.effort : request.body.reasoning_effort, effort);
      if (modelId === 'reasoning-responses' && effort !== 'none') assert.equal(request.body.reasoning.summary, 'auto');
      const conversation = await eventually(async () => {
        const item = (await api('/conversations')).find((item) => item.title === question);
        if (!item) return undefined;
        const conversation = await api('/conversations/' + item.id);
        return conversation.messages.at(-1)?.role === 'assistant' ? conversation : undefined;
      });
      assert.equal(conversation.messages.at(-1).content, '正式检索回答。');
      assert.equal(conversation.messages.at(-1).reasoning, effort === 'none' ? '' : '检索范围已核对。');
      assert.equal(conversation.messages.at(-1).interrupted, false);
      reasoningConversations.push(conversation);
    }
    const result = await api('/providers/test', { id: modelId, parameters: { reasoning_effort: 'high' } });
    assert.equal(result.details.details.content, '正式检索回答。');
    assert.equal(result.details.details.reasoning, '检索范围已核对。');
    const vision = await api('/providers/test', { id: modelId, vision: true, parameters: { reasoning_effort: 'high' } });
    assert.equal(vision.description, '正式检索回答。');
    assert.equal(vision.reasoning, '检索范围已核对。');
  }

  assert.deepEqual(pageErrors, []);
  const beforeRestart = await eventually(async () => {
    const status = await api('/status');
    return status.embedded_chunks === documentCount ? status : undefined;
  });
  const savedConversations = await api('/conversations');
  await stopBackend();
  url = await startBackend();
  await eventually(async () => {
    const status = await api('/status');
    return (
      status.documents === beforeRestart.documents &&
      status.embedded_chunks === beforeRestart.embedded_chunks
    );
  });
  assert.equal((await api('/config')).default_llm_id, 'chat');
  for (const conversation of reasoningConversations) {
    const restored = await api('/conversations/' + conversation.id);
    assert.deepEqual(restored.messages, conversation.messages);
  }
  assert.deepEqual(
    (await api('/conversations')).map((conversation) => conversation.id),
    savedConversations.map((conversation) => conversation.id),
  );
  assert.equal(
    (await api('/search', { query: '银杏山谷', mode: 'keyword', top_k: 5 })).results.length,
    1,
  );
  assert.ok(
    (await api('/search', { query: '中文全文检索', mode: 'vector', top_k: 5 })).results.length > 0,
  );
  await openApplication();
  await page.getByRole('button', { name: scopedConversation.title, exact: true }).click();
  await expect(page.getByRole('region', { name: '目录检索范围' })).toContainText('研发');
  await expect(page.getByRole('checkbox', { name: '包含子目录', exact: true })).not.toBeChecked();
  const officeRoot = await api('/roots', { path: containerImage ? '/office-documents' : officeFolder, name: 'Office 文档测试', watch: false });
  await eventually(async () => (await api('/roots')).find((root) => root.id === officeRoot.id)?.file_count === officeFixtures.length + 1);
  await page.getByRole('navigation').getByRole('button', { name: '资料库', exact: true }).click();
  await page.getByRole('button', { name: '浏览目录 Office 文档测试', exact: true }).click();
  const previewCapabilities = await api('/preview/capabilities');
  assert.equal(previewCapabilities.office_layout, !!process.env.DOCUMENT_INDEXER_OFFICE_RENDERER, 'Configured renderer availability');
  for (const name of officeFixtures) {
    console.log('Previewing Office fixture:', name);
    const responsePromise = page.waitForResponse((response) => {
      const path = new URL(response.url());
      return path.pathname.endsWith('/office') && path.searchParams.get('path') === name;
    }, { timeout: 30000 });
    await page.getByRole('button', { name: '查看文档 ' + name, exact: true }).click();
    const viewer = page.getByRole('dialog', { name: 'Office 文档预览', exact: true });
    await expect(viewer).toBeVisible();
    try {
      const response = await responsePromise;
      assert.equal(response.ok(), true, name + ': ' + (await response.text()));
      await expect(viewer.getByRole('alert')).toHaveCount(0);
      const surface = name.includes('.doc') ? viewer.locator('.office-word-paper')
        : name.includes('.xls') ? viewer.getByRole('table', { name: '工作表单元格' })
          : viewer.locator('.office-slide-paper');
      await expect(surface).toBeVisible({ timeout: 30000 });
    } catch (error) {
      await page.screenshot({ animations: 'disabled', path: join(screenshots, 'office-error-' + name + '.png'), fullPage: true }).catch(() => {});
      console.error('Office preview failed:', name, await viewer.innerText().catch(() => ''), logs);
      throw error;
    }
    if (name.includes('.doc')) {
      await expect(viewer.locator('.office-word-paper')).toBeVisible();
      if (name === 'sample.docx') await expect(viewer.locator('.office-word-flow')).toContainText('中文文档');
    } else if (name.includes('.xls')) {
      await expect(viewer.getByRole('table', { name: '工作表单元格' })).toBeVisible();
      if (name === 'sample.xlsx') {
        await expect(viewer.getByRole('navigation', { name: '工作表列表' })).toContainText('中文工作表');
        await viewer.getByRole('navigation', { name: '工作表列表' }).getByRole('button', { name: '第二张表', exact: true }).click();
        await expect(viewer.getByRole('combobox', { name: '选择工作表' })).toHaveValue('1');
        await expect(viewer.getByRole('button', { name: '格式视图' })).toBeEnabled();
        await viewer.getByRole('button', { name: '格式视图' }).click();
        await expect(viewer.locator('.office-formatted-sheet')).toBeVisible();
      }
    } else {
      await expect(viewer.locator('.office-slide-paper')).toBeVisible();
      if (name === 'sample.pptx') {
        await expect(viewer.locator('.office-slide-paper')).toContainText('中文 & 检索');
        await viewer.getByRole('button', { name: '下一张幻灯片' }).click();
        await expect(viewer.getByLabel('幻灯片页码')).toContainText('2 /');
      }
    }
    await page.screenshot({ animations: 'disabled', path: join(screenshots, 'office-' + name + '.png'), fullPage: true });
    if (previewCapabilities.office_layout) {
      console.log('Rendering Office layout:', name);
      await viewer.getByRole('button', { name: '版式预览', exact: true }).click();
      try {
        await expect(viewer.locator('.layout-canvas')).toBeVisible({ timeout: 120000 });
        await expect(viewer.getByRole('alert')).toHaveCount(0);
      } catch (error) {
        console.error('Office layout failed:', name, await viewer.innerText().catch(() => ''), logs);
        await page.screenshot({ animations: 'disabled', path: join(screenshots, 'layout-error-' + name + '.png'), fullPage: true }).catch(() => {});
        throw error;
      }
      await page.screenshot({ animations: 'disabled', path: join(screenshots, 'layout-' + name + '.png'), fullPage: true });
      await viewer.getByRole('button', { name: '结构化预览', exact: true }).click();
    }
    await expect(viewer.getByRole('alert')).toHaveCount(0);
    await viewer.getByRole('button', { name: '索引正文', exact: true }).click();
    const text = page.getByRole('complementary', { name: '文档查看', exact: true });
    await expect(text.locator('.document-content pre')).not.toBeEmpty();
    await text.getByRole('button', { name: '关闭文档查看', exact: true }).click();
  }
  for (const name of ['sample.pdf', 'image-only.pdf']) {
    console.log('Previewing PDF fixture:', name);
    await page.getByRole('button', { name: '查看文档 ' + name, exact: true }).click();
    const viewer = page.getByRole('dialog', { name: 'PDF 文档预览', exact: true });
    await expect(viewer.locator('.layout-canvas')).toBeVisible({ timeout: 30000 });
    if (name === 'sample.pdf') {
      await expect(viewer.locator('.layout-text-layer')).toContainText('DocumentIndexer PDF extraction');
      await expect(viewer.getByLabel('PDF 总页数')).toContainText('/ 3');
      await viewer.getByRole('button', { name: '下一 PDF 页', exact: true }).click();
      await expect(viewer.locator('.layout-page')).toHaveAttribute('data-page', '2');
      const exported = page.waitForEvent('download');
      const issued = page.waitForResponse((response) => response.request().method() === 'POST' && new URL(response.url()).pathname.endsWith('/download-ticket'));
      await viewer.getByRole('button', { name: '下载预览 PDF', exact: true }).click();
      const ticketResponse = await issued;
      assert.equal(ticketResponse.ok(), true, await ticketResponse.text());
      const credential = await ticketResponse.json();
      const pdf = await exported;
      const reused = await fetch(url + '/api/downloads/' + credential.id);
      assert.equal(reused.status, 410, 'A completed PDF download credential cannot be reused');
      assert.equal(pdf.suggestedFilename(), 'sample.pdf');
      assert.deepEqual(await readFile(await pdf.path()), await readFile(join(officeFolder, name)));
    }
    await page.screenshot({ animations: 'disabled', path: join(screenshots, 'preview-' + name + '.png'), fullPage: true });
    await viewer.getByRole('button', { name: '关闭 PDF 预览', exact: true }).click();
  }
  const ocrCapabilities = await api('/ocr/capabilities');
  const ocrAvailable = ocrCapabilities.image_ocr && ocrCapabilities.pdf_ocr;
  if (process.env.DOCUMENT_INDEXER_TEST_OCR) assert.equal(ocrAvailable, true, 'OCR engines must be available');
  if (ocrAvailable) {
    let next = await api('/config');
    next.indexing.ocr = {
      enabled: true,
      languages: ocrCapabilities.languages.includes('chi_sim') ? 'chi_sim+eng' : 'eng',
      max_pages: 10,
      pdf_all_pages: false,
    };
    next = await api('/config', next, 'PUT');
    const ocrRoot = await api('/roots', { path: containerImage ? '/ocr-documents' : ocrFolder, name: 'OCR 文档测试', watch: false });
    await eventually(async () => (await api('/roots')).find((root) => root.id === ocrRoot.id)?.file_count === 2, 120000);
    const query = { query: 'ALPHA', mode: 'keyword', root_ids: [ocrRoot.id], top_k: 10 };
    await eventually(async () => (await api('/search', query)).results.length === 2, 120000);
    next.indexing.ocr.enabled = false;
    await api('/config', next, 'PUT');
    await eventually(async () => (await api('/roots')).find((root) => root.id === ocrRoot.id)?.file_count === 1, 120000);
    await eventually(async () => (await api('/search', query)).results.length === 0, 120000);
    const original = { ...query, query: 'Original PDF text page' };
    assert.equal((await api('/search', original)).results.length, 1);
  }
  let visionConfig = await api('/config');
  visionConfig.indexing.vision = { model_id: 'vision', max_images: 1 };
  visionConfig = await api('/config', visionConfig, 'PUT');
  const visionRoots = await api('/roots');
  let visionRoot = visionRoots.find((root) => root.name === 'OCR 文档测试');
  if (!visionRoot) {
    visionRoot = await api('/roots', { path: containerImage ? '/ocr-documents' : ocrFolder, name: '视觉文档测试', watch: false });
  }
  const visualQuery = { query: '示例图形', mode: 'keyword', root_ids: [visionRoot.id], top_k: 10 };
  const visualHit = await eventually(async () => (await api('/search', visualQuery)).results.find((hit) => hit.extension === 'png' && hit.visual_source === '原始图片'), 120000);
  const imageResponse = await fetch(url + '/api/documents/' + visualHit.document_id + '/image', { headers: { Authorization: 'Bearer ' + accessToken } });
  assert.equal(imageResponse.ok, true);
  assert.deepEqual(Buffer.from(await imageResponse.arrayBuffer()), await readFile(join(ocrFolder, 'ocr-sample.png')));
  await eventually(async () => (await api('/search', { ...visualQuery, mode: 'vector' })).results.some((hit) => hit.document_id === visualHit.document_id), 120000);
  visionConfig.indexing.vision.model_id = null;
  await api('/config', visionConfig, 'PUT');
  await eventually(async () => !(await api('/search', visualQuery)).results.some((hit) => hit.visual_source), 120000);
  assert.deepEqual(pageErrors, []);
  console.log(
    JSON.stringify(
      {
        ok: true,
        runtime: containerImage ? 'container' : 'native',
        checks: [
          'embedded UI',
          'authenticated browser connection',
          'directory creation',
          'directory browsing and document viewer',
          'Office 97-2003 DOC/XLS/PPT and modern DOCX/XLSX/PPTX original previews',
          'original PDF and image-only PDF previews, byte-exact PDF export',
          'vision model connection, image indexing, vector search, original image retrieval and index removal',
          ...(ocrAvailable ? ['real image and mixed PDF OCR, search and disabling OCR'] : []),
          ...(previewCapabilities.office_layout ? ['LibreOffice layout rendering of all six Office fixtures'] : []),
          ...(containerImage ? ['file download and read-only mutation rejection'] : ['create, edit, rename, upload, copy, move, download and delete original files', 'batch rename, ZIP operations, recycle and restore, readonly permissions and hard links']),
          'current-directory search in all three modes',
          'recursive directory scope and sibling exclusion',
          'directory-scoped RAG and saved conversation scope',
          'Chinese keyword search',
          'vector search',
          'hybrid search',
          'RAG streaming and citations',
          'Chat Completions and Responses reasoning efforts, separated output, connection and vision tests',
          'upstream cancellation and saved partial reply',
          'native file change',
          'dark theme',
          'mobile layout',
          'restart with persisted configuration, conversations, documents and vectors',
          ...(containerImage ? ['read-only document mount'] : []),
        ],
        screenshots,
      },
      null,
      2,
    ),
  );
} finally {
  if (browser) await browser.close();
  await stopBackend();
  if (containerImage) {
    await runCommand('docker', ['volume', 'rm', '--force', volumeName], { timeout: 15000 }).catch(
      () => {},
    );
  }
  provider.closeAllConnections();
  await new Promise((done) => provider.close(done));
  await rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
