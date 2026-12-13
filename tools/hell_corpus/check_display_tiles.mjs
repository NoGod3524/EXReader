// SPDX-License-Identifier: MIT
// A paper with a knockout group and 37 CMYK image references clipped to text.
// Compare two independent partitions with the native RGBA capture. No page
// content or font bytes are stored in this repository by this check.
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {join} from "node:path";
import {createPDFEngine} from "../../wasm/pdf.mjs";

const work=process.argv[2];
if(!work) throw new Error("Pass the downloaded wild corpus work directory");
const hash=bytes=>createHash("sha256").update(bytes).digest("hex");
const manifest=JSON.parse(readFileSync(new URL("wild/manifest.json",import.meta.url)));
const sample=manifest.documents.find(row=>row.id==="acl-modern/2023.acl-long.92");
const bytes=readFileSync(join(work,"corpus",sample.sha256+".pdf"));
assert.equal(hash(bytes),sample.sha256);
const engine=await createPDFEngine({
  fallback:readFileSync(join(work,"node/build/pdfjs/standard_fonts/LiberationSans-Regular.ttf"))
});
const page=14;
function assemble(scale,[left,top,width,height],step) {
  const output=new Uint8Array(width*height*4);
  for(let y=0;y<height;y+=step) for(let x=0;x<width;x+=step) {
    const w=Math.min(step,width-x),h=Math.min(step,height-y);
    const tile=engine.renderTile(page,{scale,x:left+x,y:top+y,w,h});
    assert.equal(tile.width,w);
    assert.equal(tile.height,h);
    for(let row=0;row<h;row++)
      output.set(tile.rgba.subarray(row*w*4,(row+1)*w*4),((row+y)*width+x)*4);
  }
  return hash(output);
}
try {
  assert.equal(engine.open(bytes),sample.pages);
  const geometry=engine.pageInfo(page);
  assert.equal(hash(engine.render(page,640).rgba),"facf0566807d333e175b3007c856f4a7a6ed689a90d089c1cdb2029a38d39b9b");
  for(const [width,expected] of [
    [840, "bb80a23307bfdbe5ae3dce5fdd6a142662e1dfb3a7a9b3ab6dea21d8bb9bed36"],
    [1200,"6cacdfde1222ad0f09336ce3312625c1424faaea9814cb38364e4bd287b33936"],
    [2000,"913b0fdd89ed3e91a8024c3e896d900c99f6609490eca253dd6260dfcde46ebc"],
    [6000,"c34b6d4050adac068603ab77b0b12a89c55707a4491bc55c9be8750dbc1e898c"]
  ]) {
    const scale=width/geometry.width;
    const region=width===6000 ? [2360,1523,1279,1197] : [0,0,width,Math.ceil(geometry.height*scale)];
    if(width===840) assert.equal(hash(engine.render(page,width).rgba),expected);
    for(const step of [512,487])
      assert.equal(assemble(scale,region,step),expected,"page width "+width+", tile edge "+step);
    console.log(sample.id,"p15",width,region,"matched native RGBA with both tile grids");
  }
} finally {engine.destroy();}
