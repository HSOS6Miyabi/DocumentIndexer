import type { FileOperationReport } from './types';

export const FILE_DRAG_TYPE = 'application/x-document-indexer-files';
const MAX_ENTRIES = 100_000;
const MAX_DEPTH = 128;

export type UploadItem =
  | { kind: 'file'; path: string; file: File }
  | { kind: 'directory'; path: string };
export type DropSource = File | FileSystemEntry;
export type UploadProgress = {
  completed: number;
  total: number;
  active: string[];
};
export type UploadResult = {
  report: FileOperationReport;
  remaining: UploadItem[];
  stopped: boolean;
};

export function joinPath(parent: string, name: string) {
  return parent && name ? parent + '/' + name : parent || name;
}

export function validateRelativePath(path: string) {
  const parts = path.split('/');
  if (parts.length > MAX_DEPTH || parts.some((part) => !part || part === '.' || part === '..' || /[\\\0]/.test(part))) {
    throw new Error('上传路径无效：' + path);
  }
}

/** Capture file references while the browser's drop data store is readable. */
export function captureDrop(data: DataTransfer): DropSource[] {
  const items = Array.from(data.items || []).filter((item) => item.kind === 'file');
  if (!items.length) return Array.from(data.files);
  return items.map((item) => {
    const current = item as DataTransferItem & { getAsEntry?: () => FileSystemEntry | null };
    const entry = current.getAsEntry?.() || current.webkitGetAsEntry?.();
    const source = entry || item.getAsFile();
    if (!source) throw new Error('无法读取拖入的文件，请使用上传按钮重新选择。');
    return source;
  });
}

export function selectedUploadItems(files: File[], folders: boolean): UploadItem[] {
  if (files.length > MAX_ENTRIES) throw new Error('一次上传最多包含 100000 个文件和文件夹。');
  return files.map((file) => {
    const path = folders ? file.webkitRelativePath || file.name : file.name;
    validateRelativePath(path);
    return { kind: 'file', path, file };
  });
}

/** Read every directory batch, including empty directories, without blocking rendering. */
export async function collectDropItems(
  sources: DropSource[],
  options: { stopped: () => boolean; progress: (count: number) => void },
): Promise<UploadItem[]> {
  if (sources.length > MAX_ENTRIES) throw new Error('一次上传最多包含 100000 个文件和文件夹。');
  const output: UploadItem[] = [];
  const pending = sources.map((source) => ({ source, parent: '' }));
  let visited = 0;
  while (pending.length) {
    if (options.stopped()) return [];
    const { source, parent } = pending.pop()!;
    const path = joinPath(parent, source.name);
    validateRelativePath(path);
    if (++visited > MAX_ENTRIES) throw new Error('一次上传最多包含 100000 个文件和文件夹。');
    if ('isDirectory' in source && source.isDirectory) {
      output.push({ kind: 'directory', path });
      const reader = (source as FileSystemDirectoryEntry).createReader();
      while (!options.stopped()) {
        const children = await new Promise<FileSystemEntry[]>((resolve, reject) => reader.readEntries(resolve, reject));
        if (options.stopped()) return [];
        if (!children.length) break;
        if (visited + pending.length + children.length > MAX_ENTRIES) throw new Error('一次上传最多包含 100000 个文件和文件夹。');
        for (const child of children) pending.push({ source: child, parent: path });
        options.progress(visited + pending.length);
        await new Promise<void>((resolve) => setTimeout(resolve, 0));
      }
    } else {
      const file = 'isFile' in source
        ? await new Promise<File>((resolve, reject) => (source as FileSystemFileEntry).file(resolve, reject))
        : source;
      if (options.stopped()) return [];
      output.push({ kind: 'file', path, file });
    }
    if (visited % 100 === 0) {
      options.progress(visited + pending.length);
      await new Promise<void>((resolve) => setTimeout(resolve, 0));
    }
  }
  if (options.stopped()) return [];
  options.progress(output.length);
  return output;
}

export function moveTargetError(paths: string[], directory: string) {
  if (paths.some((path) => directory === path || directory.startsWith(path + '/'))) {
    return '不能将文件夹移动到自身或其子目录。';
  }
  if (paths.every((path) => path.split('/').slice(0, -1).join('/') === directory)) {
    return '所选项目已经位于此目录。';
  }
  return '';
}

/** Share directory creation promises and limit simultaneous file uploads. */
export async function uploadBatch(
  items: UploadItem[],
  destination: string,
  adapter: {
    createDirectory: (parent: string, name: string) => Promise<FileOperationReport>;
    upload: (file: File, path: string) => Promise<FileOperationReport>;
  },
  options: { stopped: () => boolean; progress: (value: UploadProgress) => void; concurrency?: number },
): Promise<UploadResult> {
  if (items.length > MAX_ENTRIES) throw new Error('一次上传最多包含 100000 个文件和文件夹。');
  for (const item of items) validateRelativePath(item.path);
  const report: FileOperationReport = { items: [], index_errors: [] };
  const directories = new Map<string, Promise<boolean>>();
  const remaining: UploadItem[] = [];
  const active = new Set<string>();
  let next = 0;
  let completed = 0;
  let deferred = false;
  const progress = () => options.progress({ completed, total: items.length, active: [...active] });
  function ensureDirectory(relative: string): Promise<boolean> {
    if (!relative) return Promise.resolve(true);
    const existing = directories.get(relative);
    if (existing) return existing;
    const task = (async () => {
      const parts = relative.split('/');
      const name = parts.pop()!;
      const parent = parts.join('/');
      if (!(await ensureDirectory(parent)) || options.stopped()) return false;
      const result = await adapter.createDirectory(joinPath(destination, parent), name);
      report.index_errors.push(...result.index_errors);
      const failure = result.items.find((item) => item.error);
      if (failure || !result.items.length) throw new Error(failure?.error || '创建目录失败：' + relative);
      return true;
    })();
    directories.set(relative, task);
    return task;
  }
  async function worker() {
    while (next < items.length && !options.stopped()) {
      const item = items[next++];
      active.add(item.path);
      progress();
      let attempted = true;
      try {
        const directory = item.kind === 'directory' ? item.path : item.path.split('/').slice(0, -1).join('/');
        const ready = await ensureDirectory(directory);
        if (!ready || (item.kind === 'file' && options.stopped())) {
          deferred = true;
          attempted = false;
          remaining.push(item);
          continue;
        }
        if (item.kind === 'directory') {
          report.items.push({ path: joinPath(destination, item.path), error: null });
        } else {
          const result = await adapter.upload(item.file, joinPath(destination, item.path));
          if (!result.items.length) throw new Error('服务器没有返回上传结果');
          report.items.push(...result.items);
          report.index_errors.push(...result.index_errors);
          if (result.items.some((entry) => entry.error)) remaining.push(item);
        }
      } catch (error) {
        report.items.push({ path: joinPath(destination, item.path), error: error instanceof Error ? error.message : String(error) });
        remaining.push(item);
      } finally {
        if (attempted) completed++;
        active.delete(item.path);
        progress();
      }
    }
  }
  progress();
  const count = Math.max(1, Math.min(4, options.concurrency ?? 3, items.length));
  await Promise.all(Array.from({ length: count }, worker));
  const stopped = deferred || next < items.length;
  for (; next < items.length; next++) remaining.push(items[next]);
  report.index_errors = [...new Set(report.index_errors)];
  return { report, remaining, stopped };
}
