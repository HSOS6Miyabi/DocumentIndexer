import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { emptyConfig, type DirectoryEntry } from '../src/types';
import { FILE_DRAG_TYPE } from '../src/fileTransfers';

const root = { id: 'files', name: '研究资料', path: '/documents/research', watch: false, status: 'ready', last_scan: null, file_count: 4, error: null };
const other = { ...root, id: 'other', name: '归档资料', path: '/documents/archive' };
const report = (path: string, error: string | null = null) => ({ items: [{ path, error }], index_errors: [] });
function entry(path: string, kind: 'directory' | 'file' = 'file'): DirectoryEntry {
  const name = path.split('/').at(-1)!;
  return { path, name, kind, absolute_path: root.path + '/' + path, size: kind === 'file' ? 1024 : null,
    extension: kind === 'file' ? name.split('.').at(-1)! : '', modified_at: '2026-11-30T10:00:00Z', document_id: null };
}
async function setup(page: Page, thumbnails = false) {
  const entries = new Map([
    ['项目', entry('项目', 'directory')], ['项目/空目录', entry('项目/空目录', 'directory')],
    ['项目/已存在.txt', entry('项目/已存在.txt')], ['方案.txt', entry('方案.txt')], ['预算.csv', entry('预算.csv')],
    ['这是包含中文和 English 的较长文件名称用于检查窄屏可读性.txt', entry('这是包含中文和 English 的较长文件名称用于检查窄屏可读性.txt')],
  ]);
  if (thumbnails) {
    entries.set('云端.png', entry('云端.png'));
    entries.set('本地.png', entry('本地.png'));
    entries.set('原始图片.png', entry('原始图片.png'));
    entries.set('损坏云端.png', entry('损坏云端.png'));
    entries.set('本地.pdf', entry('本地.pdf'));
  }
  const operations: Record<string, unknown>[] = [];
  const uploads: { path: string; content: Buffer | null }[] = [];
  const downloads: string[][] = [];
  let hold: Promise<void> | null = null;
  let failUpload = '';
  await page.route('**/api/**', async (route) => {
    const request = route.request(), url = new URL(request.url()), path = url.pathname;
    if (path.startsWith('/api/downloads/')) return route.continue();
    if (path === '/api/config') return route.fulfill({ json: emptyConfig });
    if (path === '/api/status') return route.fulfill({ json: { version: 'test', documents: 4, chunks: 4, embedded_chunks: 0, roots: 2, watcher_running: false, queue_depth: 0, indexing: false, last_error: null } });
    if (path === '/api/roots') return route.fulfill({ json: [root, other] });
    if (path === '/api/conversations' || path === '/api/jobs') return route.fulfill({ json: [] });
    if (path === '/api/recovery') return route.fulfill({ json: { entries: [], unreadable: 0 } });
    if (path === '/api/ocr/capabilities') return route.fulfill({ json: { image_ocr: false, pdf_ocr: false, languages: [], error: null } });
    if (thumbnails && path.endsWith('/thumbnail-pdf')) {
      const pdf = await readFile(join(process.cwd(), '..', 'backend', 'test-data', 'sample.pdf'));
      return route.fulfill({ contentType: 'application/pdf', body: pdf });
    }
    if (thumbnails && (path.endsWith('/thumbnail') || path.endsWith('/image'))) {
      const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAIAAAB7QOjdAAAAD0lEQVR4nGP4z8DA8J8BAAf/Af8Bf4mnAAAAAElFTkSuQmCC', 'base64');
      const name = url.searchParams.get('path');
      if (name === '云端.png' && path.endsWith('/thumbnail')) {
        return route.fulfill({ contentType: 'image/png', body: png, headers: { 'x-thumbnail-source': 'cloud' } });
      }
      if (name === '损坏云端.png' && !url.searchParams.has('local_only') && path.endsWith('/thumbnail')) {
        return route.fulfill({ contentType: 'image/png', body: 'invalid image', headers: { 'x-thumbnail-source': 'cloud' } });
      }
      if ((name === '本地.png' || name === '损坏云端.png') && url.searchParams.get('local_only') === 'true') {
        return route.fulfill({ contentType: 'image/png', body: png, headers: { 'x-thumbnail-source': 'local' } });
      }
      if (name === '原始图片.png' && path.endsWith('/image')) {
        return route.fulfill({ contentType: 'image/png', body: png });
      }
      return route.fulfill({ status: 503, json: { error: 'unavailable' } });
    }
    if (path.endsWith('/entries')) {
      const current = url.searchParams.get('path') || '';
      const values = path.includes('/other/') ? [] : [...entries.values()].filter((item) => item.path.split('/').slice(0, -1).join('/') === current);
      return route.fulfill({ json: { root_id: path.includes('/other/') ? 'other' : root.id, path: current,
        parent: current ? current.split('/').slice(0, -1).join('/') : null, entries: values, total: values.length, offset: 0, next_offset: null } });
    }
    if (path.endsWith('/operations')) {
      const body = request.postDataJSON();
      operations.push(body);
      if (body.action === 'create') {
        const target = [body.directory, body.name].filter(Boolean).join('/');
        if (!entries.has(target)) entries.set(target, entry(target, body.folder ? 'directory' : 'file'));
        return route.fulfill({ json: report(target) });
      }
      if (body.action === 'transfer') {
        const results = body.paths.map((source: string) => {
          const target = [body.directory, source.split('/').at(-1)].filter(Boolean).join('/');
          if (entries.has(target) && body.destination_root === root.id) return { path: source, error: '目标已存在' };
          if (body.move_files) entries.delete(source);
          if (body.destination_root === root.id) entries.set(target, entry(target));
          return { path: source, error: null };
        });
        return route.fulfill({ json: { items: results, index_errors: [] } });
      }
      return route.fulfill({ json: report(body.path || body.paths?.[0] || body.name) });
    }
    if (path.endsWith('/file') && request.method() === 'PUT') {
      const target = url.searchParams.get('path') || '';
      uploads.push({ path: target, content: request.postDataBuffer() });
      if (hold) await hold;
      if (target === failUpload) return route.fulfill({ json: report(target, '目标已存在，未覆盖原文件') });
      entries.set(target, entry(target));
      return route.fulfill({ json: report(target) });
    }
    if (path.endsWith('/download-ticket')) {
      downloads.push(request.postDataJSON().paths);
      return route.fulfill({ json: { id: '12345678-1234-4234-8234-123456789ab1' } });
    }
    return route.fulfill({ status: 404, json: { error: path } });
  });
  await page.goto('/');
  await navigate(page, '资料库');
  await page.getByRole('button', { name: '浏览目录 研究资料', exact: true }).click();
  await expect(page.getByRole('button', { name: '打开目录 项目', exact: true })).toBeVisible();
  return { entries, operations, uploads, downloads, fail: (path: string) => { failUpload = path; },
    hold: () => { let release!: () => void; hold = new Promise<void>((resolve) => { release = () => { hold = null; resolve(); }; }); return release; } };
}
async function navigate(page: Page, name: string) {
  const toggle = page.getByRole('button', { name: '打开导航' });
  if (await toggle.isVisible()) await toggle.click();
  await page.getByRole('navigation', { name: '主导航' }).getByRole('button', { name, exact: true }).click();
}
function row(page: Page, path: string) { return page.locator('[data-file-path]').filter({ has: page.getByRole('checkbox', { name: '选择 ' + path.split('/').at(-1), exact: true }) }); }
async function menu(page: Page, path?: string) {
  await page.getByRole('button', { name: path ? '文件操作 ' + path.split('/').at(-1) : '当前目录操作', exact: true }).click();
  return page.getByRole('menu', { name: '文件操作', exact: true });
}
async function shot(page: Page, info: TestInfo, name: string) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(page.viewportSize()!.width);
  await page.screenshot({ path: info.outputPath(name + '.png'), fullPage: true, animations: 'disabled' });
}
async function internalDrag(page: Page, source: string, destination: string, info?: TestInfo) {
  const data = await page.evaluateHandle(() => new DataTransfer());
  await row(page, source).dispatchEvent('dragstart', { dataTransfer: data });
  const target = page.locator('[data-drop-directory]').filter({ has: page.getByRole('button', { name: '打开目录 ' + destination.split('/').at(-1), exact: true }) });
  await target.dispatchEvent('dragover', { dataTransfer: data });
  if (info) await shot(page, info, 'drag-target');
  await target.dispatchEvent('drop', { dataTransfer: data });
  await data.dispose();
}

