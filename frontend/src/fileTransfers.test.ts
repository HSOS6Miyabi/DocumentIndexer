import { describe, expect, it, vi } from 'vitest';
import { captureDrop, collectDropItems, moveTargetError, selectedUploadItems, uploadBatch, validateRelativePath, type UploadItem } from './fileTransfers';

const report = (path: string, error: string | null = null) => ({ items: [{ path, error }], index_errors: [] });
function fileEntry(name: string): FileSystemEntry {
  return { name, isFile: true, isDirectory: false, file: (resolve: (file: File) => void) => resolve(new File(['content'], name)) } as unknown as FileSystemEntry;
}
function directoryEntry(name: string, batches: FileSystemEntry[][]): FileSystemEntry {
  return { name, isFile: false, isDirectory: true, createReader: () => {
    let index = 0;
    return { readEntries: (resolve: (entries: FileSystemEntry[]) => void) => resolve(batches[index++] || []) };
  } } as unknown as FileSystemEntry;
}

describe('directory uploads', () => {
  it('reads all batches and retains nested empty directories', async () => {
    const source = directoryEntry('资料', [
      Array.from({ length: 100 }, (_, index) => fileEntry(`${index}.txt`)),
      [fileEntry('last.txt'), directoryEntry('空目录', [])],
    ]);
    const items = await collectDropItems([source], { stopped: () => false, progress: vi.fn() });
    expect(items.filter((item) => item.kind === 'file')).toHaveLength(101);
    expect(items).toContainEqual({ kind: 'directory', path: '资料/空目录' });
    expect(items.some((item) => item.path === '资料/last.txt')).toBe(true);
  });
  it('captures references before the drop data becomes unavailable', () => {
    const file = new File(['a'], 'a.txt');
    const item = { kind: 'file', webkitGetAsEntry: () => null, getAsFile: () => file };
    const result = captureDrop({ items: [item] } as unknown as DataTransfer);
    item.getAsFile = () => { throw new Error('protected'); };
    expect(result).toEqual([file]);
  });
  it('keeps names and relative paths from folder selection', () => {
    const file = new File(['a'], 'a.txt');
    Object.defineProperty(file, 'webkitRelativePath', { value: '资料/子目录/a.txt' });
    expect(selectedUploadItems([file], true)[0].path).toBe('资料/子目录/a.txt');
    expect(selectedUploadItems([file], false)[0].path).toBe('a.txt');
  });
  it('rejects unsafe and excessively deep paths', () => {
    for (const path of ['../a', '/a', 'a//b', 'a/./b', 'a\\b', 'a/\0b', Array(130).fill('a').join('/')]) {
      expect(() => validateRelativePath(path)).toThrow();
    }
  });
  it('stops enumeration before processing additional entries', async () => {
    const result = await collectDropItems([directoryEntry('资料', [[fileEntry('a')]])], { stopped: () => true, progress: vi.fn() });
    expect(result).toEqual([]);
  });
  it('shares parent creation and keeps a bounded number of uploads in flight', async () => {
    let active = 0;
    let peak = 0;
    const createDirectory = vi.fn(async (parent: string, name: string) => report(parent + '/' + name));
    const upload = vi.fn(async (_file: File, path: string) => {
      peak = Math.max(peak, ++active);
      await new Promise((resolve) => setTimeout(resolve, 3));
      active--;
      return report(path);
    });
    const items: UploadItem[] = Array.from({ length: 12 }, (_, i) => ({ kind: 'file', path: `资料/子目录/${i}.txt`, file: new File(['x'], `${i}.txt`) }));
    const result = await uploadBatch(items, '目标', { createDirectory, upload }, { stopped: () => false, progress: vi.fn() });
    expect(peak).toBe(3);
    expect(createDirectory.mock.calls).toEqual([['目标', '资料'], ['目标/资料', '子目录']]);
    expect(result.report.items).toHaveLength(12);
    expect(result.remaining).toEqual([]);
  });
  it('preserves successful uploads when another file conflicts', async () => {
    const items: UploadItem[] = ['ok.txt', 'conflict.txt'].map((path) => ({ kind: 'file', path, file: new File(['x'], path) }));
    const result = await uploadBatch(items, '', {
      createDirectory: vi.fn(), upload: async (_file, path) => report(path, path === 'conflict.txt' ? '目标已存在' : null),
    }, { stopped: () => false, progress: vi.fn() });
    expect(result.remaining.map((item) => item.path)).toEqual(['conflict.txt']);
    expect(result.report.items.find((item) => item.path === 'ok.txt')?.error).toBeNull();
  });
  it('stops starting uploads and retains unstarted items for retry', async () => {
    let stopped = false;
    const items: UploadItem[] = Array.from({ length: 8 }, (_, i) => ({ kind: 'file', path: `${i}.txt`, file: new File(['x'], `${i}.txt`) }));
    const result = await uploadBatch(items, '', {
      createDirectory: vi.fn(), upload: async (_file, path) => { stopped = true; return report(path); },
    }, { stopped: () => stopped, progress: vi.fn(), concurrency: 1 });
    expect(result.report.items).toHaveLength(1);
    expect(result.remaining).toHaveLength(7);
    expect(result.stopped).toBe(true);
  });
  it('does not start transfers waiting for directory creation after stopping', async () => {
    let stopped = false;
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    const upload = vi.fn(async (_file: File, path: string) => report(path));
    const createDirectory = vi.fn(async () => { await gate; return report('资料'); });
    const items: UploadItem[] = ['a.txt', 'b.txt', 'c.txt'].map((name) => ({ kind: 'file', path: '资料/' + name, file: new File(['x'], name) }));
    const progress = vi.fn();
    const pending = uploadBatch(items, '', { createDirectory, upload }, { stopped: () => stopped, progress });
    await Promise.resolve();
    expect(createDirectory).toHaveBeenCalledOnce();
    stopped = true;
    release();
    const result = await pending;
    expect(upload).not.toHaveBeenCalled();
    expect(result.stopped).toBe(true);
    expect(result.remaining).toHaveLength(3);
    expect(result.report.items).toEqual([]);
    expect(progress).toHaveBeenLastCalledWith({ completed: 0, total: 3, active: [] });
  });
  it('stops nested directory creation and preserves deferred directories and files', async () => {
    let stopped = false;
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    let entered!: () => void;
    const started = new Promise<void>((resolve) => { entered = resolve; });
    const createDirectory = vi.fn(async (_parent: string, name: string) => {
      entered();
      await gate;
      return report(name);
    });
    const upload = vi.fn();
    const items: UploadItem[] = [
      { kind: 'file', path: 'outer/inner/a.txt', file: new File(['x'], 'a.txt') },
      { kind: 'directory', path: 'outer/inner' },
    ];
    const pending = uploadBatch(items, '', { createDirectory, upload }, { stopped: () => stopped, progress: vi.fn() });
    await started;
    stopped = true;
    release();
    const result = await pending;
    expect(createDirectory.mock.calls).toEqual([['', 'outer']]);
    expect(upload).not.toHaveBeenCalled();
    expect(result.stopped).toBe(true);
    expect(result.remaining).toHaveLength(2);
    expect(result.report.items).toEqual([]);
  });
  it('discards a directory enumeration cancelled during the final read', async () => {
    let stopped = false;
    const source = { name: '资料', isDirectory: true, createReader: () => ({
      readEntries: (resolve: (entries: FileSystemEntry[]) => void) => { stopped = true; resolve([]); },
    }) } as unknown as FileSystemEntry;
    const result = await collectDropItems([source], { stopped: () => stopped, progress: vi.fn() });
    expect(result).toEqual([]);
  });
  it('does not upload into a failed directory and reports every affected file', async () => {
    const createDirectory = vi.fn(async () => report('资料', '无权创建'));
    const upload = vi.fn();
    const items: UploadItem[] = ['a.txt', 'b.txt'].map((name) => ({ kind: 'file', path: '资料/' + name, file: new File(['a'], name) }));
    const result = await uploadBatch(items, '', { createDirectory, upload }, { stopped: () => false, progress: vi.fn() });
    expect(createDirectory).toHaveBeenCalledTimes(1);
    expect(upload).not.toHaveBeenCalled();
    expect(result.remaining).toHaveLength(2);
    expect(result.report.items.every((item) => item.error?.includes('无权创建'))).toBe(true);
  });
});

it('checks self, descendant and unchanged move targets on path boundaries', () => {
  expect(moveTargetError(['资料'], '资料/子目录')).not.toBe('');
  expect(moveTargetError(['资料'], '资料')).not.toBe('');
  expect(moveTargetError(['资料/a.txt'], '资料')).not.toBe('');
  expect(moveTargetError(['资料'], '资料备份')).toBe('');
  expect(moveTargetError(['资料/a.txt'], '')).toBe('');
});
