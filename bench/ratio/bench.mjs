#!/usr/bin/env node
// Ratio benchmark: bytes and tokens before and after tokfold, per document and
// profile, on a synthetic corpus. See bench/ratio/README.md, or run with --help.

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

import { CORPUS_VERSION, SEED, buildCorpus, corpusHash, sha256 } from "./lib/corpus.mjs";
import { comparable, countsOf, differences, outcome, renderReport } from "./lib/report.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, "..", "..");
const PROFILES = ["conservative", "balanced", "aggressive"];
// How `stats` reports an input the engine rejects. Usage errors also exit 2.
const REJECTED = "tokfold: cannot compute stats: ";

const HELP = `Usage: node bench/ratio/bench.mjs [options]

Runs \`tokfold stats --json\` on every corpus document under every profile.

  --tokfold <path>    tokfold binary (default: target/release/tokfold)
  --tokenizer <t>     o200k, heuristic or auto (default: auto, which is o200k when
                      the binary has the tiktoken feature, otherwise heuristic)
  --out <dir>         output directory (default: target/ratio)
  --expected <file>   expected results (default: bench/ratio/expected.json)
  --check             compare the run with the expected results
  --update            write the expected results from this run
  -h, --help          this text

Exit codes: 0 done, and with --check no drift; 1 --check found drift; 2 usage
error, unusable binary, invalid expected results or a tokenizer mismatch.`;

function fail(msg) {
  process.stderr.write(`ratio: ${msg}\n`);
  process.exit(2);
}

// Resolve existing directories and dangling links even when the file or
// corpus/ does not exist yet. No probe file is created.
function pendingPath(file, links = new Set()) {
  if (fs.existsSync(file)) return fs.realpathSync.native(file);
  const parent = path.dirname(file);
  if (parent === file || links.has(file)) throw new Error(`cannot resolve ${file}`);
  if (fs.lstatSync(file, { throwIfNoEntry: false })?.isSymbolicLink()) {
    links.add(file);
    return pendingPath(path.resolve(parent, fs.readlinkSync(file)), links);
  }
  return path.join(pendingPath(parent, links), path.basename(file));
}

function sameFile(a, b) {
  return a && b && a.dev === b.dev && a.ino === b.ino;
}

// Compare existing files by identity so hard links are covered too.
function protectInputs(bin, opts, files) {
  try {
    const binary = fs.statSync(bin, { bigint: true });
    const baseline = opts.check || opts.update
      ? fs.statSync(opts.expected, { bigint: true, throwIfNoEntry: opts.check })
      : null;
    if (opts.update && sameFile(baseline, binary)) {
      fail(`would overwrite the tokfold binary at ${bin} via ${opts.expected}; choose a different --expected`);
    }
    const planned = opts.update && !baseline ? pendingPath(opts.expected) : null;
    for (const file of files) {
      const target = fs.statSync(file, { bigint: true, throwIfNoEntry: false });
      if (sameFile(target, binary)) {
        fail(`would overwrite the tokfold binary at ${bin} via ${file}; choose a different output path`);
      }
      if (opts.check && sameFile(target, baseline)) {
        fail(`--check would overwrite the expected results at ${opts.expected} via ${file}; choose a different --out`);
      }
      const sameDestination = planned && !target && pendingPath(file) === planned;
      if (opts.update && (sameFile(target, baseline) || sameDestination)) {
        fail(`--update would overwrite ${file} via ${opts.expected}; choose a different --expected`);
      }
    }
  } catch (e) {
    fail(`cannot verify output paths: ${e.message}`);
  }
}

/** Run the binary (a `.mjs` file runs under this Node). */
function run(bin, args, input = "") {
  const [cmd, argv] = bin.endsWith(".mjs") ? [process.execPath, [bin, ...args]] : [bin, args];
  const r = spawnSync(cmd, argv, { input, encoding: "utf8", timeout: 60000 });
  if (r.error) fail(`cannot run ${bin}: ${r.error.message}`);
  return r;
}

function git(...args) {
  const r = spawnSync("git", args, { cwd: REPO, encoding: "utf8" });
  return r.status === 0 ? r.stdout.trim() : null;
}

function pickTokenizer(bin, wanted) {
  if (wanted === "heuristic") return wanted;
  const probe = run(bin, ["stats", "--json", "--tokenizer", "o200k"], "{}");
  if (probe.status === 0) return "o200k";
  if (wanted === "auto" && probe.stderr.includes("`tiktoken` feature")) {
    process.stderr.write("ratio: this build has no tiktoken feature; counting with tokfold's heuristic estimate\n");
    return "heuristic";
  }
  return fail(`${bin} cannot count o200k tokens: ${probe.stderr.trim()}`);
}