test('file and directory menus preserve selection and support keyboard navigation', async ({ page }, info) => {
  await setup(page);
  await page.getByRole('checkbox', { name: '选择 方案.txt', exact: true }).check();
  await page.getByRole('checkbox', { name: '选择 预算.csv', exact: true }).check();
  await row(page, '预算.csv').click({ button: 'right' });
  const context = page.getByRole('menu');
  await expect(context).toContainText('已选择 2 项');
  await expect(context.getByRole('menuitem', { name: '移动到…', exact: true })).toBeVisible();
  await expect(page.getByRole('checkbox', { name: '选择 方案.txt', exact: true })).toBeChecked();
  await shot(page, info, 'multiple-selection-menu');
  await page.keyboard.press('End');
  await expect(context.getByRole('menuitem', { name: '永久删除', exact: true })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(context).toHaveCount(0);
  await expect(row(page, '预算.csv')).toBeFocused();
  await row(page, '方案.txt').focus();
  await page.keyboard.press('Shift+F10');
  await expect(context).toBeVisible();
  await page.keyboard.press('Escape');
  await menu(page, '项目');
  for (const name of ['打开文件夹', '下载文件夹（ZIP）', '上传文件', '上传文件夹', '移动到…', '复制到…']) {
    await expect(context.getByRole('menuitem', { name, exact: true })).toBeVisible();
  }
  await shot(page, info, 'folder-menu');
});

test('file dialogs restore keyboard focus when it leaves the dialog', async ({ page }) => {
  await setup(page);
  await page.getByRole('button', { name: '新建文件夹', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: '新建文件夹', exact: true });
  await expect(dialog).toBeVisible();

  await page.evaluate(() => (document.activeElement as HTMLElement)?.blur());
  await page.keyboard.press('Tab');
  await expect(dialog.getByRole('button', { name: '关闭', exact: true })).toBeFocused();

  await page.evaluate(() => (document.activeElement as HTMLElement)?.blur());
  await page.keyboard.press('Shift+Tab');
  await expect(dialog.getByRole('button', { name: '取消', exact: true })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
});

test('copying a file path reports unavailable clipboard access', async ({ page }) => {
  await setup(page);
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.evaluate(() => Object.defineProperty(navigator, 'clipboard', { configurable: true, value: undefined }));
  const context = await menu(page, '方案.txt');
  await context.getByRole('menuitem', { name: '复制路径', exact: true }).click();
  await expect(page.getByRole('alert')).toContainText('无法访问系统剪贴板');
  expect(errors).toEqual([]);
});

test('refreshing a directory drops selections of files that no longer exist', async ({ page }) => {
  const state = await setup(page);
  await page.getByRole('checkbox', { name: '选择 方案.txt', exact: true }).check();
  await page.getByRole('checkbox', { name: '选择 预算.csv', exact: true }).check();
  state.entries.delete('方案.txt');
  await page.getByRole('button', { name: '刷新目录', exact: true }).click();
  await expect(page.getByRole('checkbox', { name: '选择 方案.txt', exact: true })).toHaveCount(0);
  await expect(page.getByRole('checkbox', { name: '选择 预算.csv', exact: true })).toBeChecked();
  await expect(page.getByRole('checkbox', { name: /选择已显示的文件/ })).not.toBeChecked();
  state.entries.set('方案.txt', entry('方案.txt'));
  await page.getByRole('button', { name: '刷新目录', exact: true }).click();
  await expect(page.getByRole('checkbox', { name: '选择 方案.txt', exact: true })).toBeVisible();
  await expect(page.getByRole('checkbox', { name: '选择 方案.txt', exact: true })).not.toBeChecked();
});

test('directory browsing uses the canonical path returned by the server', async ({ page }) => {
  await setup(page);
  await page.route('**/api/roots/files/entries?**', (route) => {
    const path = new URL(route.request().url()).searchParams.get('path') || '';
    if (path === '') return route.fulfill({ json: {
      root_id: root.id, path: '', parent: null,
      entries: [entry('reports', 'directory')], total: 1, offset: 0, next_offset: null,
    } });
    if (path === 'reports' || path === 'Reports') return route.fulfill({ json: {
      root_id: root.id, path: 'Reports', parent: '',
      entries: [entry('Reports/notes.txt')], total: 1, offset: 0, next_offset: null,
    } });
    return route.fallback();
  });
  await page.getByRole('button', { name: '刷新目录', exact: true }).click();
  await page.getByRole('button', { name: '打开目录 reports', exact: true }).click();
  await expect(page.getByRole('navigation', { name: '目录路径' }).getByRole('button', { name: 'Reports', exact: true })).toHaveAttribute('aria-current', 'location');
  await expect(page.getByRole('checkbox', { name: '选择 notes.txt' })).toBeVisible();
});

test('transfer destinations preserve directory snapshots, canonical paths and long names', async ({ page }) => {
  const state = await setup(page);
  await page.setViewportSize({ width: 320, height: 800 });
  const longName = '目录' + 'LongFolderName'.repeat(14);
  let generation = 0;
  let canonicalReads = 0;
  await page.route('**/api/roots/other/entries?**', async (route) => {
    const params = new URL(route.request().url()).searchParams;
    const path = params.get('path') || '';
    const offset = Number(params.get('offset') || 0);
    if (!path) return route.fulfill({ json: {
      root_id: other.id, path: '', parent: null, entries: [entry('reports', 'directory')],
      total: 1, offset: 0, next_offset: null,
    } });
    if (path === 'reports') return route.fulfill({ json: {
      root_id: other.id, path: 'Reports', parent: '', entries: [],
      total: 201, offset: 0, next_offset: 200, snapshot_id: 'canonical',
    } });
    if (path === 'Reports' && offset === 0) {
      canonicalReads++;
      generation++;
      const entries = [entry('Reports/' + longName, 'directory'),
        ...Array.from({ length: 199 }, (_, i) => entry('Reports/folder-' + i, 'directory'))];
      return route.fulfill({ json: {
        root_id: other.id, path, parent: '', entries, total: 201,
        offset, next_offset: 200, snapshot_id: 'snapshot-' + generation,
      } });
    }
    if (path === 'Reports' && offset === 200) {
      if (params.get('snapshot_id') !== 'snapshot-' + generation)
        return route.fulfill({ status: 400, json: { error: '缺少目录快照' } });
      if (generation === 1)
        return route.fulfill({ status: 409, json: { error: '目录快照已过期' } });
      return route.fulfill({ json: {
        root_id: other.id, path, parent: '', entries: [entry('Reports/Final', 'directory')],
        total: 201, offset, next_offset: null, snapshot_id: 'snapshot-' + generation,
      } });
    }
    return route.fulfill({ json: { root_id: other.id, path, parent: 'Reports', entries: [], total: 0, offset: 0, next_offset: null } });
  });
  await page.getByRole('checkbox', { name: '选择 方案.txt', exact: true }).check();
  await page.getByRole('button', { name: '移动到…', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: '移动到目录' });
  await dialog.getByRole('combobox', { name: '目标资料库' }).selectOption(other.id);
  await dialog.getByRole('button', { name: 'reports', exact: true }).click();
  await expect.poll(() => canonicalReads).toBe(1);
  const longFolder = dialog.getByRole('button', { name: longName, exact: true });
  await expect(longFolder).toBeVisible();
  expect(await longFolder.locator('svg').evaluate((icon) => icon.getBoundingClientRect().width)).toBeGreaterThanOrEqual(15);
  expect(await longFolder.locator('span').evaluate((text) => text.scrollWidth - text.clientWidth)).toBeLessThanOrEqual(1);
  await dialog.getByRole('button', { name: '加载更多目标目录' }).click();
  await expect(dialog.getByRole('alert')).toContainText('目录快照已过期');
  await expect(dialog.getByRole('button', { name: '确认', exact: true })).toBeDisabled();
  await expect(longFolder).toHaveCount(0);
  await dialog.getByRole('button', { name: '重新读取目标目录' }).click();
  await expect(longFolder).toBeVisible();
  await dialog.getByRole('button', { name: '加载更多目标目录' }).click();
  await expect(longFolder).toBeAttached();
  await dialog.getByRole('button', { name: 'Final', exact: true }).click();
  await expect(dialog.getByRole('button', { name: '确认', exact: true })).toBeEnabled();
  await dialog.getByRole('button', { name: '确认', exact: true }).click();
  await expect.poll(() => state.operations.at(-1)).toMatchObject({
    action: 'transfer', paths: ['方案.txt'], directory: 'Reports/Final', destination_root: other.id, move_files: true,
  });
});

test('transfer destination pagination retries the failed page without discarding loaded directories', async ({ page }) => {
  await setup(page);
  const offsets: number[] = [];
  let failed = false;
  await page.route('**/api/roots/other/entries?**', (route) => {
    const query = new URL(route.request().url()).searchParams;
    const offset = Number(query.get('offset') || 0);
    offsets.push(offset);
    if (offset && query.get('snapshot_id') !== 'destination-snapshot') {
      return route.fulfill({ status: 400, json: { error: '目录快照无效' } });
    }
    if (offset === 400 && !failed) {
      failed = true;
      return route.fulfill({ status: 503, json: { error: '暂时无法读取目录' } });
    }
    return route.fulfill({ json: {
      root_id: other.id, path: '', parent: null,
      entries: [entry('folder-' + offset, 'directory')],
      total: 401, offset, next_offset: offset < 400 ? offset + 200 : null,
      snapshot_id: 'destination-snapshot',
    } });
  });
  await page.getByRole('checkbox', { name: '选择 方案.txt', exact: true }).check();
  await page.getByRole('button', { name: '移动到…', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: '移动到目录' });
  await dialog.getByRole('combobox', { name: '目标资料库' }).selectOption(other.id);
  await expect(dialog.getByRole('button', { name: 'folder-0', exact: true })).toBeVisible();
  await dialog.getByRole('button', { name: '加载更多目标目录' }).click();
  await expect(dialog.getByRole('button', { name: 'folder-200', exact: true })).toBeVisible();
  await dialog.getByRole('button', { name: '加载更多目标目录' }).click();
  await expect(dialog.getByRole('alert')).toContainText('暂时无法读取目录');
  await dialog.getByRole('button', { name: '重试加载目标目录' }).click();
  await expect(dialog.getByRole('button', { name: 'folder-400', exact: true })).toBeVisible();
  await expect(dialog.getByRole('button', { name: 'folder-0', exact: true })).toBeVisible();
  await expect(dialog.getByRole('button', { name: 'folder-200', exact: true })).toBeVisible();
  expect(offsets).toEqual([0, 200, 400, 400]);
});

test('internal dragging moves multiple selected files into the highlighted folder', async ({ page }, info) => {
  const state = await setup(page);
  await page.getByRole('checkbox', { name: '选择 方案.txt', exact: true }).check();
  await page.getByRole('checkbox', { name: '选择 预算.csv', exact: true }).check();
  await internalDrag(page, '方案.txt', '项目', info);
  await expect.poll(() => state.operations.at(-1)).toMatchObject({ action: 'transfer', paths: ['方案.txt', '预算.csv'], directory: '项目', move_files: true });
  await expect(page.getByRole('button', { name: '文件操作 方案.txt', exact: true })).toHaveCount(0);
  await page.getByRole('button', { name: '打开目录 项目', exact: true }).click();
  await expect(page.getByRole('button', { name: '文件操作 方案.txt', exact: true })).toBeVisible();
  await shot(page, info, 'moved-files');
});

test('native pointer dragging moves a single file without opening it', async ({ page }, info) => {
  test.skip(info.project.name === 'mobile', 'Touch devices use the file action menu.');
  const state = await setup(page);
  await row(page, '方案.txt').dragTo(row(page, '项目'));
  await expect.poll(() => state.operations.at(-1)).toMatchObject({ action: 'transfer', paths: ['方案.txt'], directory: '项目' });
});

test('starting and cancelling a drag preserves the selection and target position', async ({ page }) => {
  await setup(page);
  await page.setViewportSize({ width: 320, height: 800 });
  const folder = row(page, '项目');
  const before = await folder.boundingBox();
  const data = await page.evaluateHandle(() => new DataTransfer());
  await row(page, '方案.txt').dispatchEvent('dragstart', { dataTransfer: data });
  await expect(page.getByRole('checkbox', { name: '选择 方案.txt', exact: true })).not.toBeChecked();
  await expect(page.getByRole('button', { name: '更多操作', exact: true })).toHaveCount(0);
  expect(await folder.boundingBox()).toEqual(before);
  await row(page, '方案.txt').dispatchEvent('dragend', { dataTransfer: data });
  await expect(page.getByRole('checkbox', { name: '选择 方案.txt', exact: true })).not.toBeChecked();
  await data.dispose();
});

test('dragging rejects a folder itself and accepts the parent breadcrumb', async ({ page }, info) => {
  const state = await setup(page);
  await internalDrag(page, '项目', '项目');
  await expect(page.getByRole('alert')).toContainText('不能将文件夹移动到自身');
  expect(state.operations).toHaveLength(0);
  await page.getByRole('button', { name: '打开目录 项目', exact: true }).click();
  const data = await page.evaluateHandle(() => new DataTransfer());
  await row(page, '项目/已存在.txt').dispatchEvent('dragstart', { dataTransfer: data });
  const parent = page.getByRole('navigation', { name: '目录路径' }).getByRole('button', { name: '研究资料', exact: true });
  await parent.dispatchEvent('dragover', { dataTransfer: data });
  await shot(page, info, 'parent-drop-target');
  await parent.dispatchEvent('drop', { dataTransfer: data });
  await expect.poll(() => state.operations.at(-1)).toMatchObject({ paths: ['项目/已存在.txt'], directory: '', move_files: true });
  await data.dispose();
});

test('external file drops preserve bytes and target the folder row', async ({ page }) => {
  const state = await setup(page);
  const data = await page.evaluateHandle(() => {
    const data = new DataTransfer(); data.items.add(new File([new Uint8Array([0, 255, 32, 9])], '二进制.bin')); return data;
  });
  await row(page, '项目').dispatchEvent('drop', { dataTransfer: data });
  await expect.poll(() => state.uploads.length).toBe(1);
  expect(state.uploads[0]).toEqual({ path: '项目/二进制.bin', content: Buffer.from([0, 255, 32, 9]) });
  await expect(page.getByRole('status').filter({ hasText: '上传完成' })).toBeVisible();
  await data.dispose();
});

test('external directory drops read every batch and retain empty folders', async ({ page }) => {
  const state = await setup(page);
  await row(page, '项目').evaluate((node) => {
    const file = (name: string) => ({ name, isFile: true, isDirectory: false, file: (callback: (value: File) => void) => callback(new File(['中文'], name)) });
    const directory = (name: string, batches: unknown[][]) => ({ name, isFile: false, isDirectory: true, createReader: () => {
      let current = 0; return { readEntries: (callback: (values: unknown[]) => void) => callback(batches[current++] || []) };
    } });
    const source = directory('资料包', [Array.from({ length: 100 }, (_, i) => file(i + '.txt')), [file('最后一项.txt'), directory('空目录', [])]]);
    const transfer = { types: ['Files'], files: [], items: [{ kind: 'file', webkitGetAsEntry: () => source }] };
    const event = new Event('drop', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'dataTransfer', { value: transfer }); node.dispatchEvent(event);
  });
  await expect.poll(() => state.uploads.length, { timeout: 20000 }).toBe(101);
  expect(state.uploads.some((file) => file.path === '项目/资料包/最后一项.txt')).toBe(true);
  expect(state.operations).toContainEqual({ action: 'create', directory: '项目/资料包', name: '空目录', folder: true, exist_ok: true });
  expect(state.operations.filter((item) => item.action === 'create' && item.name === '资料包')).toHaveLength(1);
});

test('context menu folder upload and new folder use the selected directory', async ({ page }, info) => {
  const state = await setup(page);
  const context = await menu(page, '项目');
  const choosing = page.waitForEvent('filechooser');
  await context.getByRole('menuitem', { name: '上传文件夹', exact: true }).click();
  const folder = info.outputPath('上传资料');
  await mkdir(join(folder, '子目录'), { recursive: true });
  await writeFile(join(folder, '子目录', '说明.txt'), 'folder contents');
  await (await choosing).setFiles(folder);
  await expect.poll(() => state.uploads.at(-1)?.path).toBe('项目/上传资料/子目录/说明.txt');
  await expect(page.getByRole('button', { name: '当前目录操作', exact: true })).toBeEnabled();
  await menu(page, '项目');
  await context.getByRole('menuitem', { name: '新建文件夹', exact: true }).click();
  await expect(page.getByRole('dialog')).toContainText('创建位置：研究资料 / 项目');
  await page.getByRole('textbox', { name: '文件名称' }).fill('设计文档');
  await page.getByRole('dialog').getByRole('button', { name: '确认', exact: true }).click();
  await expect.poll(() => state.operations.at(-1)).toMatchObject({ action: 'create', directory: '项目', name: '设计文档', folder: true });
});

test('upload can stop remaining work and retry without sending successful files again', async ({ page }, info) => {
  const state = await setup(page);
  const release = state.hold();
  await page.getByLabel('选择上传文件', { exact: true }).setInputFiles(Array.from({ length: 7 }, (_, i) => ({ name: `数据${i}.txt`, mimeType: 'text/plain', buffer: Buffer.from('contents') })));
  await expect.poll(() => state.uploads.length).toBe(3);
  await shot(page, info, 'upload-progress');
  await navigate(page, '搜索文件');
  await expect(page.getByRole('heading', { name: '文件目录', exact: true })).toBeVisible();
  await page.getByRole('button', { name: '停止剩余上传', exact: true }).click();
  release();
  const retry = page.getByRole('button', { name: '重试未完成的 4 项', exact: true });
  await expect(retry).toBeVisible();
  expect(state.uploads).toHaveLength(3);
  await retry.click();
  await expect.poll(() => state.uploads.length).toBe(7);
  await expect(page.getByRole('button', { name: /重试未完成的/ })).toHaveCount(0);
  expect(new Set(state.uploads.map((item) => item.path)).size).toBe(7);
});

test('upload conflicts remain visible and only failed files are retried', async ({ page }, info) => {
  const state = await setup(page);
  state.fail('冲突.txt');
  await page.getByLabel('选择上传文件', { exact: true }).setInputFiles([
    { name: '冲突.txt', mimeType: 'text/plain', buffer: Buffer.from('content') },
    { name: '成功.txt', mimeType: 'text/plain', buffer: Buffer.from('content') },
  ]);
  await expect(page.getByRole('alert')).toContainText('目标已存在');
  await shot(page, info, 'upload-conflict');
  state.fail('');
  await page.getByRole('button', { name: '重试未完成的 1 项', exact: true }).click();
  await expect.poll(() => state.uploads.length).toBe(3);
  expect(state.uploads.filter((item) => item.path === '成功.txt')).toHaveLength(1);
});

test('folder and current-directory ZIP downloads use authenticated download tickets', async ({ page }) => {
  const state = await setup(page);
  await page.evaluate(() => Object.defineProperty(window, 'showSaveFilePicker', { configurable: true, value: undefined }));
  const context = await menu(page, '项目');
  let downloading = page.waitForEvent('download');
  await context.getByRole('menuitem', { name: '下载文件夹（ZIP）', exact: true }).click();
  await (await downloading).path();
  expect(state.downloads.at(-1)).toEqual(['项目']);
  await expect(page.getByRole('button', { name: '当前目录操作', exact: true })).toBeEnabled();
  await menu(page);
  downloading = page.waitForEvent('download');
  await context.getByRole('menuitem', { name: '下载当前文件夹（ZIP）', exact: true }).click();
  await (await downloading).path();
  expect(state.downloads.at(-1)).toEqual(['']);
});

test('context menu and keyboard clipboard operations support other libraries', async ({ page }) => {
  const state = await setup(page);
  const context = await menu(page, '方案.txt');
  await context.getByRole('menuitem', { name: '移动到…', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: '移动到目录', exact: true });
  await dialog.getByLabel('目标资料库', { exact: true }).selectOption('other');
  await dialog.getByRole('button', { name: '确认', exact: true }).click();
  await expect.poll(() => state.operations.at(-1)).toMatchObject({ paths: ['方案.txt'], destination_root: 'other', move_files: true });
  await expect(dialog).toHaveCount(0);
  await page.getByRole('checkbox', { name: '选择 预算.csv', exact: true }).check();
  await row(page, '预算.csv').focus();
  await page.keyboard.press('Control+x');
  await expect(row(page, '预算.csv')).toHaveClass(/cut/);
  await menu(page, '项目');
  await context.getByRole('menuitem', { name: '粘贴到此文件夹', exact: true }).click();
  await expect.poll(() => state.operations.at(-1)).toMatchObject({ paths: ['预算.csv'], directory: '项目', move_files: true });
});

test('a failed transfer keeps its destination dialog open for retry', async ({ page }) => {
  const state = await setup(page);
  const context = await menu(page, '方案.txt');
  await context.getByRole('menuitem', { name: '移动到…', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: '移动到目录', exact: true });
  const confirm = dialog.getByRole('button', { name: '确认', exact: true });
  await confirm.click();
  await expect(dialog.getByRole('alert')).toContainText('目标已存在');
  await expect(dialog).toBeVisible();
  expect(state.entries.has('方案.txt')).toBe(true);
  await dialog.getByLabel('目标资料库', { exact: true }).selectOption('other');
  await confirm.click();
  await expect(dialog).toHaveCount(0);
  expect(state.operations.filter((operation) => operation.action === 'transfer')).toHaveLength(2);
  expect(state.operations.at(-1)).toMatchObject({ paths: ['方案.txt'], destination_root: 'other', move_files: true });
});

test('a successful trash restore refreshes the directory even if the trash list fails', async ({ page }) => {
  const state = await setup(page);
  let restored = false;
  await page.route('**/api/roots/files/trash', (route) =>
    restored
      ? route.fulfill({ status: 503, json: { error: '列表暂时不可用' } })
      : route.fulfill({ json: [{ id: 'restored-id', original_path: '恢复.txt', original_name: '恢复.txt', kind: 'file', deleted_at: '2026-11-30T10:00:00Z' }] }),
  );
  await page.route('**/api/roots/files/operations', (route) => {
    const body = route.request().postDataJSON();
    if (body.action !== 'restore') return route.fallback();
    expect(body.ids).toEqual(['restored-id']);
    restored = true;
    state.entries.set('恢复.txt', entry('恢复.txt'));
    return route.fulfill({ json: report('restored-id') });
  });
  await page.getByRole('button', { name: '回收站', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: '回收站' });
  await dialog.getByRole('checkbox', { name: '选择已删除项 恢复.txt' }).check();
  await dialog.getByRole('button', { name: '恢复到原位置', exact: true }).click();
  await expect(dialog.getByRole('alert')).toContainText('回收站列表刷新失败');
  await expect(dialog.getByText('回收站为空。')).toBeVisible();
  await expect(dialog.getByText('操作完成：1 项成功，0 项失败')).toBeVisible();
  await dialog.getByRole('button', { name: '关闭', exact: true }).last().click();
  await expect(page.getByRole('checkbox', { name: '选择 恢复.txt', exact: true })).toBeVisible();
});

test('desktop file list keeps icons aligned when metadata is missing', async ({ page }, info) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const state = await setup(page);
  const file = state.entries.get('预算.csv')!;
  state.entries.set('预算.csv', { ...file, size: null, modified_at: null });
  await page.getByRole('button', { name: '刷新目录' }).click();
  await expect(row(page, '预算.csv').locator('.explorer-entry-details time')).toHaveCount(0);
  const centers = await page.locator('.explorer-entry-arrow').evaluateAll((icons) =>
    icons.map((icon) => {
      const box = icon.getBoundingClientRect();
      return box.x + box.width / 2;
    }),
  );
  expect(centers.length).toBeGreaterThan(1);
  expect(Math.max(...centers) - Math.min(...centers)).toBeLessThan(1);
  await shot(page, info, 'aligned-file-list');
});

for (const width of [320, 768, 1440]) {
  test(`file menus remain within a ${width}px viewport in both themes`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 900 });
    await setup(page);
    expect((await row(page, '项目').boundingBox())!.y).toBeLessThan(640);
    for (const theme of ['light', 'dark']) {
      await page.evaluate((value) => { document.documentElement.dataset.theme = value; }, theme);
      await shot(page, info, `files-${width}-${theme}`);
      await page.locator('.explorer-summary').evaluate((node, x) => {
        node.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: x, clientY: 895 }));
      }, width - 2);
      const context = page.getByRole('menu');
      await expect(context).toBeVisible();
      const box = await context.boundingBox();
      expect(box!.x).toBeGreaterThanOrEqual(0);
      expect(box!.y + box!.height).toBeLessThanOrEqual(900);
      expect(box!.x + box!.width).toBeLessThanOrEqual(width);
      await shot(page, info, `background-menu-${width}-${theme}`);
      await page.keyboard.press('Escape');
    }
  });
}

