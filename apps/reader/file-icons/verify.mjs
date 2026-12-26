// SPDX-License-Identifier: MIT
import {strict as assert} from 'node:assert';
import {createHash} from 'node:crypto';
import {readFile, readdir} from 'node:fs/promises';
import {join,resolve} from 'node:path';
import sharp from 'sharp';
import {formats,sizes} from './formats.mjs';
import {icon} from './icon.mjs';

const dir = resolve(process.argv[2] || 'dist');
const required = ('pdf epub docx ppt pptx txt rtf html fb2 mobi cbz htm xhtml azw azw3 kf8 prc fbz zip 7z ' +
  'png jpg jpeg gif bmp webp tif tiff avif svg wav flac mp3 aac m4a m4b ttf otf ttc otc').split(' ');
assert.deepEqual(formats.map(f => f.id),required);
assert.deepEqual(sizes,[16,20,24,28,32,40,48,56,64,96,128,256]);
const html = await readFile(join(dir,'index.html'),'utf8');
const downloads = new Map(Array.from(
  html.matchAll(/<a href="data:[^;]+;base64,([^"]+)" download="([^"]+)"/g),
  ([,data,key]) => [key, Buffer.from(data,'base64')]));
assert.equal(downloads.size,3*formats.length);
assert.deepEqual(JSON.parse(await readFile(join(dir,'formats.json'),'utf8')),{sizes,formats});
for (const ext of ['ico','svg','png']) {
  const files = await readdir(join(dir,ext));
  assert.deepEqual(files.sort(),required.map(x=>x+'.'+ext).sort());
}
async function asset(f,type) {
  const name = f.id+'.'+type;
  const data = await readFile(join(dir,type,name));
  assert.ok(data.equals(downloads.get(name)),name+' differs from gallery');
  return data;
}

async function raw(png,width,height) {
  const {data,info} = await sharp(png).raw().toBuffer({resolveWithObject:true});
  assert.equal(info.width,width);
  assert.equal(info.height,height);
  assert.equal(info.channels,4);
  return data;
}

function decodeDib(buf,n) {
  const stride = 4*Math.ceil(n/32);
  const mask = 40+4*n*n;
  assert.equal(buf.length,mask+stride*n);
  assert.equal(buf.readUInt32LE(0),40);
  assert.equal(buf.readUInt32LE(4),n);
  assert.equal(buf.readUInt32LE(8),n*2);
  assert.equal(buf.readUInt16LE(12),1);
  assert.equal(buf.readUInt16LE(14),32);
  assert.equal(buf.readUInt32LE(16),0);
  const pixels = Buffer.alloc(n*n*4);
  for (let j=0;j<n*n;j++) {
    const x=j%n, row=Math.floor(j/n);
    const alpha=buf[40+j*4+3];
    const transparent=buf[mask+row*stride+(x>>3)] & (128>>(x&7));
    assert.equal(!!transparent,alpha===0,'AND mask disagrees with alpha');
    const p=((n-1-row)*n+x)*4;
    pixels[p]=buf[40+j*4+2];
    pixels[p+1]=buf[40+j*4+1];
    pixels[p+2]=buf[40+j*4];
    pixels[p+3]=alpha;
  }
  return pixels;
}

function checkPixels(pixels,n,desc) {
  assert.equal(pixels[3],0,desc);
  assert.equal(pixels.at(-1),0,desc);
  let solid=0, detail=0, text=0;
  for (let j=0;j<n*n;++j) {
    const a=pixels[j*4+3];
    if (a<128) continue;
    ++solid;
    const x=j%n, y=Math.floor(j/n);
    const min=Math.min(pixels[4*j],pixels[4*j+1],pixels[4*j+2]);
    if (x>.2*n && x<.8*n && y>.17*n && y<.55*n && min<155) ++detail;
    if (y>.65*n && y<.91*n && min>212) ++text;
  }
  assert.ok(solid>n*n*.5 && solid<n*n*.9,desc+' coverage');
  assert.ok(detail>n*n*.012,desc+' empty illustration');
  if(n>=24) assert.ok(text>n*n*.005,desc+' missing label');
}

const strips = new Map();
for (const [,index,data] of html.matchAll(/--s(\d+):url\(data:image\/png;base64,([^)]+)\)/g)) {
  const n=Number(index);
  strips.set(n,await raw(Buffer.from(data,'base64'),n*formats.length,n));
}
assert.equal(strips.size,sizes.length);
const hashes = new Set();
for (const [column,f] of formats.entries()) {
  const svg = await asset(f,'svg');
  assert.equal(svg.toString(),icon(f));
  assert.doesNotMatch(svg.toString(),/<(text|script|image|foreignObject)\b|\bhref\s*=/i);
  const png = await asset(f,'png');
  const master = await raw(png,512,512);
  checkPixels(master,512,f.label);
  const rendered = await sharp(svg,{density:144}).ensureAlpha().raw().toBuffer();
  assert.ok(master.equals(rendered),f.id+' inconsistent SVG and PNG');
  const file = await asset(f,'ico');
  assert.equal(file.readUInt32LE(),0x10000);
  assert.equal(file.readUInt16LE(4),sizes.length);
  let cursor=6+16*sizes.length;
  for (const [index,n] of sizes.entries()) {
    const d=6+index*16, desc=f.id+' '+n+'px';
    assert.equal(file[d]||256,n);
    assert.equal(file[d+1]||256,n);
    assert.equal(file.readUInt16LE(d+4),1);
    assert.equal(file.readUInt16LE(d+6),32);
    assert.equal(file.readUInt32LE(d+12),cursor);
    const image=file.subarray(cursor,cursor+file.readUInt32LE(d+8));
    cursor+=image.length;
    const pixels=n<=48 ? decodeDib(image,n) : await raw(image,n,n);
    checkPixels(pixels,n,desc);
    const digest=createHash('sha256').update(pixels).digest('hex');
    assert.ok(!hashes.has(digest),desc+' duplicates another image');
    hashes.add(digest);
    const strip=strips.get(n);
    for (let row=0;row<n;++row) {
      const start=(row*formats.length+column)*n*4;
      const preview=strip.subarray(start,start+n*4);
      assert.ok(pixels.subarray(row*n*4,(row+1)*n*4).equals(preview),desc+' preview differs');
    }
  }
  assert.equal(cursor,file.length);
}
console.log('PASS: %d independent drawings, %d distinct frames, %d exact offline downloads.',
  formats.length,hashes.size,downloads.size);
