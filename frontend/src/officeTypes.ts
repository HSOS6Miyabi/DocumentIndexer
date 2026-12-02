export interface OfficeFile {
  document_id: string | null;
  root_id?: string;
  relative_path?: string;
  title: string;
  path: string;
  extension: string;
  image_asset?: string;
  image_chunk?: string;
  initial_page?: number;
}

export function officeKind(extension: string): OfficeKind | null {
  const value = extension.toLowerCase();
  if (['doc', 'dot', 'docx', 'docm', 'dotx', 'dotm'].includes(value)) return 'word';
  if (['xls', 'xlt', 'xlsx', 'xlsm', 'xltx', 'xltm', 'xlam', 'xlsb', 'ods'].includes(value)) return 'workbook';
  if (['ppt', 'pps', 'pot', 'pptx', 'pptm', 'ppsx', 'ppsm', 'potx', 'potm'].includes(value)) return 'slides';
  return null;
}

export function isLayoutOnly(extension: string) {
  return ['pdf', 'odt', 'ott', 'odp', 'otp', 'ots', 'rtf'].includes(extension.toLowerCase());
}

export function isImage(extension: string) {
  return ['png', 'jpg', 'jpeg', 'webp', 'gif'].includes(extension.toLowerCase());
}

export function isEmbeddedImage(extension: string, source?: string | null) {
  return !!source && isImage(source.split('.').at(-1) || '') &&
    (source.startsWith('word/media/') || source.startsWith('ppt/media/') ||
      source.startsWith('xl/media/') || source.startsWith('Pictures/') ||
      extension.toLowerCase() === 'epub');
}

export function visualSourceLabel(source: string) {
  const label = source.replace(/[\u0000-\u001f\u007f-\u009f]/g, '');
  const characters = Array.from(label);
  if (characters.length <= 100) return label;
  const name = Array.from(label.split('/').at(-1) || label);
  if (name.length <= 98 && label.includes('/')) return '…/' + name.join('');
  return '…' + characters.slice(-99).join('');
}

export function canPreviewFile(extension: string) {
  return officeKind(extension) !== null || isLayoutOnly(extension) || isImage(extension);
}

export interface LayoutCapabilities {
  office_layout: boolean;
  pdf: boolean;
  max_file_size_mb: number;
}

export type OfficeKind = 'word' | 'workbook' | 'slides';
export type RGB = [number, number, number];
export type Alignment = 'left' | 'center' | 'right' | 'justify' | 'distribute';
export type LineSpacing = { auto?: number; multiple?: number; exact?: number; at_least?: number };
export interface FramePosition {
  x_twips: number;
  y_twips: number;
  width_twips: number;
  height_twips: number;
}
export interface Inline {
  type: string;
  text?: string;
  bold?: boolean;
  italic?: boolean;
  strikethrough?: boolean;
  underline?: string;
  hyperlink?: string;
  hyperlink_tooltip?: string;
  font_size_half_pt?: number;
  font_name?: string;
  color?: RGB;
  highlight?: RGB;
  vertical_align?: string;
  all_caps?: boolean;
  small_caps?: boolean;
  char_spacing_half_pt?: number;
  marker?: string;
  note_id?: number;
}
export interface ParagraphBlock {
  type: 'paragraph' | 'heading';
  content: Inline[];
  level?: number;
  alignment?: Alignment;
  indent_left_twips?: number;
  indent_right_twips?: number;
  first_line_indent_twips?: number;
  space_before_twips?: number;
  space_after_twips?: number;
  line_spacing?: LineSpacing;
  background_color?: RGB;
  frame_position?: FramePosition;
  page_break_before?: boolean;
  keep_with_next?: boolean;
  keep_together?: boolean;
  placeholder_role?: string;
}
export interface TableCell {
  content: OfficeBlock[];
  col_span: number;
  row_span: number;
  background_color?: RGB;
  vertical_align?: string;
  text_align?: Alignment;
  width_twips?: number;
  formula?: string;
  number_format?: string;
  wrap_text?: boolean;
  data_type?: string;
  raw_number?: number;
  padding?: { top_twips?: number; bottom_twips?: number; left_twips?: number; right_twips?: number };
}
export interface TableBlock {
  type: 'table';
  rows: { cells: TableCell[]; is_header?: boolean; height_twips?: number }[];
  column_widths_twips?: number[];
  alignment?: string;
  cell_padding_twips?: number;
  caption?: string;
  width_twips?: number;
  indent_left_twips?: number;
}
export interface ListBlock {
  type: 'list';
  ordered?: boolean;
  start_number?: number;
  style?: string;
  level?: number;
  items: { content: OfficeBlock[]; nested?: ListBlock }[];
}
export interface FloatingImage {
  x_emu: number;
  y_emu: number;
  width_emu: number;
  height_emu: number;
}
export interface ImageBlock {
  type: 'image';
  alt_text?: string;
  data?: string;
  format?: string;
  display_width_emu?: number;
  display_height_emu?: number;
  pixel_width?: number;
  pixel_height?: number;
  positioning?: 'inline' | { floating: FloatingImage };
}
export interface TextBoxBlock {
  type: 'text_box';
  content: OfficeBlock[];
  x_emu?: number;
  y_emu?: number;
  width_emu?: number;
  height_emu?: number;
}
export interface ShapeBlock {
  type: 'shape';
  kind: 'line' | 'rect';
  x_emu: number;
  y_emu: number;
  width_emu: number;
  height_emu: number;
  fill_rgb?: RGB;
  stroke_rgb?: RGB;
  stroke_w_emu?: number;
}
export type OfficeBlock = ParagraphBlock | TableBlock | ListBlock | ImageBlock | TextBoxBlock | ShapeBlock
  | { type: 'footnote' | 'endnote'; id: number; marker?: string; author?: string; content: OfficeBlock[] }
  | { type: 'code_block'; content: string; language?: string }
  | { type: 'thematic_break' | 'page_break' | 'column_break' };
export interface PageSetup {
  width_twips: number;
  height_twips: number;
  margin_top_twips: number;
  margin_bottom_twips: number;
  margin_left_twips: number;
  margin_right_twips: number;
  header_distance_twips?: number;
  footer_distance_twips?: number;
}
export interface OfficeSection {
  title?: string;
  elements: OfficeBlock[];
  page_setup?: PageSetup;
  break_type?: string;
  header?: { content: OfficeBlock[] };
  footer?: { content: OfficeBlock[] };
  first_page_header?: { content: OfficeBlock[] };
  first_page_footer?: { content: OfficeBlock[] };
  even_page_header?: { content: OfficeBlock[] };
  even_page_footer?: { content: OfficeBlock[] };
  speaker_notes?: OfficeBlock[];
  background_rgb?: RGB;
  hidden?: boolean;
}
export interface SheetCell {
  value: string;
  formula: string | null;
  kind: 'text' | 'number' | 'date' | 'boolean' | 'error';
}
export interface SheetPage {
  index: number;
  row: number;
  column: number;
  rows: number;
  columns: number;
  total_rows: number;
  total_columns: number;
  cells: SheetCell[][];
}
export interface OfficeData {
  kind: OfficeKind;
  format: string;
  revision: string;
  title: string;
  author: string | null;
  warnings: string[];
  sections: OfficeSection[];
  sheets: { name: string; hidden: boolean }[];
  sheet: SheetPage | null;
  formatted_available: boolean;
  formatted_section: OfficeSection | null;
}
