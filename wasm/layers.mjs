// SPDX-License-Identifier: MIT
function viewport(container,info,scale) {
  if (!Number.isFinite(scale) || scale<=0) throw new RangeError("Invalid overlay scale");
  const [a,b,c,d,e,f]=info.matrix;
  Object.assign(container.style,{position:"absolute",left:"0",top:"0",overflow:"hidden",
    width:info.width*scale+"px",height:info.height*scale+"px"});
  container.replaceChildren();
  return (x,y)=>[(a*x+c*y+e)*scale,(b*x+d*y+f)*scale];
}

/** Match each text box to the full affine glyph quad. Caller owns the overlay container. */
export function renderTextLayer(container,layer,info,{scale=1}={}) {
  const point=viewport(container,info,scale);
  // Preserve text nodes between absolutely positioned spans when copying.
  container.style.whiteSpace="pre";
  const doc=container.ownerDocument;
  const ctx=doc.createElement("canvas").getContext("2d");
  ctx.font="100px sans-serif";
  const fragment=doc.createDocumentFragment();
  let byteEnd=0,offset=0;
  for (const span of layer.spans) {
    // An inferred space or newline uses one UTF-8 byte between glyph
    // ranges. Count JS code units separately, including surrogate pairs.
    if (span.start===byteEnd+1 && (layer.text[offset]===" " || layer.text[offset]==="\n")) {
      fragment.append(layer.text[offset++]);
    }
    byteEnd=span.end;
    offset+=span.text.length;
    if (!span.text) continue;
    const q=span.quad;
    const [x,y]=point(q[6],q[7]), [u,v]=point(q[4],q[5]), [l,t]=point(q[0],q[1]);
    const width=ctx.measureText(span.text).width;
    if (!width) continue;
    const node=doc.createElement("span");
    node.textContent=span.text;
    Object.assign(node.style,{position:"absolute",left:"0",top:"0",font:"100px/100px sans-serif",
      transformOrigin:"0 0",whiteSpace:"pre",color:"transparent",cursor:"text",userSelect:"text",
      transform:"matrix("+[(u-x)/width,(v-y)/width,(l-x)/100,(t-y)/100,x,y].join(",")+")"});
    fragment.append(node);
  }
  container.append(fragment);
  return container;
}

/** A separate overlay lets pointer events reach the selectable text underneath. */
export function renderAnnotationLayer(container,annotations,info,{scale=1,onNavigate}={}) {
  const point=viewport(container,info,scale);
  container.style.pointerEvents="none";
  for (const a of annotations) {
    const external=a.kind==="Link" && typeof a.uri==="string" && /^(?:https?:\/\/|mailto:)[^\s\\]+$/i.test(a.uri);
    const internal=a.kind==="Link" && Number.isSafeInteger(a.page) && a.page>=0;
    if (!external && !internal && !a.contents) continue;
    const node=container.ownerDocument.createElement(external||internal?"a":"span");
    const [x0,y0,x1,y1]=a.bounds;
    const [x,y]=point(x0,y0),[u,v]=point(x1,y1);
    Object.assign(node.style,{position:"absolute",left:Math.min(x,u)+"px",top:Math.min(y,v)+"px",
      width:Math.abs(x-u)+"px",height:Math.abs(y-v)+"px",pointerEvents:"auto"});
    node.title=a.contents || (external ? a.uri : internal ? "Page "+(a.page+1) : a.kind);
    node.setAttribute("aria-label",node.title);
    if (external) { node.href=a.uri; node.target="_blank"; node.rel="noopener noreferrer"; }
    else if (internal) {
      node.href="#page="+(a.page+1);
      if (onNavigate) node.addEventListener("click",e=>{ e.preventDefault(); onNavigate(a.page); });
    } else { node.tabIndex=0; node.setAttribute("role","note"); }
    container.append(node);
  }
  return container;
}
