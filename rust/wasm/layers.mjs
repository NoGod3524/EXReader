// SPDX-License-Identifier: MIT
// Browser bindings for host-owned layer elements. No HTML is parsed from PDF data.
const px = value => value + "px";
function layer(container, info, scale, interactive) {
  if (!Number.isFinite(scale) || scale <= 0) throw new RangeError("Invalid PDF layer scale");
  Object.assign(container.style, {
    position: "absolute", left: "0", top: "0", overflow: "hidden",
    width: px(info.width * scale), height: px(info.height * scale),
    pointerEvents: interactive ? "auto" : "none",
  });
  const document = container.ownerDocument;
  const fragment = document.createDocumentFragment();
  const [a,b,c,d,e,f] = info.matrix;
  return {
    document, fragment,
    project: (x,y) => [scale * (a*x+c*y+e), scale * (b*x+d*y+f)],
    commit() { container.replaceChildren(fragment); return container; },
  };
}
function position(node, left, top, width, height) {
  Object.assign(node.style, {
    position:"absolute", left:px(left), top:px(top), width:px(width), height:px(height),
    pointerEvents:"auto", boxSizing:"border-box", margin:"0",
  });
}
export function renderTextLayer(container, snapshot, info, {scale = 1} = {}) {
  const overlay = layer(container, info, scale, true);
  const metrics = overlay.document.createElement("canvas").getContext("2d");
  metrics.font = "100px sans-serif";
  container.style.whiteSpace = "pre";
  const text = new TextEncoder().encode(snapshot.text);
  const decode = new TextDecoder();
  let consumed = 0;
  for (const {start, end, text: glyphs, quad} of snapshot.spans) {
    if (start > consumed) overlay.fragment.append(decode.decode(text.subarray(consumed, start)));
    consumed = Math.max(consumed, end);
    if (!glyphs) continue;
    const span = overlay.document.createElement("span");
    span.textContent = glyphs;
    const [x,y] = overlay.project(quad[6], quad[7]);
    const [right,baseline] = overlay.project(quad[4], quad[5]);
    const [bottomX,bottomY] = overlay.project(quad[0], quad[1]);
    const advance = metrics.measureText(glyphs).width || 1;
    const matrix = [(right-x)/advance,(baseline-y)/advance,(bottomX-x)/100,(bottomY-y)/100,x,y];
    Object.assign(span.style, {
      position:"absolute", left:"0", top:"0", color:"transparent", font:"100px/100px sans-serif",
      transformOrigin:"0 0", transform:"matrix(" + matrix.join(",") + ")", userSelect:"text",
      cursor:"text", whiteSpace:"pre",
    });
    overlay.fragment.append(span);
  }
  if (consumed < text.length) overlay.fragment.append(decode.decode(text.subarray(consumed)));
  return overlay.commit();
}

export function renderAnnotationLayer(container, annotations, info, {scale = 1, onNavigate} = {}) {
  const overlay = layer(container, info, scale, false);
  for (const item of annotations) {
    const uri = item.kind === "Link" && typeof item.uri === "string"
      && /^(?:https?:\/\/|mailto:)[^\s\\]+$/i.test(item.uri) ? item.uri : null;
    const target = item.kind === "Link" && Number.isSafeInteger(item.page) && item.page >= 0;
    if (!uri && !target && !item.contents) continue;
    const node = overlay.document.createElement(uri || target ? "a" : "span");
    const [left,top,right,bottom] = item.bounds;
    const [x1,y1] = overlay.project(left, top);
    const [x2,y2] = overlay.project(right, bottom);
    position(node, Math.min(x1,x2), Math.min(y1,y2), Math.abs(x1-x2), Math.abs(y1-y2));
    node.title = item.contents || uri || "Page " + (item.page + 1);
    node.setAttribute("aria-label", node.title);
    if (uri) {
      node.href = uri;
      node.target = "_blank";
      node.rel = "noopener noreferrer";
    } else if (target) {
      node.href = "#page=" + (item.page + 1);
      if (onNavigate) node.addEventListener("click", event => {
        event.preventDefault();
        onNavigate(item.page);
      });
    } else {
      node.tabIndex = 0;
      node.setAttribute("role","note");
    }
    overlay.fragment.append(node);
  }
  return overlay.commit();
}

export function renderXfaLayer(container, fields, info, {page = 0, scale = 1, preview = false, onChange} = {}) {
  if (!Number.isSafeInteger(page) || page < 0) throw new RangeError("Invalid XFA page");
  const overlay = layer(container, info, scale, false);
  for (const field of fields) {
    if (field.page !== page || field.hidden) continue;
    const [x, y, width, height] = field.bounds;
    if (!field.bounds.every(Number.isFinite) || width <= 0 || height <= 0) continue;
    const checkbox = field.kind === "check";
    const control = overlay.document.createElement(field.multiline && !checkbox ? "textarea" : "input");
    const key = preview ? field.templatePath : field.path;
    const locked = field.readOnly || !key;
    position(control, x*scale, y*scale, width*scale, height*scale);
    control.style.fontSize = px(scale * Math.min(12, height * 0.75));
    control.title = field.caption || field.name || field.templatePath;
    control.setAttribute("aria-label", control.title);
    control.autocomplete = "off";
    control.spellcheck = false;
    control.required = field.required;
    control.dataset.xfaPath = key ?? "";
    if (checkbox) {
      control.type = "checkbox";
      control.checked = field.value === field.onValue;
      control.disabled = locked;
    } else {
      control.value = field.value;
      control.readOnly = locked;
      if (field.kind === "numeric") control.inputMode = "decimal";
    }
    if (!locked) control.addEventListener("change", () => {
      const value = checkbox ? (control.checked ? field.onValue : field.offValue) ?? "" : control.value;
      const tooLong = field.maxLength > 0 && [...value].length > field.maxLength;
      control.setCustomValidity(tooLong ? "Value too long" : "");
      if (control.checkValidity()) onChange?.(key, value);
    });
    overlay.fragment.append(control);
  }
  return overlay.commit();
}
