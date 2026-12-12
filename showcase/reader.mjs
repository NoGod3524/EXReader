// SPDX-License-Identifier: MIT
import { createPDFWorkerEngine, renderTextLayer, renderAnnotationLayer } from "./wasm/pdf.mjs";
import { Tiles } from "./tiles.mjs";

const $ = id => document.getElementById(id);
const decimal = new Intl.NumberFormat("en", { maximumFractionDigits: 2 });
const titles = { outline: "Document outline", inspect: "Page inspector", forms: "Form fields" };
const compact = matchMedia("(max-width: 820px)");
const make = (tag, text) => {
  const node = document.createElement(tag);
  node.textContent = text;
  return node;
};

function describe(id, entries) {
  const list = $(id);
  list.replaceChildren();
  for (const [key, value] of entries) {
    list.append(make("dt", key), make("dd", value));
  }
}

// Each optional snapshot may fail independently, e.g. strict form parsing on
// a repaired read-only PDF. A metadata error must not cost the page its pixels.
async function snapshot(request, fallback) {
  try {
    return { data: await request };
  } catch (e) {
    return { data: fallback, error: e.message };
  }
}

const fieldTypes = ["Unknown", "Text", "Checkbox", "Radio", "Choice", "Push button", "Signature"];

function control(field) {
  const { kind, flags, values, widgets, options } = field;
  const states = [...new Set(widgets.map(w => w.onState).filter(Boolean))];
  let input, value;
  if (kind === 1 && !(flags & (8192 | 1048576 | 33554432))) {
    input = document.createElement(flags & 4096 ? "textarea" : "input");
    input.value = values[0] ?? "";
    input.placeholder = field.maxLength ? "Up to " + field.maxLength + " characters" : "Enter text";
    value = () => input.value;
  } else if (kind === 2 && states.length === 1) {
    input = document.createElement("input");
    input.type = "checkbox";
    input.checked = values.includes(states[0]);
    value = () => input.checked ? states[0] : "Off";
  } else if ((kind === 4 && options.length && !(flags & 262144)) || (kind === 3 && states.length)) {
    input = document.createElement("select");
    input.multiple = kind === 4 && !!(flags & 2097152);
    const choices = kind === 3 ? states.map(value => ({ value })) : options;
    if (!input.multiple && !values.some(v => choices.some(c => c.value === v))) {
      input.add(new Option("Choose an option", "", true, true));
    }
    for (const option of choices) {
      input.add(new Option(option.label || option.value, option.value, false, values.includes(option.value)));
    }
    value = () => input.multiple ? Array.from(input.selectedOptions, o => o.value) : input.value;
  } else {
    return null;
  }
  input.name = field.name;
  input.autocomplete = "off";
  input.setAttribute("aria-label", field.name);
  input.required = field.required;
  return { input, value };
}

function hotspot({ bounds }, matrix, name, activate) {
  const [a, b, c, d, e, f] = matrix;
  const [x0, y0, x1, y1] = bounds;
  const x = a * x0 + c * y0 + e, y = b * x0 + d * y0 + f;
  const u = a * x1 + c * y1 + e, v = b * x1 + d * y1 + f;
  const button = document.createElement("button");
  button.title = "Edit " + name;
  button.setAttribute("aria-label", button.title);
  Object.assign(button.style, {
    left: Math.min(x, u) + "px", top: Math.min(y, v) + "px",
    width: Math.abs(u - x) + "px", height: Math.abs(v - y) + "px",
  });
  button.onclick = activate;
  $("widget-layer").append(button);
}

export class Reader {
  constructor({ navigate, edit, fail }) {
    this.navigate = navigate;
    this.edit = edit;
    this.tiles = new Tiles(fail);
    this.panel = compact.matches ? null : "inspect";
    for (const name in titles) {
      $(name).onclick = () => this.showPanel(this.panel === name ? null : name);
    }
    $("close-drawer").onclick = () => this.dismiss();
    document.addEventListener("keydown", event => {
      if (event.key === "Escape" && !$("reader").hidden && this.panel) this.dismiss();
    });
    compact.addEventListener("change", () => {
      if (compact.matches && this.panel === "inspect") this.showPanel(null);
    });
    this.showPanel(this.panel);
  }

  showPanel(name) {
    this.panel = name;
    $("drawer").hidden = !name;
    $("panel-title").textContent = titles[name] || "";
    for (const key in titles) {
      $(key + "-panel").hidden = key !== name;
      $(key).setAttribute("aria-expanded", key === name);
    }
    $("drawer").scrollTop = 0;
  }

  dismiss() {
    const previous = this.panel;
    this.showPanel(null);
    if (previous) $(previous).focus();
  }

  async open(bytes) {
    if (!this.pdf) {
      const response = await fetch("./pdfjs/standard_fonts/LiberationSans-Regular.ttf");
      if (!response.ok) throw new Error("Bundled fallback font unavailable");
      this.pdf = await createPDFWorkerEngine({ fallback: await response.arrayBuffer() });
    }
    if (!this.pdf.extended) throw new Error("The reader needs the extended WASM pair.");
    const pages = await this.pdf.open(bytes);
    if (!pages || pages > 10000) throw new Error("This lab supports 1 to 10,000 pages.");
    [this.metadata, this.outline] = await Promise.all([
      snapshot(this.pdf.metadata(), {}), snapshot(this.pdf.outline(), []),
    ]);
    return pages;
  }

  reset() {
    this.tiles.clear();
    for (const id of ["text-layer", "annotation-layer", "widget-layer", "form-fields", "page-text",
                      "bookmarks", "page-list", "metadata", "geometry", "form-status", "field-help"]) {
      $(id).replaceChildren();
    }
    $("field-count").textContent = "0";
    $("try-form").hidden = true;
    $("placeholder").hidden = false;
    $("placeholder").textContent = "Opening document…";
  }

