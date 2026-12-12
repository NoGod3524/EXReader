// SPDX-License-Identifier: MIT
import { Reader } from "./reader.mjs";
import { Comparison } from "./compare.mjs";

const $ = id => document.getElementById(id);
const samples = {
  atlas: "atlas.pdf", book: "shs.pdf", stream: "stream.pdf", form: "interactive/field-notes.pdf",
};
const status = (message, error = false) => {
  $("status").textContent = message;
  $("status").classList.toggle("error", error);
};
const comparison = new Comparison(status);
const reader = new Reader({ navigate, edit, fail: e => status(e.message, true) });
let settings = {}, upload, file, pages = 0, index = 0, busy = false, comparing = false;

$("theme").onclick = () => {
  const root = document.documentElement;
  root.dataset.theme = getComputedStyle(root).colorScheme === "dark" ? "light" : "dark";
  try { localStorage.setItem("exreader-theme", root.dataset.theme); } catch {}
};

function controls() {
  const selectable = settings.native && !file?.edits && ["atlas", "book", "stream"].includes(file?.key);
  $("engine").querySelector('[value="native"]').disabled = !selectable;
  if (!selectable) $("engine").value = "wasm";
  $("engine").disabled = busy || !selectable;
  $("engine").title = selectable ? "EXReader runtime for the comparison" : "Local files and edits use WebAssembly";
  for (const id of ["sample", "upload", "demo", "back-reader", "extract", "show-results"]) $(id).disabled = busy;
  $("race").disabled = busy || !file;
  $("demo").textContent = file?.key === "form" ? "Show fields" : "Try a form";
  $("prev").disabled = busy || !pages || index === 0;
  $("next").disabled = busy || index + 1 >= pages;
  $("page").disabled = busy || pages < 2;
  $("page").max = Math.max(1, pages);
  $("page").value = pages ? index + 1 : "";
  $("page-label").textContent = pages ? "/ " + pages : "/ —";
  $("page-label").setAttribute("aria-label", pages ? "Page " + (index + 1) + " of " + pages : "No pages");
  for (const button of document.querySelectorAll(".reader-tools button")) {
    button.disabled = busy || !pages || comparing;
  }
  $("download").disabled = busy || !file?.edits;
  $("show-results").hidden = !comparison.result;
  $("reader").inert = busy;
  if (!busy && !comparing && reader.tiles.info) reader.tiles.resize(reader.tiles.mode);
}

function setView(compare) {
  comparing = compare;
  $("reader").hidden = $("reader-foot").hidden = compare;
  $("back-reader").hidden = $("target-width").hidden = $("results").hidden = !compare;
  for (const group of document.querySelectorAll(".reader-tools")) group.hidden = compare;
  $("race").querySelector("span").textContent = compare ? "Run again" : "Compare with PDF.js";
}

async function perform(action) {
  if (busy) return;
  busy = true;
  controls();
  try {
    await action();
  } catch (error) {
    status(error.message, true);
    if (!comparing && !pages) $("placeholder").textContent = "Choose another PDF or try the comparison.";
  } finally {
    busy = false;
    controls();
  }
}

function ready() {
  status(file.name + " · " + pages + (pages === 1 ? " page" : " pages") +
    (file.edits ? " · " + file.edits + (file.edits === 1 ? " edit" : " edits") + " in memory" : ""));
}

async function read() {
  setView(false);
  pages = 0;
  status("Opening " + file.name + "…");
  await comparison.close();
  reader.reset();
  pages = await reader.open(file.bytes);
  index = Math.min(index, pages - 1);
  await reader.page(index, file);
  ready();
}

function select(key) {
  return perform(async () => {
    setView(false);
    $("sample").value = key;
    pages = index = 0;
    file = null;
    status("Loading document…");
    await Promise.all([comparison.reset(), reader.release()]);
    const custom = key === "upload";
    const source = custom ? upload : await fetch("./samples/" + samples[key]);
    if (!custom && !source.ok) throw new Error("Sample PDF unavailable");
    const bytes = new Uint8Array(await source.arrayBuffer());
    file = {
      key, name: custom ? source.name : samples[key].split("/").pop(),
      bytes, edits: 0, originalSize: bytes.byteLength,
    };
    reader.tiles.mode = "page";
    reader.showPanel(key === "form" ? "forms" : matchMedia("(max-width: 820px)").matches ? null : "inspect");
    await read();
    if (key !== "form" && Number($("field-count").textContent)) reader.showPanel("forms");
  });
}

