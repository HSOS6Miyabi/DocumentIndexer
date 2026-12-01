import { useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';

export type FileMenuItem = {
  label: string;
  icon?: ReactNode;
  action: () => void;
  disabled?: boolean;
  danger?: boolean;
  shortcut?: string;
};

export default function FileContextMenu({ x, y, title, groups, onClose }: {
  x: number;
  y: number;
  title: string;
  groups: FileMenuItem[][];
  onClose: () => void;
}) {
  const menu = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  const [position, setPosition] = useState({ left: x, top: y });
  useLayoutEffect(() => {
    const node = menu.current;
    if (!node) return;
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const box = node.getBoundingClientRect();
    setPosition({
      left: Math.max(8, Math.min(x, window.innerWidth - box.width - 8)),
      top: Math.max(8, Math.min(y, window.innerHeight - box.height - 8)),
    });
    node.querySelector<HTMLButtonElement>('button:not(:disabled)')?.focus({ preventScroll: true });
    const dismiss = (event: Event) => {
      if (!(event.target instanceof Node) || !node.contains(event.target)) close.current();
    };
    const resize = () => close.current();
    document.addEventListener('pointerdown', dismiss, true);
    document.addEventListener('scroll', dismiss, true);
    window.addEventListener('resize', resize);
    return () => {
      document.removeEventListener('pointerdown', dismiss, true);
      document.removeEventListener('scroll', dismiss, true);
      window.removeEventListener('resize', resize);
      if (document.activeElement === document.body || node.contains(document.activeElement)) previous?.focus({ preventScroll: true });
    };
  }, [x, y]);

  return createPortal(
    <div ref={menu} className="file-context-menu" role="menu" aria-label="文件操作" style={position}
      onContextMenu={(event) => event.preventDefault()}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key === 'Escape' || event.key === 'Tab') {
          event.preventDefault();
          event.stopPropagation();
          onClose();
          return;
        }
        if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
        event.preventDefault();
        const items = Array.from(menu.current?.querySelectorAll<HTMLButtonElement>('button:not(:disabled)') || []);
        const index = items.indexOf(document.activeElement as HTMLButtonElement);
        const target = event.key === 'Home' ? 0 : event.key === 'End' ? items.length - 1
          : (index + (event.key === 'ArrowUp' ? -1 : 1) + items.length) % items.length;
        items[target]?.focus();
      }}>
      <div className="file-context-title" title={title}>{title}</div>
      {groups.filter((group) => group.length).map((group, index) => (
        <div role="group" className="file-context-group" key={index}>
          {group.map((item) => <button role="menuitem" type="button" key={item.label}
            disabled={item.disabled} className={item.danger ? 'danger' : undefined}
            onClick={() => { onClose(); item.action(); }}>
            {item.icon}<span>{item.label}</span>{item.shortcut && <kbd>{item.shortcut}</kbd>}
          </button>)}
        </div>
      ))}
    </div>, document.body,
  );
}
