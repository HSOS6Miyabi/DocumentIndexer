import { Fragment, type CSSProperties, type ReactNode } from 'react';
import { ImageOff } from 'lucide-react';
import type { Alignment, Inline, OfficeBlock, ParagraphBlock, RGB, TableCell } from './officeTypes';

export function bounded(value: number | undefined, fallback: number, min = 0, max = 10000) {
  return typeof value === 'number' && Number.isFinite(value) ? Math.max(min, Math.min(max, value)) : fallback;
}
export function rgb(value?: RGB) {
  return value?.length === 3 ? 'rgb(' + value.map((n) => bounded(n, 0, 0, 255)).join(',') + ')' : undefined;
}
export function twips(value?: number) {
  return value === undefined ? undefined : bounded(value / 15, 0, -1200, 10000);
}
export function emu(value?: number) {
  return value === undefined ? undefined : bounded(value / 9525, 0, -10000, 10000);
}
function alignment(value?: Alignment): CSSProperties['textAlign'] {
  return value === 'distribute' ? 'justify' : value;
}

function inlineStyle(run: Inline): CSSProperties {
  const underline = run.underline && run.underline !== 'none';
  const lines = [underline && 'underline', run.strikethrough && 'line-through'].filter(Boolean).join(' ');
  const family = run.font_name?.replace(/[^\p{L}\p{N} _.-]/gu, '').slice(0, 120);
  return {
    fontWeight: run.bold ? 700 : undefined,
    fontStyle: run.italic ? 'italic' : undefined,
    textDecorationLine: lines || (run.hyperlink ? 'underline' : undefined),
    textDecorationStyle: run.underline === 'double' ? 'double' : run.underline === 'wave' ? 'wavy' : run.underline === 'dotted' ? 'dotted' : run.underline === 'dash' ? 'dashed' : undefined,
    color: rgb(run.color) || (run.hyperlink ? '#1756a9' : undefined),
    backgroundColor: rgb(run.highlight),
    fontFamily: family ? '"' + family + '", "Noto Sans CJK SC", sans-serif' : undefined,
    fontSize: run.font_size_half_pt === undefined ? undefined : bounded(run.font_size_half_pt / 2, 11, 3, 200) + 'pt',
    verticalAlign: run.vertical_align === 'superscript' ? 'super' : run.vertical_align === 'subscript' ? 'sub' : undefined,
    textTransform: run.all_caps ? 'uppercase' : undefined,
    fontVariant: run.small_caps ? 'small-caps' : undefined,
    letterSpacing: run.char_spacing_half_pt === undefined ? undefined : bounded(run.char_spacing_half_pt / 2, 0, -10, 30) + 'pt',
  };
}
function Runs({ runs }: { runs: Inline[] }) {
  return <>{runs.map((run, index) => {
    if (run.type === 'line_break') return <br key={index} />;
    if (run.type === 'text') return <span key={index} style={inlineStyle(run)} title={run.hyperlink_tooltip || run.hyperlink}>{run.text}</span>;
    if (run.type === 'footnote_ref' || run.type === 'endnote_ref' || run.type === 'comment_ref') return <sup key={index}>{run.marker || run.note_id || ''}</sup>;
    return null;
  })}</>;
}
function paragraphStyle(block: ParagraphBlock): CSSProperties {
  const line = block.line_spacing;
  return {
    textAlign: alignment(block.alignment),
    marginLeft: twips(block.indent_left_twips),
    marginRight: twips(block.indent_right_twips),
    marginTop: twips(block.space_before_twips),
    marginBottom: twips(block.space_after_twips),
    textIndent: twips(block.first_line_indent_twips),
    backgroundColor: rgb(block.background_color),
    lineHeight: line?.auto !== undefined ? bounded(line.auto / 240, 1.2, .6, 8)
      : line?.multiple !== undefined ? bounded(line.multiple / 240, 1.2, .6, 8)
      : line?.exact !== undefined ? bounded(line.exact / 20, 12, 3, 200) + 'pt'
      : line?.at_least !== undefined ? bounded(line.at_least / 20, 12, 3, 200) + 'pt' : undefined,
    breakInside: block.keep_together ? 'avoid' : undefined,
    breakAfter: block.keep_with_next ? 'avoid' : undefined,
  };
}
const imageMime: Record<string, string> = { png: 'image/png', jpeg: 'image/jpeg', gif: 'image/gif', bmp: 'image/bmp', tiff: 'image/tiff' };
function ImageFallback({ label }: { label: string }) {
  return <div className="office-image-fallback"><ImageOff size={19} /><span>{label}</span></div>;
}
function Cell({ cell, header, padding }: { cell: TableCell; header?: boolean; padding?: number }) {
  const Tag = header ? 'th' : 'td';
  const style: CSSProperties = {
    backgroundColor: rgb(cell.background_color),
    textAlign: alignment(cell.text_align),
    verticalAlign: cell.vertical_align === 'center' ? 'middle' : cell.vertical_align === 'bottom' ? 'bottom' : 'top',
    width: twips(cell.width_twips),
    padding: cell.padding ? [cell.padding.top_twips, cell.padding.right_twips, cell.padding.bottom_twips, cell.padding.left_twips].map((v) => (twips(v) ?? 4) + 'px').join(' ') : padding,
  };
  return <Tag
    colSpan={bounded(cell.col_span, 1, 1, 1000)}
    rowSpan={bounded(cell.row_span, 1, 1, 1000)}
    style={style}
    title={cell.formula ? '=' + cell.formula : cell.number_format}
  ><RichBlocks blocks={cell.content} /></Tag>;
}
function RichBlock({ block }: { block: OfficeBlock }): ReactNode {
  switch (block.type) {
    case 'paragraph':
      return <p style={paragraphStyle(block)}><Runs runs={block.content} />{block.content.length === 0 && '\u00a0'}</p>;
    case 'heading': {
      const level = bounded(block.level, 1, 1, 6);
      return <div role="heading" aria-level={level} className={'office-heading office-heading-' + level} style={paragraphStyle(block)}><Runs runs={block.content} /></div>;
    }
    case 'table':
      return <table className="office-rich-table" style={{ width: twips(block.width_twips) ?? '100%', marginLeft: block.alignment === 'center' || block.alignment === 'right' ? 'auto' : twips(block.indent_left_twips), marginRight: block.alignment === 'center' ? 'auto' : undefined }}>
        {block.caption && <caption>{block.caption}</caption>}
        {block.column_widths_twips && block.column_widths_twips.length > 0 && <colgroup>{block.column_widths_twips.map((width, index) => <col key={index} style={{ width: twips(width) }} />)}</colgroup>}
        <tbody>{block.rows.map((row, index) => <tr key={index} style={{ height: twips(row.height_twips) }}>{row.cells.map((cell, cellIndex) => <Cell key={cellIndex} cell={cell} header={row.is_header} padding={twips(block.cell_padding_twips)} />)}</tr>)}</tbody>
      </table>;
    case 'list': {
      const Tag = block.ordered ? 'ol' : 'ul';
      const markers: Record<string, string> = { lower_roman: 'lower-roman', upper_roman: 'upper-roman', lower_alpha: 'lower-alpha', upper_alpha: 'upper-alpha', square: 'square', circle: 'circle', decimal: 'decimal' };
      return <Tag start={block.ordered ? block.start_number : undefined} style={{ listStyleType: markers[block.style || ''] || (block.ordered ? 'decimal' : 'disc'), marginLeft: bounded(block.level, 0, 0, 10) * 16 }}>
        {block.items.map((item, index) => <li key={index}><RichBlocks blocks={item.content} />{item.nested && <RichBlock block={item.nested} />}</li>)}
      </Tag>;
    }
    case 'image': {
      const mime = imageMime[block.format || ''];
      const label = block.alt_text || '文档内嵌图片';
      if (!mime || !block.data || !/^[A-Za-z0-9+/=\r\n]+$/.test(block.data)) return <ImageFallback label={label + '（无法显示此图片格式）'} />;
      return <img className="office-rich-image" alt={label} src={'data:' + mime + ';base64,' + block.data} style={{ width: emu(block.display_width_emu) || block.pixel_width, maxHeight: 'var(--office-content-height, 700px)' }} onError={(event) => { event.currentTarget.classList.add('office-image-error'); }} />;
    }
    case 'text_box':
      return <div className="office-text-box" style={{ width: emu(block.width_emu) }}><RichBlocks blocks={block.content} /></div>;
    case 'shape': {
      const width = bounded(emu(block.width_emu), 1, 1, 5000);
      const height = bounded(emu(block.height_emu), 1, 1, 5000);
      const stroke = rgb(block.stroke_rgb) || 'currentColor';
      const strokeWidth = bounded(emu(block.stroke_w_emu), 1, .2, 40);
      return <svg className="office-vector-shape" width={width} height={height} viewBox={'0 0 ' + width + ' ' + height} aria-hidden="true">
        {block.kind === 'line' ? <line x1={0} y1={0} x2={width} y2={height} stroke={stroke} strokeWidth={strokeWidth} /> : <rect x={0} y={0} width={width} height={height} fill={rgb(block.fill_rgb) || 'none'} stroke={stroke} strokeWidth={strokeWidth} />}
      </svg>;
    }
    case 'footnote':
    case 'endnote':
      return <aside className="office-note"><sup>{block.marker || block.id}</sup><RichBlocks blocks={block.content} /></aside>;
    case 'code_block':
      return <pre>{block.content}</pre>;
    case 'thematic_break':
      return <hr />;
    case 'column_break':
      return <div className="office-column-break" />;
    case 'page_break':
      return <div className="office-page-break" />;
    default:
      return null;
  }
}

export function RichBlocks({ blocks }: { blocks: OfficeBlock[] }) {
  return <>{blocks.map((block, index) => <Fragment key={index}><RichBlock block={block} /></Fragment>)}</>;
}

export function position(block: OfficeBlock): CSSProperties | null {
  if ((block.type === 'paragraph' || block.type === 'heading') && block.frame_position) {
    const frame = block.frame_position;
    return { left: twips(frame.x_twips), top: twips(frame.y_twips), width: twips(frame.width_twips), minHeight: twips(frame.height_twips) };
  }
  if ((block.type === 'text_box' || block.type === 'shape') && block.x_emu != null && block.y_emu != null) {
    return { left: emu(block.x_emu), top: emu(block.y_emu), width: emu(block.width_emu), minHeight: emu(block.height_emu) };
  }
  if (block.type === 'image' && block.positioning && typeof block.positioning === 'object' && block.positioning.floating) {
    const image = block.positioning.floating;
    return { left: emu(image.x_emu), top: emu(image.y_emu), width: emu(image.width_emu), minHeight: emu(image.height_emu) };
  }
  return null;
}
