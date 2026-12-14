// SPDX-License-Identifier: MIT
// Zoom the existing surface immediately. Only ask the Worker for visible pixels
// once zoom settles, keeping at most one tile request in flight.
const $ = id => document.getElementById(id);
const EDGE = 768;
const clamp = (n, min, max) => Math.min(max, Math.max(min, n));

export class Tiles {
  constructor(onError) {
    this.onError = onError;
    this.port = $("viewport");
    this.sheet = $("sheet");
    this.mode = "page";
    this.zoom = 1;
    this.port.addEventListener("scroll", () => this.schedule(), { passive: true });
    this.port.addEventListener("wheel", event => {
      if (!this.info || !(event.ctrlKey || event.metaKey)) return;
      event.preventDefault();
      this.adjust(Math.exp(-clamp(event.deltaY, -120, 120) / 450), event);
    }, { passive: false });
    $("fit").onclick = () => this.resize("page");
    $("fit-width").onclick = () => this.resize("width");
    $("zoom-label").onclick = () => this.resize(1);
    $("zoom-in").onclick = () => this.adjust(1.25);
    $("zoom-out").onclick = () => this.adjust(0.8);
    new ResizeObserver(() => this.resize(this.mode)).observe(this.port);
    window.addEventListener("resize", () => this.resize(this.mode));
  }

  clear() {
    clearTimeout(this.timer);
    cancelAnimationFrame(this.frame);
    this.info = this.raster = this.frame = null;
    this.sheet.hidden = true;
    $("tiles").replaceChildren();
    $("tile-info").textContent = "";
    delete this.sheet.dataset.state;
  }

  show(pdf, page, info) {
    this.clear();
    this.info = info;
    this.page = page;
    this.pdf = pdf;
    this.sheet.hidden = false;
    this.sheet.dataset.page = page + 1;
    this.resize(this.mode);
    this.port.scrollTo(0, 0);
  }

  adjust(factor, pointer) {
    if (this.info) this.resize(this.zoom * factor, pointer);
  }

  resize(mode, pointer) {
    if (!this.info || !this.port.clientWidth) return;
    const pad = parseFloat(getComputedStyle($("page-position")).paddingLeft) * 2;
    const { width, height } = this.info;
    const fitWidth = (this.port.clientWidth - pad) / width;
    const fitPage = Math.min(fitWidth, (this.port.clientHeight - pad) / height);
    const max = Math.max(8, fitPage);
    const min = Math.min(0.25, fitPage);
    const target = mode === "page" ? fitPage : mode === "width" ? fitWidth : mode;
    const zoom = clamp(target, min, max);
    const density = Math.min(window.devicePixelRatio || 1, 3);
    const scale = zoom * density;
    this.mode = mode;
    $("zoom-label").textContent = Math.round(zoom * 100) + "%";
    $("zoom-out").disabled = zoom <= min;
    $("zoom-in").disabled = zoom >= max;
    $("fit").setAttribute("aria-pressed", mode === "page");
    $("fit-width").setAttribute("aria-pressed", mode === "width");
    if (this.raster?.scale === scale) return this.schedule();

    const before = this.sheet.getBoundingClientRect();
    const port = this.port.getBoundingClientRect();
    const x = pointer?.clientX ?? port.left + port.width / 2;
    const y = pointer?.clientY ?? port.top + port.height / 2;
    const factor = zoom / this.zoom;
    this.zoom = zoom;
    this.sheet.style.width = width * zoom + "px";
    this.sheet.style.height = height * zoom + "px";
    $("layers").style.transform = "scale(" + zoom + ")";

    const tiles = $("tiles");
    // Retain a single previous level as a placeholder during a zoom gesture.
    const previous = this.raster?.node.childElementCount ? this.raster.node : tiles.firstElementChild;
    if (previous) {
      previous.style.transform = "scale(" + zoom / Number(previous.dataset.scale) + ")";
      tiles.replaceChildren(previous);
      const after = this.sheet.getBoundingClientRect();
      this.port.scrollBy(after.left + (x - before.left) * factor - x,
                         after.top + (y - before.top) * factor - y);
    } else {
      tiles.replaceChildren();
    }

    const node = document.createElement("div");
    node.dataset.scale = scale;
    node.style.transform = "scale(" + 1 / density + ")";
    tiles.append(node);
    this.raster = { node, scale, density, cache: new Map(), pending: [] };
    this.sheet.dataset.state = "painting";
    this.schedule(previous ? 85 : 0);
  }

