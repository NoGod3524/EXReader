// SPDX-License-Identifier: MIT
import test from "node:test";
import assert from "node:assert/strict";
import { Tiles } from "../showcase/tiles.mjs";

function viewport() {
  const t = Object.create(Tiles.prototype);
  t.info = { width: 768, height: 4608 };
  t.sheet = { dataset: {}, getBoundingClientRect: () => ({ left: 0, top: 0 }) };
  t.port = { getBoundingClientRect: () => ({ left: 0, right: 768, top: t.y, bottom: t.y + 1536 }) };
  t.raster = { scale: 1, density: 1, cache: new Map() };
  return t;
}

test("visible tiles lead in the direction of travel", () => {
  const t = viewport();
  t.busy = true;
  for (const [y, first] of [[0, 0], [768, 1536], [0, 0]]) {
    t.y = y;
    t.visible();
    assert.equal(t.raster.pending[0].rect.y, first);
    assert.equal(t.raster.pending.length, 2);
  }
});

test("obsolete viewport failure cannot replace a live error", async () => {
  const t = viewport();
  const errors = [];
  t.onError = e => errors.push(e.message);
  t.y = 0;
  t.busy = true;
  t.visible();
  t.busy = false;
  t.pdf = { async renderTile(_, rect) {
    if (rect.y === 0) {
      t.y = 1536;
      t.visible();
      throw Error("obsolete");
    }
    throw Error("live");
  }};
  await t.paint();
  assert.deepEqual(errors, ["live"]);
  assert.equal(t.busy, false);
});
