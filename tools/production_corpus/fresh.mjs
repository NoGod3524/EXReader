// SPDX-License-Identifier: MIT
// Run from the repository root with an external work directory.
// Never call reader code or use extraction outcomes to choose documents.
import {execFile,execFileSync} from 'node:child_process'
import {promisify,isDeepStrictEqual} from 'node:util'
import {readFileSync,existsSync,writeFileSync,mkdirSync,linkSync,unlinkSync} from 'node:fs'
import {join,resolve} from 'node:path'
import {createHash} from 'node:crypto'
import {setTimeout as wait} from 'node:timers/promises'
import {sources} from './fresh_sources.mjs'

const [, ,work,mode,...requested]=process.argv
if(!work||!['index','fetch','freeze','verify','replay'].includes(mode))throw Error('Expected WORK index|fetch|freeze|verify|replay [sources...]')
const dir=resolve(work,'corpus'), dest='docs/validation/blind-2/manifest.json'
if(dir.startsWith(resolve('.')+'/')||dir.startsWith(resolve('.')+'\\'))throw Error('Keep inputs outside the repository')
mkdirSync(dir,{recursive:true})
const hash=data=>createHash('sha256').update(data).digest('hex')
const read=path=>JSON.parse(readFileSync(path))
const ordered=(a,b)=>a<b?-1:a>b?1:0
function bySeed(seed,value){return (a,b)=>ordered(hash(seed+value(a)),hash(seed+value(b)))||ordered(value(a),value(b))}
function canonical(s){
 const u=new URL(s)
 u.hash=''
 if(u.protocol==='http:')u.protocol='https:'
 return u.href
}
const old=read('docs/validation/blind/manifest.json')
const goals=old.goals
const usedURLs=new Set(),usedBytes=new Set(),usedStreams=new Set()
for(const row of [...old.documents,...old.exclusions,
 ...['wild/manifest','wild/holdout/manifest','baseline'].flatMap(p=>read('tools/hell_corpus/'+p+'.json').documents)]){
 if(row.url)usedURLs.add(canonical(row.url))
 if(row.sha256)usedBytes.add(row.sha256)
 if(row.streams_sha256)usedStreams.add(row.streams_sha256)
}
function once(path,data){
 if(existsSync(path))throw Error('Already exists '+path)
 const tmp=path+'.'+process.pid+'.'+Date.now()+'.partial'
 writeFileSync(tmp,Buffer.isBuffer(data)?data:JSON.stringify(data,null,2)+'\n',{flag:'wx'})
 try{linkSync(tmp,path)}finally{unlinkSync(tmp)}
}
// Keep compatibility with the previous freeze algorithm.
function fingerprint(bytes){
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
const keys=requested.length?requested:Object.keys(sources)
for(const key of keys)if(!Object.hasOwn(sources,key))throw Error('Unknown source '+key)
const pathFor=key=>join(work,key+'.index.json')
async function index(key){
 if(existsSync(pathFor(key)))return
 const [category,,collect]=sources[key]
 const urls=[...new Set(await collect())].filter(url=>url.startsWith('https://')&&!usedURLs.has(canonical(url)))
 urls.sort(bySeed('exreader-second-index-v1/',s=>s))
 if(!urls.length)throw Error('Empty source '+key)
 const list=urls.map((url,i)=>({source:key,category,url,id:key+'-'+String(i+1).padStart(4,'0')}))
 once(pathFor(key),list)
 console.log('Indexed',key,list.length)
}
async function load(url){
 const r=await fetch(url,{redirect:'error',signal:AbortSignal.timeout(45000)})
 if(!r.ok){await r.body?.cancel();throw Error('HTTP '+r.status)}
 const limit=12*1024*1024
 if(Number(r.headers.get('content-length'))>limit){await r.body.cancel();throw Error('oversize')}
 const chunks=[]
 let length=0
 for await(const c of r.body){
  length+=c.length
  if(length>limit)throw Error('oversize')
  chunks.push(c)
 }
 const bytes=Buffer.concat(chunks)
 if(!bytes.subarray(0,1024).includes('%PDF-'))throw Error('not PDF')
 return bytes
}
const docPath=id=>join(work,'intake',id+'.json')
async function acquire(row){
 if(existsSync(docPath(row.id))){
  const existing=read(docPath(row.id))
  for(const k of ['source','id','category','url'])if(existing[k]!==row[k])throw Error('Index mismatch')
  if(!existing.error && hash(readFileSync(join(dir,row.id+'.pdf')))!==existing.sha256)throw Error('Changed input '+row.id)
  return existing
 }
 const doc={...row,file:row.id+'.pdf',date:new Date().toISOString().slice(0,10)}
 const path=join(dir,doc.file)
 try{
  const b=existsSync(path)?readFileSync(path):await load(doc.url)
  doc.sha256=hash(b);doc.bytes=b.length;doc.streams_sha256=fingerprint(b)
  if(usedBytes.has(doc.sha256)||usedStreams.has(doc.streams_sha256))throw Error('previous input')
  if(!existsSync(path))once(path,b)
  const {stdout}=await promisify(execFile)('pdfinfo',[path],{windowsHide:true,timeout:20000})
  for(const k of ['Creator','Producer','Pages','Form'])doc[k.toLowerCase()]=stdout.match(new RegExp('^'+k+': *([^\\r\\n]*)','m'))?.[1]??''
  doc.pages=Number(doc.pages)
  if(!Number.isSafeInteger(doc.pages)||doc.pages<1)throw Error('no pages')
  if(doc.category==='large'&&doc.pages<30)throw Error('under 30 pages')
  if(doc.category==='forms'&&!['AcroForm','XFA'].includes(doc.form))throw Error('no form fields')
  if(doc.category==='office'&&!/Microsoft|Office|Word|Excel/i.test(doc.creator))throw Error('no Office attribution')
 }catch(e){
  doc.error=e.message.startsWith('Command failed')?'pdfinfo failed':e.message.split('\n')[0].replaceAll(work,'<work>')
 }
 once(docPath(row.id),doc)
 return doc
}
async function batch(group){
 let blocked=false
 for(const key of group){
  if(blocked)break
  const queue=read(pathFor(key))
  const n=goals[sources[key][0]]
  let good=0
  const limit=n+12
  if(!Number.isInteger(limit)||limit<1)throw Error('Invalid intake limit')
  while(queue.length&&good<limit){
   const row=queue.shift(),cached=existsSync(docPath(row.id))
   const item=await acquire(row)
   if(!item.error)good++
   if(/^HTTP (403|429|503)/.test(item.error)){blocked=true;break}
   if(!cached)await wait(390)
  }
  console.log(key,good,'eligible before final deduplication',blocked?'host paused':'')
 }
}
if(mode==='replay'){
 for(const d of read(dest).documents){
  if(!/^[a-zA-Z0-9]+-\d+\.pdf$/.test(d.file)||d.file!==d.id+'.pdf'||!d.url.startsWith('https://'))throw Error('Invalid frozen row')
  const path=join(dir,d.file),cached=existsSync(path)
  const bytes=cached?readFileSync(path):await load(d.url)
  if(hash(bytes)!==d.sha256 || bytes.length!==d.bytes || fingerprint(bytes)!==d.streams_sha256)throw Error('Mismatch '+d.id)
  if(!cached){once(path,bytes);await wait(450)}
 }
 console.log('Verified replay',hash(readFileSync(dest)))
}else if(mode==='index'){
 for(const key of keys)try{await index(key)}catch(e){console.error(key,e.message);process.exitCode=1}
}else if(mode==='fetch'){
 execFileSync('pdfinfo',['-v'],{stdio:'ignore'})
 mkdirSync(join(work,'intake'),{recursive:true})
 const hosts=Map.groupBy(keys,k=>new URL(read(pathFor(k))[0].url).hostname)
 await Promise.all([...hosts.values()].map(batch))
}else{
 const files=execFileSync('git',['ls-files','-z','*.pdf'],{encoding:'utf8'}).split('\0').filter(Boolean)
 for(const path of files){
  const b=readFileSync(path)
  usedBytes.add(hash(b));usedStreams.add(fingerprint(b))
 }
 const counts=Object.fromEntries(Object.keys(goals).map(k=>[k,0]))
 const documents=[],exclusions=[]
 function accept(d){
  const reject=reason=>{
   const row={id:d.id,url:d.url}
   if(d.sha256)row.sha256=d.sha256
   if(d.streams_sha256)row.streams_sha256=d.streams_sha256
   exclusions.push({...row,reason})
  }
  if(d.error)return reject(d.error)
  if(counts[d.category]>=goals[d.category])return reject('quota')
  if(usedURLs.has(canonical(d.url))||usedBytes.has(d.sha256)||usedStreams.has(d.streams_sha256))return reject('duplicate')
  const b=readFileSync(join(dir,d.file))
  if(hash(b)!==d.sha256||fingerprint(b)!==d.streams_sha256||d.bytes!==b.length)throw Error('Digest mismatch '+d.id)
  usedURLs.add(canonical(d.url));usedBytes.add(d.sha256);usedStreams.add(d.streams_sha256)
  counts[d.category]++;documents.push(d)
 }
 const indices={},rows=[]
 for(const key of Object.keys(sources)){
  indices[key]=hash(readFileSync(pathFor(key)))
  const list=read(pathFor(key))
  let good=0
  for(const [i,entry] of list.entries()){
   if(entry.id!==key+'-'+String(i+1).padStart(4,'0')||entry.category!==sources[key][0]||
      entry.source!==key||!entry.url.startsWith('https://'))throw Error('Malformed index '+key)
   const doc=read(docPath(entry.id))
   for(const k of ['url','source','id','category'])if(doc[k]!==entry[k])throw Error('Index mismatch')
   if(doc.file!==entry.id+'.pdf')throw Error('Invalid local name')
   rows.push(doc)
   if(!doc.error)good++
   if(good>=goals[entry.category]+12 || /^HTTP (403|429|503)/.test(doc.error))break
  }
 }
 const intake=hash(JSON.stringify(rows))
 for(const doc of rows.sort(bySeed('exreader-second-sample-v1/',r=>r.url)))accept(doc)
 console.log(counts,documents.length,documents.reduce((n,d)=>n+d.pages,0))
 if(documents.length!==2000||Object.keys(goals).some(k=>counts[k]!==goals[k]))throw Error('Incomplete quotas. No manifest written.')
 for(const key in goals){
  const rows=documents.filter(d=>d.category===key).sort(bySeed('exreader-second-split-v1/',r=>r.sha256))
  rows.forEach((d,i)=>{
   const split=i%5===0?'holdout':'diagnostic'
   // Intake records precede the split. Verify the recomputed assignments
   // against the full frozen rows below, including their split fields.
   d.split=split
  })
 }
 const basis=Object.fromEntries(Object.entries(sources).map(([k,[,v]])=>[k,v]))
 const evidence={schema:2,goals,counts,basis,indices,intake,trackedPDFs:files.length,documents,exclusions}
 if(mode==='freeze'){
  if(execFileSync('git',['status','--porcelain','--','tools/production_corpus'],{encoding:'utf8'}).trim())
   throw Error('Commit the intake tools before freezing')
  mkdirSync('docs/validation/blind-2',{recursive:true})
  once(dest,{created:new Date().toISOString(),source:execFileSync('git',['rev-parse','HEAD'],{encoding:'utf8'}).trim(),
   ...evidence})
 }else{
  const {created,source,...saved}=read(dest)
  if(!/^[0-9a-f]{40}$/.test(source)||!Number.isFinite(Date.parse(created))||
     !isDeepStrictEqual(saved,evidence))throw Error('Manifest does not match the indexed intake')
 }
 console.log(hash(readFileSync(dest)))
}
