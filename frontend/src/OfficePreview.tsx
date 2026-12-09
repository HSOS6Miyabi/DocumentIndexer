import { lazy, Suspense, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { ChevronLeft, ChevronRight, FileText, LoaderCircle, Minus, Plus, RefreshCw, X, Maximize2, ArrowDownToLine, AlertCircle, Grid3X3, Presentation } from 'lucide-react';
import { api, authHeaders, errorText, saveDownload } from './api';
import { nextZoomPercent } from './zoom';
import { Button, CopyButton, FileBadge, IconButton, TextInput } from './ui';
import type { LayoutCapabilities, OfficeBlock, OfficeData, OfficeFile, OfficeSection, PageSetup, SheetCell } from './officeTypes';
import { isImage, officeKind } from './officeTypes';
import ImagePreview from './ImagePreview';
const LayoutViewer = lazy(() => import('./LayoutViewer'));
import { RichBlocks, bounded, position, rgb, twips } from './OfficeRich';

interface Request {
  sheet?: number;
  row?: number;
  column?: number;
  formatted?: boolean;
  revision?: string;
  attempt: number;
}
function previewPath(file: OfficeFile, request: Request) {
  const query = new URLSearchParams();
  if (file.relative_path !== undefined) query.set('path', file.relative_path);
  if (request.sheet !== undefined) query.set('sheet', String(request.sheet));
  if (request.row !== undefined) query.set('row', String(request.row));
  if (request.column !== undefined) query.set('column', String(request.column));
  if (request.formatted) query.set('formatted', 'true');
  if (request.revision) query.set('revision', request.revision);
  const path = file.root_id && file.relative_path !== undefined
    ? '/roots/' + encodeURIComponent(file.root_id) + '/office'
    : '/documents/' + encodeURIComponent(file.document_id || '') + '/office';
  return path + '?' + query;
}
function useAvailableSize() {
  const ref = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ width: 900, height: 640 });
  useLayoutEffect(() => {
    const node = ref.current;
    if (!node) return;
    const update = () => setSize({ width: node.clientWidth, height: node.clientHeight });
    const observer = new ResizeObserver(update);
    observer.observe(node);
    update();
    return () => observer.disconnect();
  }, []);
  return { ref, size };
}
function Paper({ width, height, scale, children, className = '', style }: { width: number; height: number; scale: number; children: ReactNode; className?: string; style?: CSSProperties }) {
  return <div className="office-paper-shell" style={{ width: width * scale, height: height * scale }}>
    <div className={'office-paper ' + className} style={{ width, height, transform: 'scale(' + scale + ')', ...style }}>{children}</div>
  </div>;
}
function ZoomControls({ zoom, fitPercent, onZoom }: { zoom: number; fitPercent?: number; onZoom: (value: number) => void }) {
  const percent = zoom || fitPercent || 100;
  return <div className="office-zoom">
    <IconButton label="缩小预览" disabled={percent <= 25} onClick={() => onZoom(nextZoomPercent(percent, -1, 200))}><Minus size={16} /></IconButton>
    <span aria-label="缩放比例">{zoom ? zoom + '%' : '适应窗口'}</span>
    <IconButton label="放大预览" disabled={percent >= 200} onClick={() => onZoom(nextZoomPercent(percent, 1, 200))}><Plus size={16} /></IconButton>
    <IconButton label={fitPercent === undefined ? '实际大小' : '适应窗口'} onClick={() => onZoom(fitPercent === undefined ? 100 : 0)}><Maximize2 size={15} /></IconButton>
  </div>;
}
function geometry(setup: PageSetup | undefined, slide = false) {
  const width = bounded(twips(setup?.width_twips), slide ? 960 : 816, 280, 2400);
  const height = bounded(twips(setup?.height_twips), slide ? 720 : 1056, 250, 3000);
  const left = bounded(twips(setup?.margin_left_twips), slide ? 42 : 90, 0, width * .36);
  const right = bounded(twips(setup?.margin_right_twips), slide ? 42 : 90, 0, width * .36);
  const top = bounded(twips(setup?.margin_top_twips), slide ? 40 : 90, 0, height * .36);
  const bottom = bounded(twips(setup?.margin_bottom_twips), slide ? 40 : 90, 0, height * .36);
  return { width, height, left, right, top, bottom, contentWidth: width - left - right, contentHeight: height - top - bottom };
}
function splitWord(sections: OfficeSection[]) {
  const parts: OfficeSection[] = [];
  for (const section of sections) {
    let blocks: OfficeBlock[] = [];
    function flush(force = false) {
      if (blocks.length || force) parts.push({ ...section, elements: blocks });
      blocks = [];
    }
    for (const block of section.elements) {
      if (block.type === 'page_break') {
        flush(true);
      } else {
        if ((block.type === 'paragraph' || block.type === 'heading') && block.page_break_before && blocks.length) flush();
        blocks.push(block);
      }
    }
    if (blocks.length || !parts.length || !section.elements.length || section.elements.at(-1)?.type === 'page_break') flush(true);
  }
  return parts;
}

