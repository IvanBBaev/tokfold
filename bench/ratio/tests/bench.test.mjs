// Tests of the corpus, the report and bench.mjs, the last against a fake tokfold.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { CORPUS_VERSION, SEED, buildCorpus, corpusHash } from "../lib/corpus.mjs";
import { change, countsOf, differences, outcome, renderReport } from "../lib/report.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const BENCH = path.join(HERE, "..", "bench.mjs");
const FAKE = path.join(HERE, "fake-tokfold.mjs");
const EXPECTED = JSON.parse(fs.readFileSync(path.join(HERE, "..", "expected.json"), "utf8"));

function tmp(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "tokfold-ratio-test-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function bench(dir, args = [], mode = "", expected = path.join(dir, "expected.json"), bin = FAKE) {
  const r = spawnSync(process.execPath, [BENCH, "--tokfold", bin, "--out", dir, "--expected", expected, ...args], {
    encoding: "utf8",
    env: { ...process.env, FAKE_MODE: mode },
  });
  const file = path.join(dir, "results.json");
  return { ...r, results: fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : null };
}

test("the corpus is reproducible and matches the committed expected results", () => {
  const docs = buildCorpus();
  assert.equal(corpusHash(docs), corpusHash(buildCorpus()));
  assert.notEqual(corpusHash(docs), corpusHash(buildCorpus(SEED + 1)));
  assert.equal(new Set(docs.map((d) => d.id)).size, docs.length);
  // If this fails, the corpus changed: raise CORPUS_VERSION and run --update.
  assert.deepEqual([CORPUS_VERSION, corpusHash(docs)], [EXPECTED.corpus.version, EXPECTED.corpus.sha256]);
  assert.equal(EXPECTED.tokenizer, "o200k");
});

test("documents are the format their id claims, and pairs hold the same data", () => {
  const byId = new Map(buildCorpus().map((d) => [d.id, d.text]));
  for (const [id, text] of byId) {
    if (id === "prose" || id === "text-log") assert.throws(() => JSON.parse(text));
    else if (id.endsWith("-jsonl")) for (const line of text.trimEnd().split("\n")) JSON.parse(line);
    else JSON.parse(text);
    if (id.endsWith("-min") && byId.has(id.replace("-min", "-pretty"))) {
      assert.deepEqual(JSON.parse(text), JSON.parse(byId.get(id.replace("-min", "-pretty"))));
    }
  }
});

test("a change keeps its sign and is never rounded to zero", () => {
  assert.equal(change(100, 100), "0%");
  assert.equal(change(200, 100), "-50.0%");
  assert.equal(change(100, 103), "+3.0%");
  assert.equal(change(100000, 99999), "-<0.1%");
});

test("outcomes are told apart", () => {
  const o = (encoder, tokensBefore, tokensAfter) => outcome({ encoder, tokensBefore, tokensAfter });
  assert.equal(o(null, null, null), "declined");
  assert.equal(o("passthrough", 5, 5), "passthrough");
  assert.equal(o("grid", 5, 6), "loss");
  assert.equal(o("grid", 5, 5), "even");
  assert.equal(o("grid", 5, 4), "smaller");
});

test("a difference names the document and profile", () => {
  const row = (n) => ({ results: [{ document: "d", profile: "p", tokensAfter: n }] });
  assert.deepEqual(differences(row(1), row(1)), []);
  assert.deepEqual(differences(row(1), row(2)), ["results.d/p.tokensAfter: expected 1, got 2"]);
  assert.equal(differences(row(1), { results: [] }).length, 1);
});

test("comparison distinguishes arrays from objects with the same keys and values", () => {
  const rows = [{ document: "d", profile: "p", tokensAfter: 7 }];
  const object = { ...rows };
  assert.deepEqual(differences({ results: object }, { results: rows }), ["results: expected an object, got an array"]);
  assert.deepEqual(differences({ results: rows }, { results: object }), ["results: expected an array, got an object"]);
});

