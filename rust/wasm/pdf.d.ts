export type Bytes = Uint8Array | ArrayBuffer;
export type Quad = [number, number, number, number, number, number, number, number];
export type Rect = [number, number, number, number];
export interface XfaField {
  name: string;
  templatePath: string;
  fromWidget: boolean;
  path: string | null;
  value: string;
  caption: string | null;
  onValue: string | null;
  offValue: string | null;
  kind: "text" | "numeric" | "date" | "check" | "choice" | "button" | "signature" | "other";
  calculation: "plain" | "computed" | "unsupported" | "unresolved" | "invalid";
  page: number;
  /** x, y, width, height in points relative to the page's top left. */
  bounds: Rect;
  maxLength: number;
  readOnly: boolean;
  required: boolean;
  hidden: boolean;
  approximate: boolean;
  multiline: boolean;
}
export interface PDFLayer {
  objectNumber: number;
  parent: number | null;
  name: string | null;
  intent: string | null;
  visible: boolean;
  defaultVisible: boolean;
  locked: boolean;
}
/** Cryptographic integrity only. No issuer trust, revocation or timestamp validation. */
type DERBytes = Uint8Array | ArrayBuffer;
export type PDFSignatureOptions = {certificateSha256?: string} & (
  | {trustAnchors: DERBytes[]; crls?: DERBytes[]; /** YYYYMMDDHHMMSSZ */ validationTime: string}
  | {trustAnchors?: never; crls?: never; validationTime?: never}
);
export interface PDFSignatureCheck {
  status: "unsigned" | "incomplete-coverage" | "unsupported" | "malformed" |
    "digest-mismatch" | "invalid-signature" | "valid";
  digestBits: number;
  rsaBits: number;
  padding: "PSS" | "PKCS1-v1_5" | null;
  certificateSha256: string | null;
  integrityValid: boolean;
  certificatePinMatches: boolean | null;
  ecBits?: number;
  imprintBits?: number;
  timestampUtc?: string;
  chainChecked: boolean;
  chainStatus?: "unchecked" | "valid" | "untrusted" | "expired" | "not-yet-valid" | "wrong-usage" | "invalid";
  chainLength?: number;
  revocationStatus?: "unchecked" | "unknown" | "clear" | "revoked";
  /** Only present with an explicit policy. Requires a valid chain and complete, current CRLs. */
  trusted?: boolean;
}
/** Structural information only. No certificate or cryptographic verification. */
export interface PDFSignature {
  fieldName: string | null;
  filter: string | null;
  subFilter: string | null;
  signerName: string | null;
  reason: string | null;
  location: string | null;
  signingTime: string | null;
  page: number | null;
  bounds: Rect;
  byteRange: [number, number, number, number];
  contentsSize: number;
  hasValue: boolean;
  coversDocument: boolean;
}
export interface EngineOptions {
  /** Font for unembedded text and synthesized annotation labels. Without
   * this font, annotations missing an appearance retain only their graphics. */
  fallback?: Bytes | readonly (Bytes | {data: Bytes; faceIndex: number})[];
  wasmBinary?: Bytes;
}
export interface OpenOptions { password?: string | Bytes }
export interface OpenUrlOptions extends OpenOptions {
  chunkSize?: number;
  signal?: AbortSignal;
  fetch?: typeof globalThis.fetch;
}
export interface StreamStats {
  linearized: boolean; contentLength: number; rangeSupported: boolean;
  chunksFetched: number; bytesFetched: number;
}
export interface RenderOptions {
  signal?: AbortSignal;
  /** Larger numbers run first among pending pool jobs. */
  priority?: number;
}
export interface WorkerPoolOptions extends EngineOptions { workers?: number }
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
export interface ReadingOptions extends RenderOptions {
  rtl?: boolean; vertical?: boolean; yDown?: boolean;
  /** Infer the dominant horizontal direction and reorder mixed runs within each line. */
  bidi?: boolean;
}
/** Index into TextLayer.words, global line and column in reading order. Spanning rows have a null column. */
export interface ReadingItem { word: number; line: number; column: number | null }
/** Zero denotes page content, positive stream numbers identify Form XObjects. */
export interface MCIDReference { mcid: number; stream: number; page: number | null }
export interface MCIDRange { mcid: number; stream: number; start: number; end: number; text: string }
/** Older extended modules return empty readingOrder and mcids arrays. */
export interface TextLayerSnapshot extends TextLayer {
  readingOrder: ReadingItem[]; mcids: MCIDRange[];
  /** Reading-order copy. Byte offsets continue to refer to text. */
  readingText: string;
}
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
/** Memory-backed calls are synchronous. Await document operations after
 * openUrl or when passing a signal. Worker operations always return promises. */