function WordViewer({ sections }: { sections: OfficeSection[] }) {
  const parts = useMemo(() => splitWord(sections), [sections]);
  const [part, setPart] = useState(0);
  const [page, setPage] = useState(0);
  const [counts, setCounts] = useState<Record<number, number>>({});
  const [lastPage, setLastPage] = useState(false);
  const [zoom, setZoom] = useState(0);
  const { ref, size } = useAvailableSize();
  const flowRef = useRef<HTMLDivElement>(null);
  const current = parts[part];
  const g = geometry(current?.page_setup);
  const gap = 48;
  const total = counts[part] || 1;
  const fit = Math.min(1.25, Math.max(.12, (size.width - 34) / g.width));
  const scale = zoom ? zoom / 100 : fit;
  const measure = () => {
    const node = flowRef.current;
    if (!node) return;
    const count = Math.max(1, Math.ceil((node.scrollWidth - g.contentWidth - 2) / (g.contentWidth + gap)) + 1);
    setCounts((previous) => previous[part] === count ? previous : { ...previous, [part]: count });
    setPage((previous) => Math.min(previous, count - 1));
    if (lastPage) { setPage(count - 1); setLastPage(false); }
  };
  useLayoutEffect(() => {
    const node = flowRef.current;
    if (!node) return;
    let alive = true;
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    void document.fonts.ready.then(() => { if (alive) measure(); });
    return () => { alive = false; observer.disconnect(); };
  }, [part, current, g.contentWidth, g.contentHeight, lastPage]);
  function next() {
    if (page + 1 < total) setPage(page + 1);
    else if (part + 1 < parts.length) { setPart(part + 1); setPage(0); }
  }
  function previous() {
    if (page > 0) setPage(page - 1);
    else if (part > 0) { setPart(part - 1); setPage(0); setLastPage(true); }
  }
  return <>
    <div className="office-view-toolbar">
      <div className="office-page-nav">
        <IconButton label="上一阅读页" disabled={part === 0 && page === 0} onClick={previous}><ChevronLeft size={18} /></IconButton>
        <span role="status" aria-label="Word 阅读分页">第 {part + 1} / {parts.length || 1} 节 · {page + 1} / {total} 页</span>
        <IconButton label="下一阅读页" disabled={part + 1 >= parts.length && page + 1 >= total} onClick={next}><ChevronRight size={18} /></IconButton>
      </div>
      {parts.length > 1 && <select aria-label="文档节" value={part} onChange={(event) => { setPart(Number(event.target.value)); setPage(0); }}>
        {parts.map((section, index) => <option key={index} value={index}>{index + 1}. {section.title || '文档节'}</option>)}
      </select>}
      <ZoomControls zoom={zoom} fitPercent={fit * 100} onZoom={setZoom} />
    </div>
    <div className="office-stage" ref={ref}>
      {current ? <Paper width={g.width} height={g.height} scale={scale} className="office-word-paper">
        <div className="office-word-header office-rich" style={{ left: g.left, right: g.right, top: bounded(twips(current.page_setup?.header_distance_twips), 25, 0, g.top), height: Math.max(0, g.top - bounded(twips(current.page_setup?.header_distance_twips), 25, 0, g.top)) }}>
          <RichBlocks blocks={(page === 0 ? current.first_page_header || current.header : page % 2 === 1 ? current.even_page_header || current.header : current.header)?.content || []} />
        </div>
        <div className="office-word-window" style={{ left: g.left, top: g.top, width: g.contentWidth, height: g.contentHeight }}>
          <div className="office-word-flow office-rich" ref={flowRef} onLoadCapture={measure} style={{ width: g.contentWidth, height: g.contentHeight, columnWidth: g.contentWidth, columnGap: gap, transform: 'translateX(-' + page * (g.contentWidth + gap) + 'px)', '--office-content-height': g.contentHeight + 'px' } as CSSProperties}>
            <RichBlocks blocks={current.elements} />
          </div>
        </div>
        <div className="office-word-footer office-rich" style={{ left: g.left, right: g.right, bottom: bounded(twips(current.page_setup?.footer_distance_twips), 25, 0, g.bottom), height: Math.max(0, g.bottom - bounded(twips(current.page_setup?.footer_distance_twips), 25, 0, g.bottom)) }}>
          <RichBlocks blocks={(page === 0 ? current.first_page_footer || current.footer : page % 2 === 1 ? current.even_page_footer || current.footer : current.footer)?.content || []} />
        </div>
      </Paper> : <div className="office-empty">文档没有可显示的内容。</div>}
    </div>
    <div className="office-view-footnote">阅读分页根据文档结构、页面尺寸及当前字体生成。</div>
  </>;
}

