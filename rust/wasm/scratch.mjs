// SPDX-License-Identifier: MIT
// Local build/test tooling only. Never include this file in the published SDK.
import { lstat, mkdir, mkdtemp, realpath, rm } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const env = process.env;
const root = fileURLToPath(new URL("../", import.meta.url));
export const target = resolve(env.CARGO_TARGET_DIR || join(root, "target"));
const agent = ["CODEX_THREAD_ID", "CODEX_SESSION_ID", "CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT",
  "GEMINI_CLI", "AGY_AGENT", "ANTIGRAVITY_AGENT", "EXR_AGENT"].some(key => env[key]);
if (env.EXR_RUN_DIR || agent) {
  if (!env.EXR_RUN_DIR || !env.EXR_RUN_TOKEN || target !== resolve(env.EXR_RUN_DIR, "target"))
    throw new Error("Use python -I -B tools/exr_guard.py run --agent NAME -- COMMAND");
}

export async function scratch(prefix, task) {
  if (!/^[a-z-]+-$/.test(prefix)) throw new Error("Invalid scratch directory prefix");
  await mkdir(target, {recursive:true});
  const parent = await realpath(target);
  const path = await mkdtemp(join(parent, prefix));
  const id = await lstat(path, {bigint:true});
  try {
    return await task(path);
  } finally {
    const now = await lstat(path, {bigint:true});
    if (now.isSymbolicLink() || !now.isDirectory() || now.ino !== id.ino || now.dev !== id.dev ||
        dirname(await realpath(path)) !== parent)
      throw new Error("Scratch directory replaced. Refusing to remove " + path);
    await rm(path, {recursive:true, maxRetries:8, retryDelay:150});
  }
}