function selectFile(input) {
  if (!input || busy) return;
  if (!input.size || input.size > 128 * 1024 * 1024) {
    status("Choose a nonempty PDF up to 128 MiB.", true);
    return;
  }
  upload = input;
  let option = $("sample").querySelector('[value="upload"]');
  if (!option) {
    option = new Option("", "upload");
    $("sample").add(option);
  }
  option.textContent = input.name;
  select("upload");
}

function navigate(page) {
  if (!Number.isInteger(page) || page < 0 || page >= pages) return controls();
  return perform(async () => {
    index = page;
    if (comparing) await comparison.preview(file, index);
    else {
      await reader.page(index, file);
      ready();
    }
  });
}

function edit(name, value) {
  return perform(async () => {
    $("form-status").textContent = "Applying change…";
    let bytes;
    try {
      bytes = await reader.pdf.setFormField(name, value);
    } catch (error) {
      $("form-status").textContent = error.message;
      return;
    }
    file.bytes = bytes;
    file.edits++;
    await comparison.reset();
    await reader.page(index, file, name);
    $("form-status").textContent = name + " updated. Save a copy to keep your changes.";
    ready();
  });
}

function race(reuse = false) {
  return perform(async () => {
    setView(true);
    status(reuse ? "Restoring previews…" : "Preparing comparison…");
    try {
      await reader.release();
      if (!reuse) await comparison.run(file, $("engine").value, settings);
      pages = comparison.pages;
      index = Math.min(index, Math.max(pages - 1, 0));
      await comparison.preview(file, index);
    } catch (error) {
      await comparison.reset();
      await read();
      if (error.name === "AbortError") status("Run cancelled · " + file.name);
      else throw error;
    }
  });
}

function download(data, type, name) {
  const link = document.createElement("a");
  link.href = URL.createObjectURL(new Blob([data], { type }));
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 30000);
}

$("sample").onchange = event => select(event.target.value);
$("upload").onchange = event => {
  selectFile(event.target.files[0]);
  event.target.value = "";
};
$("demo").onclick = $("try-form").onclick = () => {
  if (file?.key !== "form") select("form");
  else {
    reader.showPanel("forms");
    if (comparing) {
      index = 0;
      perform(read);
    } else if (index !== 0) navigate(0);
  }
};
$("engine").onchange = () => perform(async () => {
  await comparison.reset();
  if (comparing) await read();
});
$("prev").onclick = () => navigate(index - 1);
$("next").onclick = () => navigate(index + 1);
$("page").onchange = event => navigate(Number(event.target.value) - 1);
$("page").onkeydown = event => {
  if (event.key === "Enter") event.target.blur();
};
$("race").onclick = () => race();
$("back-reader").onclick = () => perform(read);
$("show-results").onclick = () => race(true);
$("extract").onclick = () => perform(async () => {
  $("extracted").textContent = (await comparison.wasm.text(index)) || "This page has no text layer.";
  $("extracted").hidden = false;
});
$("download").onclick = () => download(file.bytes, "application/pdf", file.name.replace(/\.pdf$/i, "") + "-edited.pdf");
$("export").onclick = () => download(JSON.stringify(comparison.result, null, 2), "application/json", "exreader-run.json");

for (const event of ["dragenter", "dragover", "dragleave", "drop"]) {
  window.addEventListener(event, e => {
    if (!e.dataTransfer?.types.includes("Files")) return;
    e.preventDefault();
    if (e.type === "dragleave" && e.relatedTarget) return;
    const over = !busy && (e.type === "dragover" || e.type === "dragenter");
    $("drop").classList.toggle("over", over);
    $("drop-hint").hidden = !over;
    if (e.type === "drop") selectFile(e.dataTransfer.files[0]);
  });
}
document.addEventListener("keydown", event => {
  if (busy || event.ctrlKey || event.metaKey || event.altKey ||
      event.target.closest("input, textarea, select, button, a, summary")) return;
  if (event.key === "ArrowRight" && index + 1 < pages) navigate(index + 1);
  else if (event.key === "ArrowLeft" && index > 0) navigate(index - 1);
  else if (!comparing && ["+", "=", "-"].includes(event.key)) reader.tiles.adjust(event.key === "-" ? 0.8 : 1.25);
});

try {
  const response = await fetch("./api/status.json", { cache: "no-store" });
  if (response.ok) settings = await response.json();
} catch {
  // The WebAssembly viewer is independent of the optional local runtime.
}
const initial = new URLSearchParams(location.search).get("sample");
await select(Object.hasOwn(samples, initial) ? initial : "atlas");
document.body.dataset.ready = "true";