function SlidesViewer({ sections }: { sections: OfficeSection[] }) {
  const [index, setIndex] = useState(0);
  const [zoom, setZoom] = useState(0);
  const [flow, setFlow] = useState(false);
  const [notes, setNotes] = useState(false);
  const { ref, size } = useAvailableSize();
  const section = sections[index];
  const g = geometry(section?.page_setup, true);
  const fit = Math.max(.10, Math.min(1.5, (size.width - 34) / g.width, (size.height - 34) / g.height));
  const scale = zoom ? zoom / 100 : fit;
  const positioned = section?.elements.filter((block) => position(block)) || [];
  const flowing = section?.elements.filter((block) => !position(block)) || [];
  const background = rgb(section?.background_rgb);
  const dark = section?.background_rgb && section.background_rgb.reduce((sum, x) => sum + x, 0) < 300;
  return <>
    <div className="office-view-toolbar">
      <div className="office-page-nav">
        <IconButton label="上一张幻灯片" disabled={!index} onClick={() => setIndex(index - 1)}><ChevronLeft size={18} /></IconButton>
        <span role="status" aria-label="幻灯片页码">{index + 1} / {sections.length || 1}</span>
        <IconButton label="下一张幻灯片" disabled={index + 1 >= sections.length} onClick={() => setIndex(index + 1)}><ChevronRight size={18} /></IconButton>
      </div>
      <Button variant={flow ? 'primary' : 'secondary'} onClick={() => setFlow(!flow)}>{flow ? '幻灯片视图' : '内容视图'}</Button>
      <Button variant="secondary" disabled={!section?.speaker_notes?.length} onClick={() => setNotes(!notes)}>{notes ? '隐藏备注' : '演讲者备注'}</Button>
      <ZoomControls zoom={zoom} fitPercent={flow ? 100 : fit * 100} onZoom={setZoom} />
    </div>
    <div className="office-slides-layout">
      <nav className="office-slide-list" aria-label="幻灯片列表">
        {sections.map((slide, i) => <button key={i} className={index === i ? 'active' : ''} aria-current={index === i ? 'page' : undefined} onClick={() => setIndex(i)}><span className="office-slide-mini" style={{ background: rgb(slide.background_rgb) }}><Presentation size={21} /></span><span><strong>{i + 1}</strong> {slide.title || '幻灯片 ' + (i + 1)}{slide.hidden ? '（隐藏）' : ''}</span></button>)}
      </nav>
      <div className="office-stage office-slide-stage" ref={ref}>
        {!section ? <div className="office-empty">演示文稿没有幻灯片。</div> : flow
          ? <div className="office-flow-view office-rich" style={{ zoom: zoom ? zoom / 100 : 1 }}><RichBlocks blocks={section.elements} /></div>
          : <Paper width={g.width} height={g.height} scale={scale} className="office-slide-paper" style={{ background, color: dark ? '#fff' : '#202734' }}>
            <div className="office-slide-flow office-rich" style={{ padding: Math.max(18, g.left || 36), fontSize: bounded(g.width / 42, 18, 15, 34) }}><RichBlocks blocks={flowing} /></div>
            {positioned.map((block, i) => <div key={i} className="office-slide-object office-rich" style={position(block) || {}}><RichBlocks blocks={[block]} /></div>)}
          </Paper>}
      </div>
    </div>
    {notes && section?.speaker_notes?.length ? <section className="office-speaker-notes office-rich"><h3>演讲者备注</h3><RichBlocks blocks={section.speaker_notes} /></section> : null}
  </>;
}

