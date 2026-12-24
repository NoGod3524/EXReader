// SPDX-License-Identifier: MIT
// Chrome can navigate away from a file:// gallery for relative download URLs.
// Embed the actual file bytes so saving them requires no server or network.
const headings = {
  document: ['文档与图书','文档、演示文稿、电子书与漫画。'],
  variant: ['其他扩展名','ZIP 仅指内含 FB2 的电子书。'],
  container: ['只读容器','供归档读取接口使用。'],
  image: ['图像','用于漫画页和嵌入资源。SVG 仅支持部分特性。'],
  audio: ['音频','实际解码能力取决于引擎的构建选项。'],
  font: ['字体','单个字体文件和字体集合。']
};

const media = {ico:'image/vnd.microsoft.icon',png:'image/png',svg:'image/svg+xml'};
const uri = (type,buffer) => 'data:' + media[type] + ';base64,' + buffer.toString('base64');

export function gallery(formats,sizes,files,sprites) {
  const sheets = sizes.map(n => `--s${n}:url(${uri('png',sprites.get(n))})`).join(';');
  const sections = Object.entries(headings).map(([group,[title,note]]) => {
    const cards = formats.map(({id,group:key,label,zh,name},i) => {
      if (key !== group) return '';
      const links = ['ico','svg','png'].map(t =>
        `<a href="${uri(t,files.get(id+'.'+t))}" download="${id}.${t}" aria-label="下载 ${label} 的 ${t.toUpperCase()} 图标">${t.toUpperCase()}</a>`
      ).join('');
      return `<article data-terms="${id} ${zh} ${name} ${title}" style="--i:${i}">
  <div class="art"><div class="glyph" role="img" aria-label="${label} 图标"></div></div>
  <h3>.${id}</h3><p>${zh}</p><div class="links">${links}</div>
</article>`;
    }).join('');
    return `<section><h2>${title}</h2><p class="note">${note}</p><div class="icons">${cards}</div></section>`;
  }).join('\n');
  const options = sizes.map(n => `<option value="${n}"${n===96?' selected':''}>${n} px</option>`).join('');
  return `<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="color-scheme" content="light dark">
<title>EXReader 文件图标</title>
<link rel="icon" href="${uri('ico',files.get('pdf.ico'))}">
<style>
:root{--bg:#f4f6f9;--paper:#fff;--text:#162438;--sub:#536279;--edge:#dbe1eb;--link:#1c52ae;--accent:#cd452e;--side:96px;--strip:var(--s96);color-scheme:light}
:root{${sheets}}
:root.dark{--bg:#121925;--paper:#202b3a;--text:#f3f6ff;--sub:#bac7dc;--edge:#344256;--link:#9ac6ff;--accent:#ff8e70;color-scheme:dark}
*{box-sizing:border-box}body{margin:0 auto;max-width:1260px;padding:40px 4% 80px;background:var(--bg);font:15px/1.6 system-ui,"Microsoft YaHei UI",sans-serif;color:var(--text)}
h1,h2,h3,p{margin:0}h1{font-size:clamp(26px,4vw,38px);line-height:1.4;letter-spacing:-.04em}h1 b{color:var(--accent);letter-spacing:-.05em}
p,output{color:var(--sub)}header p{margin:10px 0 24px;max-width:54em}
.tools{display:flex;align-items:center;gap:10px;flex-wrap:wrap;border-block:1px solid var(--edge);padding:14px 0}
input,select,button{border:1px solid var(--edge);border-radius:8px;background:var(--paper);color:inherit;padding:8px 12px;font:inherit;min-height:42px}
button,select{cursor:pointer}input{width:min(100%,280px);min-width:0}output{margin-left:auto;font-variant-numeric:tabular-nums}
h2{font-size:21px;letter-spacing:.02em;margin-top:30px}.note{font-size:14px;margin:2px 0 14px}
.icons{display:grid;grid-template-columns:repeat(auto-fill,minmax(min(100%,max(188px,var(--side) + 36px)),1fr));gap:12px}
article{padding:15px 6px 9px;text-align:center;border-radius:14px;background:var(--paper);border:1px solid var(--edge)}
.art{display:grid;place-items:center;height:max(54px,var(--side) + 12px)}
.glyph{width:var(--side);height:var(--side);background:var(--strip) calc(-1 * var(--i) * var(--side)) 0 no-repeat}
h3{font:600 17px/1.4 "Cascadia Mono",Consolas,monospace;margin-top:9px}article p{font-size:13px}
.links{display:flex;justify-content:center;gap:1px;margin-top:11px}
a{padding:7px 8px;color:var(--link);font-size:12px;font-weight:650;letter-spacing:.05em;text-decoration:none;border-radius:6px}
a:hover{background:var(--bg);text-decoration:underline}button:hover,select:hover{border-color:var(--link)}:focus-visible{outline:3px solid var(--link);outline-offset:2px}
#empty{padding:48px 0}footer{margin-top:32px;padding-top:18px;border-top:1px solid var(--edge);color:var(--sub);font-size:13px}
@media(max-width:560px){body{padding-top:24px}.icons{grid-template-columns:repeat(auto-fill,minmax(min(100%,max(144px,var(--side) + 20px)),1fr));gap:8px}input{width:100%}a{padding-inline:6px}}
</style></head>
<body>
<header><h1><b>EXReader</b> 文件图标</h1>
<p>ICO 内含 ${sizes.length} 个尺寸，SVG 可自由缩放，PNG 为 512 × 512 透明图。点击格式名即可保存。<br>Windows 阅读器当前可打开 PDF 和 EPUB。</p></header>
<div class="tools">
<input type="search" placeholder="搜索扩展名或格式" aria-label="搜索扩展名或格式">
<select aria-label="预览尺寸">${options}</select>
<button type="button">深色背景</button>
<output aria-live="polite">${formats.length} 枚</output>
</div>
<main>${sections}<p hidden id="empty">没有匹配的格式，请尝试其他关键词。</p></main>
<footer>EXReader · 图标集 1.0　 |　 MIT License</footer>
<script>
const root=document.documentElement;
const mode=document.querySelector('button');
const size=document.querySelector('select');
const search=document.querySelector('input');
const updateTheme=dark=>{
  root.classList.toggle('dark',dark);
  mode.title=dark?'切换到浅色背景':'切换到深色背景';
  mode.textContent=dark?'浅色背景':'深色背景';
};
mode.onclick=()=>updateTheme(!root.classList.contains('dark'));
updateTheme(matchMedia('(prefers-color-scheme:dark)').matches);
size.onchange=()=>{
  root.style.setProperty('--strip','var(--s'+size.value+')');
  root.style.setProperty('--side',size.value+'px');
};
search.oninput=()=>{
  const query=search.value.trim().replace(/^\\./,'').toLowerCase();
  let count=0;
  for(const section of document.querySelectorAll('section')){
    let found=0;
    for(const item of section.querySelectorAll('article')){
      item.hidden=!item.dataset.terms.toLowerCase().includes(query);
      if (!item.hidden) ++found;
    }
    section.hidden=!found;
    count+=found;
  }
  document.querySelector('output').textContent=count+' 枚';
  document.getElementById('empty').hidden=count>0;
};
size.onchange();
search.oninput();
</script>
</body></html>\n`;
}
