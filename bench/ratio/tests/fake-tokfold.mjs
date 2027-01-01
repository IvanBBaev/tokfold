// A stand-in for `tokfold stats --json` and `tokfold --version`, used by
// bench.test.mjs. FAKE_MODE: "no-tiktoken" refuses o200k as a default build does,
// "drift" reports one token more, "broken" fails on every document.
import fs from "node:fs";

const argv = process.argv.slice(2);
const mode = process.env.FAKE_MODE;
const die = (msg) => {
  process.stderr.write(msg + "\n");
  process.exit(2);
};

if (argv[0] === "--version") {
  process.stdout.write("tokfold 9.9.9\n");
} else {
  const text = fs.readFileSync(0, "utf8");
  const exact = argv.includes("o200k");
  if (exact && mode === "no-tiktoken") die("tokfold: --tokenizer o200k needs a tokfold built with the `tiktoken` feature");
  if (mode === "broken" && text !== "{}") die("tokfold: something else went wrong");
  if (!/^[{[]/.test(text)) die("tokfold: cannot compute stats: invalid JSON at byte 0");
  const bytes = Buffer.byteLength(text);
  // Small inputs grow in exact tokens, as the real encoders sometimes make them.
  const after = (bytes < 60 ? bytes + 2 : bytes - 10) + (mode === "drift" ? 1 : 0);
  const report = { bytesBefore: bytes, bytesAfter: bytes - 1, estTokensBefore: bytes, estTokensAfter: bytes - 5, encoder: "grid" };
  if (exact) Object.assign(report, { realTokensBefore: bytes, realTokensAfter: after });
  if (mode === "null-count") report.realTokensAfter = null;
  if (mode === "null-estimate") report.estTokensAfter = null;
  if (mode === "other-input") report.bytesBefore += 1;
  if (mode === "profile-count" && argv.includes("balanced")) report.realTokensBefore += 1;
  process.stdout.write(mode === "invalid-json" ? "incomplete" : JSON.stringify(report) + "\n");
}