function columnName(column: number) {
  let n = column + 1, value = '';
  while (n > 0) { n--; value = String.fromCharCode(65 + n % 26) + value; n = Math.floor(n / 26); }
  return value;
}
function address(value: string) {
  const match = /^([A-Z]{1,3})([1-9][0-9]{0,6})$/i.exec(value.trim());
  if (!match) return null;
  const column = [...match[1].toUpperCase()].reduce((sum, letter) => sum * 26 + letter.charCodeAt(0) - 64, 0) - 1;
  return { row: Number(match[2]) - 1, column };
}

function WorkbookViewer({ data, onRequest, request, busy }: { data: OfficeData; onRequest: (change: Partial<Request>) => void; request: Request; busy: boolean }) {
  const sheet = data.sheet;
  const [zoom, setZoom] = useState(100);
  const [selected, setSelected] = useState<{ row: number; column: number; cell: SheetCell } | null>(null);
  const [goto, setGoto] = useState('');
  const [invalid, setInvalid] = useState(false);
  const stage = useRef<HTMLDivElement>(null);
  useEffect(() => { setSelected(null); setGoto(''); setInvalid(false); stage.current?.scrollTo(0, 0); }, [sheet?.index, sheet?.row, sheet?.column, request.formatted]);
  if (!sheet) return <div className="office-empty">工作簿没有可显示的工作表。</div>;
  const selectSheet = (index: number) => onRequest({ sheet: index, row: 0, column: 0 });
  const rowEnd = sheet.row + sheet.rows;
  const columnEnd = sheet.column + sheet.columns;
  function jump() {
    if (busy) return;
    const cell = address(goto);
    if (!cell || cell.row >= sheet!.total_rows || cell.column >= sheet!.total_columns) { setInvalid(true); return; }
    setInvalid(false);
    onRequest(cell);
  }
  const formatted = !!request.formatted && data.formatted_section;
  return <>
    <div className="office-view-toolbar">
      <div className="office-page-nav">
        <IconButton label="上一张工作表" disabled={busy || sheet.index === 0} onClick={() => selectSheet(sheet.index - 1)}><ChevronLeft size={18} /></IconButton>
        <select aria-label="选择工作表" value={sheet.index} disabled={busy} onChange={(event) => selectSheet(Number(event.target.value))}>{data.sheets.map((item, i) => <option key={i} value={i}>{item.name}{item.hidden ? '（隐藏）' : ''}</option>)}</select>
        <IconButton label="下一张工作表" disabled={busy || sheet.index + 1 >= data.sheets.length} onClick={() => selectSheet(sheet.index + 1)}><ChevronRight size={18} /></IconButton>
      </div>
      {data.formatted_available && <Button variant={request.formatted ? 'primary' : 'secondary'} disabled={busy} onClick={() => onRequest({ formatted: !request.formatted })}><Grid3X3 size={15} />{request.formatted ? '单元格视图' : '格式视图'}</Button>}
      <ZoomControls zoom={zoom} onZoom={setZoom} />
    </div>
    {!formatted && <div className="office-sheet-tools">
      <div className="office-page-nav">
        <IconButton label="上一组行" disabled={busy || sheet.row === 0} onClick={() => onRequest({ row: Math.max(0, sheet.row - 80) })}><ChevronLeft size={16} /></IconButton>
        <span>{sheet.row + 1}–{rowEnd} 行 / {sheet.total_rows}</span>
        <IconButton label="下一组行" disabled={busy || rowEnd >= sheet.total_rows} onClick={() => onRequest({ row: rowEnd })}><ChevronRight size={16} /></IconButton>
      </div>
      <div className="office-page-nav">
        <IconButton label="上一组列" disabled={busy || sheet.column === 0} onClick={() => onRequest({ column: Math.max(0, sheet.column - 24) })}><ChevronLeft size={16} /></IconButton>
        <span>{columnName(sheet.column)}–{columnName(columnEnd - 1)} 列 / {sheet.total_columns}</span>
        <IconButton label="下一组列" disabled={busy || columnEnd >= sheet.total_columns} onClick={() => onRequest({ column: columnEnd })}><ChevronRight size={16} /></IconButton>
      </div>
      <form className="office-goto" onSubmit={(event) => { event.preventDefault(); jump(); }}>
        <TextInput aria-label="跳转到单元格" placeholder="如 A120" value={goto} disabled={busy} aria-invalid={invalid} onChange={(event) => { setGoto(event.target.value); setInvalid(false); }} />
        <Button variant="secondary" type="submit" disabled={busy || !goto.trim()}>跳转</Button>
      </form>
      {invalid && <span role="alert" className="office-cell-error">单元格超出数据范围</span>}
    </div>}
    {!formatted && <div className="office-formula-bar">
      <strong>{selected ? columnName(selected.column) + (selected.row + 1) : '单元格'}</strong>
      <span className="office-fx">fx</span>
      <input aria-label="单元格公式或值" readOnly value={selected ? selected.cell.formula ? '=' + selected.cell.formula : selected.cell.value : ''} placeholder="选择单元格查看完整内容和公式" />
      {selected && <CopyButton text={selected.cell.formula ? '=' + selected.cell.formula : selected.cell.value} label="复制" />}
    </div>}
    <div ref={stage} className="office-sheet-stage" aria-busy={busy}>
      {formatted ? <div className="office-formatted-sheet office-rich" style={{ zoom: zoom / 100 }}><RichBlocks blocks={data.formatted_section!.elements} /></div>
        : <table className="office-grid" aria-label="工作表单元格" style={{ zoom: zoom / 100 }}>
          <thead><tr><th className="office-grid-corner" scope="col">#</th>{Array.from({ length: sheet.columns }, (_, i) => <th key={i} scope="col">{columnName(sheet.column + i)}</th>)}</tr></thead>
          <tbody>{sheet.cells.map((row, i) => <tr key={i}><th scope="row">{sheet.row + i + 1}</th>{row.map((cell, j) => {
            const r = sheet.row + i, c = sheet.column + j;
            return <td key={j} className={'office-grid-cell ' + cell.kind + (selected?.row === r && selected.column === c ? ' active' : '')}>
              <button type="button" aria-label={columnName(c) + (r + 1)} title={cell.formula ? '=' + cell.formula : cell.value} onClick={() => setSelected({ row: r, column: c, cell })}>{cell.value || (cell.formula ? '=' + cell.formula : '')}</button>
            </td>;
          })}</tr>)}</tbody>
        </table>}
    </div>
    <nav className="office-sheet-tabs" aria-label="工作表列表">{data.sheets.map((item, i) => <button key={i} type="button" disabled={busy} aria-current={i === sheet.index ? 'page' : undefined} className={i === sheet.index ? 'active' : ''} onClick={() => selectSheet(i)}>{item.name}{item.hidden ? '（隐藏）' : ''}</button>)}</nav>
  </>;
}

