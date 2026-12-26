// SPDX-License-Identifier: MIT
import {mkdir, writeFile, copyFile} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import sharp from 'sharp';
import {formats, sizes} from './formats.mjs';
import {icon} from './icon.mjs';
import {ico} from './ico.mjs';
import {gallery} from './gallery.mjs';

const dir = resolve(process.argv[2] || 'dist');
for (const section of ['svg','png','ico']) {
  await mkdir(join(dir,section), {recursive:true});
}

async function raster(f, size) {
  // The 512px artwork and the 256px ICO image share the SVG master.
  const source = Buffer.from(icon(f, Math.min(size,256)));
  const png = await sharp(source, {density: size === 512 ? 144 : 72})
    .resize(size,size).ensureAlpha().png({compressionLevel:9}).toBuffer();
  const rgba = size <= 256 ? await sharp(png).raw().toBuffer() : null;
  return {size,png,rgba};
}

const strips = new Map(sizes.map(n => [n,Buffer.alloc(4*n*n*formats.length)]));
const tiles = [];
const files = new Map();
for (const [i,f] of formats.entries()) {
  const frames = await Promise.all(sizes.map(size => raster(f,size)));
  const svg = Buffer.from(icon(f));
  const png = (await raster(f,512)).png;
  for (const [type,data] of Object.entries({svg,ico:ico(frames),png})) {
    const name = f.id + '.' + type;
    files.set(name,data);
    await writeFile(join(dir,type,name),data);
  }
  for (const {size,png,rgba} of frames) {
    // Copy rows verbatim. Compositing onto transparent black can round the
    // color channels of semitransparent pixels during premultiplication.
    const stride = size*4;
    for (let y=0;y<size;++y)
      rgba.copy(strips.get(size),(y*formats.length+i)*stride,y*stride,(y+1)*stride);
    if (size === 128) tiles.push(png);
  }
}
const canvas = (width,height,background) =>
  sharp({create:{width,height,channels:4,background}});

const sprites = new Map();
for (const [size,pixels] of strips) {
  const raw = {width:size*formats.length,height:size,channels:4};
  const strip = await sharp(pixels,{raw}).png({compressionLevel:9}).toBuffer();
  sprites.set(size,strip);
}

async function sheet(name, images, cols, background) {
  const step = 152, pad = 32, gutter = step - 128;
  const length = cells => 2*pad + step*cells - gutter;
  const tile = (input,i) => ({input,left:pad+(i%cols)*step,top:pad+Math.floor(i/cols)*step});
  await canvas(length(cols),length(Math.ceil(images.length/cols)),background)
    .composite(images.map(tile)).removeAlpha().png({compressionLevel:9})
    .toFile(join(dir,name + '.png'));
}
await sheet('preview',tiles,8,'#eff3f8');
await sheet('documents',tiles.slice(0,20),5,'#eff3f8');
await sheet('resources',tiles.slice(20),5,'#192132');
await writeFile(join(dir,'index.html'), gallery(formats,sizes,files,sprites));
await writeFile(join(dir,'formats.json'), JSON.stringify({sizes,formats},null,2)+'\n');
await copyFile(new URL('../../../LICENSE',import.meta.url),join(dir,'LICENSE'));
console.log('Wrote %d formats, %d ICO frames, SVG, PNG and gallery to %s.',
  formats.length,formats.length*sizes.length,dir);
