// Comparing a run with the expected results, and rendering its tables.

/** "-41.2%", "+3.0%" or "0%". Never rounds a change to zero. */
export function change(before, after) {
  if (after === before) return "0%";
  const pct = ((after - before) / before) * 100;
  const sign = pct > 0 ? "+" : "-";
  return Math.abs(pct) < 0.05 ? `${sign}<0.1%` : `${sign}${Math.abs(pct).toFixed(1)}%`;
}

/** What happened to one document, by the tokens of the tokenizer that counted. */
export function outcome({ encoder, tokensBefore, tokensAfter }) {
  if (encoder === null) return "declined";
  if (encoder === "passthrough") return "passthrough";
  if (tokensAfter > tokensBefore) return "loss";
  return tokensAfter < tokensBefore ? "smaller" : "even";
}

/** Select one tokenizer's counts. A successful process must supply usable measurements. */
export function countsOf(stats, tokenizer, bytes) {
  // Every accepted corpus document and its rendering contain non-whitespace text.
  const valid = (n) => Number.isSafeInteger(n) && n > 0;
  if (!stats || typeof stats.encoder !== "string" || !/^[a-z0-9_-]+$/i.test(stats.encoder)) {
    throw new Error("invalid encoder");
  }
  const { encoder, bytesBefore, bytesAfter } = stats;
  const tokensBefore = tokenizer === "o200k" ? stats.realTokensBefore : stats.estTokensBefore;
  const tokensAfter = tokenizer === "o200k" ? stats.realTokensAfter : stats.estTokensAfter;
  if (![bytesBefore, bytesAfter, tokensBefore, tokensAfter].every(valid)) {
    throw new Error("missing or invalid byte or token count");
  }
  if (bytesBefore !== bytes) throw new Error("input byte count differs from the corpus");
  if (encoder === "passthrough" && (bytesAfter !== bytesBefore || tokensAfter !== tokensBefore)) {
    throw new Error("passthrough changed the recorded size");
  }
  return { encoder, bytesBefore, bytesAfter, tokensBefore, tokensAfter };
}

/** The part of a run that any machine must reproduce. */
export const comparable = ({ corpus, tokenizer, results }) => ({ corpus, tokenizer, results });

/** Every difference between two `comparable` objects, one line each. */
export function differences(expected, actual, at = "") {
  if (Object.is(expected, actual)) return [];
  const isObject = (x) => x !== null && typeof x === "object";
  if (!isObject(expected) || !isObject(actual)) return [`${at}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`];
  // An object with numeric keys can have exactly the same enumerable keys as an array.
  if (Array.isArray(expected) !== Array.isArray(actual)) {
    return [`${at}: ${Array.isArray(expected) ? "expected an array, got an object" : "expected an object, got an array"}`];
  }
  // Name a result row by its document and profile, not by its index.
  const name = (x, k) => (x[k]?.document ? `${x[k].document}/${x[k].profile}` : k);
  const keys = new Set([...Object.keys(expected), ...Object.keys(actual)]);
  return [...keys].flatMap((k) => differences(expected[k], actual[k], `${at}${at && "."}${name(k in expected ? expected : actual, k)}`));
}

function table(run, title, before, after) {
  const { profiles } = run;
  const out = [`## ${title}`, "", `| Document | Before | ${profiles.join(" | ")} |`, `|---|---:|${profiles.map(() => "---:|").join("")}`];
  for (const d of run.corpus.documents) {
    const rows = profiles.map((p) => run.results.find((r) => r.document === d.id && r.profile === p));
    const cell = (r) => {
      if (r.outcome === "declined") return "declined";
      if (r.outcome === "passthrough") return `${r[after]} (passthrough)`;
      const text = `${r[after]} (${r.encoder}, ${change(r[before], r[after])})`;
      return r[after] > r[before] ? `**${text} LOSS**` : text;
    };
    out.push(`| ${d.id} | ${rows.find((r) => r[before] !== null)?.[before] ?? "not counted"} | ${rows.map(cell).join(" | ")} |`);
  }
  return [...out, ""];
}

function losses(rows) {
  const changed = rows.filter((r) => r.outcome === "loss");
  if (!changed.length) return [];
  return [
    "## Token increases",
    "",
    "| Document | Profile | Encoder | Extra tokens | Byte change |",
    "|---|---|---|---:|---:|",
    ...changed.map((r) => {
      const extra = r.tokensAfter - r.tokensBefore;
      const bytes = r.bytesAfter - r.bytesBefore;
      return `| ${r.document} | ${r.profile} | ${r.encoder} | +${extra} | ${bytes > 0 ? "+" : ""}${bytes} |`;
    }),
    "",
  ];
}

/** The whole report as markdown. It has no total or average on purpose. */
export function renderReport(run) {
  const p = run.provenance;
  const counts = {};
  for (const r of run.results) counts[r.outcome] = (counts[r.outcome] ?? 0) + 1;
  return [
    "# tokfold ratio benchmark",
    "",
    `- corpus: version ${run.corpus.version}, seed ${run.corpus.seed}, sha256 \`${run.corpus.sha256}\``,
    `- tokens counted by: ${run.tokenizer}`,
    `- tokfold: ${p.tokfoldVersion}, binary sha256 \`${p.binarySha256}\``,
    `- repository HEAD: ${p.gitCommit ?? "unknown"}${p.gitDirty ? " (uncommitted changes)" : ""}`,
    `- document/profile pairs: ${Object.entries(counts).map(([k, v]) => `${v} ${k}`).join(", ")}`,
    "",
    "The corpus is synthetic, so these ratios say nothing about your workload.",
    run.tokenizer === "o200k"
      ? "`o200k` is a GPT vocabulary, not Claude's; Claude's token counts differ."
      : "`heuristic` is tokfold's own estimate, not a real tokenizer.",
    "There is no average: it would only describe the mix of documents chosen here.",
    "",
    ...losses(run.results),
    ...table(run, "Tokens", "tokensBefore", "tokensAfter"),
    ...table(run, "Bytes", "bytesBefore", "bytesAfter"),
  ].join("\n");
}