export type PDFResult<T> = T | Promise<T>;
export interface PDFEngine {
  readonly extended: boolean;
  readonly pageCount: number;
  open(bytes: Bytes, options?: OpenOptions): number;
  openUrl(url: string | URL, options?: OpenUrlOptions): Promise<number>;
  streamStats(): StreamStats | null;
  pageInfo(page: number): PDFResult<PageInfo>;
  render(page: number, width?: number, options?: RenderOptions): PDFResult<Bitmap>;
  renderTile(page: number, tile: Tile, options?: RenderOptions): PDFResult<Bitmap>;
  text(page: number): PDFResult<string>;
  textLayer(page: number, options?: ReadingOptions): PDFResult<TextLayerSnapshot>;
  annotations(page: number): PDFResult<Annotation[]>;
  links(page: number): PDFResult<Annotation[]>;
  metadata(): PDFResult<Record<string,string>>;
  ocgs(): PDFResult<PDFLayer[]>;
  signatures(): PDFResult<PDFSignature[]>;
  verifySignature(index: number, options?: PDFSignatureOptions): PDFResult<PDFSignatureCheck>;
  /** null restores the document's default for this layer. */
  setLayerVisibility(objectNumber: number, visible: boolean | null): PDFResult<void>;
  outline(): PDFResult<NavigationItem[]>;
  structure(): PDFResult<StructureItem[]>;
  formFields(page: number): PDFResult<FormField[]>;
  xfaFields(): PDFResult<{path: string; value: string}[]>;
  xfaLayout(): PDFResult<XfaField[]>;
  previewXfaFields(changes: Readonly<Record<string,string>>): PDFResult<XfaField[]>;
  setCalculatedXfaFields(changes: Readonly<Record<string,string>>): PDFResult<Uint8Array>;
  setCalculatedFormFields(changes: Readonly<Record<string,string>>): PDFResult<Uint8Array>;
  setXfaFields(changes: Readonly<Record<string,string>>): PDFResult<Uint8Array>;
  setFormField(name: string, value: string | readonly string[]): PDFResult<Uint8Array>;
  save(): PDFResult<Uint8Array>;
  close(): void;
  destroy(): void;
}
export type PDFWorkerEngine = {
  [K in keyof PDFEngine]: K extends "streamStats" ? PDFEngine[K] :
    PDFEngine[K] extends (...args: infer A) => infer R
    ? (...args: A) => Promise<Awaited<R>> : PDFEngine[K]
};
export interface PDFWorkerPool extends Pick<PDFWorkerEngine,"open" | "openUrl" | "pageCount" |
  "streamStats" | "render" | "renderTile" | "textLayer" | "ocgs" | "signatures" | "verifySignature" | "xfaFields" | "xfaLayout" | "previewXfaFields" | "setLayerVisibility" |
  "close" | "destroy"> {
  readonly workers: number;
}
export function createPDFEngine(options?: EngineOptions): Promise<PDFEngine>;
export function renderXfaLayer(container: HTMLElement, fields: XfaField[], info: PageInfo,
  options?: { page?: number; scale?: number; preview?: boolean; onChange?: (path: string, value: string) => void }): HTMLElement;
export function createPDFWorkerEngine(options?: EngineOptions): Promise<PDFWorkerEngine>;
export function createPDFWorkerPool(options?: WorkerPoolOptions): Promise<PDFWorkerPool>;
export function renderTextLayer(container: HTMLElement, layer: TextLayer, info: PageInfo,
  options?: { scale?: number }): HTMLElement;
/** Project tagged structure and image descriptions into a dedicated screen-reader layer. */
export function renderStructureLayer(container: HTMLElement, layer: TextLayerSnapshot, structure: StructureItem[],
  options?: { page?: number }): HTMLElement;
/** Widgets for the page returned by formFields(page). The caller persists accepted edits. */
export function renderFormLayer(container: HTMLElement, fields: FormField[], info: PageInfo,
  options?: { scale?: number; onChange?: (name: string, value: string | string[]) => void }): HTMLElement;
export function renderAnnotationLayer(container: HTMLElement, annotations: Annotation[], info: PageInfo,
  options?: { scale?: number; onNavigate?: (page: number) => void }): HTMLElement;
