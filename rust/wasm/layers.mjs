// SPDX-License-Identifier: MIT
// Browser bindings for host-owned layer elements. No HTML is parsed from PDF data.
const px = value => value + "px";
function layer(container, info, scale, interactive) {
  if (!Number.isFinite(scale) || scale <= 0) throw new RangeError("Invalid PDF layer scale");
  Object.assign(container.style, {
    position: "absolute", left: "0", top: "0", overflow: "hidden",
    width: px(info.width * scale), height: px(info.height * scale),
    pointerEvents: interactive ? "auto" : "none", clipPath:"", userSelect:"", whiteSpace:"",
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

// A separate semantic tree keeps selection offsets in the painted text layer
// untouched. The host can mark that visual layer aria-hidden when using both.
const semanticRoles = new Map([
  ["Document","document"], ["Art","article"], ["P","paragraph"], ["L","list"],
  ["LI","listitem"], ["Table","table"], ["TR","row"], ["TH","columnheader"],
  ["TD","cell"], ["THead","rowgroup"], ["TBody","rowgroup"], ["TFoot","rowgroup"],
  ["Figure","img"], ["Formula","math"], ["Note","note"], ["BlockQuote","blockquote"],
  ["Code","code"], ["Caption","caption"],
]);

export function renderStructureLayer(container, snapshot, structure, {page = 0} = {}) {
  if (!Number.isSafeInteger(page) || page < 0) throw new RangeError("Invalid structure page");
  const document = container.ownerDocument;
  const output = document.createDocumentFragment();
  // MCIDs are local to one page AND one content stream. The same integer in
  // two Form XObjects can name entirely different paragraphs.
  const key = ref => ref.stream + "/" + ref.mcid;
  const nodes = [], claims = new Map();
  for (const item of structure) {
    const parent = Number.isSafeInteger(item.parent) ? nodes[item.parent] : null;
    const node = document.createElement("div");
    const role = (item.role ?? "").replace(/^\//, "");
    if (/^H[1-6]?$/.test(role)) {
      node.setAttribute("role", "heading");
      node.setAttribute("aria-level", role[1] || "1");
    } else if (semanticRoles.has(role)) {
      node.setAttribute("role", semanticRoles.get(role));
    }
    const owner = item.page ?? parent?.page ?? null;
    const entry = {node, parent, page:owner, include:false};
    nodes.push(entry);
    for (const ref of item.mcids ?? []) {
      if ((ref.page ?? owner) !== page) continue;
      if (!claims.has(key(ref))) claims.set(key(ref), entry);
    }
    if ((owner === page || item.mcids?.some(ref => ref.page === page))
        && (item.alt || (role === "Figure" && item.title))) {
      node.setAttribute("aria-label", item.alt || item.title);
      entry.include = true;
    }
  }
  const bytes = new TextEncoder().encode(snapshot.text);
  const decoder = new TextDecoder();
  const uncovered = [];
  let cursor = 0;
  const ranges = [...(snapshot.mcids ?? [])].sort((a,b) => a.start-b.start || a.end-b.end);
  for (const range of ranges) {
    const entry = claims.get(key(range));
    if (!entry || range.start < 0 || range.end > bytes.length || range.end <= cursor
        || range.end <= range.start) continue;
    if (range.start > cursor) uncovered.push(decoder.decode(bytes.subarray(cursor, range.start)));
    entry.node.append(decoder.decode(bytes.subarray(Math.max(cursor, range.start), range.end)));
    cursor = range.end;
    entry.include = true;
  }
  for (let i=nodes.length-1; i>=0; --i) {
    const entry = nodes[i];
    if (entry.include && entry.parent) entry.parent.include = true;
  }
  for (const {node, parent, include} of nodes) {
    if (include) (parent?.node ?? output).append(node);
  }
  if (cursor === 0) {
    output.append(snapshot.readingText || snapshot.text);
  } else {
    uncovered.push(decoder.decode(bytes.subarray(cursor)));
    for (const part of uncovered) if (part.trim()) output.append(part);
  }
  Object.assign(container.style, {position:"absolute", width:"1px", height:"1px",
    overflow:"hidden", clipPath:"inset(50%)", whiteSpace:"pre-wrap", userSelect:"none", pointerEvents:"none"});
  container.replaceChildren(output);
  return container;
}

let formSequence = 0;

// Project terminal AcroForm widgets from the SDK snapshot. Changes are
// proposals to the host, which controls validation, persistence and redraw.
export function renderFormLayer(container, fields, info, {scale = 1, onChange} = {}) {
  const overlay = layer(container, info, scale, false);
  const group = "exr-pdf-" + ++formSequence + "-";
  for (const [index, field] of fields.entries()) {
    const button = field.kind === 2 || field.kind === 3;
    const editable = field.kind === 4 && (field.flags & (1 << 17)) && (field.flags & (1 << 18));
    const select = field.kind === 4 && !editable;
    if ((!button && field.kind !== 4 && field.kind !== 1) || !field.name) continue;
    const multiline = field.kind === 1 && (field.flags & (1 << 12));
    const password = field.kind === 1 && (field.flags & (1 << 13));
    const multiple = select && Boolean(field.flags & (1 << 21));
    // The SDK does not persist password, file-selection or rich-text
    // widgets. Keep those passive and never launch a host file picker.
    const unsupported = field.kind === 1 && (password || (field.flags & ((1 << 20) | (1 << 25))));
    const locked = field.readOnly || !onChange || Boolean(unsupported || (field.issues & 14));
    const peers = [];
    if (editable) {
      const list = overlay.document.createElement("datalist");
      list.id = group + "options-" + index;
      for (const option of field.options) {
        const item = overlay.document.createElement("option");
        item.value = option.value;
        item.label = option.label;
        list.append(item);
      }
      overlay.fragment.append(list);
    }
    for (const {bounds, onState} of field.widgets) {
      if (bounds.length !== 4 || !bounds.every(Number.isFinite) || (button && !onState)) continue;
      const [x1,y1] = overlay.project(bounds[0],bounds[1]);
      const [x2,y2] = overlay.project(bounds[2],bounds[3]);
      const w = Math.abs(x2-x1), h = Math.abs(y2-y1);
      if (!w || !h) continue;
      const textArea = !button && multiline && !password;
      const node = overlay.document.createElement(select ? "select" : textArea ? "textarea" : "input");
      position(node, Math.min(x1,x2), Math.min(y1,y2), w,h);
      node.style.fontSize = px(Math.min(scale * 12,h * 0.75));
      node.autocomplete = "off";
      node.spellcheck = false;
      node.required = field.required;
      node.dataset.field = field.name;
      node.setAttribute("aria-label", field.kind === 3 ? field.name + " " + onState : field.name);
      if (button) {
        node.type = field.kind === 2 ? "checkbox" : "radio";
        if (field.kind === 3) node.name = group + index;
        node.disabled = locked;
        node.checked = field.values.includes(onState);
      } else if (select) {
        node.multiple = multiple;
        node.disabled = locked;
        for (const option of field.options) {
          const item = overlay.document.createElement("option");
          item.textContent = option.label;
          item.value = option.value;
          item.selected = field.values.includes(option.value);
          node.append(item);
        }
        if (!field.values.length) node.selectedIndex = -1;
      } else {
        node.readOnly = locked;
        if (password) node.type = "password";
        if (editable) node.setAttribute("list", group + "options-" + index);
        node.value = field.values[0] ?? "";
      }
      if (!locked) node.addEventListener("change", () => {
        const value = multiple ? Array.from(node.selectedOptions, option => option.value)
          : button ? (node.checked ? onState : "Off") : node.value;
        const tooLong = !select && !button && field.maxLength > 0 && [...value].length > field.maxLength;
        node.setCustomValidity(tooLong ? "Value too long" : "");
        if (!node.checkValidity()) return;
        for (const peer of peers) {
          if (peer.node === node) continue;
          if (button) peer.node.checked = peer.onState === value;
          else if (multiple) {
            for (const item of peer.node.options) item.selected = value.includes(item.value);
          } else peer.node.value = value;
          peer.node.setCustomValidity("");
        }
        onChange(field.name, value);
      });
      peers.push({node, onState});
      overlay.fragment.append(node);
    }
  }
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