  schedule(delay = 0) {
    const raster = this.raster;
    if (!raster) return;
    if (delay) {
      raster.deferred = true;
      clearTimeout(this.timer);
      this.timer = setTimeout(() => {
        raster.deferred = false;
        this.schedule();
      }, delay);
      return;
    }
    if (this.frame || raster.deferred) return;
    this.frame = requestAnimationFrame(() => {
      this.frame = null;
      if (this.raster && !this.raster.deferred) this.visible();
    });
  }

  visible() {
    const raster = this.raster;
    const { scale, density, cache } = raster;
    const page = this.sheet.getBoundingClientRect();
    const port = this.port.getBoundingClientRect();
    const width = Math.ceil(this.info.width * scale);
    const height = Math.ceil(this.info.height * scale);
    const left = Math.max(0, (port.left - page.left) * density);
    const top = Math.max(0, (port.top - page.top) * density);
    const right = Math.min(width, (port.right - page.left) * density);
    const bottom = Math.min(height, (port.bottom - page.top) * density);
    const center = (top + bottom) / 2;
    // Bias visible work by at most a quarter tile. Never enqueue offscreen tiles.
    const motion = clamp(center - (raster.center ?? center), -EDGE / 4, EDGE / 4);
    raster.center = center;
    const focus = clamp(center + motion, top, bottom);
    const visible = new Set();
    const pending = [];
    for (let y = Math.floor(top / EDGE) * EDGE; y < bottom; y += EDGE) {
      for (let x = Math.floor(left / EDGE) * EDGE; x < right; x += EDGE) {
        const key = x + "," + y;
        visible.add(key);
        if (!cache.has(key)) {
          const w = Math.min(EDGE, width - x);
          const h = Math.min(EDGE, height - y);
          const distance = Math.hypot(x + w / 2 - (left + right) / 2, y + h / 2 - focus);
          pending.push({ key, distance, rect: { x, y, w, h, scale } });
        }
      }
    }
    for (const [key, canvas] of cache) {
      if (!visible.has(key)) {
        canvas.remove();
        cache.delete(key);
      }
    }
    raster.visible = visible;
    raster.pending = pending.sort((a, b) => a.distance - b.distance);
    this.paint();
  }

  async paint() {
    if (this.busy) return;
    this.busy = true;
    try {
      while (this.raster) {
        const raster = this.raster;
        if (!raster.visible || raster.deferred) return;
        const { pending, node, cache, density } = raster;
        const next = pending.shift();
        if (!next) {
          $("tiles").replaceChildren(node);
          this.sheet.dataset.state = "ready";
          $("tile-info").textContent = cache.size + " visible tile" + (cache.size === 1 ? "" : "s")
            + " · " + density.toFixed(2).replace(/\.?0+$/, "") + "× pixel density";
          return;
        }
        this.sheet.dataset.state = "painting";
        const { key, rect } = next;
        if (cache.has(key)) continue;
        let tile;
        try {
          tile = await this.pdf.renderTile(this.page, rect);
        } catch (err) {
          if (raster !== this.raster || !raster.visible.has(key)) continue;
          this.sheet.dataset.state = "error";
          this.onError(err);
          return;
        }
        if (raster !== this.raster || !raster.visible.has(key)) continue;
        const canvas = document.createElement("canvas");
        canvas.width = tile.width;
        canvas.height = tile.height;
        canvas.style.left = rect.x + "px";
        canvas.style.top = rect.y + "px";
        canvas.getContext("2d").putImageData(new ImageData(tile.rgba, tile.width, tile.height), 0, 0);
        node.append(canvas);
        cache.set(key, canvas);
      }
    } catch (err) {
      this.onError(err);
    } finally {
      this.busy = false;
    }
  }
}
