// SPDX-License-Identifier: MIT
// Node build driver. Guarded builds stay in the current QA directory.
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { join, resolve } from "node:path";
import { homedir } from "node:os";
import { copyFileSync, mkdirSync, readFileSync } from "node:fs";
import { sdkRoot, target } from "./scratch.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
const sdk = join(sdkRoot, "pkg");
const bindgen = process.env.WASM_BINDGEN || "wasm-bindgen";
const profile = process.argv.includes("--debug") ? "dev" : "wasm";
const optimizeTransfer = process.argv.includes("--optimize-transfer");
if (optimizeTransfer && (profile !== "wasm" || !(process.env.WASM_OPT || process.env.WASM_OPT_JS))) {
  throw new Error("--optimize-transfer needs a production build with WASM_OPT or WASM_OPT_JS");
}
const env = { ...process.env, CARGO_TARGET_DIR: target, CARGO_INCREMENTAL: "0", CARGO_BUILD_JOBS: process.env.CARGO_BUILD_JOBS || "3" };

if (profile === "wasm") {
  // Cargo separates encoded arguments by ASCII US, so a directory containing
  // spaces is still one rustc argument. Pass this only to build children.
  const separator = "\x1f";
  const inherited = env.CARGO_ENCODED_RUSTFLAGS !== undefined
    ? env.CARGO_ENCODED_RUSTFLAGS.split(separator)
    : (env.RUSTFLAGS ?? env.CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS
      ?? env.CARGO_BUILD_RUSTFLAGS ?? "").split(/\s+/);
  const flags = inherited.filter(Boolean);
  const home = homedir();
  // The last matching rustc prefix wins. Specific roots follow the home path.
  const paths = [
    [home, "home"],
    [env.CARGO_HOME || join(home, ".cargo"), "cargo"],
    [env.RUSTUP_HOME || join(home, ".rustup"), "rustup"],
    [resolve(root, ".."), "exreader"],
  ];
  for (const [path, alias] of paths) {
    const native = resolve(root, path);
    for (const prefix of new Set([native, native.replaceAll("\\", "/")])) {
      flags.push("--remap-path-prefix=" + prefix + "=" + alias);
    }
  }
  env.CARGO_ENCODED_RUSTFLAGS = flags.join(separator);
}

function run(program, args, capture = false) {
  const result = spawnSync(program, args, { env, cwd: root, encoding: "utf8", stdio: capture ? "pipe" : "inherit" });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`${program} failed: ${result.stderr ?? result.status}`);
  return result.stdout;
}

if (!/\b0\.2\.130\b/.test(run(bindgen, ["--version"], true))) {
  throw new Error("Install wasm-bindgen-cli 0.2.130 or set WASM_BINDGEN to the matching executable");
}
run("cargo", ["rustc", "--locked", "--profile", profile, "--target", "wasm32-unknown-unknown",
  "-p", "exreader-wasm", "--lib", "--", "-C", "link-arg=-zstack-size=8388608"]);
mkdirSync(sdk, { recursive: true });
if (process.env.EXR_QA_DIR) {
  const source = join(root, "wasm");
  const { files } = JSON.parse(readFileSync(join(source, "package.json"), "utf8"));
  for (const name of ["package.json", "LICENSE", "README.md", ...files]) {
    if (!name.startsWith("pkg/")) copyFileSync(join(source, name), join(sdkRoot, name));
  }
}
copyFileSync(join(root, "..", "licenses", "default-cmyk-profile.txt"), join(sdk, "default-cmyk-profile.txt"));
const wasm = join(target, "wasm32-unknown-unknown", profile === "dev" ? "debug" : profile, "exreader_wasm.wasm");
run(bindgen, [wasm, "--target", "web", "--out-dir", sdk, "--out-name", "exreader", "--no-typescript",
  ...(profile === "wasm" ? ["--remove-name-section", "--remove-producers-section"] : [])]);

if (profile === "wasm" && (env.WASM_OPT || env.WASM_OPT_JS)) {
  if (env.WASM_OPT && env.WASM_OPT_JS) throw new Error("Choose a single wasm-opt executable");
  // Keep the bindgen output intact until Binaryen produces a valid replacement.
  const input = join(sdk, "exreader_bg.wasm");
  const output = join(target, "wasm32-unknown-unknown", profile, "exreader_optimized.wasm");
  // Full -Oz optimizes the raw byte count but can reduce repetition helpful
  // to Brotli. Fold common tails first and merge near-identical functions.
  // The second round catches callers made equivalent by the first round.
  const merge = ["--merge-similar-functions", "--duplicate-function-elimination",
    "--remove-unused-module-elements"];
  const passes = optimizeTransfer
    ? ["--code-folding", "--duplicate-function-elimination", ...merge, ...merge]
    : ["-Oz"];
  const flags = [input, ...passes, "--enable-bulk-memory", "--enable-nontrapping-float-to-int",
    "--enable-sign-ext", "--enable-reference-types", "--enable-multivalue",
    "--strip-debug", "--strip-producers", "-o", output];
  if (env.WASM_OPT_JS) run(process.execPath, [env.WASM_OPT_JS, ...flags]);
  else run(env.WASM_OPT, flags);
  const optimized = readFileSync(output);
  if (!WebAssembly.validate(optimized)) throw new Error("Invalid wasm-opt output");
  copyFileSync(output, input);
}
