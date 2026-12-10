import type { Buffer } from 'node:buffer';

export interface SearchHit {
  page: number;
  /** Inclusive UTF-8 byte offset within the extracted page text. */
  start: number;
  /** Exclusive UTF-8 byte offset within the extracted page text. */
  end: number;
}

export interface OpenOptions { font?: string }
export interface RenderOptions { dpi?: number }
export interface SearchOptions { limit?: number }

export interface Document {
  readonly format: 'pdf' | 'epub';
  readonly pageCount: number;
  renderPagePng(page?: number, options?: RenderOptions): Promise<Buffer>;
  extractText(page?: number): Promise<string>;
  search(query: string, options?: SearchOptions): Promise<SearchHit[]>;
}

export function openDocument(path: string, options?: OpenOptions): Promise<Document>;
export function renderPagePng(document: Document, page?: number, options?: RenderOptions): Promise<Buffer>;
export function extractText(document: Document, page?: number): Promise<string>;
export function search(document: Document, query: string, options?: SearchOptions): Promise<SearchHit[]>;