  async release() {
    this.reset();
    const old = this.pdf;
    this.pdf = this.metadata = this.outline = null;
    await old?.destroy();
  }

  async page(index, file, applied) {
    this.tiles.clear();
    $("placeholder").textContent = "Reading page…";
    $("placeholder").hidden = false;
    const pdf = this.pdf;
    const info = await pdf.pageInfo(index);
    if (!(info.width > 0 && info.height > 0)) throw new Error("Invalid page geometry");
    const [layer, annotations, fields] = await Promise.all([
      snapshot(pdf.textLayer(index), { spans: [], words: [], text: "" }),
      snapshot(pdf.annotations(index), []), snapshot(pdf.formFields(index), []),
    ]);
    renderTextLayer($("text-layer"), layer.data, info);
    renderAnnotationLayer($("annotation-layer"), annotations.data, info, { onNavigate: this.navigate });
    this.navigation(index);
    this.form(fields, info, applied);
    $("page-text").textContent = layer.error || layer.data.text || "No text layer on this page.";
    describe("geometry", [
      ["Page", info.label || index + 1],
      ["Size", [info.width, info.height].map(n => decimal.format(n)).join(" × ") + " pt"],
      ["Rotation", info.rotation + "°"],
      ["Bounds", info.bounds.map(n => decimal.format(n)).join(", ")],
      ["Words", layer.error || layer.data.words.length.toLocaleString("en")],
      ["Links", annotations.error || $("annotation-layer").querySelectorAll("a").length],
      ["Fields", fields.error || fields.data.length],
    ]);
    const entries = Object.entries(this.metadata.data).map(([k, v]) => [k.split(/[/#]/).pop() || k, v]);
    describe("metadata", [
      ["File", file.name], ["Pages", pdf.pageCount], ["Bytes", file.bytes.byteLength.toLocaleString("en")],
      ...(file.edits ? [["Appended", (file.bytes.byteLength - file.originalSize).toLocaleString("en") + " B"]] : []),
      ...(this.metadata.error ? [["Metadata", this.metadata.error]] : entries),
    ]);
    $("placeholder").hidden = true;
    this.tiles.show(pdf, index, info);
  }

  navigation(index) {
    const list = $("bookmarks"), pages = $("page-list");
    const count = this.pdf.pageCount;
    const go = page => {
      if (compact.matches) this.showPanel(null);
      this.navigate(page);
    };
    list.replaceChildren();
    const depths = [];
    for (const item of this.outline.data) {
      const button = make("button", item.title || "Untitled");
      const depth = item.parent == null ? 0 : (depths[item.parent] ?? 0) + 1;
      depths.push(depth);
      button.style.paddingLeft = 10 + 12 * Math.min(depth, 6) + "px";
      button.disabled = !Number.isInteger(item.page) || item.page < 0 || item.page >= count;
      if (!button.disabled) {
        button.onclick = () => go(item.page);
        button.append(make("small", item.page + 1));
        if (item.page === index) button.setAttribute("aria-current", "page");
      }
      list.append(button);
    }
    if (!list.childElementCount) {
      list.append(make("p", this.outline.error || "No bookmarks in this PDF. Jump to a page below."));
    }
    pages.replaceChildren();
    const start = Math.max(0, Math.min(index - 20, count - 40));
    for (let i = start; i < Math.min(count, start + 40); i++) {
      const button = make("button", i + 1);
      button.setAttribute("aria-label", "Page " + (i + 1));
      if (i === index) button.setAttribute("aria-current", "page");
      button.onclick = () => go(i);
      pages.append(button);
    }
  }

  form(fields, info, applied) {
    $("field-count").textContent = fields.data.length;
    $("try-form").hidden = fields.data.length > 0;
    $("field-help").textContent = fields.error || (fields.data.length
      ? "Apply each change, then save a copy. Earlier revisions remain in the PDF."
      : "No form fields on this page.");
    const container = $("form-fields");
    // Keep unsubmitted values in other inputs when applying one field.
    const drafts = new Map();
    if (applied !== undefined) {
      for (const form of container.children) {
        if (form.control && form.control.name !== applied) drafts.set(form.control.name, form.control);
      }
    }
    container.replaceChildren();
    $("widget-layer").replaceChildren();
    $("form-status").textContent = "";
    for (const field of fields.data) {
      const form = document.createElement("form");
      const label = make("label", field.name + (field.required ? " *" : ""));
      form.append(label);
      const editor = !field.readOnly && !field.issues && control(field);
      if (!editor) {
        const reason = field.readOnly ? "Read only" : "Editing unavailable";
        const text = field.kind === 1 && field.flags & 8192 ? "" : field.values.join(", ");
        form.append(make("p", [reason, fieldTypes[field.kind], text].filter(Boolean).join(" · ")));
      } else {
        const { input, value } = editor;
        const draft = drafts.get(field.name);
        if (draft) {
          if (input.multiple) {
            for (const [i, option] of Array.from(input.options).entries()) option.selected = draft.options[i].selected;
          } else if (input.type === "checkbox") input.checked = draft.checked;
          else input.value = draft.value;
        }
        label.append(input);
        form.control = input;
        const apply = make("button", "Apply");
        apply.type = "submit";
        form.append(apply);
        form.onsubmit = event => {
          event.preventDefault();
          this.edit(field.name, value());
        };
        for (const widget of field.widgets) {
          hotspot(widget, info.matrix, field.name, () => {
            this.showPanel("forms");
            input.focus();
          });
        }
      }
      container.append(form);
    }
  }
}
