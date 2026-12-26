#!/usr/bin/env node
// Runs tokfold-core natively and as wasm32 over committed inputs and compares the two
// digest files byte for byte. Build both sides first, from the repository root:
//
//   rustup target add wasm32-unknown-unknown
//   cargo build --manifest-path wasm-probe/Cargo.toml --release --locked
//   cargo build --manifest-path wasm-probe/Cargo.toml --release --locked --lib --target wasm32-unknown-unknown
//   node wasm-probe/compare.mjs
//
// Exit codes: 0 the files are identical; 1 they differ; 2 one side did not run.

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const TARGET = path.join(REPO, "wasm-probe", "target");
// Committed files only: `git ls-files` lists nothing else, and `--error-unmatch` fails
// when one of these matches no file, so a moved directory cannot shrink the run silently.
const INPUTS = [
  "fuzz/seeds/roundtrip",
  "fuzz/seeds/tape_parse",
  "crates/tokfold-core/tests/golden/*.json",
  "crates/tokfold-core/tests/golden/*.jsonl",
];
// A fuzz seed starts with a selector byte that its target takes off before the document
// (see `fuzz/fuzz_targets/roundtrip.rs` and `tape_parse.rs`). Left on, nearly every seed
// is invalid JSON, and the run would compare error messages.
const skipOf = (p) => (p.startsWith("fuzz/seeds/") ? 1 : 0);
const SHOWN = 10;

function fail(msg) {
  process.stderr.write(`wasm-probe: ${msg}\n`);
  process.exit(2);
}

function run(cmd, args, input) {
  const r = spawnSync(cmd, args, { cwd: REPO, input, maxBuffer: 1 << 30, stdio: ["pipe", "pipe", "inherit"] });
  if (r.error) fail(`${cmd}: ${r.error.message}`);
  if (r.status !== 0) fail(`${cmd} ended with ${r.signal ?? `exit code ${r.status}`}`);
  return r.stdout;
}

async function runWasm(paths) {
  const module = path.join(TARGET, "wasm32-unknown-unknown", "release", "wasm_probe.wasm");
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(module), {});
  const { memory, probe_profiles, probe_alloc, probe_run, probe_free } = instance.exports;
  const utf8 = new TextDecoder("utf-8", { fatal: true });
  let out = "";
  for (const p of paths) {
    const input = fs.readFileSync(path.join(REPO, p)).subarray(skipOf(p));
    for (let profile = 0; profile < probe_profiles(); profile++) {
      try {
        // wasm hands integers over as signed; the memory view is taken after each call
        // because a call can grow the memory and detach the old one.
        const inPtr = probe_alloc(input.length) >>> 0;
        new Uint8Array(memory.buffer, inPtr, input.length).set(input);
        const packed = BigInt.asUintN(64, probe_run(inPtr, input.length, profile));
        const ptr = Number(packed >> 32n);
        const len = Number(packed & 0xffffffffn);
        out += `${p}\t${profile}\t${utf8.decode(new Uint8Array(memory.buffer, ptr, len))}\n`;
        probe_free(ptr, len);
      } catch (e) {
        fail(`wasm32 trapped on ${p}, profile ${profile}: ${e.message}`);
      }
    }
  }
  return Buffer.from(out);
}

const list = run("git", ["-c", "core.quotePath=off", "ls-files", "--error-unmatch", "--", ...INPUTS]);
const paths = list.toString().split("\n").filter(Boolean);
const request = paths.map((p) => `${skipOf(p)}\t${p}\n`).join("");

const native = run(path.join(TARGET, "release", process.platform === "win32" ? "native-probe.exe" : "native-probe"), [], request);
const wasm = await runWasm(paths);
fs.writeFileSync(path.join(TARGET, "digests-native.txt"), native);
fs.writeFileSync(path.join(TARGET, "digests-wasm32.txt"), wasm);

const nativeLines = native.toString().split("\n");
const wasmLines = wasm.toString().split("\n");
// Which encoder won how often, so that a run where little was compressed is visible.
const wins = {};
for (const line of nativeLines) {
  const kind = /\tencoder=(\S+)/.exec(line)?.[1] ?? (line && "rejected");
  if (kind) wins[kind] = (wins[kind] ?? 0) + 1;
}
process.stdout.write(`${paths.length} inputs, ${nativeLines.length - 1} native and ${wasmLines.length - 1} wasm32 digest lines\n`);
process.stdout.write(`native: ${Object.entries(wins).map(([k, n]) => `${k} ${n}`).join(", ")}\n`);

if (native.equals(wasm)) {
  process.stdout.write("the two digest files are identical\n");
} else {
  let differing = 0;
  for (let i = 0; i < Math.max(nativeLines.length, wasmLines.length); i++) {
    if (nativeLines[i] === wasmLines[i]) continue;
    if (++differing > SHOWN) continue;
    process.stderr.write(`native: ${nativeLines[i] ?? "(no line)"}\nwasm32: ${wasmLines[i] ?? "(no line)"}\n\n`);
  }
  process.stderr.write(`wasm-probe: ${differing} digest lines differ, the first ${Math.min(differing, SHOWN)} are above\n`);
  process.exitCode = 1;
}
