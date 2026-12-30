// Tests of the cost benchmark, with a made-up counter in place of a real one.

import assert from "node:assert/strict";
import test from "node:test";

import { LARGE, MAX_GROWTH, SMALL, buildDocuments, measureAll, measureLatency, median, parseCount, renderLatency, renderReport, tooSteep } from "../lib/cost.mjs";

const STARTUP = 15_000_000;
// `cost(bytes)` is what an operation costs beyond startup.
const measured = (cost) =>
  measureAll(
    (args, input) => ({ instructions: STARTUP + (args[0] === "--version" ? 0 : cost(input.length, args)), stdout: input }),
    (_profile, input) => input,
  );

test("documents are reproducible, valid, and close to the size asked for", () => {
  for (const size of [SMALL, LARGE]) {
    const docs = buildDocuments(size);
    assert.deepEqual(docs, buildDocuments(size));
    assert.equal(docs.length, 6);
    for (const { id, text } of docs) {
      assert.ok(Math.abs(Buffer.byteLength(text) - size) < 200, `${id}: ${text.length}`);
      if (id === "jsonl") for (const line of text.trimEnd().split("\n")) JSON.parse(line);
      else JSON.parse(text);
    }
  }
});

test("counts are read from both counters, and anything else is no count", () => {
  assert.equal(parseCount("        0.01 real\n            24358382  instructions retired\n  1  cycles elapsed\n"), 24358382);
  assert.equal(parseCount("==17== \n==17== I refs:        1,234,567\n"), 1234567);
  assert.equal(parseCount("==17== I   refs:      890\n"), 890);
  assert.equal(parseCount("sh: valgrind: not found\n"), null);
});

test("a broken counter cannot contribute a partial or rounded instruction count", () => {
  for (const invalid of ["0", ",", "1,23", "1,234,", "1.25", "9e6", "1000 bytes", "9007199254740993"]) {
    assert.equal(parseCount(`==17== I refs: ${invalid}\n`), null, invalid);
  }
  assert.equal(parseCount("0 instructions retired\n"), null);
  assert.equal(parseCount("==17== I refs: 1,234,567\r\n"), 1234567);
  assert.equal(parseCount("==17== I refs: 1234567\n"), 1234567);
});

test("the cost check cannot pass on zero or negative startup-adjusted samples", () => {
  // A negative denominator used to hide a large increase, and a zero numerator
  // made the larger run appear free.
  assert.throws(
    () => measured((bytes) => (bytes < LARGE / 2 ? -1 : bytes)),
    /uniform, compress balanced \(small\): expected a positive instruction count/,
  );
  assert.throws(
    () => measured((bytes) => (bytes < LARGE / 2 ? bytes : 0)),
    /uniform, compress balanced \(large\): expected a positive instruction count/,
  );
});

test("a proportional cost passes and startup is not part of it", () => {
  const { rows } = measured((bytes) => 500 * bytes);
  assert.equal(rows.length, 30);
  for (const r of rows) assert.ok(Math.abs(r.small.perByte - 500) < 1e-6 && Math.abs(r.growth - 1) < 1e-6);
  assert.deepEqual(tooSteep(rows), []);
});

test("archive recovery must keep the last newline even when the counter succeeds", () => {
  const count = (args, input) => {
    const restored = args[0] === "expand" && args.length === 1;
    const stdout = Buffer.from(restored ? input.trimEnd() : input);
    return { instructions: STARTUP + input.length, stdout };
  };
  assert.throws(
    () => measureAll(count, (_profile, input) => input),
    /jsonl, expand archive: recovered bytes differ from the input/,
  );
});

test("latency rejects a single wrong archive sample, even at the right byte length", () => {
  const first = buildDocuments(2000)[0].text;
  let samples = 0;
  const run = (args, input) => {
    const stdout = Buffer.from(input);
    if (args[0] === "expand" && args.length === 1 && input === first && ++samples === 2) stdout[0] ^= 1;
    return { ms: 1, stdout };
  };
  assert.throws(
    () => measureLatency(run, (_profile, input) => input, 3, [2000]),
    /uniform, expand archive: recovered bytes differ from the input/,
  );
});

test("the archive comparison does not require byte-exact rendering expansion", () => {
  const run = (args, input) => ({
    ms: 1,
    stdout: args.includes("--rendering") ? "[]" : Buffer.from(input),
  });
  const result = measureLatency(run, (_profile, input) => input, 2, [2000]);
  assert.equal(result.rows.length, 5);
});

test("a quadratic cost fails even when it is small beside a linear one", () => {
  // At SMALL the quadratic part is a third of the cost.
  const { rows } = measured((bytes) => 500 * bytes + 0.0025 * bytes * bytes);
  assert.equal(tooSteep(rows).length, rows.length);
});

test("only the operation that grew is reported", () => {
  const { rows } = measured((bytes, args) => (args.includes("aggressive") ? bytes * bytes : 500 * bytes));
  const steep = tooSteep(rows);
  assert.equal(steep.length, 6);
  assert.ok(steep.every((r) => r.operation === "compress aggressive"));
  assert.match(renderReport({ startup: STARTUP, rows }, "fake"), /\| wide \| compress aggressive \| \d+ \| \d+ \| 8\.\d\d \|/);
});

test("the limit is inclusive and a growth that is no number fails", () => {
  assert.deepEqual(tooSteep([{ growth: MAX_GROWTH }]), []);
  assert.equal(tooSteep([{ growth: MAX_GROWTH + 0.01 }, { growth: NaN }]).length, 2);
});

test("latency is the median per document, given as the range over documents", () => {
  assert.equal(median([9, 1, 2]), 2);
  assert.equal(median([4, 1, 2, 100]), 3);
  const sizes = [2_000, 10_000];
  let calls = 0;
  // Time follows the size; a slow outlier now and then must not reach the table.
  const run = (args, input) => ({ ms: args[0] === "--version" ? 2 : ++calls % 7 === 0 ? 1e6 : input.length / 1000, stdout: input });
  const result = measureLatency(run, (_profile, input) => input, 5, sizes);
  assert.equal(result.startup, 2);
  assert.equal(result.rows.length, 5);
  for (const { sizes: measured } of result.rows) {
    for (const size of sizes) {
      const lengths = buildDocuments(size).map(({ text }) => text.length / 1000);
      assert.deepEqual(measured.get(size), { low: Math.min(...lengths), high: Math.max(...lengths) });
    }
  }
  assert.match(renderLatency(result, 5, sizes), /\| Operation \| 2 KB \| 10 KB \|\n\|---\|---:\|---:\|\n\| compress balanced \| 2\.\d to 2\.\d \| 10\.\d to 10\.\d \|/);
});
