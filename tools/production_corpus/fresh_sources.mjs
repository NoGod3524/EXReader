// SPDX-License-Identifier: MIT
// Public issuer indexes only. Discovery never submits a document to a benchmark.
import {setTimeout as wait} from 'node:timers/promises'

const series=(n,start=0)=>Array.from({length:n},(_,i)=>start+i)
const day=t=>new Date(t).toISOString().slice(0,10)
const weeks=(key,start)=>series(305).map(i=>{
 const date=day(Date.parse(start)+i*604800000).replaceAll('-','')
 return 'https://www.federalreserve.gov/releases/'+key+'/'+date+'/'+key+'.pdf'
})
const list=async (url,select,origin=new URL(url).origin)=>{
 const r=await fetch(url,{signal:AbortSignal.timeout(30000)})
 if(!r.ok || new URL(r.url).origin!==new URL(url).origin)throw Error('Index '+r.status+' '+url)
 const page=await r.text(), links=new Set()
 for(const m of page.matchAll(/href\s*=\s*(?:"([^"]+)"|'([^']+)'|([^\s>]+))/gi)){
  let u
  try{u=new URL((m[1]??m[2]??m[3]).replaceAll('&amp;','&'),url)}catch{continue}
  if(u.origin!==origin || u.username || u.password)continue
  u.hash=''
  if(select.test(u.href))links.add(u.href)
 }
 return [...links]
}
async function indexes(pages,select){
 const results=[]
 for(const url of pages){
  results.push(...await list(url,select))
  await wait(500)
 }
 return results
}
export const sources={
 ssaKo:['cjk','Social Security Administration, Korean editions of public information sheets',
  ()=>list('https://www.ssa.gov/multilanguage/korean.html',/\/pubs\/KOR-[^/]+\.pdf$/i)],
 ssaZh:['cjk','Social Security Administration, Simplified Chinese editions of public information sheets',
  ()=>list('https://www.ssa.gov/multilanguage/chinese-simplified.html',/\/pubs\/CH-S-[^/]+\.pdf$/i)],
 acl24:['science','ACL Anthology, ACL 2024 long and short papers',()=>list(
  'https://aclanthology.org/events/acl-2024/',/\/2024\.acl-(long|short)\.\d+\.pdf$/i)],
 fed8:['financial','Federal Reserve, H.8 bank balance sheets',()=>weeks('h8','2014-01-03')],
 congress116:['government','US Government Publishing Office, 116th Congress public laws',()=>series(344,1).map(i=>
  'https://www.govinfo.gov/content/pkg/PLAW-116publ'+i+'/pdf/PLAW-116publ'+i+'.pdf')],
 register39:['archive','US Government Publishing Office, digitized Federal Register issues beginning in 1939',()=>series(515).map(i=>
  new Date(Date.UTC(1939,0,1+i))).filter(d=>d.getUTCDay()>0 && d.getUTCDay()<6).map(d=>{
   const id='FR-'+day(d)
   return 'https://www.govinfo.gov/content/pkg/'+id+'/pdf/'+id+'.pdf'
  })],
 fed41:['office','Federal Reserve, H.4.1 reports with Microsoft Office metadata',()=>weeks('h41','2014-01-02')],
 rieti:['cjk','Research Institute of Economy, Trade and Industry, Japanese-language discussion papers',
  ()=>indexes(series(9,2017).map(y=>'https://www.rieti.go.jp/en/publications/act_dp_jp'+y+'.html'),/\/jp\/publications\/dp\/\d{2}j\d+\.pdf$/i)],
 indot:['engineering','Indiana DOT September 2025 standard drawings, excluding revision notes',()=>list(
  'https://www.in.gov/dot/div/contracts/standards/drawings/sep25/sep.htm',/\/\d+e\/e\d+%20combined%20pdfs\/[^/]+\.pdf$/i)],
 mndot:['engineering','Minnesota DOT standard plate drawings, individual records',async()=>{
  const links=await list('https://www.dot.state.mn.us/design/design-standards/standard-plates.html',
    /\/download\?docId=\d+$/,'https://edocs-public.dot.state.mn.us')
  return links.filter(s=>!/[?]docId=(1050653|1053893|976205|38695734)$/.test(s))
 }],
 ostep:['textbooks','Wisconsin, Operating Systems Three Easy Pieces, individual chapters',()=>list(
  'https://pages.cs.wisc.edu/~remzi/OSTEP/',/\/OSTEP\/(?:cpu|file|intro|vm|threads|dialogue|security|dist|easy|lab|appendix)[^/]*\.pdf$/i)],
 networks:['textbooks','Cornell, Networks, Crowds, and Markets, individual chapters',()=>list(
  'https://www.cs.cornell.edu/home/kleinber/networks-book/',/networks-book-ch\d+\.pdf$/i)],
 speech:['textbooks','Stanford, Speech and Language Processing, chapter PDFs',()=>list(
  'https://web.stanford.edu/~jurafsky/slp3/',/\/slp3\/[0-9A-Za-z]+\.pdf$/)],
 alg:['textbooks','Illinois, Algorithms and related course notes, individual chapters',()=>list(
  'https://jeffe.cs.illinois.edu/teaching/algorithms/',/\/(?:book|models|notes)\/\d[^/]*\.pdf$/)],
 dsp:['textbooks','The Scientist and Engineer’s Guide to Digital Signal Processing, author-hosted chapters',
  ()=>series(34,1).map(i=>'https://www.dspguide.com/CH'+i+'.PDF')],
 irs2:['forms','Internal Revenue Service, current form PDFs with interactive fields',()=>indexes(series(15).map(i=>
  'https://www.irs.gov/downloads/irs-pdf?order=title&sort=asc&page='+i),/\/pub\/irs-pdf\/f[^/]*\.pdf$/i)],
 prices:['large','Bureau of Labor Statistics, historical price releases of 30 pages or more',
  ()=>indexes(['cpi','ppi'].map(id=>'https://www.bls.gov/bls/news-release/'+id+'.htm'),/\/archives\/(cpi|ppi)_\d+\.pdf$/i)]
}
