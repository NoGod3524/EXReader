export type Bytes = Uint8Array | ArrayBuffer;
export type Quad = [number, number, number, number, number, number, number, number];
export type Rect = [number, number, number, number];
export interface EngineOptions { fallback?: Bytes; wasmBinary?: Bytes }
export interface PageInfo {
  width: number; height: number; rotation: number; label: string | null;
  bounds: Rect; matrix: [number, number, number, number, number, number];
}
export interface Tile { x: number; y: number; w: number; h: number; scale: number }
export interface Bitmap { width: number; height: number; rgba: Uint8ClampedArray }
export interface Span { start: number; end: number; flags: number; quad: Quad; text: string }
export interface TextLayer {
  text: string; spans: Span[]; words: Span[];
  readingOrder?: ReadingItem[]; mcids?: MCIDRange[];
}
export interface ReadingOptions { rtl?: boolean; vertical?: boolean; yDown?: boolean }
/** Index into TextLayer.words, global line and column in reading order. Spanning rows have a null column. */
export interface ReadingItem { word: number; line: number; column: number | null }
/** Zero denotes page content, positive stream numbers identify Form XObjects. */
export interface MCIDReference { mcid: number; stream: number; page: number | null }
export interface MCIDRange { mcid: number; stream: number; start: number; end: number; text: string }
/** Older extended modules return empty readingOrder and mcids arrays. */
export interface TextLayerSnapshot extends TextLayer { readingOrder: ReadingItem[]; mcids: MCIDRange[] }
export interface Annotation {
  id: string; kind: string; bounds: Rect; quads: Quad[]; author: string; contents: string;
  properties: Record<string,string>; page: number | null; uri: string | null;
}
export interface NavigationItem {
  title: string | null; role: string; alt: string | null; page: number | null;
  parent: number | null; tagged: boolean; mcids?: MCIDReference[];
}
export interface StructureItem extends NavigationItem { mcids: MCIDReference[] }
export interface FormField {
  name: string; kind: number; flags: number; issues: number; maxLength: number;
  required: boolean; readOnly: boolean; values: string[];
  options: { value: string; label: string }[];
  widgets: { bounds: Rect; onState: string | null }[];
}
export interface PDFEngine {
  readonly extended: boolean;
  readonly pageCount: number;
  open(bytes: Bytes, options?: { password?: string | Bytes }): number;
  pageInfo(page: number): PageInfo;
  render(page: number, width?: number): Bitmap;
  renderTile(page: number, tile: Tile): Bitmap;
  text(page: number): string;
  textLayer(page: number, options?: ReadingOptions): TextLayerSnapshot;
  annotations(page: number): Annotation[];
  links(page: number): Annotation[];
  metadata(): Record<string,string>;
  outline(): NavigationItem[];
  structure(): StructureItem[];
  formFields(page: number): FormField[];
  setFormField(name: string, value: string | readonly string[]): Uint8Array;
  save(): Uint8Array;
  close(): void;
  destroy(): void;
}
export type PDFWorkerEngine = {
  [K in keyof PDFEngine]: PDFEngine[K] extends (...args: infer A) => infer R
    ? (...args: A) => Promise<R> : PDFEngine[K]
};
export function createPDFEngine(options?: EngineOptions): Promise<PDFEngine>;
export function createPDFWorkerEngine(options?: EngineOptions): Promise<PDFWorkerEngine>;
export function renderTextLayer(container: HTMLElement, layer: TextLayer, info: PageInfo,
  options?: { scale?: number }): HTMLElement;
export function renderAnnotationLayer(container: HTMLElement, annotations: Annotation[], info: PageInfo,
  options?: { scale?: number; onNavigate?: (page: number) => void }): HTMLElement;
