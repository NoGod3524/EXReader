import { execFile } from 'node:child_process';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const exec = promisify(execFile);
const defaultNative = fileURLToPath(new URL('../native/', import.meta.url));

async function invoke(command, format, path, font, args = [], input) {
  const native = process.env.EXREADER_NODE_NATIVE_DIR || defaultNative;
  const bridge = join(native, process.platform === 'win32' ? 'exreader-node.exe' : 'exreader-node');
  const task = exec(bridge, [command, format, path, font, ...args], {
    encoding: 'buffer', maxBuffer: 128 * 1024 * 1024, windowsHide: true,
  });
  task.child.stdin.on('error', () => {}); // An early native failure is delivered by execFile.
  task.child.stdin.end(input);
  try {
    return (await task).stdout;
  } catch (cause) {
    const message = cause.stderr?.toString('utf8').trim() || cause.message;
    throw new Error(`EXReader ${command}: ${message}`, { cause });
  }
}

export async function openDocument(path, { font } = {}) {
  const file = resolve(path);
  const format = extname(file).slice(1).toLowerCase();
  if (format !== 'pdf' && format !== 'epub') throw new TypeError('Expected a .pdf or .epub path');
  const native = process.env.EXREADER_NODE_NATIVE_DIR || defaultNative;
  const fontPath = font === undefined ? join(native, 'NotoSans-Regular.ttf') : resolve(font);
  const pageCount = Number((await invoke('info', format, file, fontPath)).toString('utf8'));

  function pageArgument(page) {
    if (!Number.isSafeInteger(page) || page < 0 || page >= pageCount) {
      throw new RangeError(`Page index ${page} out of range`);
    }
    return String(page);
  }

  return Object.freeze({
    format,
    pageCount,
    async renderPagePng(page = 0, { dpi } = {}) {
      const index = pageArgument(page);
      if (dpi !== undefined && (format !== 'pdf' || !Number.isFinite(dpi) || dpi <= 0)) {
        throw new RangeError('A positive finite dpi applies only to PDF pages');
      }
      const temporary = await mkdtemp(join(tmpdir(), 'exreader-'));
      try {
        const output = join(temporary, 'page.png');
        await invoke('render', format, file, fontPath, [index, String(dpi ?? 72), output]);
        return await readFile(output);
      } finally {
        await rm(temporary, { recursive: true, force: true });
      }
    },
    async extractText(page = 0) {
      return (await invoke('text', format, file, fontPath, [pageArgument(page)])).toString('utf8');
    },
    async search(query, { limit = 1000 } = {}) {
      if (typeof query !== 'string') throw new TypeError('Expected a search string');
      const needle = Buffer.from(query, 'utf8');
      if (!needle.length || needle.length > 1024 * 1024 || needle.toString('utf8') !== query) {
        throw new RangeError('Search query must be 1 to 1 MiB of valid UTF-8');
      }
      if (!Number.isSafeInteger(limit) || limit < 0) throw new RangeError('Expected a nonnegative search limit');
      if (!limit) return [];
      const result = await invoke('search', format, file, fontPath, [String(limit), String(needle.length)], needle);
      return JSON.parse(result.toString('utf8'));
    },
  });
}

export const renderPagePng = (document, page, options) => document.renderPagePng(page, options);
export const extractText = (document, page) => document.extractText(page);
export const search = (document, query, options) => document.search(query, options);