test('external custom drag data cannot move a file without an active local drag', async ({ page }) => {
  const state = await setup(page);
  const data = await page.evaluateHandle((type) => { const data = new DataTransfer(); data.setData(type, 'forged'); return data; }, FILE_DRAG_TYPE);
  await row(page, '项目').dispatchEvent('drop', { dataTransfer: data });
  expect(state.operations).toHaveLength(0);
  await data.dispose();
});

test('unselected file actions leave room for directory contents on a short mobile screen', async ({ page }, info) => {
  await page.setViewportSize({ width: 320, height: 568 });
  await setup(page);
  await expect(page.getByRole('button', { name: '更多操作', exact: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: '下载', exact: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: '新建文件夹', exact: true })).toBeVisible();
  const first = await row(page, '项目').boundingBox();
  expect(first!.y).toBeLessThan(520);
  await shot(page, info, 'compact-directory-320');
  const choice = page.getByRole('checkbox', { name: '选择 项目', exact: true });
  await choice.check();
  await expect(page.getByRole('button', { name: '下载', exact: true })).toBeEnabled();
  await expect(page.getByRole('button', { name: '更多操作', exact: true })).toBeEnabled();
  await choice.uncheck();
  await expect(page.getByRole('button', { name: '更多操作', exact: true })).toHaveCount(0);
});

