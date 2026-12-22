// The synthetic corpus of the ratio benchmark.
//
// Every value comes from a seeded PRNG and fixed word lists, so the corpus holds
// no data from any real system or person and is rebuilt byte for byte from SEED.
//
// Any change to the bytes needs a new CORPUS_VERSION and a new expected.json:
// results from different corpora are not comparable. The four `tool-*` documents
// and the PRNG come from the comprehension harness, so editing its fixtures can
// change this corpus too; the hash test catches that.

import { createHash } from "node:crypto";

import { generateDocuments, rng } from "../../comprehension/lib/fixtures.mjs";

export const CORPUS_VERSION = 1;
export const SEED = 20261223;

const WORDS = [
  "account", "batch", "cache", "client", "cluster", "config", "cursor", "deploy", "driver", "event",
  "filter", "handler", "index", "job", "key", "lease", "limit", "message", "node", "page",
  "parser", "queue", "record", "region", "replica", "retry", "schema", "session", "shard", "stream",
  "table", "thread", "timeout", "token", "worker",
];
const SENTENCES = [
  "The worker reads one message at a time and acknowledges it after the write succeeds.",
  "A failed write is retried three times before the message moves to the dead letter queue.",
  "Operators can pause the queue without losing messages.",
  "The cache is rebuilt from the table when a node starts.",
  "Do not raise the timeout to hide a slow query.",
  "Each region keeps its own replica, and replicas may lag by a few seconds.",
  "When the lease expires, another node takes over the shard.",
  "Check the schema version before you roll back a deploy.",
];
const BASE64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

const pad = (n, width = 2) => String(n).padStart(width, "0");
const times = (n, fn) => Array.from({ length: n }, (_, i) => fn(i));
const base64 = (r, n) => times(n, () => BASE64[r.int(0, 63)]).join("");
const phrase = (r, n) => times(n, () => r.pick(WORDS)).join(" ");
const stamp = (r) => `2026-03-${pad(r.int(1, 28))}T${pad(r.int(0, 23))}:${pad(r.int(0, 59))}:${pad(r.int(0, 59))}Z`;
const lines = (rows) => rows.map((x) => JSON.stringify(x) + "\n").join("");

// Every record has the same scalar fields.
const uniform = (r) =>
  times(60, (i) => ({
    id: 1000 + i,
    name: `${r.pick(WORDS)}-${r.pick(WORDS)}`,
    status: r.pick(["active", "active", "idle", "failed"]),
    region: r.pick(["eu-west", "us-east", "ap-south"]),
    retries: r.int(0, 5),
    enabled: r.int(0, 4) !== 0,
    updated_at: stamp(r),
  }));

// Two fixed fields and sixteen optional ones, each on about one record in eight.
const sparse = (r) =>
  times(50, (i) => {
    const rec = { id: i + 1, kind: r.pick(["job", "node", "table"]) };
    for (const w of WORDS.slice(0, 16)) if (r.int(0, 7) === 0) rec[`${w}_ref`] = r.pick([r.int(1, 9999), r.pick(WORDS), true]);
    return rec;
  });

// Records that hold objects and lists of objects.
const nested = (r) =>
  times(25, (i) => ({
    id: `job-${pad(i + 1, 3)}`,
    owner: { team: r.pick(["storage", "network", "search"]), contact: { channel: `#${r.pick(WORDS)}`, on_call: r.int(0, 1) === 1 } },
    limits: { cpu: r.pick([1, 2, 4]), memory_mb: r.pick([512, 1024, 2048]) },
    steps: times(r.int(1, 4), () => ({ action: r.pick(["fetch", "build", "test", "publish"]), seconds: r.int(1, 600) })),
  }));

// One deep object with few repeated shapes: nothing to put in a table.
const config = (r) => ({
  name: `${r.pick(WORDS)}-service`,
  version: "2.4.1",
  server: { host: "0.0.0.0", port: 8080, tls: { enabled: true, min_version: "1.2" }, timeouts: { read_ms: 5000, idle_ms: 60000 } },
  storage: { driver: "postgres", pool: { min: 2, max: 20 }, migrations: "./migrations" },
  features: Object.fromEntries(WORDS.slice(0, 12).map((w) => [`enable_${w}`, r.int(0, 1) === 1])),
  logging: { level: "info", format: "json", redact: ["password", "authorization"] },
});

// Records of unrelated shapes in one list.
const mixed = (r) =>
  times(24, (i) => {
    const shapes = [
      () => ({ type: "text", text: phrase(r, 9) }),
      () => ({ type: "link", href: `https://example.com/${r.pick(WORDS)}/${r.int(1, 999)}`, title: phrase(r, 2) }),
      () => ({ type: "metric", name: r.pick(WORDS), value: r.int(0, 100000), tags: [r.pick(WORDS), r.pick(WORDS)] }),
      () => r.int(0, 1000),
    ];
    return shapes[i % shapes.length]();
  });