test("two runs write the same bytes, with losses and declined inputs shown", (t) => {
  const [a, b] = [tmp(t), tmp(t)];
  const r = bench(a);
  assert.equal(r.status, 0, r.stderr);
  bench(b);
  for (const f of ["results.json", "report.md"]) assert.equal(fs.readFileSync(path.join(a, f), "utf8"), fs.readFileSync(path.join(b, f), "utf8"));
  assert.equal(r.results.tokenizer, "o200k");
  assert.equal(r.results.provenance.tokfoldVersion, "tokfold 9.9.9");
  assert.match(r.stdout, /\| small-object \| 37 \| \*\*39 \(grid, \+5\.4%\) LOSS\*\*/);
  assert.match(r.stdout, /\| prose \| not counted \| declined \|/);
  assert.match(r.stdout, /## Token increases/);
  assert.match(r.stdout, /\| small-object \| balanced \| grid \| \+2 \| -1 \|/);
});

test("--check passes on the same results and exits 1 on drift", (t) => {
  const dir = tmp(t);
  assert.equal(bench(dir, ["--update"]).status, 0);
  const same = bench(dir, ["--check"]);
  assert.equal(same.status, 0, same.stderr);
  const drift = bench(dir, ["--check"], "drift");
  assert.equal(drift.status, 1);
  assert.match(drift.stderr, /drift: results\.uniform-min\/balanced\.tokensAfter: expected \d+, got \d+/);
});

test("--check rejects non-object baselines before writing any benchmark output", (t) => {
  for (const value of [null, false, 0, "", []]) {
    const dir = tmp(t);
    const file = path.join(dir, "expected.json");
    const json = JSON.stringify(value);
    fs.writeFileSync(file, json);
    const r = bench(dir, ["--check"]);
    assert.equal(r.status, 2, `baseline ${json}: ${r.stderr}`);
    assert.match(r.stderr, /expected\.json: expected a JSON object/);
    assert.equal(r.stdout, "");
    assert.deepEqual(fs.readdirSync(dir), ["expected.json"]);
    assert.equal(fs.readFileSync(file, "utf8"), json);
  }
});

test("--check rejects a document or result list converted to an object before measuring", (t) => {
  for (const [field, baseline] of [
    ["corpus.documents", { ...EXPECTED, corpus: { ...EXPECTED.corpus, documents: { ...EXPECTED.corpus.documents } } }],
    ["results", { ...EXPECTED, results: { ...EXPECTED.results } }],
  ]) {
    const dir = tmp(t);
    const file = path.join(dir, "expected.json");
    const json = JSON.stringify(baseline);
    fs.writeFileSync(file, json);
    const r = bench(dir, ["--check"], "broken");
    assert.equal(r.status, 2, r.stderr);
    assert.ok(r.stderr.includes(`${file}: ${field} must be an array`), r.stderr);
    assert.equal(r.stdout, "");
    assert.deepEqual(fs.readdirSync(dir), ["expected.json"]);
    assert.equal(fs.readFileSync(file, "utf8"), json);
  }
});

test("--update refuses the measured binary as the expected file before measuring", (t) => {
  const dir = tmp(t);
  const bin = path.join(dir, "binary.mjs");
  fs.copyFileSync(FAKE, bin);
  const r = bench(dir, ["--update"], "broken", bin, bin);
  assert.equal(r.status, 2, r.stderr);
  assert.match(r.stderr, /would overwrite the tokfold binary/);
  assert.equal(r.stdout, "");
  assert.deepEqual(fs.readFileSync(bin), fs.readFileSync(FAKE));
  assert.deepEqual(fs.readdirSync(dir), ["binary.mjs"]);
});

test("--update keeps a new baseline separate from all planned output files", (t) => {
  for (const name of ["report.md", "results.json", path.join("corpus", buildCorpus()[0].id + ".txt")]) {
    const dir = tmp(t);
    const r = bench(dir, ["--update"], "broken", path.join(dir, name));
    assert.equal(r.status, 2, r.stderr);
    assert.match(r.stderr, /--update would overwrite/);
    assert.equal(r.stdout, "");
    assert.deepEqual(fs.readdirSync(dir), []);
  }
});

test("--update preserves an existing report hard-linked to the baseline", (t) => {
  const dir = tmp(t);
  const baseline = path.join(dir, "expected.json");
  fs.writeFileSync(baseline, "previous");
  fs.linkSync(baseline, path.join(dir, "report.md"));
  const r = bench(dir, ["--update"], "broken");
  assert.equal(r.status, 2, r.stderr);
  assert.match(r.stderr, /--update would overwrite/);
  assert.equal(fs.readFileSync(baseline, "utf8"), "previous");
  assert.deepEqual(fs.readdirSync(dir).sort(), ["expected.json", "report.md"]);
});

test("--update detects links to outputs not yet created", { skip: process.platform === "win32" }, (t) => {
  for (const [link, target] of [["expected.json", "report.md"], ["report.md", "expected.json"], ["alias", "."]]) {
    const dir = tmp(t);
    fs.symlinkSync(target, path.join(dir, link));
    const expected = link === "alias" ? path.join(dir, link, "results.json") : undefined;
    const r = bench(dir, ["--update"], "broken", expected);
    assert.equal(r.status, 2, r.stderr);
    assert.match(r.stderr, /--update would overwrite/);
    assert.deepEqual(fs.readdirSync(dir), [link]);
  }
});

test("--update checks the completed report's file identity on a case-insensitive volume", (t) => {
  const dir = tmp(t);
  fs.writeFileSync(path.join(dir, "lower"), "");
  if (!fs.existsSync(path.join(dir, "LOWER"))) return t.skip("case-sensitive volume");
  const r = bench(dir, ["--update"], "", path.join(dir, "REPORT.MD"));
  assert.equal(r.status, 2, r.stderr);
  assert.match(r.stderr, /--update would overwrite/);
  assert.match(fs.readFileSync(path.join(dir, "report.md"), "utf8"), /^# tokfold ratio benchmark/);
});

test("a plain run protects the measured binary even when the report has a different name", (t) => {
  const dir = tmp(t);
  const bin = path.join(dir, "binary.mjs");
  fs.copyFileSync(FAKE, bin);
  fs.linkSync(bin, path.join(dir, "report.md"));
  const r = bench(dir, [], "broken", undefined, bin);
  assert.equal(r.status, 2, r.stderr);
  assert.match(r.stderr, /would overwrite the tokfold binary/);
  assert.equal(r.stdout, "");
  assert.deepEqual(fs.readFileSync(bin), fs.readFileSync(FAKE));
  assert.deepEqual(fs.readdirSync(dir).sort(), ["binary.mjs", "report.md"]);
});

test("--check never overwrites a baseline reused as an output file", (t) => {
  const json = JSON.stringify(EXPECTED);
  for (const name of ["results.json", "report.md", path.join("corpus", buildCorpus()[0].id + ".txt")]) {
    const dir = tmp(t);
    const file = path.join(dir, name);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, json);
    const r = bench(dir, ["--check"], "broken", file);
    assert.equal(r.status, 2, r.stderr);
    assert.match(r.stderr, /--check would overwrite the expected results/);
    assert.equal(r.stdout, "");
    assert.equal(fs.readFileSync(file, "utf8"), json);
    assert.deepEqual(fs.readdirSync(dir), [name.split(path.sep)[0]]);
  }
});

test("--check protects a hard-linked baseline before writing the corpus", (t) => {
  const dir = tmp(t);
  const file = path.join(dir, "expected.json");
  const json = JSON.stringify(EXPECTED);
  fs.writeFileSync(file, json);
  fs.linkSync(file, path.join(dir, "report.md"));
  const r = bench(dir, ["--check"], "broken");
  assert.equal(r.status, 2, r.stderr);
  assert.match(r.stderr, /--check would overwrite the expected results/);
  assert.equal(fs.readFileSync(file, "utf8"), json);
  assert.equal(fs.existsSync(path.join(dir, "corpus")), false);
});

test("--check rechecks a link resolved by creating corpus/", { skip: process.platform === "win32" }, (t) => {
  const dir = tmp(t);
  const file = path.join(dir, "expected.json");
  const json = JSON.stringify(EXPECTED);
  fs.writeFileSync(file, json);
  fs.symlinkSync("corpus/../expected.json", path.join(dir, "report.md"));
  const r = bench(dir, ["--check"]);
  assert.equal(r.status, 2, r.stderr);
  assert.match(r.stderr, /--check would overwrite the expected results/);
  assert.equal(fs.readFileSync(file, "utf8"), json);
  assert.deepEqual(fs.readdirSync(path.join(dir, "corpus")), []);
  assert.equal(r.results, null);
});

test("a build without tiktoken is counted with the heuristic, and never checked against o200k", (t) => {
  const dir = tmp(t);
  bench(dir, ["--update"]);
  const r = bench(dir, [], "no-tiktoken");
  assert.equal(r.status, 0, r.stderr);
  assert.equal(r.results.tokenizer, "heuristic");
  assert.match(r.stdout, /tokens counted by: heuristic/);
  assert.equal(bench(dir, ["--check"], "no-tiktoken").status, 2);
  assert.equal(bench(dir, ["--tokenizer", "o200k"], "no-tiktoken").status, 2);
});

test("a failure other than a rejected input stops the run", (t) => {
  const r = bench(tmp(t), [], "broken");
  assert.equal(r.status, 2);
  assert.match(r.stderr, /something else went wrong/);
  assert.equal(r.results, null);
});

test("the selected tokenizer must return counts for this input and preserve passthrough", () => {
  const stats = { encoder: "grid", bytesBefore: 12, bytesAfter: 6, realTokensBefore: 7, realTokensAfter: 8 };
  assert.equal(countsOf(stats, "o200k", 12).tokensAfter, 8);
  assert.throws(() => countsOf(stats, "heuristic", 12), /count/);
  assert.throws(() => countsOf({ ...stats, encoder: "passthrough" }, "o200k", 12), /passthrough/);
  assert.throws(() => countsOf({ ...stats, encoder: null }, "o200k", 12), /encoder/);
  for (const n of [null, 0, 1.1, -1, "7", Number.NaN, Number.MAX_SAFE_INTEGER + 1]) {
    assert.throws(() => countsOf({ ...stats, realTokensAfter: n }, "o200k", 12), /count/);
  }
  assert.throws(() => countsOf({ ...stats, realTokensBefore: 0 }, "o200k", 12), /count/);
});

test("bad stats never update a baseline or produce a misleading report", (t) => {
  for (const [mode, reason, tokenizer = "o200k"] of [
    ["null-count", /invalid byte or token count/],
    ["null-estimate", /invalid byte or token count/, "heuristic"],
    ["other-input", /byte count differs/],
    ["profile-count", /token count varies/],
    ["invalid-json", /invalid JSON/],
  ]) {
    const dir = tmp(t);
    const file = path.join(dir, "expected.json");
    fs.writeFileSync(file, "previous");
    const r = bench(dir, ["--update", "--tokenizer", tokenizer], mode);
    assert.equal(r.status, 2, r.stderr);
    assert.match(r.stderr, reason);
    assert.equal(r.stdout, "");
    assert.equal(r.results, null);
    assert.equal(fs.readFileSync(file, "utf8"), "previous");
    assert.deepEqual(fs.readdirSync(dir), ["expected.json"]);
  }
});

test("an accepted second profile supplies the input count when the first declined", () => {
  const base = { document: "rows", bytesBefore: 15 };
  const report = renderReport({
    profiles: ["a", "b"], tokenizer: "heuristic", provenance: {},
    corpus: { documents: [{ id: "rows" }] },
    results: [
      { ...base, profile: "a", outcome: "declined", bytesAfter: 15, tokensBefore: null, tokensAfter: null },
      { ...base, profile: "b", outcome: "smaller", bytesAfter: 5, tokensBefore: 6, tokensAfter: 2, encoder: "grid" },
    ],
  });
  assert.match(report, /\| rows \| 6 \| declined \| 2 \(grid,/);
  assert.doesNotMatch(report, /## Token increases/);
});

test("the token increases table shows extra and unchanged bytes separately", () => {
  const loss = { document: "rows", outcome: "loss", encoder: "grid", bytesBefore: 15, tokensBefore: 6, tokensAfter: 7 };
  const report = renderReport({
    profiles: ["a", "b"], tokenizer: "o200k", provenance: {},
    corpus: { documents: [{ id: "rows" }] },
    results: [{ ...loss, profile: "a", bytesAfter: 18 }, { ...loss, profile: "b", bytesAfter: 15 }],
  });
  assert.match(report, /\| rows \| a \| grid \| \+1 \| \+3 \|/);
  assert.match(report, /\| rows \| b \| grid \| \+1 \| 0 \|/);
});
