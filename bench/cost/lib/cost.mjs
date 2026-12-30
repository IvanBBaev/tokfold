// Documents, counting and the growth check of the cost benchmark.

import { rng } from "../../comprehension/lib/fixtures.mjs";

export const SEED = 20261224;
export const SMALL = 100_000;
export const LARGE = 800_000;
// LARGE is eight times SMALL, so an operation whose cost is the square of the input
// has a growth near 8, and one whose cost is proportional to it a growth near 1.
export const MAX_GROWTH = 2;
export const LATENCY_SIZES = [10_000, SMALL, LARGE];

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
  const m = /^[ \t]*(\d+)[ \t]+instructions retired[ \t]*$/m.exec(stderr)
    ?? /\bI[ \t]+refs:[ \t]+(\d+|\d{1,3}(?:,\d{3})+)[ \t]*$/m.exec(stderr);
  if (!m) return null;
  const count = Number(m[1].replaceAll(",", ""));
  return Number.isSafeInteger(count) && count > 0 ? count : null;
}

// Only an archive promises exact recovery. A rendering can legitimately drop
// whitespace or return a JSON Lines document as an array.
function checkRecovery(id, original, stdout) {
  const recovered = typeof stdout === "string" ? Buffer.from(stdout) : stdout;
  if (!Buffer.from(original).equals(recovered)) {
    throw new Error(`${id}, expand archive: recovered bytes differ from the input`);
  }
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
        // A nonpositive net cost can make growth negative, or even look flat
        // when both sizes are below startup. Neither is a valid measurement.
        const net = instructions - startup;
        if (!Number.isFinite(net) || net <= 0) {
          throw new Error(`${id}, ${operation} (${size}): expected a positive instruction count after subtracting startup`);
        }
        const key = `${id} ${operation}`;
        const row = cost.get(key) ?? { document: id, operation };
        row[size] = { bytes, instructions, perByte: net / bytes };
        cost.set(key, row);
      };
      // Per byte of the JSON document for every operation, so the rows compare.
      const bytes = Buffer.byteLength(text);
      for (const profile of ["balanced", "aggressive"]) {
        const c = count(["compress", "--profile", profile], text);
        note(`compress ${profile}`, bytes, c.instructions);
        note(`expand --rendering ${profile}`, bytes, count(["expand", "--rendering"], c.stdout).instructions);
      }
      const restored = count(["expand"], archive("balanced", text));
      checkRecovery(id, text, restored.stdout);
      note("expand archive", bytes, restored.instructions);
    }
  }
  const rows = [...cost.values()].map((r) => ({ ...r, growth: r.large.perByte / r.small.perByte }));
  return { startup, rows };
}

/** The middle sample, or the mean of the middle two. */
export function median(samples) {
  const s = [...samples].sort((a, b) => a - b);
  const mid = s.length >> 1;
  return s.length % 2 ? s[mid] : (s[mid - 1] + s[mid]) / 2;
}

/**
 * Time every operation on every document at each size. `run(args, input)` runs tokfold
 * and returns `{ ms, stdout }`; `archive` is as in `measureAll`. Returns the median of
 * starting the process, and per operation and size the lowest and highest median among
 * the documents.
 */
export function measureLatency(run, archive, runs, sizes = LATENCY_SIZES) {
  const startup = { args: ["--version"], input: "", samples: [] };
  const cases = [startup];
  for (const size of sizes) {
    for (const doc of buildDocuments(size)) {
      const { text } = doc;
      const add = (operation, args, input, original) => cases.push({ operation, size, args, input, original, samples: [] });
      for (const profile of ["balanced", "aggressive"]) {
        const args = ["compress", "--profile", profile];
        add(`compress ${profile}`, args, text);
        add(`expand --rendering ${profile}`, ["expand", "--rendering"], run(args, text).stdout);
      }
      add("expand archive", ["expand"], archive("balanced", text), doc);
    }
  }
  // Every case once per round, so that a busy moment is spread over the cases.
  for (let i = 0; i < runs; i++) {
    for (const c of cases) {
      const { ms, stdout } = run(c.args, c.input);
      if (c.original) checkRecovery(c.original.id, c.original.text, stdout);
      c.samples.push(ms);
    }
  }
  const rows = new Map();
  for (const { operation, size, samples } of cases.slice(1)) {
    const row = rows.get(operation) ?? { operation, sizes: new Map() };
    const ms = median(samples);
    const range = row.sizes.get(size) ?? { low: ms, high: ms };
    row.sizes.set(size, { low: Math.min(range.low, ms), high: Math.max(range.high, ms) });
    rows.set(operation, row);
  }
  return { startup: median(startup.samples), rows: [...rows.values()] };
}

export function renderLatency({ startup, rows }, runs, sizes = LATENCY_SIZES) {
  const out = [`Milliseconds of wall-clock time for a whole process, median of ${runs} runs, lowest to highest document. Startup (\`--version\`): ${startup.toFixed(1)} ms, not subtracted.`, "",
    `| Operation | ${sizes.map((s) => `${s / 1000} KB`).join(" | ")} |`, `|---|${"---:|".repeat(sizes.length)}`];
  for (const r of rows) out.push(`| ${r.operation} | ${sizes.map((s) => `${r.sizes.get(s).low.toFixed(1)} to ${r.sizes.get(s).high.toFixed(1)}`).join(" | ")} |`);
  return out.join("\n") + "\n";
}

/** The rows whose cost per byte grew past the limit. A growth that is no number fails. */
export const tooSteep = (rows, limit = MAX_GROWTH) => rows.filter((r) => !(r.growth <= limit));

export function renderReport({ startup, rows }, counter) {
  const out = [`Counter: ${counter}. Startup (\`--version\`): ${(startup / 1e6).toFixed(1)} M instructions, subtracted below.`, "",
    `| Document | Operation | per byte, ${SMALL / 1000} KB | per byte, ${LARGE / 1000} KB | Growth |`, "|---|---|---:|---:|---:|"];
  for (const r of rows) out.push(`| ${r.document} | ${r.operation} | ${r.small.perByte.toFixed(0)} | ${r.large.perByte.toFixed(0)} | ${r.growth.toFixed(2)} |`);
  return out.join("\n") + "\n";
}
