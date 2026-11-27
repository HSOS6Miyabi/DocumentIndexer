import { FolderOpen, X } from 'lucide-react';
import type { DirectoryScope, SourceRoot } from './types';
import { IconButton } from './ui';

export default function DirectoryScopeControl({
  directory,
  roots,
  onChange,
  onBrowse,
  disabled = false,
}: {
  directory: DirectoryScope;
  roots: SourceRoot[];
  onChange: (directory: DirectoryScope | null) => void;
  onBrowse: (directory: DirectoryScope) => void;
  disabled?: boolean;
}) {
  const root = roots.find((item) => item.id === directory.root_id);
  const path = `${root?.name || '已移除的资料库'} / ${directory.path}`;
  return (
    <section className="directory-scope" aria-label="目录检索范围">
      <div className="directory-scope-path">
        <FolderOpen size={17} />
        <div>
          <span>当前目录</span>
          <strong title={path}>{path}</strong>
        </div>
        <button
          className="text-button"
          type="button"
          disabled={disabled || !root}
          onClick={() => onBrowse(directory)}
        >
          浏览目录
        </button>
        <IconButton
          label="清除目录范围"
          type="button"
          disabled={disabled}
          onClick={() => onChange(null)}
        >
          <X size={16} />
        </IconButton>
      </div>
      <div className="directory-scope-options">
        <label>
          <input
            type="checkbox"
            checked={directory.recursive}
            disabled={disabled}
            onChange={(event) => onChange({ ...directory, recursive: event.target.checked })}
          />
          包含子目录
        </label>
        <span>
          {directory.recursive ? '检索此目录及其子目录中的文件' : '仅检索此目录直接包含的文件'}
        </span>
      </div>
    </section>
  );
}