type PreviewProps = { file: OfficeFile; onClose: () => void; onReadText?: () => void };
export default function OfficePreview(props: PreviewProps) {
  return props.file.image_asset || isImage(props.file.extension) ? <ImagePreview {...props} /> : <DocumentPreview {...props} />;
}

function DocumentPreview({ file, onClose, onReadText }: PreviewProps) {
  const isPdf = file.extension.toLowerCase() === 'pdf';
  const nativeAvailable = officeKind(file.extension) !== null;
  const [mode, setMode] = useState<'structured' | 'layout'>(nativeAvailable ? 'structured' : 'layout');
  const [capabilities, setCapabilities] = useState<LayoutCapabilities | null>(null);
  const [layoutRefresh, setLayoutRefresh] = useState(0);
  const [request, setRequest] = useState<Request>({ attempt: 0 });
  const [data, setData] = useState<OfficeData | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [downloadError, setDownloadError] = useState('');
  const [downloading, setDownloading] = useState(false);
  const panel = useRef<HTMLElement>(null);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  const url = previewPath(file, request);
  useEffect(() => {
    const controller = new AbortController();
    api<LayoutCapabilities>('/preview/capabilities', { signal: controller.signal })
      .then((value) => { if (!controller.signal.aborted) setCapabilities(value); })
      .catch(() => { if (!controller.signal.aborted) setCapabilities({ office_layout: false, pdf: true, max_file_size_mb: 256 }); });
    return () => controller.abort();
  }, []);
  useEffect(() => {
    if (mode !== 'structured') { setLoading(false); return; }
    const controller = new AbortController();
    setLoading(true);
    setError('');
    api<OfficeData>(url, { signal: controller.signal }).then((value) => {
      if (!controller.signal.aborted) setData(value);
    }).catch((error) => {
      if (!controller.signal.aborted) setError(errorText(error));
    }).finally(() => {
      if (!controller.signal.aborted) setLoading(false);
    });
    return () => controller.abort();
  }, [url, request.attempt, mode]);
  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    const handler = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopImmediatePropagation();
        closeRef.current();
      }
      if (event.key === 'Tab') {
        const items = panel.current?.querySelectorAll<HTMLElement>('button:not(:disabled),input:not(:disabled),select:not(:disabled),[tabindex="0"]');
        if (!items?.length) return;
        const first = items[0], last = items[items.length - 1];
        if (event.shiftKey && (document.activeElement === first || !panel.current?.contains(document.activeElement))) { event.preventDefault(); last.focus(); }
        else if (!event.shiftKey && (document.activeElement === last || !panel.current?.contains(document.activeElement))) { event.preventDefault(); first.focus(); }
      }
    };
    const overflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    document.addEventListener('keydown', handler, true);
    panel.current?.querySelector<HTMLElement>('button')?.focus();
    return () => {
      document.removeEventListener('keydown', handler, true);
      document.body.style.overflow = overflow;
      previous?.focus();
    };
  }, []);
  function update(change: Partial<Request>) {
    setRequest((current) => ({ ...current, sheet: data?.sheet?.index, row: data?.sheet?.row, column: data?.sheet?.column, ...change, revision: data?.revision, attempt: current.attempt + 1 }));
  }
  function reload() {
    if (mode === 'layout') { setLayoutRefresh((value) => value + 1); return; }
    setData(null);
    setRequest((current) => ({ attempt: current.attempt + 1 }));
  }
  async function download() {
    if (!file.root_id || file.relative_path === undefined || downloading) return;
    setDownloading(true);
    setDownloadError('');
    try {
      const url = '/api/roots/' + encodeURIComponent(file.root_id) + '/file?' + new URLSearchParams({ path: file.relative_path });
      await saveDownload(file.title, () => fetch(url, { headers: authHeaders() }), () => api<{ id: string }>('/roots/' + encodeURIComponent(file.root_id!) + '/download-ticket', { method: 'POST', body: JSON.stringify({ paths: [file.relative_path] }) }));
    } catch (error) { setDownloadError(errorText(error)); }
    finally { setDownloading(false); }
  }
  return createPortal(<div className="office-overlay">
    <section className="office-dialog" role="dialog" aria-modal="true" aria-label={isPdf ? "PDF 文档预览" : "Office 文档预览"} ref={panel}>
      <header className="office-dialog-header">
        <div className="office-document-name">
          <FileBadge extension={file.extension} />
          <div><h2 title={file.title}>{file.title}</h2><p>{file.extension.toUpperCase()} · {mode === 'layout' ? '版式预览' : 'Office 预览'}{data?.author ? ' · ' + data.author : ''}</p></div>
        </div>
        <div className="office-header-actions">
          {nativeAvailable && capabilities?.office_layout && <Button variant={mode === 'layout' ? 'primary' : 'secondary'} onClick={() => setMode(mode === 'layout' ? 'structured' : 'layout')}>{mode === 'layout' ? '结构化预览' : '版式预览'}</Button>}
          {onReadText && <Button variant="secondary" onClick={onReadText}><FileText size={16} />索引正文</Button>}
          {file.root_id && file.relative_path !== undefined && <IconButton label="下载原始文件" disabled={downloading} onClick={() => void download()}><ArrowDownToLine size={18} /></IconButton>}
          <IconButton label={isPdf ? "刷新 PDF 预览" : "刷新 Office 预览"} disabled={mode === "structured" && loading} onClick={reload}><RefreshCw size={17} /></IconButton>
          <IconButton label={isPdf ? "关闭 PDF 预览" : "关闭 Office 预览"} onClick={onClose}><X size={22} /></IconButton>
        </div>
      </header>
      {((mode === "structured" && error) || downloadError) && <div className="office-error" role="alert"><AlertCircle size={18} /><span>{downloadError || error}</span>{mode === "structured" && error && <Button variant="secondary" onClick={reload}>重新读取文件</Button>}</div>}
      {mode === "structured" && data?.warnings.length ? <details className="office-warnings"><summary>{data.warnings.length} 条解析提示</summary><ul>{data.warnings.map((warning, index) => <li key={index}>{warning}</li>)}</ul></details> : null}
      {mode === "structured" && loading && !data ? <div className="office-empty" role="status"><LoaderCircle className="spin" size={24} />正在解析原始 Office 文件…</div> : null}
      {mode === "structured" && data && data.kind === 'word' && <WordViewer sections={data.sections} />}
      {mode === "structured" && data && data.kind === 'slides' && <SlidesViewer sections={data.sections} />}
      {mode === "structured" && data && data.kind === 'workbook' && <WorkbookViewer data={data} request={request} onRequest={update} busy={loading} />}
      {mode === "structured" && !data && error && <div className="office-empty"><FileText size={32} />无法读取原始文件。{onReadText && <Button onClick={onReadText}>查看已索引正文</Button>}</div>}
      {mode === 'layout' && (isPdf || capabilities?.office_layout) && (
        <Suspense fallback={<div className="office-empty" role="status"><LoaderCircle className="spin" size={22} />正在加载版式阅读器…</div>}>
          <LayoutViewer file={file} refresh={layoutRefresh} />
        </Suspense>
      )}
      {mode === 'layout' && !isPdf && capabilities === null && <div className="office-empty" role="status">正在读取版式预览配置…</div>}
      {mode === 'layout' && !isPdf && capabilities && !capabilities.office_layout && <div className="office-empty"><FileText size={28} /><strong>此格式需要启用 LibreOffice 版式预览</strong><span>请在服务器上安装 LibreOffice 并设置 DOCUMENT_INDEXER_OFFICE_RENDERER 为其可执行文件的绝对路径。</span>{onReadText && <Button onClick={onReadText}>查看已索引正文</Button>}</div>}
      <footer className="office-statusbar"><span title={file.path}>{file.path}</span>{mode === "structured" && loading && data && <span role="status">正在读取工作表…</span>}<span>本地解析 · 只读预览</span></footer>
    </section>
  </div>, document.body);
}
