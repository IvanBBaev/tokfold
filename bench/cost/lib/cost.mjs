// Documents, counting and the growth check of the cost benchmark.

import { rng } from "../../comprehension/lib/fixtures.mjs";

export const SEED = 20261224;
export const SMALL = 100_000;
export const LARGE = 800_000;
// LARGE is eight times SMALL, so an operation whose cost is the square of the input
// has a growth near 8, and one whose cost is proportional to it a growth near 1.
export const MAX_GROWTH = 2;

const WORDS = ["account", "batch", "cache", "client", "cluster", "config", "cursor", "deploy", "driver", "event"];

const uniform = (r, i) => ({ id: 1000 + i, name: `${r.pick(WORDS)}-${r.pick(WORDS)}`, status: r.pick(["active", "idle", "failed"]), retries: r.int(0, 5), enabled: r.int(0, 4) !== 0 });
const sparse = (r, i) => {
  const rec = { id: i };
  for (const w of WORDS) if (r.int(0, 6) === 0) rec[`${w}_ref`] = r.int(1, 9999);
  return rec;
};

const list = (rows) => `[${rows.join(",")}]`;
const jsonl = (rows) => rows.join("\n") + "\n";
const object = (rows) => `{${rows.join(",")}}`;

// `row` gives one record; `wrap` joins the serialized rows into a document.
const SHAPES = {
  uniform: { row: (r, i) => JSON.stringify(uniform(r, i)), wrap: list },
  sparse: { row: (r, i) => JSON.stringify(sparse(r, i)), wrap: list },
  // Every string differs, so nothing the dictionary collects repeats.
  distinct: { row: (r, i) => JSON.stringify({ id: i, sig: r.hex(64) }), wrap: list },
  // Every record has keys of its own, so no two share a shape.
  "own-keys": { row: (r, i) => JSON.stringify({ [`a${i}`]: r.int(0, 99), [`b${i}`]: r.pick(WORDS) }), wrap: list },
  // One object with thousands of keys.
  wide: { row: (r, i) => `"key_${i}":${r.int(0, 9999)}`, wrap: object },
  jsonl: { row: (r, i) => JSON.stringify(uniform(r, i)), wrap: jsonl },
};

/** One document per shape, each of about `bytes` bytes. */
export function buildDocuments(bytes, seed = SEED) {
  return Object.entries(SHAPES).map(([id, { row, wrap }], n) => {
    const r = rng(seed + n);
    const rows = [];
    // The brackets, and one separator per row; every shape is ASCII.
    for (let size = 1; size < bytes; size += rows.at(-1).length + 1) rows.push(row(r, rows.length));
    return { id, text: wrap(rows) };
  });
}

/** The instruction count in what `/usr/bin/time -l` or cachegrind wrote, or null. */
export function parseCount(stderr) {
  const m = /^\s*(\d+)\s+instructions retired\s*$/m.exec(stderr) ?? /\bI\s+refs:\s+([\d,]+)/.exec(stderr);
  return m ? Number(m[1].replaceAll(",", "")) : null;
}

/**
 * Measure every operation on every document at both sizes. `count(args, input)` runs
 * tokfold and returns `{ instructions, stdout }`; `archive(profile, input)` returns the
 * recovery archive.
 */
export function measureAll(count, archive) {
  const startup = count(["--version"], "").instructions;
  const cost = new Map();
  for (const [size, docs] of [["small", buildDocuments(SMALL)], ["large", buildDocuments(LARGE)]]) {
    for (const { id, text } of docs) {
      const note = (operation, bytes, instructions) => {
        const key = `${id} ${operation}`;
        const row = cost.get(key) ?? { document: id, operation };
        row[size] = { bytes, instructions, perByte: (instructions - startup) / bytes };
        cost.set(key, row);
      };
      // Per byte of the JSON document for every operation, so the rows compare.
      const bytes = Buffer.byteLength(text);
      for (const profile of ["balanced", "aggressive"]) {
        const c = count(["compress", "--profile", profile], text);
        note(`compress ${profile}`, bytes, c.instructions);
        note(`expand --rendering ${profile}`, bytes, count(["expand", "--rendering"], c.stdout).instructions);
      }
      note("expand archive", bytes, count(["expand"], archive("balanced", text)).instructions);
    }
  }
  const rows = [...cost.values()].map((r) => ({ ...r, growth: r.large.perByte / r.small.perByte }));
  return { startup, rows };
}

/** The rows whose cost per byte grew past the limit. A growth that is no number fails. */
export const tooSteep = (rows, limit = MAX_GROWTH) => rows.filter((r) => !(r.growth <= limit));

export function renderReport({ startup, rows }, counter) {
  const out = [`Counter: ${counter}. Startup (\`--version\`): ${(startup / 1e6).toFixed(1)} M instructions, subtracted below.`, "",
    `| Document | Operation | per byte, ${SMALL / 1000} KB | per byte, ${LARGE / 1000} KB | Growth |`, "|---|---|---:|---:|---:|"];
  for (const r of rows) out.push(`| ${r.document} | ${r.operation} | ${r.small.perByte.toFixed(0)} | ${r.large.perByte.toFixed(0)} | ${r.growth.toFixed(2)} |`);
  return out.join("\n") + "\n";
}
