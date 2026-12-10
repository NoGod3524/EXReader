// SPDX-License-Identifier: MIT
import createEXReader from "./exreader.js";

/** One independently owned PDF per engine. Page indexes are zero-based. */
export async function createPDFEngine({ fallback, wasmBinary } = {}) {
  const mod = await createEXReader(wasmBinary ? { wasmBinary } : {});
  function check(status) {
    if (status) throw new Error(mod.UTF8ToString(mod._web_error()) || "EXReader status " + status);
  }
  function input(bytes, call) {
    const ptr = mod._malloc(bytes.byteLength);
    if (!ptr && bytes.byteLength) throw new Error("WASM allocation failed");
    try {
      mod.HEAPU8.set(bytes, ptr);
      check(call(ptr, bytes.byteLength));
    } finally {
      mod._free(ptr);
    }
  }
  if (fallback) input(fallback, mod._web_font);
  return {
    open(bytes) {
      input(bytes, mod._web_open);
      return mod._web_pages();
    },
    get pageCount() {
      return mod._web_pages();
    },
    render(index, width = 640) {
      if (
        !Number.isInteger(index) ||
        index < 0 ||
        index >= this.pageCount ||
        !Number.isInteger(width) ||
        width < 1 ||
        width > 4096
      )
        throw new RangeError("Invalid page or width");
      check(mod._web_render(index, width));
      try {
        const w = mod._web_width(),
          h = mod._web_height(),
          stride = mod._web_stride();
        const ptr = mod._web_pixels(),
          rgba = new Uint8ClampedArray(w * h * 4);
        if (stride === w * 4) rgba.set(mod.HEAPU8.subarray(ptr, ptr + rgba.length));
        else
          for (let y = 0; y < h; y++)
            rgba.set(mod.HEAPU8.subarray(ptr + y * stride, ptr + y * stride + w * 4), y * w * 4);
        return { width: w, height: h, rgba };
      } finally {
        mod._web_release_pixels();
      }
    },
    text(index) {
      check(mod._web_text(index));
      try {
        const ptr = mod._web_text_data();
        return new TextDecoder().decode(mod.HEAPU8.subarray(ptr, ptr + mod._web_text_size()));
      } finally {
        mod._web_release_text();
      }
    },
    close() {
      mod._web_close();
    },
    destroy() {
      mod._web_close();
      mod._web_font(0, 0);
    },
  };
}