function measure(bin, tokenizer, doc, profile) {
  const row = { document: doc.id, profile };
  const r = run(bin, ["stats", "--json", "--profile", profile, "--tokenizer", tokenizer], doc.text);
  if (r.status === 2 && r.stderr.startsWith(REJECTED)) {
    // `compress` forwards such an input unchanged. `stats` gives no counts for it.
    const bytes = Buffer.byteLength(doc.text);
    const declined = { encoder: null, bytesBefore: bytes, bytesAfter: bytes, tokensBefore: null, tokensAfter: null };
    return { ...row, outcome: outcome(declined), ...declined };
  }
  if (r.status !== 0) fail(`stats failed on ${doc.id} (${profile}), exit ${r.status}: ${r.stderr.trim()}`);
  try {
    const counts = countsOf(JSON.parse(r.stdout), tokenizer, Buffer.byteLength(doc.text));
    return { ...row, outcome: outcome(counts), ...counts };
  } catch (error) {
    const reason = error instanceof SyntaxError ? "invalid JSON" : error.message;
    return fail(`bad stats on ${doc.id} (${profile}): ${reason}`);
  }
}

function measureDocument(bin, tokenizer, doc) {
  const rows = PROFILES.map((profile) => measure(bin, tokenizer, doc, profile));
  const before = new Set(rows.filter((r) => r.tokensBefore !== null).map((r) => r.tokensBefore));
  if (before.size > 1) fail(`input token count varies by profile on ${doc.id}`);
  return rows;
}

function main() {
  let opts;
  try {
    ({ values: opts } = parseArgs({
      options: {
        tokfold: { type: "string", default: path.join(REPO, "target", "release", "tokfold") },
        tokenizer: { type: "string", default: "auto" },
        out: { type: "string", default: path.join(REPO, "target", "ratio") },
        expected: { type: "string", default: path.join(HERE, "expected.json") },
        check: { type: "boolean", default: false },
        update: { type: "boolean", default: false },
        help: { type: "boolean", short: "h", default: false },
      },
    }));
  } catch (e) {
    fail(e.message);
  }
  if (opts.help) return void process.stdout.write(HELP + "\n");
  if (opts.check && opts.update) fail("--check and --update exclude each other");
  if (!["auto", "o200k", "heuristic"].includes(opts.tokenizer)) fail(`unknown --tokenizer ${opts.tokenizer}`);

  const bin = path.resolve(opts.tokfold);
  if (!fs.existsSync(bin)) fail(`no tokfold binary at ${bin}; build it with: cargo build --release -p tokfold-cli --features tiktoken`);
  let expected;
  if (opts.check) {
    try {
      expected = JSON.parse(fs.readFileSync(opts.expected, "utf8"));
    } catch (e) {
      fail(`cannot read ${opts.expected}: ${e.message}`);
    }
    if (expected === null || typeof expected !== "object" || Array.isArray(expected)) {
      fail(`invalid expected results in ${opts.expected}: expected a JSON object`);
    }
    for (const [field, rows] of [["corpus.documents", expected.corpus?.documents], ["results", expected.results]]) {
      if (!Array.isArray(rows)) fail(`invalid expected results in ${opts.expected}: ${field} must be an array`);
    }
  }

  const docs = buildCorpus();
  const corpus = path.join(opts.out, "corpus");
  const inputPath = (d) => path.join(corpus, d.id + ".txt");
  const resultsPath = path.join(opts.out, "results.json");
  const reportPath = path.join(opts.out, "report.md");
  const outputFiles = [resultsPath, reportPath, ...docs.map(inputPath)];
  protectInputs(bin, opts, outputFiles);
  const tokenizer = pickTokenizer(bin, opts.tokenizer);
  if (opts.check && expected.tokenizer !== tokenizer) fail(`the expected results count ${expected.tokenizer} tokens, this run counts ${tokenizer}`);

  const status = git("status", "--porcelain");
  const result = {
    corpus: {
      version: CORPUS_VERSION,
      seed: SEED,
      sha256: corpusHash(docs),
      documents: docs.map((d) => ({ id: d.id, shape: d.shape, bytes: Buffer.byteLength(d.text), sha256: sha256(d.text) })),
    },
    tokenizer,
    profiles: PROFILES,
    provenance: {
      tokfoldVersion: run(bin, ["--version"]).stdout.trim(),
      binarySha256: sha256(fs.readFileSync(bin)),
      // The checkout this script ran in. Nothing proves the binary was built from it.
      gitCommit: git("rev-parse", "HEAD"),
      gitDirty: status === null ? null : status !== "",
    },
    results: docs.flatMap((d) => measureDocument(bin, tokenizer, d)),
  };

  const report = renderReport(result);
  fs.mkdirSync(corpus, { recursive: true });
  // Creating corpus/ can also make a previously dangling link resolve.
  protectInputs(bin, opts, outputFiles);
  for (const d of docs) fs.writeFileSync(inputPath(d), d.text);
  fs.writeFileSync(resultsPath, JSON.stringify(result, null, 2) + "\n");
  fs.writeFileSync(reportPath, report);
  // File identities also reveal aliases on a case-insensitive volume.
  if (opts.update) protectInputs(bin, opts, outputFiles);
  process.stdout.write(report);

  if (opts.update) fs.writeFileSync(opts.expected, JSON.stringify(comparable(result), null, 2) + "\n");
  if (opts.check) {
    const drift = differences(expected, comparable(result));
    for (const line of drift) process.stderr.write(`ratio: drift: ${line}\n`);
    process.stderr.write(drift.length ? `ratio: ${drift.length} differences from ${opts.expected}\n` : "ratio: no drift\n");
    if (drift.length) process.exitCode = 1;
  }
}

main();
