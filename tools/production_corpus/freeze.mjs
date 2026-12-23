import {readFileSync,writeFileSync,existsSync} from 'node:fs'
import {join} from 'node:path'
import {execFileSync,spawnSync} from 'node:child_process'
import {platform,release,cpus,arch} from 'node:os'
import {hash,root,get} from './acquire.mjs'

const target='docs/validation/blind/manifest.json'
const read=p=>JSON.parse(readFileSync(p))
if(process.argv[3]==='replay'){
 for(const d of read(target).documents){
  const path=join(root,d.file)
  const cached=existsSync(path)
  const bytes=cached?readFileSync(path):await get(d.url)
  if(hash(bytes)!==d.sha256)throw Error('Mismatch '+d.id)
  if(!cached){
   writeFileSync(path,bytes,{flag:'wx'})
   await new Promise(r=>setTimeout(r,450))
  }
 }
 process.exit(0)
}
if(process.argv[3]!=='freeze'||existsSync(target))throw Error('Choose replay or freeze in an empty destination')
const goals={science:300,financial:250,government:250,archive:250,office:200,cjk:200,engineering:150,textbooks:150,forms:100,large:150}
const basis={
 pmlr:'PMLR vol. 202 open access proceedings, publisher PDF',
 ssa:'SSA public application forms, XFA or AcroForm per pdfinfo',
 wsdot:'Washington DOT published standard plan drawings',
 fdot:'Florida DOT standard plan index sheets linked by FDOT',
 plaw:'GovInfo public laws of the 117th Congress',
 fr:'GovInfo Federal Register historical issues starting in 1936',
 h41:'Federal Reserve H.4.1 with Office creator metadata',
 h8:'Federal Reserve H.8 weekly financial reports',
 bls:'BLS Employment Situation releases of at least 30 pages',
 boj:'Bank of Japan public Japanese-language Review and Working Paper series',
 mit:'MIT OCW public textbook chapters, course readings and companion manual sections',
 mitsections:'MIT OCW public differential equations text sections'
}
const run=(...args)=>execFileSync('git',args,{encoding:'utf8'}).trim()
const prior=['wild/manifest','wild/holdout/manifest','baseline'].flatMap(p=>read('tools/hell_corpus/'+p+'.json').documents)
const seen=new Set(prior.flatMap(d=>[d.url,d.sha256]).filter(Boolean))
const streams=new Set()
function fingerprint(bytes){
 // Ignore PDF trailer IDs, xref offsets and object labels outside stream payloads.
 const ids=[]
 let i=0
 while((i=bytes.indexOf('stream',i))>=0){
  i+=6
  if(bytes[i]===13)i++
  if(bytes[i]!==10)continue
  const j=bytes.indexOf('endstream',++i)
  if(j<0)break
  const data=bytes.subarray(i,j)
  if(data.length&&!data.includes('<?xpacket'))ids.push(hash(data))
  i=j+9
 }
 return ids.length?hash(ids.sort().join('')):hash(bytes)
}
const files=run('ls-files','-z','*.pdf').split('\0').filter(Boolean)
for(const path of files){
 const bytes=readFileSync(path)
 seen.add(hash(bytes));streams.add(fingerprint(bytes))
}
const exclusions=[],documents=[],counts={}
const candidates=Object.keys(basis).flatMap(source=>{
 const path=join(root,source+'.json')
 return read(path)
})
const list=candidates.sort((a,b)=>a.id.slice(-4).localeCompare(b.id.slice(-4))||a.id.localeCompare(b.id))
 for(const d of list){
  const key=d.category
  counts[key]??=0
  const reject=reason=>exclusions.push({id:d.id,url:d.url,reason})
  if(d.error){reject(d.error);continue}
  if(counts[key]>=goals[key]){reject('quota');continue}
  const bytes=readFileSync(join(root,d.file))
  if(hash(bytes)!==d.sha256)throw Error(d.id)
  d.streams_sha256=fingerprint(bytes)
  if(seen.has(d.sha256)||seen.has(d.url)||streams.has(d.streams_sha256)){reject('duplicate');continue}
  seen.add(d.sha256);seen.add(d.url);streams.add(d.streams_sha256)
  counts[key]++
  documents.push(d)
 }
for(const category of Object.keys(goals)){
 documents.filter(d=>d.category===category).sort((a,b)=>a.sha256.localeCompare(b.sha256))
  .forEach((d,i)=>d.split=(i%5===0?'holdout':'diagnostic'))
}
const info={schema:1,created:new Date().toISOString(),source:run('rev-parse','HEAD'),
 tools:{node:process.version,node_sha256:hash(readFileSync(process.execPath)),pdfinfo:spawnSync('pdfinfo',['-v'],{encoding:'utf8'}).stderr.split(/\r?\n/)[0],
 pdfinfo_sha256:hash(readFileSync(execFileSync('where.exe',['pdfinfo'],{encoding:'utf8'}).split(/\r?\n/)[0]))},
 host:[platform(),release(),arch(),cpus()[0].model],goals,counts,basis,priorInputs:prior.length,trackedPDFs:files.length,
 documents,exclusions}
writeFileSync(target,JSON.stringify(info,null,2)+'\n',{flag:'wx'})
console.log(counts,documents.length,documents.reduce((a,d)=>a+d.pages,0),hash(readFileSync(target)))