test('file controls fit narrow screens and folder dates align with file metadata', async ({ page }, info) => {
  await page.setViewportSize({ width: 320, height: 800 });
  await setup(page);
  await page.getByRole('checkbox', { name: '选择 方案.txt', exact: true }).check();
  await expect(page.getByRole('button', { name: '下载', exact: true })).toBeEnabled();
  const geometry = await page.locator('.file-manager').evaluate((manager) => {
    const outer = manager.getBoundingClientRect();
    return Array.from(manager.querySelectorAll<HTMLElement>('.file-actions .button')).every((button) => {
      const box = button.getBoundingClientRect();
      const content = document.createRange();
      content.selectNodeContents(button);
      const text = content.getBoundingClientRect();
      return box.left >= outer.left - 1 && box.right <= outer.right + 1 &&
        text.left >= box.left - 1 && text.right <= box.right + 1;
    });
  });
  expect(geometry).toBe(true);
  const folderDetails = row(page, '项目').locator('.explorer-entry-details');
  const fileDetails = row(page, '方案.txt').locator('.explorer-entry-details');
  const folderDate = await folderDetails.locator('time').boundingBox();
  const fileSize = await fileDetails.locator('span').boundingBox();
  expect(folderDate).not.toBeNull();
  expect(fileSize).not.toBeNull();
  expect(Math.abs(folderDate!.x - fileSize!.x)).toBeLessThan(1);
  await shot(page, info, 'narrow-file-controls');
});

