# tokfold

[![ci](https://github.com/IvanBBaev/tokfold/actions/workflows/ci.yml/badge.svg)](https://github.com/IvanBBaev/tokfold/actions/workflows/ci.yml)

An embeddable Rust engine that **reversibly** compresses LLM agent context — tool
outputs, JSON, logs — to cut token cost.

It is an engine, not an app: a deterministic, sans-io library you call at ingestion
to turn bulky context into a denser rendering the model reads, plus a recovery
archive that reconstructs the original on demand. A single `tokfold` binary wraps it
for the command line.

---

## Status

**v0.0.2 — skeleton under active development.**

- The public API is **unstable** and will change without deprecation windows.
- **Not on crates.io.** There is no `cargo add tokfold`, no crates.io page and no
  docs.rs page, because none of those exist yet. To use the engine as a library,
  build from this repository.
- **On npm.** `npm i -g tokfold` installs the CLI. The launcher package carries no
  binary of its own; it declares one package per platform
  (`tokfold-darwin-arm64`, `tokfold-darwin-x64`, `tokfold-linux-x64-gnu`,
  `tokfold-linux-arm64-gnu`, `tokfold-windows-x64`) as optional dependencies, so
  an install pulls down only the package whose `os` and `cpu` match the machine.
  None declares `libc`, so on musl Linux (Alpine) the glibc build is pulled down
  and the launcher then refuses it; on a platform with no package (Windows on
  `arm64`, for one) nothing is pulled down. All six are
  published at `0.0.1` with npm provenance attestations; `0.0.2` is the version in this
  repository and is **not on npm yet** (checked 2026-12-24; `npm view tokfold version`
  prints what is). See `npm/README.md` for
  why the launcher is published last, and for why the Windows package is
  `tokfold-windows-x64` rather than the `win32` name Node itself uses.
  `tokfold hook`, `tokfold bench`, `stats --json`, `stats --tokenizer`,
  `stats --explain` and `expand --rendering` are new in `0.0.2`; an installed `0.0.1`
  has none of them — see [Command line](#command-line).
- The one badge above is the CI badge, and it is narrower than it looks. The
  workflow in `.github/workflows/ci.yml` really does run on every pull request and
  on every push to `main`, and pushes to other branches run nothing — open a pull
  request to get a gate. But the badge URL carries no `?event=` filter, so it shows
  the newest run on `main` whatever triggered it, and that workflow also runs on a
  weekly schedule in which every gate job but `fuzz` is skipped by design (`if:
  github.event_name != 'schedule'`), so only the weekly jobs and `fuzz` (600 seconds
  a target there, 60 on a push or a pull request) run. On 2026-10-05 the badge read
  *passing* for exactly such a run, on `0f759f6`, which predates the `fuzz` job:
  `audit`, `release-test` and `nightly` succeeded, and `actionlint`, `fmt`, `clippy`,
  `docs`, `doc-drift`, `deny`, `package`, `launcher` and `test` were all skipped.
  Since `df6a0fc` a scheduled run also carries `fuzz`, and it is still not the gate
  on the current commit. A green badge therefore says
  the newest run on `main` passed, not that the gate passed on the current commit.
  Adding `?event=push` to the badge URL would narrow it to the runs this bullet used
  to describe; it is not set.
- The engine crate is `tokfold-core`; the CLI binary is `tokfold`; the MCP
  integration (`tokfold-mcp`) serves the engine as tools over stdio and is
  **experimental and unhardened** — it sees everything passed through it. Its
  [Quickstart](crates/tokfold-mcp/README.md#quickstart) covers installing it,
  connecting Claude Code or another stdio client, and a first session.
- **A recovery archive is not a protective wrapper.** At v0.0.2 every archive is a
  passthrough blob: a `TKFD` header of 43 to 46 bytes (47 for an original of
  2^28 bytes or more, which needs a raised `max_input_bytes`) followed by **the original
  bytes verbatim** — not encrypted, not encoded, not obfuscated. An archive is exactly as
  sensitive as its plaintext; store it with the same care. Nor is the header's SHA-256
  a tamper check: it is unkeyed and travels inside the archive it covers, so it
  detects corruption, not tampering — anyone who can modify an archive can recompute
  the digest to match (`tokfold-core`'s `format` module docs).

This README describes what the project *is* and what it *refuses to claim*. It
quotes no benchmark numbers on purpose — see [Benchmarks](#benchmarks).

---

## What "reversible" means here — precisely

Reversible means **semantic identity, not byte identity.** Decompressing an archive
reproduces a document that is *equal as a value tree* to the original, not one that
is equal byte-for-byte.

Preserved **exactly**:

- **Object key order** — never reordered.
- **Duplicate keys** — kept, and kept in their original order (never collapsed
  last-wins).
- **Array element order.**
- **Number lexemes**, byte-for-byte. `1.0` comes back as `1.0`, `1e3` as `1e3`,
  a 100-digit integer as those 100 digits. Numbers are never round-tripped through
  `f64`.

Canonicalized (deliberately **not** preserved):

- **Insignificant whitespace.** Reproducing the exact whitespace would mean
  preserving the very bytes we are paid to delete.
- **String escape style.** Strings are compared *after* unescaping, so `"é"` and
  `"\u00e9"` are the same string, and the contract lets a decoder canonicalize
  escapes. No archive decoder does yet: every 0.0.2 archive is a passthrough blob, so
  `tokfold expand` brings the original escaping back. `expand --rendering`, which reads
  the rendering and not the archive, returns a `min` rendering with its escapes
  canonicalized.
  Lone-surrogate `\uXXXX` escapes are retained as raw lexemes so they survive a
  round trip even though they cannot be unescaped to valid UTF-8.

That is the whole reversibility contract. It is enough to feed the reconstructed
bytes to anything that consumes JSON as data; it is *not* a promise that the
formatting matches.

**What v0.0.2 actually does is stronger than that, and you must not depend on it.**
Every recovery archive this version writes is a passthrough blob — a `TKFD` header of
43 to 46 bytes (47 for an original of 2^28 bytes or more, which needs a raised
`max_input_bytes`) followed by the original bytes verbatim — so `tokfold expand` returns
the input byte-for-byte today, whitespace and escape style included, and
`expand --help` says so.
The reversibility contract is the *floor*: the part of that behaviour a future
encoder is not allowed to take away. An encoder that stores structure instead of
bytes would still have to return the same value tree, and would be free to return
different whitespace.
Code that diffs the reconstruction against the original will pass on 0.0.2 and is
still wrong; compare it as a value tree. The library's `tokfold_core::value_tree_eq`
is that comparison, the rule above in code: it tells two equal texts from two that
differ and from a text that is not JSON, and its module docs define the term.
`tokfold verify <ORIGINAL> <RENDERING>` applies it on the command line to what a
rendering decodes to.

## Why this is not called "lossless"

The word "lossless" is avoided on purpose, and the distinction is the crux of the
project.

The model does not read the reconstruction. **The model reads the compressed
rendering.** So even a perfect byte-for-byte reconstruction of the archive would
prove nothing about whether the model understood the *rendering* it was actually
shown. Byte-reversibility is a property of the recovery path; comprehension is a
property of the read path; they are different things.

The honest claim is therefore two-part:

1. **Reversible** — the archive reconstructs the original value tree, verified by a
   header checksum on decode.
2. **Measured comprehension fidelity** — how well a model reads the rendering, to be
   established with a public corpus and a reproducible harness, not asserted.

"Lossless" would collapse those two into a single word that only covers the first.
We will not do that.

One place does print the word, and it is scoped to the first claim only: the
`fidelity` field in the MCP server's `stats` reads `lossless` (and the library's
`Fidelity::Lossless` behind it), which is the name of the recovery path's
class — the archive reconstructs the value tree — and says nothing about how well
a model reads the rendering.

A rendering can also be read back without its archive, and that is a third path,
not a stronger first one: `tokfold expand --rendering` (`tokfold_core::decode` in
the library, both new in `0.0.2`) rebuilds the JSON a rendering describes — semantically
equal to the input, minified unless the rendering was passthrough (which comes back
as written) or `min` (which comes back as its body, a newline added after its end
included), and for JSON Lines the array of its records. It is a
parser's reading of the rendering, so a rendering that decodes shows the text holds
the whole value tree, not that a model reads it correctly.

---

## Guarantees

- **Zero network calls.** The engine never opens a socket. It is sans-io: no file,
  network, or clock access anywhere in the core.
- **Zero telemetry.** Nothing is phoned home, counted, or logged off-box.
- **No ML model.** The default token estimator is a pure arithmetic scanner, not a
  learned model — no weights to download, no inference to run, no megabytes of BPE
  data at rest in the default build. (The opt-in, non-default `tiktoken` feature
  embeds exact GPT BPE tables; see [What is in v0.0.2](#what-is-in-v002--and-what-is-not).)
- **Deterministic output.** The same input bytes under the same configuration produce
  byte-identical output, every time. No CI job runs a 32-bit target, so there this is
  the design rather than a measurement (see the "Determinism" section of the
  `tokfold-core` `compressor` module docs). Bytes, not the same JSON value:
  the archive keeps the input as written, so reformatting a document changes its
  archive.

### Why determinism is load-bearing, not a nicety

Providers cache prompt *prefixes*: once a run of context bytes has been seen, a
later request that repeats those exact bytes reuses the cached prefix and is billed
at a fraction of the price. If a compressor emits *different* bytes for the *same*
logical content — because a hash iterates in random order, or a timestamp leaks into
the output — the prefix no longer matches, the cache silently misses, and you pay
full price again. Nondeterministic output does not just fail to help; it actively
*costs money* by invalidating a cache you were relying on. Determinism is what makes
the savings survive a multi-turn agent loop.

---

## Compression ratio is a secondary axis

A reversible compressor keeps every byte of information recoverable. By construction
it cannot beat a *lossy* compressor on raw ratio, because a lossy compressor is
allowed to throw information away and tokfold is not. If your only metric is "how
small is the output," a lossy tool will win that column, and it will win it *by
design*. That is not a bug to be closed; it is the cost of the guarantee.

The axes tokfold actually optimizes for are:

1. **Latency** — it is embeddable and starts instantly; in the default build there is
   no model to load and no service to call. (The opt-in `tiktoken` estimator loads its
   embedded BPE tables once on construction.)
2. **Fidelity risk** — bounded, because the transform is reversible and the recovery
   path is checksum-verified.

Ratio is reported as a statistic (`byte_ratio`, `token_ratio`), never as the
headline.

---

## When NOT to use this

Reach for a different tool when its trade-off fits your problem better:

- **You can tolerate loss and want the maximum squeeze on prose → LLMLingua-2.**
  It runs an ML model to drop low-information tokens from natural-language text.
  Better ratio on prose, at the cost of a model and genuinely lossy output.
  tokfold is neither.
- **Your bulk is context you can stash out-of-band and re-fetch on demand →
  headroom (Python).** It pairs lossy compression with out-of-band cache retrieval:
  the payload lives in a cache and is pulled back when needed, rather than being
  reconstructed inline. A different architecture for a different shape of workload.
- **The tokens you want to cut are MCP tool *schemas / definitions*, not tool
  *output* → mcp-compressor.** It shrinks the schema surface an agent is handed.
  tokfold compresses the content flowing *through* those tools, not their
  definitions.
- **You just want noisy dev-command output filtered down (test runners, build
  logs) → rtk.** It filters and trims command output for humans at the terminal.
  That is a different job from reversibly re-encoding structured context for a model.
- **Your problem is context *isolation*, not compression → context-mode.** It
  partitions and scopes what context a step or subagent can see. It does not shrink
  payloads; tokfold does not isolate them.

If two of these describe you, you may want that tool *instead of*, or *alongside*,
tokfold — they are not all mutually exclusive.

---

## Not a security boundary

tokfold is **not** a prompt-injection filter and must not be placed in a threat
model as one.

It does not inspect, sanitize, score, or neutralize adversarial content. It
preserves content faithfully — including hostile content — because faithful
preservation is the entire point. Malicious text that goes in comes back out in the
rendering, unchanged. Compressing context does not reduce injection risk, and this
project will never claim that it does.

---

## Benchmarks

[`bench/ratio/`](bench/ratio/README.md) holds a versioned synthetic corpus and a
script that measures bytes and tokens before and after, per document and profile:

```sh
cargo build --release -p tokfold-cli --features tiktoken
node bench/ratio/bench.mjs
```

The results, per document, are in [`expected.json`](bench/ratio/expected.json). In
corpus version 1, lists of uniform records shrink. A configuration object, rows of
integers, random strings and prose inside JSON gain nothing beyond minification, and
plain text is declined. Sparse records and a two-row list are left as they are, or only
minified: their tables would cost more `o200k` tokens than minified JSON. tokfold picks
an encoder by its own estimate, so a rendering can still cost more than its input, though
none does in this corpus.

There is no headline number: an average would only describe the mix of documents
chosen. The corpus is synthetic, so its ratios say nothing about your workload;
`tokfold bench` measures that. `o200k` is a GPT vocabulary, not Claude's. Latency is
not reported, because it depends on the machine. [`bench/cost/`](bench/cost/README.md)
counts CPU instructions per input byte instead, and CI fails if that cost more
than doubles from its 100 KB documents to its 800 KB ones.

---

## Command line

The `tokfold` binary has ten subcommands: `compress`, `expand`, `inspect`, `stats`,
`mcp`, `hook`, `bench`, `report`, `doctor` and `verify`. `tokfold --help` and each
subcommand's `--help` are the
reference; [`crates/tokfold-cli/README.md`](crates/tokfold-cli/README.md) documents
every subcommand with its exit codes. This section covers the subcommands and flags
added since `0.0.1`. JSON Lines input, which `compress` and `stats` also accept since
then, is described under [Shape of the API](#shape-of-the-api-current-unstable).
[`docs/json-output.md`](docs/json-output.md) lists the keys of every JSON object the CLI
prints or logs.

**New in `0.0.2`.** `tokfold hook`, `tokfold bench`, `stats --json`,
`stats --tokenizer`, `stats --explain` and `expand --rendering` need `0.0.2` or later,
which until its npm release means a build from this repository.
The `0.0.1` binary on npm refuses each of them as a usage error and exits `2` (`unrecognized subcommand` /
`unexpected argument`) — measured on the registry's `tokfold-darwin-arm64` build.
`tokfold --version` says which one you have. To build the CLI from this repository
instead of installing it from npm:

```sh
cargo build --release -p tokfold-cli   # binary at target/release/tokfold
```

`tokfold report <LOG>` sums the log that `tokfold hook --log` writes: the events by
outcome, tool and server, and the bytes and tokens the replacements saved. It is newer
than the list above, under *Unreleased* in the [changelog](CHANGELOG.md), and needs a
build from this repository.

`tokfold inspect <ARCHIVE>` prints the header of a recovery archive without expanding
it: each field with its offset, bytes and value, every fault with the field it is in, and
the message `tokfold expand` gives for the archive. It reads at most the first 52 bytes
and the file's length. It does not verify the checksum, so `expand` can still refuse an
archive it finds no fault in. It is under *Unreleased* too.

`tokfold doctor` checks an installation and changes nothing: whether this build can count
with the exact tokenizers, which `tokfold` is first on `PATH` and whether it is this build,
whether the Claude Code settings file installs `tokfold hook` and with which flags, and
whether its `--log` can be appended to. It writes no file and runs no other program, and
from the settings file it prints only what concerns the hook. It is newer than the list
above too, and needs a build from this repository.

`--max-input-bytes`, `--max-depth` and `--min-saving-bps` on `compress` and `stats` are
under *Unreleased* as well: they set the engine's input limit (16 MiB by default), its depth limit (512)
and the margin a rendering must clear. A rendering written under a raised limit is read
back by `expand --rendering` and `verify` given at least the same limit; an archive needs
no flag.

`tokfold verify <ORIGINAL> <RENDERING>` decodes a rendering as `expand --rendering` does
and says by its exit code whether the JSON it describes equals the original as a value
tree: `0` equal, `4` different, `2` or `3` when there is no answer. A JSON Lines
original is compared as the array of its records. Like `report`, it is under
*Unreleased* and needs a build from this repository.

```sh
tokfold compress -i result.json | tokfold verify result.json /dev/stdin
```

`tokfold expand --rendering --tool-use-id <ID>` reads a Claude Code transcript from
`--input` or standard input, finds the result of the tool call `<ID>`, and prints what
`expand --rendering` prints for the rendering `tokfold hook` left there. The hook keeps
no archive, so this is the way back from a replaced result, and it is reversible as a
value tree, not byte for byte. It refuses rather than guess, exit `2` with nothing
printed: when no result has that id, when copies of it differ, when a line that does not
parse holds the id, when the result holds no rendering, and when several of its blocks do
and `--block N` does not choose one. It is under
*Unreleased* and needs a build from this repository.

```sh
tokfold expand --rendering --tool-use-id toolu_01AbC -i ~/.claude/projects/<project>/<session>.jsonl
```

### `tokfold hook` — a Claude Code `PostToolUse` hook

It reads one hook event on standard input. An MCP tool's result reaches a hook as an
array of content blocks, or as a string when the server returned `structuredContent`
(measured with Claude Code 2.1.355 on 2026-12-23). The string, or each text block on its
own, is replaced by its rendering when the engine accepts that text, an encoder other than
passthrough wins, and the rendering is cheaper than the text. The hook then prints a
`hookSpecificOutput` object whose `updatedToolOutput` is the result in the form it had,
with those texts replaced and every other block, such as an image, unchanged and in its
place, and Claude Code shows the model that instead.
When no text is replaced it prints nothing and the model sees the original. A passthrough rendering is the input
itself, so there is nothing to forward. A built-in tool's
result arrives as an object and is left alone, so in practice the hook acts on MCP
tools only. As a hook it exits `0` whatever event it is given — a malformed event, an
unreadable standard input or an unwritable standard output leaves the result
unchanged — so the hook never reports a failure of its own beside a result that was
fine. Two things get around that: a signal that kills the process, as for any
process, and a command line this build refuses, such as a misspelt flag in a
hand-edited `settings.json`, which exits `2` with a usage message before the event is
read. The tool call itself is not at stake either way: Claude Code's hooks reference
(read 2026-12-22) says a `PostToolUse` hook cannot block, because the tool has already
run, and that the standard error of a hook that exits `2` is shown to the model.
Both were seen in a real session of
Claude Code 2.1.355 on 2026-12-23. It writes no
recovery archive: what it replaces is what the model is shown. The session's transcript
keeps that rendering, and `expand --rendering --tool-use-id` reads it back from there.

"Cheaper" is what `--tokenizer` says. Under `heuristic`, the default, the rendering
must be shorter in bytes, so a replacement can cost more tokens than the result it
replaced. Under `cl100k` or `o200k` it must have strictly fewer tokens in that
tokenizer — a GPT vocabulary, not Claude's — than the original. The encoder is chosen
by the heuristic either way; `--tokenizer` only decides whether its rendering is
forwarded. How often the two rules disagreed on one workload, with the tokenizer each
figure was counted in, is in the CLI README's
[*Using it as a Claude Code hook*](crates/tokfold-cli/README.md#using-it-as-a-claude-code-hook);
measure your own with `tokfold bench`, which applies the default byte rule.

```sh
tokfold hook --print-config
```

prints the `settings.json` fragment that installs it for every MCP tool (event
`PostToolUse`, matcher `mcp__.*`, command `tokfold hook`, followed by `--profile` and
`--tokenizer` when they were given values other than their defaults, and by `--dry-run`
and `--log` when they were given); merge it into
`~/.claude/settings.json` or a project's `.claude/settings.json`. The command is
looked up on `PATH`, so it must resolve to `0.0.2` or later — for now a build from this repository: the npm `0.0.1`
binary has no `hook` and exits `2` on it. `--profile` selects the encoders as it does for `compress`
(default `balanced`). `--matcher 'mcp__<server>__.*'` prints the fragment for one
server instead, so each server can be given its own `--profile`. `--log PATH` makes the
hook append one JSON line per tool call to `PATH`: the tool's name, what it did and the
byte and token counts, never the result. A log that cannot be written is skipped and
costs the call nothing. `--dry-run`, which needs `--log`, makes the hook decide and log
but replace nothing: a result it would have replaced is logged as `would_replace`.

### `tokfold bench <PATH>` — what the hook would save, on your transcripts

`PATH` is a directory of Claude Code transcripts searched recursively for `*.jsonl`
(such as `~/.claude/projects`), or one transcript. For each tool name, `bench`
reports the main-chain tool results, their tokens before and after compression with
`--profile`, the ratio and how many results the hook's default byte rule would
replace, judging each text block of a result on its own as the hook does, with sums
for all tools and for the hook's `mcp__.*` matcher. The second sum leaves out failed MCP
calls, which do not reach the hook, and the report counts them. It then prices those results
against the bill the transcripts record — each request's usage counted once — and
reports the results' and the saving's share of it. The shares mix units (results in
the chosen tokenizer's tokens, the bill in the tokens Claude reported), and the
report says so. Every number is printed beside the tokenizer and the profile it was
measured with; the pricing model is in the CLI README.

Three breakdowns explain each ratio. The results are split by class under
`--profile`: refused by the engine (not JSON or JSON Lines, over the size limit,
nested too deep), accepted with no encoder winning, already replaced (below), won by an
encoder whose rendering is not shorter in bytes (so the hook leaves it alone), and
replaced — the last two per encoder. The `mcp__` results the hook reaches are rolled up by MCP server, the name between `mcp__` and
the next `__` (all of the rest when there is none). And all three profiles are measured
side by side whichever one `--profile` names, so one run shows what `aggressive` would
add.

A session recorded with the hook installed holds renderings where the results were. A
text that opens as a rendering and decodes is not compressed again: every row, share and
distribution counts it as found, so on such a session they show what is still to save, not
what the hook has saved. The class of results already replaced gives their tokens as found
beside those of the JSON they decode to. That second number is a reconstruction, not a
measurement of the original: the JSON has the same values, and its whitespace, among other
things, can differ. It enters no other figure. A text that decodes is not proof that the
hook wrote it. Subagents' results and `--payloads` files are treated the same way.

A sum hides whether many results shrink a little or a few shrink a lot, so a distribution
table weighs every result the same. For all tools and for the `mcp__.*` matcher, under
each profile, it gives the number of results, the median of tokens after over tokens
before (of an even number, the mean of the middle two) and the share left unchanged, and
the same for results of 1 000 tokens or more. That size is counted with `--tokenizer`, so by
default it is the engine's estimate, not a model's count. The report says what it counts
as one result.

Claude Code runs the hook inside subagents too. Their results, which a transcript marks as
sidechain records, are in none of those tables: a last section gives their tokens, ratios
and distribution under each profile, for all tools and for the `mcp__.*` matcher. They are
not priced, and the bill stays the main chain's.

`--since WHEN` and `--project DIR` count only the records whose own `timestamp` is at or
after `WHEN` and whose `cwd` is `DIR` or below it, on the main chain and in sidechains
alike; the file's modification time is not read. `WHEN` is a date (midnight UTC) or an
RFC 3339 time with `Z` or an offset, and no time zone is assumed. A record left out is
still read for its structure, such as the tool name its call gives a later result, and
counted in no figure, the bill included. A `filter:` line says what was left out, by
reason. `--top N` lists only the `N` largest tools by tokens before and sums the others in
one row; every other table keeps them all. Without these flags the report is unchanged.
`--base-price PRICE`, the price of one million uncached input tokens in any currency, adds
the bill and the savings in money; no price or currency is built in, and the report says
beside the amounts that they are a model of the bill, not an invoice.

`tokfold bench --payloads <PATH>` measures saved tool results instead of transcripts:
every regular `.json` file under `PATH` is one result, its bytes as found. It prints the
profiles and the distribution, and no bill, tools or servers, because a file records
neither a request nor a tool name. An empty file is counted apart; a file the engine
refuses, such as one that is not JSON or not UTF-8, is a result left unchanged.

It reads only: no network, no file written, and standard input only when `PATH` names it
(`tokfold bench /dev/stdin < session.jsonl`). Symbolic links and
special files inside the tree are skipped and counted, never opened. On Unix it refuses,
with exit `2`, a standard output redirected into a file it would read. It prints
aggregates and tool and server names, never a result, a message or a path inside the
tree. `--tokenizer` takes the values `stats` does, and `--json` prints the report as one
line. This README quotes none of its output (see [Benchmarks](#benchmarks)): a
transcript corpus is one person's workload, and `bench` exists so you can measure
yours.

### `tokfold stats --json`, `stats --tokenizer` and `stats --explain`

`--json` prints the pass as one line of JSON instead of the aligned text report,
which stays the default. The line is the `stats` object every MCP tool reply
carries — `bytesBefore`, `bytesAfter`, `estTokensBefore`, `estTokensAfter`,
`byteRatio`, `tokenRatio`, `encoder`, `encoderId`, `tokenizerId`, `minSavingBps`,
`fidelity` — with the MCP encoder names (`minify`, `tabular`, `refs`, `jsonl`,
`grid`, `passthrough`) and unrounded ratios. A rejected input still exits `2` with nothing on
standard output.

`--tokenizer cl100k` or `--tokenizer o200k` also counts the input and the rendering
with an exact GPT tokenizer — a GPT vocabulary, not Claude's — and adds four
rows to the text report (`real tokens before`, `real tokens after`, `real token
ratio`, `real tokenizer`) and four keys to the JSON line (`realTokensBefore`,
`realTokensAfter`, `realTokenRatio`, `realTokenizerId`); `heuristic`, the default,
adds nothing. It is reporting only: the do-no-harm gate still prices with the
heuristic estimate, so the encoder, every other row and the archive are the ones the
heuristic chose, and an exact ratio above `1.0000` is a rendering the heuristic
priced as a win. On the passthrough path `real tokens after` is set equal to `real
tokens before`, as the estimated `after` figures are (see
[Shape of the API](#shape-of-the-api-current-unstable)).

The exact tokenizers need the CLI's non-default `tiktoken` feature, which embeds
megabytes of BPE tables:

```sh
cargo build --release -p tokfold-cli --features tiktoken
```

A build without it — every default build, and the release workflow builds without
it — refuses `cl100k` and `o200k` with exit `2` before reading any input, for
`stats`, `bench` and `hook --print-config` alike, and never falls back to the
heuristic. A running `hook --tokenizer cl100k|o200k` in such a build is the one
exception, because a hook run reports no failure of its own: it leaves
every result alone, prints nothing and exits `0`.

`--explain` says why the pass came out as it did. It lists every encoder the profile
offered, in the order they were tried, with its verdict: `declined` (it does not apply
to this input), `not a win` (the do-no-harm gate refused it: it was estimated at least as
many tokens as the input), `under the margin` (estimated less than 3 tokens
below the input, or a table, grid or value dictionary that was
not estimated at least 3 tokens plus 2% below the minified text), `lost` (it cleared the
gate and another was preferred: a lower estimate, or an equal one with fewer bytes)
or `won`.
Each rendered candidate also gets its estimate and byte length. On a small
pretty-printed array under `balanced`:

```text
min saving:         0 bps
candidate:          e1-minify (id 1): lost, est 41 tokens, 92 bytes
candidate:          e2-tabular (id 2): lost, est 32 tokens, 64 bytes
candidate:          e5-grid (id 5): won, est 32 tokens, 53 bytes
```

With `--json` the same list is a `candidates` array, the line's last key. The estimates
are always the heuristic ones the encoder was chosen by, whatever `--tokenizer` names.
For the library, the same list is `Stats::candidates`.

---

## Shape of the API (current, unstable)

The public surface today, for orientation only — it will change:

```rust
use tokfold_core::{Compressor, Config};

let engine = Compressor::new(Config::default());

let artifact = engine.compress(input_bytes)?;   // Result<Artifact, CompressError>
send_to_model(&artifact.rendering);              // the denser view the model reads
store(&artifact.archive);                        // versioned recovery blob

let original = engine.decompress(&artifact.archive)?; // Result<Vec<u8>, DecompressError>
```

`compress` is **total on valid JSON within the configured limits** — 16 MiB of input
and 512 levels of nesting by default, both raised through `ConfigBuilder` (the input
limit no further than 4 GiB less one byte, the most the parser's `u32` offsets can
address), and past either one `compress` returns a `CompressError` like any invalid input. If no
encoder reduces the estimated token count by enough, it returns a passthrough artifact with
ratio `1.0`. "Couldn't compress" is a statistic, never an error. A passthrough
rendering is the input itself, byte for byte, with no sentinel line, so that `1.0` is
exact. Every other rendering opens with a one-line `#tkfd1 <tag>` sentinel (`min`,
`tbl`, `refs`, `jsonl` or `grid`), and the do-no-harm gate prices that line in: an encoder wins only
when the estimate of its whole rendering, sentinel included, is at least 3 tokens lower
than the input's. A table, grid or value dictionary must also be estimated at least 3 tokens
plus 2% below the minified text, because the default estimate can overstate what they save.
A `refs` rendering, which only the `Aggressive` profile offers, follows its sentinel with
a line explaining the legend, the legend of repeated string values as one JSON array
(`$=[…]`), and the body that refers to its entries as `"$0"`, `"$1"`, … — a grid, or
minified JSON on one line when no array fits a grid; those lines are priced in too. Invalid input (including `NaN`/`Infinity`, truncated
documents, or trailing garbage) returns a `CompressError`; the caller then forwards
the original bytes unmodified. The engine never repairs input.

JSON Lines is the one input that is not a single JSON document and is still
accepted (after `0.0.1`, which rejected it): two or more JSON values, one per line,
blank and CRLF lines allowed, each line under the nesting limit on its own. Under
the default `Balanced` profile and `Aggressive` the records are rendered as the
tabular encoder renders the array of them, behind a `#tkfd1 jsonl` sentinel,
when that saves estimated tokens; `Conservative` passes them through. Either way
the archive holds the original bytes, so `decompress` returns the lines exactly.

### What is in v0.0.2 — and what is not

Present: the parser, the archive format, the token estimator, and the encoders
(passthrough, whitespace minification, shape-deduplicated tabular re-encoding, and
the three added in this version, listed below). An
opt-in, non-default `tiktoken` feature adds exact GPT tokenizer estimators
(`cl100k_base`, `o200k_base`) for the do-no-harm gate; it embeds megabytes of BPE
tables. Turning it on does change what the model reads — pricing candidates exactly
is the whole point of it, and it both suppresses transforms the heuristic over-rated
and enables wins it under-rated — but it never changes the archive, and not because
it is off by default: the archive in v0.0.2 is always a passthrough recovery blob
whose header hardcodes `tokenizer_id = 0` and whose payload is the original bytes
verbatim, whatever estimator priced the candidates, so it comes out byte-identical
with the feature on. `tokfold-core` pins the two halves in
`exact_estimator_changes_encoder_selection_in_both_directions` and
`estimator_choice_does_not_change_recovery_archive`. An experimental MCP server
(`tokfold mcp`) exposes the engine over stdio as three tools — `tokfold_compress`,
`tokfold_decompress` and `tokfold_estimate`. That is the whole catalogue:
`tools::NAMES` in `tokfold-mcp`, whose length and order the unit test
`the_catalogue_lists_every_tool_in_a_fixed_order` pins. The server is unhardened and
unaudited. It shipped in `0.0.1` in that state and is unchanged in that respect in `0.0.2`, labelled
rather than held back — hardening is a milestone still owed, not one either version passed.
Reserved but **not implemented** in v0.0.2: Hugging Face tokenizer
backends, language bindings, and the MCP *proxy* shape — an upstream connection and a
content-addressed archive store, which needs its own threat model. None of the three is
planned: `tokfold hook` covers the proxy's main use in Claude Code, the CLI can be called
from any language, and Claude's own tokenizer is not published for a backend to load.

Both formats, the rendering and the archive, are described in
[`FORMAT.md`](crates/tokfold-core/FORMAT.md).

New in v0.0.2 — the `0.0.1` packages on npm have none of it (the
[CHANGELOG](CHANGELOG.md)'s `0.0.2` section has each in full):

- Two encoders beside E1 and E2. E5 `grid` (id 5), a lighter table syntax over the ordered union of
  the elements' keys, competes with E1 and E2 under `Balanced` and `Aggressive`.
  E3 `refs` (id 3) is the legend folding that `0.0.1` reserved: a value dictionary in front
  of the E5 grid, or of minified JSON when E5 declines, offered only under `Aggressive`. `Conservative` still runs E1 alone.
- JSON Lines input, rendered behind `#tkfd1 jsonl` by a third encoder, E4 (id 4; see above).
- The `#tkfd1 <tag>` sentinel, and a passthrough rendering with no sentinel line.
- A rendering decoder, `tokfold_core::decode` and `tokfold expand --rendering`.
- `tokfold hook` (with `--log` and `--print-config`), `tokfold bench`,
  `stats --json`, `stats --tokenizer` and `stats --explain` — see
  [Command line](#command-line).

None of this changes the archive: it is still the passthrough recovery blob
described above. This is a skeleton; treat every part of it as subject to change.

---

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) has the build and test commands and what a change to
an encoder needs. Report a suspected vulnerability as [SECURITY.md](SECURITY.md) says,
not in a normal issue.

---

## Licence

Dual-licensed under either of

- MIT ([LICENSE-MIT](LICENSE-MIT))
- Apache License 2.0 ([LICENSE-APACHE](LICENSE-APACHE))

at your option.

**Minimum supported Rust version: 1.85** (edition 2024). MSRV changes are treated as
breaking while the crate is pre-1.0.
