// SPDX-License-Identifier: MIT
// A paper with a knockout group and 37 CMYK image references clipped to text.
// Pass --large-flate to include a second paper with a 10,240 by 6,400 figure.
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
function assemble(page,scale,[left,top,width,height],step) {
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
      assert.equal(assemble(page,scale,region,step),expected,"page width "+width+", tile edge "+step);
    console.log(sample.id,"p15",width,region,"matched native RGBA with both tile grids");
  }
  if(process.argv.includes("--large-flate")) {
    engine.close();
    const holdout=JSON.parse(readFileSync(new URL("wild/holdout/manifest.json",import.meta.url)));
    const paper=holdout.documents.find(row=>row.id==="acl-modern/2023.acl-long.405");
    const data=readFileSync(join(work,"corpus",paper.sha256+".pdf"));
    assert.equal(hash(data),paper.sha256);
    assert.equal(engine.open(data),paper.pages);
    const index=13,info=engine.pageInfo(index);
    for(const [width,region,expected] of [
      [640,[0,0,640,906],"dd2d3eec55747d2992dde16e9c7961168e4c69fff6c82b2b8f93a5863caff405"],
      [1200,[0,0,1200,1698],"20cb84ba6a492bf51f8bd5845f910d396853b2fa3d247c5c7907720203a1c907"],
      [2000,[0,0,2000,2829],"fc7651e5405042dfca75ae588c604b83f905b0193dc206fd512ce90f50b02e83"],
      [6000,[2360,1523,1279,1197],"ddc44892b6f07c628554202b1c9b2af6a446ff5f778a3d8152f78405b819b70d"],
      [6000,[1739,2957,1333,1191],"674ad0d6233071737856588b6e3fdb8dc34893c41fcf0b65b2e0c92d0c75169d"],
    ]) {
      if(width<2000) assert.equal(hash(engine.render(index,width).rgba),expected);
      for(const step of [512,487,1280])
        assert.equal(assemble(index,width/info.width,region,step),expected,"Flate width "+width+", tile edge "+step);
      console.log(paper.id,"p14",width,region,"matched native RGBA with three tile grids");
    }
  }
} finally {engine.destroy();}
