#!/usr/bin/env node
// Cost benchmark: CPU instructions per input byte, or wall-clock time. See
// bench/cost/README.md, or run with --help.

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

import { MAX_GROWTH, measureAll, measureLatency, parseCount, renderLatency, renderReport, tooSteep } from "./lib/cost.mjs";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
// `runs`: the hardware counter varies between runs of the same command, so the lowest
// of several is kept. Cachegrind counts a simulated run, so it runs once.
const COUNTERS = {
  darwin: { name: "instructions retired (/usr/bin/time -l), lowest of 3 runs", cmd: "/usr/bin/time", args: ["-l"], runs: 3 },
  linux: { name: "cachegrind I refs", cmd: "valgrind", args: ["--tool=cachegrind", "--cachegrind-out-file=/dev/null"], runs: 1 },
};

const LATENCY_RUNS = 31;

const HELP = `Usage: node bench/cost/cost.mjs [options]

Counts the instructions tokfold executes per input byte, for compress and expand.
macOS uses /usr/bin/time -l; Linux needs valgrind. Other systems are not supported.

  --tokfold <path>    tokfold binary (default: target/release/tokfold)
  --check             fail when the cost per byte grows more than ${MAX_GROWTH}x between the sizes
  --latency           time whole processes instead; needs a quiet machine and no counter
  -h, --help          this text

Exit codes: 0 done, and with --check no growth past the limit; 1 --check found one;
2 usage error, missing or invalid measurement, or a tokfold run that failed.`;

function fail(msg) {
  process.stderr.write(`cost: ${msg}\n`);
  process.exit(2);
}

function run(cmd, args, input) {
  const r = spawnSync(cmd, args, { input, timeout: 120000, maxBuffer: 1 << 28 });
  if (r.error) fail(`${[cmd, ...args].join(" ")} (${Buffer.byteLength(input)} bytes in): ${r.error.message}`);
  if (r.status !== 0) fail(`${[cmd, ...args].join(" ")}: exit ${r.status ?? r.signal}: ${r.stderr.toString().trim()}`);
  return r;
}

function main() {
  let opts;
  try {
    ({ values: opts } = parseArgs({
      options: {
        tokfold: { type: "string", default: path.join(REPO, "target", "release", "tokfold") },
        check: { type: "boolean", default: false },
        latency: { type: "boolean", default: false },
        help: { type: "boolean", short: "h", default: false },
      },
    }));
  } catch (e) {
    fail(e.message);
  }
  if (opts.help) return void process.stdout.write(HELP + "\n");
  if (opts.check && opts.latency) fail("--check works on instruction counts, not with --latency");
  const bin = path.resolve(opts.tokfold);
  if (!fs.existsSync(bin)) fail(`no tokfold binary at ${bin}; build it with: cargo build --release -p tokfold-cli`);

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "tokfold-cost-"));
  process.on("exit", () => fs.rmSync(dir, { recursive: true, force: true }));
  const archive = (profile, input) => {
    const file = path.join(dir, "doc.tkfd");
    run(bin, ["compress", "--profile", profile, "--archive", file], input);
    return fs.readFileSync(file);
  };

  if (opts.latency) {
    const load = () => os.loadavg()[0].toFixed(1);
    const before = load();
    const timed = (args, input) => {
      const start = process.hrtime.bigint();
      const { stdout } = run(bin, args, input);
      return { ms: Number(process.hrtime.bigint() - start) / 1e6, stdout };
    };
    process.stdout.write(renderLatency(measureLatency(timed, archive, LATENCY_RUNS), LATENCY_RUNS));
    process.stderr.write(`cost: one-minute load average ${before} before, ${load()} after, ${os.cpus().length} cores\n`);
    return;
  }

  const counter = COUNTERS[process.platform];
  if (!counter) fail(`no instruction counter for ${process.platform}`);
  const count = (args, input) => {
    let best = null;
    for (let i = 0; i < counter.runs; i++) {
      const r = run(counter.cmd, [...counter.args, bin, ...args], input);
      const instructions = parseCount(r.stderr.toString());
      if (instructions === null) fail(`${counter.cmd} reported no valid instruction count: ${r.stderr.toString().trim()}`);
      // measureAll checks the winning sample against the input. Reject a bad
      // non-winning sample too, even when a faster trial restored every byte.
      if (best && args[0] === "expand" && args.length === 1 && !best.stdout.equals(r.stdout)) {
        fail("expand archive: recovered bytes changed between samples");
      }
      if (best === null || instructions < best.instructions) best = { instructions, stdout: r.stdout };
    }
    return best;
  };

  const result = measureAll(count, archive);
  process.stdout.write(renderReport(result, counter.name));
  if (!opts.check) return;
  const steep = tooSteep(result.rows);
  for (const r of steep) process.stderr.write(`cost: ${r.document}, ${r.operation}: cost per byte grew ${r.growth.toFixed(2)}x, limit ${MAX_GROWTH}x\n`);
  if (steep.length) process.exitCode = 1;
  else process.stderr.write(`cost: no cost per byte grew more than ${MAX_GROWTH}x\n`);
}

try {
  main();
} catch (error) {
  fail(error.message);
}