const logs = (r) =>
  times(80, (i) => ({
    ts: `2026-03-02T09:${pad(Math.floor(i / 2))}:${pad(r.int(0, 59))}Z`,
    level: r.pick(["info", "info", "info", "warn", "error"]),
    service: r.pick(["api", "worker", "gateway"]),
    msg: phrase(r, r.int(3, 6)),
    duration_ms: r.int(1, 3000),
  }));

const mixedLogs = (r) =>
  times(60, (i) => {
    const head = { ts: `2026-03-02T10:${pad(i)}:00Z`, event: r.pick(["request", "job", "panic"]) };
    if (head.event === "request") return { ...head, method: r.pick(["GET", "POST"]), path: `/v1/${r.pick(WORDS)}/${r.int(1, 999)}`, status: r.pick([200, 200, 404, 500]) };
    if (head.event === "job") return { ...head, job: { name: r.pick(WORDS), attempt: r.int(1, 3) }, ok: r.int(0, 3) !== 0 };
    return { ...head, error: phrase(r, 5), stack: times(3, () => `at ${r.pick(WORDS)}.${r.pick(WORDS)}:${r.int(1, 400)}`) };
  });

// The same few long strings again and again: the case the value dictionary is for.
const repeated = (r) => {
  const urls = times(4, () => `https://example.com/tenants/${r.hex(24)}/environments/production/${r.pick(WORDS)}`);
  return { links: times(40, (i) => ({ step: `${r.pick(WORDS)} ${i + 1}`, target: r.pick(urls), detail: { source: r.pick(urls) } })) };
};

const prose = (r) => times(8, () => times(5, () => r.pick(SENTENCES)).join(" ")).join("\n\n") + "\n";
const textLog = (r) => times(60, () => `${stamp(r)} ${r.pick(["INFO", "WARN", "ERROR"])} [${r.pick(WORDS)}] ${phrase(r, 5)}\n`).join("");

const min = (x) => JSON.stringify(x);
const pretty = (x) => JSON.stringify(x, null, 2);

/** Build the corpus: `[{ id, shape, text }]`, in a fixed order. */
export function buildCorpus(seed = SEED) {
  const out = [];
  const add = (id, shape, text) => out.push({ id, shape, text });
  // Each shape has its own PRNG, so adding one never changes the others.
  let n = 0;
  const make = (fn) => fn(rng(seed + ++n));

  const names = { describe_table: "tool-describe-pretty", query_table: "tool-query-min", list_instances: "tool-inventory-pretty", audit_events: "tool-audit-min" };
  for (const d of generateDocuments(seed, 4)) add(names[d.tool], "tool result, a few optional fields", d.text);

  // Pairs below hold the same data, minified and pretty-printed.
  const u = make(uniform);
  add("uniform-min", "uniform records", min(u));
  add("uniform-pretty", "uniform records", pretty(u));
  const s = make(sparse);
  add("sparse-min", "sparse records", min(s));
  add("sparse-pretty", "sparse records", pretty(s));
  const o = make(nested);
  add("nested-min", "nested objects", min(o));
  add("nested-pretty", "nested objects", pretty(o));
  const c = make(config);
  add("config-min", "one deep object", min(c));
  add("config-pretty", "one deep object", pretty(c));

  add("mixed-min", "list of unrelated shapes", min(make(mixed)));
  add("matrix-min", "rows of integers", min(make((r) => times(40, () => times(8, () => r.int(0, 9999))))));
  add("repeated-min", "repeated long strings", min(make(repeated)));
  add("logs-jsonl", "JSON Lines, one shape", lines(make(logs)));
  add("logs-mixed-jsonl", "JSON Lines, three shapes", lines(make(mixedLogs)));
  add("entropy-strings-min", "list of random strings", min(make((r) => times(40, () => base64(r, 64)))));
  add("entropy-records-min", "records of random strings", min(make((r) => times(30, () => ({ id: r.hex(32), digest: r.hex(64), sig: base64(r, 88) })))));
  add("small-object", "small payload", min({ ok: true, id: 42, status: "queued" }));
  add("small-error", "small payload", min({ error: { code: 404, message: "record not found" } }));
  add("small-list", "small payload", min([{ id: 1, name: "cache" }, { id: 2, name: "queue" }]));
  add("prose-in-json", "text inside one JSON string", min({ path: "docs/queue.md", content: make(prose) }));
  add("prose", "plain text", make(prose));
  add("text-log", "plain text log", make(textLog));
  return out;
}

export const sha256 = (data) => createHash("sha256").update(data).digest("hex");

/** SHA-256 over every document's id, byte length and bytes, in order. */
export function corpusHash(docs) {
  const h = createHash("sha256");
  for (const d of docs) h.update(`${d.id}\0${Buffer.byteLength(d.text)}\0`).update(d.text);
  return h.digest("hex");
}
