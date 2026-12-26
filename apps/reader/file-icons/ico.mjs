// SPDX-License-Identifier: MIT
// Use a 32-bit DIB plus 1-bit fallback mask for small shell icons and
// lossless PNG for the larger frames. Each RGBA buffer is straight alpha.
function dib({size, rgba}) {
  const stride = Math.ceil(size / 32) * 4;
  const result = Buffer.alloc(40 + rgba.length + stride * size);
  result.writeUInt32LE(40, 0);
  result.writeUInt32LE(size, 4);
  result.writeUInt32LE(size * 2, 8);
  result.writeUInt16LE(1, 12);
  result.writeUInt16LE(32, 14);
  result.writeUInt32LE(rgba.length, 20);
  for (let y = 0; y < size; ++y) {
    const row = size - 1 - y;
    for (let x = 0; x < size; ++x) {
      const i = (y * size + x) * 4;
      const dst = 40 + (row * size + x) * 4;
      result[dst] = rgba[i + 2];
      result[dst + 1] = rgba[i + 1];
      result[dst + 2] = rgba[i];
      result[dst + 3] = rgba[i + 3];
      if (rgba[i + 3] === 0)
        result[40 + rgba.length + row * stride + (x >> 3)] |= 0x80 >> (x & 7);
    }
  }
  return result;
}

export function ico(frames) {
  const header = Buffer.alloc(6 + 16 * frames.length);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(frames.length, 4);
  let offset = header.length;
  const images = frames.map((frame,i) => {
    const entry = 6 + i * 16;
    const data = frame.size <= 48 ? dib(frame) : frame.png;
    header[entry] = header[entry + 1] = frame.size % 256;
    header.writeUInt16LE(1, entry + 4);
    header.writeUInt16LE(32, entry + 6);
    header.writeUInt32LE(data.length, entry + 8);
    header.writeUInt32LE(offset, entry + 12);
    offset += data.length;
    return data;
  });
  return Buffer.concat([header, ...images]);
}