test('file dialogs keep their form and footer accessible on short screens', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 360 });
  await setup(page);
  await page.getByRole('checkbox', { name: /选择已显示的文件/ }).check();
  await page.getByRole('button', { name: '更多操作', exact: true }).click();
  await page.getByRole('menuitem', { name: '批量重命名', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: '批量重命名', exact: true });
  const body = dialog.locator('.modal-body');
  const footer = dialog.locator('.modal-actions');
  await expect(body).toBeVisible();
  const geometry = await dialog.evaluate((element) => {
    const body = element.querySelector<HTMLElement>('.modal-body')!;
    const footer = element.querySelector<HTMLElement>('.modal-actions')!;
    const panel = element.getBoundingClientRect();
    const bodyBox = body.getBoundingClientRect();
    const footerBox = footer.getBoundingClientRect();
    return {
      scrollable: body.scrollHeight > body.clientHeight,
      padded: parseFloat(getComputedStyle(body).paddingLeft) > 0,
      fits: footerBox.bottom <= panel.bottom + 1 && bodyBox.bottom <= footerBox.top + 1,
    };
  });
  expect(geometry).toEqual({ scrollable: true, padded: true, fits: true });
  await expect(footer.getByRole('button', { name: '确认', exact: true })).toBeInViewport();
  await footer.getByRole('button', { name: '取消', exact: true }).click();
  await expect(dialog).toHaveCount(0);
});

test('cancelling the save dialog reports cancellation without creating a ticket', async ({ page }) => {
  const state = await setup(page);
  await page.evaluate(() => Object.defineProperty(window, 'showSaveFilePicker', {
    configurable: true,
    value: async () => { throw new DOMException('Cancelled', 'AbortError'); },
  }));
  await page.getByRole('checkbox', { name: '选择 方案.txt', exact: true }).check();
  await page.getByRole('button', { name: '下载', exact: true }).click();
  await expect(page.getByRole('status').filter({ hasText: '已取消下载。' })).toBeVisible();
  expect(state.downloads).toHaveLength(0);
});

test('file thumbnails prefer the cloud and fall back to local rendering', async ({ page }) => {
  await setup(page, true);
  for (const [name, source] of [
    ['云端.png', 'cloud'], ['本地.png', 'local'], ['原始图片.png', 'local'],
    ['损坏云端.png', 'local'], ['本地.pdf', 'local'],
  ]) {
    const item = row(page, name);
    await item.scrollIntoViewIfNeeded();
    await expect(item.locator('img[data-thumbnail-source="' + source + '"]')).toBeVisible({ timeout: 30000 });
  }
});
