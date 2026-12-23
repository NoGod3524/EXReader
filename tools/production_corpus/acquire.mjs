import {createHash} from 'node:crypto'
import {readFileSync,writeFileSync,existsSync,mkdirSync} from 'node:fs'
import {join} from 'node:path'
import {setTimeout as sleep} from 'node:timers/promises'
import {execFile} from 'node:child_process'
import {promisify} from 'node:util'
export const hash=data=>createHash('sha256').update(data).digest('hex')
export const root=process.argv[2]
if(!root)throw Error('Pass a directory outside this checkout')
mkdirSync(root,{recursive:true})
const urls=async page=>{
 const r=await fetch(page,{signal:AbortSignal.timeout(20000)})
 if(!r.ok)throw Error(page+' '+r.status)
 const links=[...(await r.text()).matchAll(/href=["']([^"']+?\.pdf)["']/gi)].map(m=>new URL(m[1],page)).filter(u=>u.origin===new URL(page).origin).map(u=>u.href)
 return [...new Set(links)].sort((a,b)=>hash(a).localeCompare(hash(b)))
}
export async function get(url){
 const r=await fetch(url,{signal:AbortSignal.timeout(30000),redirect:'error'})
 if(r.status!==200){await r.body?.cancel();throw Error('HTTP '+r.status)}
 const limit=12*1024*1024
 if(Number(r.headers.get('content-length'))>limit){await r.body.cancel();throw Error('over cap')}
 const chunks=[]
 let size=0
 for await(const chunk of r.body){
  size+=chunk.length
  if(size>limit)throw Error('over cap')
  chunks.push(chunk)
 }
 const buf=Buffer.concat(chunks)
 if(!buf.subarray(0,1024).includes('%PDF-')) throw Error('non PDF response')
 return buf
}
export async function pool(source,category,list,count,filter=()=>true){
 const dest=join(root,source+'.json')
 if(existsSync(dest))return
 const records=[]
 const queue=list.map((url,i)=>({id:source+'-'+String(i+1).padStart(4,'0'),url,category,source}))
 let accepted=0,stop=false
 async function worker(){
  while(!stop&&queue.length&&accepted<count){
   const doc=queue.shift()
   try{
    const data=await get(doc.url)
    doc.sha256=hash(data)
    doc.bytes=data.length
    doc.date=new Date().toISOString().slice(0,10)
    doc.file=doc.id+'.pdf'
    writeFileSync(join(root,doc.file),data)
    const info=(await promisify(execFile)('pdfinfo',[join(root,doc.file)],{windowsHide:true})).stdout
    for(const key of ['Creator','Producer','Form','Pages'])doc[key.toLowerCase()]=info.match(new RegExp('^'+key+': *([^\\r\\n]*)','m'))?.[1]??''
    doc.pages=Number(doc.pages)
    if(!doc.pages||!filter(doc))throw Error('outside category')
    accepted++
   }catch(e){
    doc.error=e.message.split('\n')[0].replaceAll(root,'<cache>')
    if(/^HTTP (403|429|503)/.test(doc.error))stop=true
   }
   records.push(doc)
   if(records.length%10===0)writeFileSync(dest+'.partial',JSON.stringify(records))
   await sleep(240)
  }
 }
 await Promise.all([worker(),worker()])
 writeFileSync(dest,JSON.stringify(records.sort((a,b)=>a.id.localeCompare(b.id))))
 console.log(source,accepted,records.length)
}
function weeks(first,name){
 return Array.from({length:300},(_,i)=>{
 const date=new Date(Date.parse(first)+i*604800000).toISOString().slice(0,10).replaceAll('-','')
 return 'https://www.federalreserve.gov/releases/'+name+'/'+date+'/'+name+'.pdf'
 })
}
export async function initial(){
 await Promise.allSettled([
  urls('https://proceedings.mlr.press/v202/').then(a=>pool('pmlr','science',a.slice(0,335),300)),
  urls('https://www.ssa.gov/forms/').then(a=>pool('ssa','forms',a.filter(u=>u.includes('/forms/')),100,d=>['AcroForm','XFA'].includes(d.form))),
  urls('https://wsdot.wa.gov/engineering-standards/all-manuals-and-standards/standard-plans').then(a=>pool('wsdot','engineering',a.filter(u=>u.includes('/Standards/english/PDF/')),150)),
  pool('plaw','government',Array.from({length:275},(_,i)=>'https://www.govinfo.gov/content/pkg/PLAW-117publ'+(i+1)+'/pdf/PLAW-117publ'+(i+1)+'.pdf'),250),
  pool('h41','office',weeks('2020-01-02','h41'),200,d=>/Microsoft|Office|Word|Excel/i.test(d.creator)),
  urls('https://www.bls.gov/bls/news-release/empsit.htm').then(a=>pool('bls','large',a.filter(u=>u.includes('archives/empsit_')),150,d=>d.pages>=30))
 ]).then(a=>a.filter(x=>x.status==='rejected').forEach(x=>console.error(x.reason)))
 await pool('h8','financial',weeks('2020-01-03','h8'),250)
}
if(process.argv[3]==='initial')await initial()
if(process.argv[3]==='more'){
 await Promise.all([
  (async()=>{
   const jp=[]
   for(let y=2025;y>=2009;y--){
    for(const type of ['rev','wps']){
     try{
      const links=await urls('https://www.boj.or.jp/research/wps_rev/'+type+'_'+y+'/index.htm')
      jp.push(...links.filter(u=>/(rev|wp)\d\dj\d+\.pdf$/.test(u)))
     }catch(e){console.error(e.message)}
     await sleep(300)
    }
   }
   await pool('boj','cjk',[...new Set(jp)].sort((a,b)=>hash(a).localeCompare(hash(b))),200)
  })(),
  pool('fr','archive',Array.from({length:490},(_,i)=>new Date(Date.parse('1936-03-16')+86400000*i)).filter(d=>d.getUTCDay()>0&&d.getUTCDay()<6).map(d=>{const pkg='FR-'+d.toISOString().slice(0,10);return 'https://www.govinfo.gov/content/pkg/'+pkg+'/pdf/'+pkg+'.pdf'}),250),
  pool('h8','financial',weeks('2020-01-03','h8'),250)
 ])
}
if(process.argv[3]==='courses'){
 const list=[]
 for(const [slug,pattern] of [
  ['res-18-001-calculus-fall-2023',/_ch\d/],
  ['6-013-electromagnetics-and-applications-spring-2009',/_chap\d/],
  ['8-01sc-classical-mechanics-fall-2016',/_chapter\d/],
  ['18-03sc-differential-equations-fall-2011',/text_pdf/]
 ]){
  const base='https://ocw.mit.edu/courses/'+slug+'/'
  const xml=await (await fetch(base+'sitemap.xml')).text()
  const queue=xml.match(/resources\/[^<]+/g).filter(k=>pattern.test(k))
  async function collect(){
   while(queue.length){
    const u=base+queue.shift()
    try{list.push(...await urls(u))}catch(e){console.error(e.message)}
    await sleep(240)
   }
  }
  await Promise.all([collect(),collect()])
 }
 await pool('mit','textbooks',[...new Set(list)].sort((a,b)=>hash(a).localeCompare(hash(b))),150)
}
if(process.argv[3]==='fdot'){
 const index=await (await fetch('https://www.fdot.gov/design/standardplans/current/default.shtm')).text()
 const links=index.match(/https:\/\/fdotwww\.blob\.core\.windows\.net\/sitefinity\/docs\/default-source\/design\/standardplans\/2024\/idx\/[a-z0-9-]+\.pdf/gi)
 await pool('fdot','engineering',[...new Set(links)].sort((a,b)=>hash(a).localeCompare(hash(b))),110)
}
if(process.argv[3]==='sections'){
 const base='https://ocw.mit.edu/courses/18-03sc-differential-equations-fall-2011/'
 const xml=await (await fetch(base+'sitemap.xml')).text()
 const queue=xml.match(/resources\/[^<]+/g).filter(k=>/\dtext[^/]*\/$/.test(k)&&!k.includes('_pdf'))
 const existing=new Set(JSON.parse(readFileSync(join(root,'mit.json'))).map(d=>d.url))
 const extra=new Set()
 async function collect(){
  while(queue.length){
   const u=base+queue.shift()
   try{for(const url of await urls(u))if(!existing.has(url))extra.add(url)}catch(e){console.error(e.message)}
   await sleep(240)
  }
 }
 await Promise.all([collect(),collect()])
 await pool('mitsections','textbooks',[...extra].sort((a,b)=>hash(a).localeCompare(hash(b))),60)
}
