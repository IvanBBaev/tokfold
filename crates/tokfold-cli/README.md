# tokfold-cli

The command-line interface of [tokfold](https://github.com/IvanBBaev/tokfold):
reversible, structure-aware context compression for LLM agents. This crate ships
the single `tokfold` binary; the engine lives in
[`tokfold-core`](https://github.com/IvanBBaev/tokfold/tree/main/crates/tokfold-core).

## Status

**v0.0.2 — skeleton under active development.** The command line is unstable and
will change without deprecation windows.

**On npm.** The binary is published as the `tokfold` package. npm has `0.0.1`.
This README describes `0.0.2`, which is not published yet (checked 2026-12-24;
`npm view tokfold version` prints what is) and for now means a build from this
repository. To install the published version:

```sh
npm i -g tokfold
```

The launcher package carries no binary of its own; it declares one package per
platform (`tokfold-darwin-arm64`, `tokfold-darwin-x64`, `tokfold-linux-x64-gnu`,
`tokfold-linux-arm64-gnu`, `tokfold-windows-x64`) as optional dependencies, so an
install pulls down only the binary matching the machine. All six are published at
`0.0.1` with npm provenance attestations.

**Not on crates.io.** That publication is still on hold, so `cargo install
tokfold-cli` does not work, and there is no crates.io page and no docs.rs page yet.
The `documentation` field in `Cargo.toml` already points at
`https://docs.rs/tokfold-cli`, but that URL 404s: docs.rs builds the page on first
publish, which has not happened. To build from source instead:

```sh
git clone https://github.com/IvanBBaev/tokfold
cd tokfold
cargo build --release -p tokfold-cli   # binary at target/release/tokfold
```

## Subcommands

- `tokfold compress` — read input, emit the token-reduced rendering, optionally
  persist a recovery archive (`--archive PATH`). Compression is an optimization,
  never a gate: an input the engine rejects is forwarded unchanged and the command
  exits `0`. That path also clears what is at `--archive` whenever that file opens
  with the four-byte `TKFD` archive magic — a stale archive from an earlier run, a
  damaged one, or any other file whose first four bytes happen to be those — and
  nothing else; see *The `--archive` path belongs to tokfold*. Two steps on that path
  can still fail the command with `2`: clearing the slot, when it cannot be inspected
  or cleared, in which case nothing is emitted; and writing the passthrough to
  standard output, on any I/O error that does not mean the reader has gone —
  `BrokenPipe`, and `ConnectionReset` on a platform that reports a socket peer's reset
  that way.
  `--max-input-bytes BYTES` and `--max-depth LEVELS` lower or raise the engine's two
  limits, 16 777 216 bytes and 512 levels by default, and `--min-saving-bps BPS` sets
  the margin a rendering must clear; `stats` takes all three, and `expand --rendering`
  and `verify` the first two. See [the size
  ceiling](#the-size-ceiling-is-16-mib-and-reaching-it-is-quiet).
- `tokfold expand` — reconstruct the exact original from a recovery archive.
  Fail-closed: any integrity error exits `3` and emits nothing. An empty archive is
  reported as empty rather than as corruption, and every *decoding* failure names the
  file (or standard input) it read; a failure of the output write names the stream
  instead and exits `2`.
  `tokfold expand --rendering` reads a *rendering* instead — the text `compress`
  printed for an input it accepted, or the part of a transcript that holds it — and
  prints the JSON it
  describes, with no newline added: semantically equal to the compressed input
  (every value lexeme as the input wrote it, except a string escape a `min` rendering
  has already canonicalized — `"\u0041"` comes back as `"A"` — and key order kept)
  and minified — except a passthrough
  rendering, which is the input itself and comes back as written, and a `min`
  rendering, whose body comes back as it stands, a newline added after its end
  included — and for a JSON
  Lines input the array of its records, each record as the rendering holds it. It is not byte-exact and checks no checksum, since
  a rendering carries none; only the archive gives the original bytes back. The newline
  a rendering ends in may be missing (a shell's `$(…)` trims it) or doubled (`echo`
  adds one). It may not be missing after a `grid` or `refs` table whose last cell is a
  number: that text is refused, since the number may have been cut short. A text it
  cannot decode exits `3` with the reason (`tokfold: cannot decode standard input as
  a rendering: unknown rendering tag "nope"`), and emits nothing.
  What `compress` prints for an input it *rejects* is that input unchanged, not a
  rendering, and `expand --rendering` refuses it the same way: text that is not JSON
  or JSON Lines, bytes that are not UTF-8, and nesting deeper than 512 (or than
  `--max-depth`) each exit `3`.
  The rejected inputs it does read back are, under the default limits, JSON and JSON
  Lines of 16 777 217 or 16 777 218 bytes, refused by `compress` for their size alone: a JSON document
  always comes back as itself, a JSON Lines text only when the records array it
  rebuilds fits the 16 777 218-byte limit (see
  [the size ceiling](#the-size-ceiling-is-16-mib-and-reaching-it-is-quiet)).
  `tokfold expand --rendering --tool-use-id ID` reads a Claude Code transcript instead,
  from `--input` or standard input, finds the result of the tool call `ID`, and prints
  exactly what `expand --rendering` prints for the rendering `tokfold hook` left there,
  under the same `--max-input-bytes` and `--max-depth`. The hook keeps no archive, so this
  is its way back, and it is reversible as a value tree, not byte for byte: the JSON
  printed equals the result the tool returned as a value tree, while its whitespace and
  the spelling of its string escapes can differ, and a JSON Lines result comes back as
  the array of its records. The
  result is the `tool_result` block with that `tool_use_id` in the `message.content` of a
  record whose `type` is `user`, as `bench` reads one: what the model was sent. The
  record's `toolUseResult` is not read, and what Claude Code writes there for a result a
  hook replaced has not been measured. A sidechain record is read like any other; a
  subagent's results are in a file of its own (`<session>/subagents/agent-<id>.jsonl`
  in the layout seen on 2026-12-30). The
  transcript is read a line at a time, a regular file up to the length it had when it
  was opened, and `--max-input-bytes` and `--max-depth` bound the rendering's decode,
  not the transcript. It refuses rather than guess, exit `2` with nothing on standard
  output: when no result has the id; when two copies of it differ (equal copies, as when
  one result is written twice, are one result); when a line that does not parse holds
  the id as typed, since it may be a copy (a line that does not parse and does not hold
  it is skipped); when no text of the result opens with the `#tkfd1` sentinel or the
  0.0.1 frame, so neither a result the hook left alone nor a text with anything before
  its rendering is passed off as decoded; and when more than one text block of the
  result is a rendering. `--block N` then decodes the block at position `N` of the
  result's content array, counted from 0. A text that opens as a rendering and does not
  decode exits `3`, as through `expand --rendering`.
- `tokfold inspect <ARCHIVE>` — prints the header of a recovery archive without
  expanding it: each field with its byte offset, its bytes in hexadecimal and its value,
  then every fault it finds, with the field it is in and why, and last the message
  `tokfold expand` gives for that archive. It reads the file's length and at most its
  first 52 bytes, the widest header the format allows, and no payload byte. The framing is
  read by the function `expand` starts with, `Header::decode` in `tokfold-core`; then it
  checks what `expand` checks next, in the same order: encoder id, tokenizer id and flags
  `0`, and a payload as long as the original length. All the faults among those are
  listed, and the first is the one `expand` names. **It does not verify the checksum**,
  which needs the payload, and says nothing about the payload's content: an archive with
  no fault can still be refused by `expand` with `integrity checksum mismatch`, and one
  `expand` accepts may still have been rewritten by someone who recomputed the checksum,
  which has no key. The checksum it prints is the SHA-256 of the original, so treat the
  report as you would a fingerprint of the input. Standard input is read only when
  `ARCHIVE` names it (`tokfold inspect /dev/stdin < a.tkfd`), from offset `0` whatever
  offset it was left at; a pipe there is refused, because it is not a regular file. Exit
  `0` with no fault, `3` with one, after the report, and `2` for an `ARCHIVE` that is
  missing, is not a regular file, cannot be read or, on Unix, is the file standard output
  is redirected to, or a report it cannot write.
- `tokfold stats` — report what a compression pass would achieve, without emitting
  the payload. On the passthrough path the `after` figures are *set* equal to the
  `before` figures, and that is exact: a passthrough rendering is the input itself,
  byte for byte, with no sentinel line. (In `0.0.1` it carried an 18-byte
  `⟦tkfd:v1:raw⟧` line, so the `1.0000` reported there was a floor.)
  `--tokenizer cl100k|o200k` appends four rows — `real tokens before`, `real tokens
  after`, `real token ratio`, `real tokenizer` — that count the input and the
  rendering with an exact GPT tokenizer (a GPT vocabulary, not Claude's). It is
  reporting only: the eight rows above them, the encoder and the archive are the
  ones the heuristic chose, so an exact ratio above `1.0000` is a rendering the
  heuristic priced as a win. On the passthrough path `real tokens after` is set
  equal to `real tokens before`, as above. The exact tokenizers need a build with
  this crate's `tiktoken` feature (`cargo build --release -p tokfold-cli --features
  tiktoken` from a checkout). The npm binaries and every default build do not have
  it and refuse those two spellings with exit `2` before reading the input;
  `--tokenizer heuristic`, the default, adds no rows.
  `--json` prints the same pass as one line of JSON instead: the `stats` object
  every MCP tool reply carries (`bytesBefore`, `bytesAfter`, `estTokensBefore`,
  `estTokensAfter`, `byteRatio`, `tokenRatio`, `encoder`, `encoderId`,
  `tokenizerId`, `minSavingBps`, `fidelity`). Its encoder names are the MCP ones
  (`minify`, `tabular`, `refs`, `jsonl`, `grid`, `passthrough`), not the text report's `e1-minify`
  spelling, and its ratios are not rounded. With `--tokenizer cl100k|o200k` the
  four exact counts follow as `realTokensBefore`, `realTokensAfter`,
  `realTokenRatio` and `realTokenizerId` (`2` for `cl100k`, `3` for `o200k`);
  without it the line is the MCP object exactly. A rejected input still exits `2`
  with nothing on stdout.
  `--explain` lists every encoder the profile offered, in the order it was tried,
  and what became of it. The text report gains a `min saving:` row (the gate's margin:
  `0 bps` unless `--min-saving-bps` sets one) and one row per encoder, such as
  `candidate:          e2-tabular (id 2): lost, est 32 tokens, 64 bytes`. The verdict is
  `declined` (the encoder does not apply to this input; no numbers follow), `not a win`
  (refused by the do-no-harm gate: estimated at least as many tokens as the input),
  `under the margin` (refused too: estimated less than 3 tokens below the input, or by
  less than `--min-saving-bps` of it, or a
  table, grid or value dictionary not estimated at least 3 tokens plus 2% below the
  minified text),
  `lost` (cleared the gate; another encoder was preferred, with a lower estimate or an
  equal one and fewer bytes) or `won`. A JSON Lines input
  under `conservative` is offered nothing and gets one `candidates:         none
  offered` row. With `--json` the line gains a last key, `candidates`, an array of
  `{"encoder", "encoderId", "verdict", "estTokens", "bytes"}` with the MCP encoder
  names, the verdicts `declined`, `not_a_win`, `under_margin`, `lost` and `won`, and `null` numbers for
  a declined encoder. The estimates are the heuristic ones the encoder was chosen by,
  whatever `--tokenizer` names.
- `tokfold mcp` — EXPERIMENTAL. Serves the engine as Model Context Protocol tools
  (`tokfold_compress`, `tokfold_decompress`, `tokfold_estimate`) over stdio, one
  JSON-RPC message per line, until the client closes the stream. A warning goes to
  stderr first: the server is unhardened, unaudited, and not covered by the
  reversibility guarantees. Do not use it with production secrets. It went out in
  the `0.0.1` npm release, and is in `0.0.2`, in exactly that state — labelled experimental at every
  layer a user can meet rather than withheld — so treat "experimental" as a current
  description, not a plan.
- `tokfold hook` — a Claude Code `PostToolUse` hook; see *Using it as a Claude Code
  hook* below. Run as a hook with arguments it accepts, it always exits `0`.
- `tokfold bench <PATH>` — measures what tokfold would save on real Claude Code
  transcripts. `PATH` is a directory searched recursively
  for `*.jsonl` (such as `~/.claude/projects`) or one transcript. A result the same file
  holds more than once counts once until the next compaction; the copies are reported as
  repeated. Every main-chain tool result is compressed with `--profile`, each of its text
  blocks on its own, and counted as replaced when the hook's rule replaces at least one of
  them (an encoder other than passthrough wins and the rendering is shorter in bytes); the
  report gives, per tool name, the results, tokens before and after, the ratio and the
  replacements, with sums for all tools and for the hook's `mcp__.*` matcher. A failed
  MCP call (`"is_error": true`) does not reach the hook (unless the hook comes from
  managed settings, which also see some failed calls), so its result is in its tool's
  row and in the sum for all tools, and not in the `mcp__.*` sum, the servers or the
  hook's share; the report counts them (`failedMcpResults` in `--json`). It then
  prices the results against the bill the transcripts record: each request's usage is
  taken once over the whole run (`requestId`, else `message.id`), so an exact copy of a
  transcript adds results and no cost, and a resumed session that went on is charged only
  cache reads for the results its parent's requests already wrote. Five-minute and
  one-hour cache writes, cache reads, input and output
  are weighted 1.25 / 2 / 0.10 / 1 / 5 in base-input units, and a result written once
  and re-read on each later request until the next compaction costs `W + 0.10 × (N −
  1)` per token, where `W` is the bill's blended write multiplier and `N` the number
  of requests that carry it. The shares mix units — results in the `--tokenizer`'s
  tokens, the bill in Claude's — and the report says so. Three breakdowns follow. Under
  `--profile` every result falls in one class — refused (not JSON or JSON Lines, over
  the input size limit, nested too deep), accepted with passthrough winning, already
  replaced, won by an
  encoder whose rendering is not shorter in bytes, or replaced — the last two split by
  encoder with the renderings' tokens beside the results'; the classes' results and
  tokens before sum to the row's. A result of several texts is in the class of the text
  that got furthest, its rendering tokens count the texts left alone as they are, and an
  encoder entry named `mixed`, with a `null` `encoderId` in `--json`, holds the results
  whose texts were won by different encoders. A result is *already replaced* when a text of
  it opens as a rendering (`#tkfd1`, or the frame of version 0.0.1) and `expand
  --rendering`'s decoder reads it within its default limits, which is what a transcript
  recorded with the hook installed holds; it does not show who wrote the text or under
  which profile. No profile compresses such a text again: it is counted as found, with
  equal tokens before and after, in every row, profile, distribution and cost, so there
  those figures are what is still to save and not what the hook has saved. The tokens of
  the JSON it decodes to are in this class alone, and are a reconstruction: that JSON
  equals the original as a value tree, while its whitespace, the spelling of its string
  escapes and the line layout of JSON Lines can differ. When another text of the result is
  one the hook would replace, the result is in the class replaced and no reconstruction is
  given. A text that opens so and does not decode is judged like any other. In `--json`
  the class is `alreadyReplaced`, with `results`, `tokensFound`,
  `reconstructedTokensBefore` and `foundOverReconstructed`; the text report explains it
  below the class table when there is such a result. Sidechain results and `--payloads`
  files are treated the same way. The results the hook reaches are rolled up by server (the text
  between `mcp__` and the next `__`, or all of the rest), with the number of each
  server's tools that have one and its classes; the servers sum to the `mcp__.*` row. And every result not already replaced
  is compressed under all three profiles, each reported with its replacements, tokens after, ratio
  and saving share, whichever profile `--profile` names; a rendering two profiles
  produce alike is counted once. In `--json` these are the `classes` key of every
  tool row and of `total` and `hookMatched`, and the `servers` and `profiles` arrays;
  every earlier key is unchanged. A distribution comes last, in which every result weighs
  the same whatever its size: for all tools and for the `mcp__.*` matcher, under each
  profile, the number of results, the median of tokens after over tokens before, and the
  share left unchanged (not replaced), over all results and over those of 1 000 tokens
  before or more. The median of an even number of results is the mean of the middle two;
  without a result it is `n/a`, `null` in `--json`. The 1 000 is counted with
  `--tokenizer`, whose name the row carries: `heuristic` is the engine's estimate, not a
  model's count. A result is what the tables above count, one `tool_result` block as the
  transcript holds it, so a copy in another file is one more result, and the numbers are
  not those of a distribution over distinct texts or over minified input. In `--json` it
  is the `distribution` object. Everything so far is about the main chain. The results in
  sidechain records (`"isSidechain": true`), which are subagents', come in a last section
  of their own, because Claude Code runs the hook inside subagents too. They are judged by
  the same rule and reported for all their tools and for the `mcp__.*` matcher: the
  results, tokens before and after, replacements and ratio under each profile, and the same
  distribution. An id counts once per file, and not at all when the main chain of that file
  holds it; a copy in another file counts again, and the report says how many counted
  results have an id that several files hold. They are measured in tokens and not priced:
  a subagent's requests are not in the bill. No tool or server of theirs is named. In
  `--json` they are the `sidechain` object; `sidechainRecordsSkipped` still counts the
  records the main-chain figures leave out, and equals `sidechain.records`. `--tokenizer` takes the same
  values as for `stats` and is reporting only; `cl100k`/`o200k` need the `tiktoken`
  feature and are refused with exit `2` otherwise, before `PATH` is read. Every number
  is printed beside its tokenizer and profile. `--json` prints the report as one line.
  `--since WHEN` and `--project DIR` count only the records whose own `timestamp` is at
  or after `WHEN` and whose `cwd` is `DIR` or a directory below it, main chain and
  sidechain alike; the file's modification time is not read, because one file holds
  records of many days. `WHEN` is `YYYY-MM-DD`, that day's midnight in UTC, or an RFC
  3339 date and time with `Z` or an offset (`2026-12-01T09:30:00+02:00`); one without
  either is refused, because no time zone is assumed. `DIR` must be absolute, and is
  compared as text with the directory the transcript records, case included, and not
  resolved on this machine. Under `--since` a record without a timestamp the same grammar
  reads is left out, and under `--project` one without a `cwd`. A left-out record is still read for its structure (its
  `tool_use` names a call, its compaction ends the life of earlier results, its result ids
  make a later copy a repeat) and is counted in no figure: its results are not measured
  and its request is neither billed nor charged to a result. So a result the filtered
  report counts is one the unfiltered report counts too, with the same tool, tokens and
  class; its cost is counted over the admitted requests after it alone. A result from before `WHEN` is not counted even when
  requests after `WHEN` carry it, and those requests are in the bill, so at the edge of the
  window a share is that of the results inside it. A `filter:` line under the header,
  `filter` in `--json`, gives `WHEN` in UTC and says what was left out: the records by
  their first failing test (`--since` before `--project`), and the results (after the
  repeat rule) and requests they held. `--top N` lists only the `N` tools with the most
  tokens before in the tool table and sums the others in one row, `toolsLeftOut` in
  `--json`; the sums, the server table and every later table keep every tool. Without
  these three flags the report is unchanged. None of them goes with `--payloads`, whose
  files have no timestamp, no cwd and no tool: exit `2`. `--base-price PRICE` prints the
  bill, what the tool results cost and the two savings in money as well, under the
  shares (`bill.money` in `--json`): `PRICE` is what one million base-input units cost,
  which is a price list's input price per million tokens, and each amount is `units ×
  PRICE / 1 000 000`. No price table and no currency is built in, so an amount is a bare
  number in the currency of `PRICE`. It is a model, not an invoice, and the report says
  so beside the amounts: the usage the transcripts record at the fixed multipliers above,
  so a price list with other ratios is priced wrong by them; nothing outside that bill
  (tax, discounts, a subagent's requests); and the results and savings counted
  with `--tokenizer`, as the shares are. Without a write multiplier the three result
  amounts are `n/a` (`null`), and so is an amount that is not a finite number. `PRICE`
  must be a finite number above zero (`NaN`, infinities, zero and negatives are refused,
  exit `2`), and the flag does not go with `--payloads`. The sidechain section and the
  profile table are not priced.
- `tokfold bench --payloads <PATH>` — the same measurement on saved tool results instead
  of transcripts. Every regular file under `PATH` whose name ends in `.json` is one result
  with one text, the file's bytes as found: not minified first, and files with equal bytes
  are separate results. A `PATH` that is itself a file is read whatever its name. The
  report is the table of the three profiles and the distribution, over all files; a file
  records no request and no tool name, so there is no bill, no tool or server row and no
  `mcp__.*` sum. An empty file is no result and is counted apart. A file the engine
  refuses is a result left unchanged, counted by reason; one that is not UTF-8 is among
  them, its tokens before counted on the text with each invalid sequence replaced by
  U+FFFD. Links and special files are skipped and counted, an unreadable file is counted,
  and no file name is printed. In `--json`, `mode` is `"payloads"` and `emptyFiles` is
  new; the keys that have no meaning here are absent, and the others mean what they mean
  without the flag. No `.json` file under `PATH` is exit `2`.
  With or without the flag it reads only: no network, no file written, and standard input
  only when `PATH` names it, as in `tokfold bench /dev/stdin < session.jsonl`; a pipe there
  is refused, because it is not a regular file. Symbolic links and
  special files inside the tree are skipped and counted, never opened. It prints
  aggregates and tool and server names, never a result, a message or a path inside the
  tree; the text form escapes both names and prints an empty server name as
  `(empty)`. Exit `0` with a report, `2` for a missing `PATH`, one that is neither a
  directory nor a regular file, a tree in which no
  `.jsonl` file was found, a directory it cannot list, on Unix a standard output redirected
  into a file it would read, or a report it cannot write. A
  file or subdirectory that could not be read is counted in the report, and named by
  number in the refusal when nothing else was found.
- `tokfold report <LOG>` — sums the log `tokfold hook --log` writes, which holds one line
  for each event. It gives the lines by outcome, by tool and by MCP server, and for the
  `replaced` lines the bytes and tokens before and after and what was saved. The bytes
  and the estimated tokens are summed over the lines that carry both numbers of the
  pair, and so are the real tokens a hook with `--tokenizer cl100k|o200k` counted; each
  sum comes with the number of its lines. The log does not name the tokenizer, so a log
  written with both mixes them in the real-token sum. A saving can be negative. Lines
  with the outcome `would_replace`, which `hook --dry-run` logs, are summed under their own heading and never added to
  what the `replaced` lines saved. An outcome or a key this build does not know is
  counted under its own name, and the value of such a key is not read. A line that is not
  a JSON object with a string `outcome` is counted as skipped. `--json` prints the report
  as one line. It reads `LOG` and nothing else: standard input only when `LOG` names
  it (`tokfold report /dev/stdin < run.log`), no network, no file written. The
  text form escapes the names it takes from the log. Exit `0` with a report, also for an empty log, and `2` for a `LOG` that is missing, is not a regular file,
  cannot be read or, on Unix, is the file standard output is redirected to, or a report it
  cannot write.
- `tokfold doctor` — checks an installation and changes nothing. Four sections, each
  finding a line marked `ok`, `problem` or `note`, and a count of the problems last:
  *this build*, its version and path and whether it was built with the `tiktoken`
  feature; *tokfold on PATH*, the first executable `tokfold` in the `PATH` doctor was
  started with, the later ones it shadows, and whether it is this build — the same file,
  or a file with the same bytes; *settings*, the hook commands that run `tokfold` in the
  Claude Code settings file (`~/.claude/settings.json`, or `--settings PATH`), each with
  its event, its matcher and the flags this build parses from it, and whether
  `disableAllHooks` is set; and *log*, the `--log` of each installed hook and `--log
  PATH`. It runs no other program: a `tokfold` on `PATH` that is not this build is not run
  to learn its version, because running it could do anything, and the report names the
  command that prints it (`tokfold --version` does not identify a build anyway; its bytes
  do). It writes no file. A regular log file is opened for appending, without create or
  truncate, and closed with nothing written: that shows doctor could append to it then, as
  the same user, not that the hook will. A missing one is not created, so whether the hook
  could create it is not checked; doctor says whether its directory exists. A relative
  `--log` in a settings file is not checked, because the hook resolves it against a
  directory doctor cannot know. From the settings file it prints only what concerns the
  hook: a command is split as a POSIX shell splits it, one with other shell syntax is
  counted and not read, one with an `args` list is taken word by word as written, because
  Claude Code runs it without a shell, environment assignments before `tokfold` are counted and not
  printed, and the rest is parsed by this build's own parser, a refusal reported by its
  kind and never with the word behind it. A settings path that is not a regular file of
  at most 1 MiB is reported and not read; a FIFO there is not opened. The JSON parser
  refuses a duplicate key, which Claude Code may accept. It reads `HOME` and `PATH` and
  prints neither whole. Exit `0` with a report, whatever it found, and `2` for usage, a
  report it cannot write or, on Unix, a standard output that is the settings file.
- `tokfold verify <ORIGINAL> <RENDERING>` — decodes `RENDERING` as `expand --rendering`
  does, within the same limits (`--max-input-bytes` and `--max-depth` set them here too), and compares the JSON it describes with
  `ORIGINAL` as a value tree, by `tokfold_core::value_tree_eq` (number spelling, key order
  and duplicate keys count; whitespace and escape style do not). Exit `0` equal, `4`
  different, and `2` or `3` when there is no answer: `2` for a file that cannot be read,
  an `ORIGINAL` that is neither one JSON text nor JSON Lines, a standard output that is one
  of the two files, a usage error, or an answer that cannot be written, `3` for a `RENDERING` that does not decode, which is
  checked first. "Different" is not `cmp`'s `1`, because through the npm launcher `1`
  means that tokfold never ran. A JSON Lines `ORIGINAL` is compared as the array of its
  records, which is what its rendering decodes to; blank lines and the line layout are
  not compared. Which kind of
  input a rendering describes is compared too: a `jsonl` rendering, or JSON Lines passed
  through, is never equal to an `ORIGINAL` that is one document, nor a rendering of one
  document to a JSON Lines `ORIGINAL`, even where the arrays agree. An input `compress`
  rejects is forwarded unchanged, and that text is not a rendering of it: unless the input
  is itself a rendering, it does not decode, exit `3`. Both files
  are read whole, as `--input` is: a symlink is followed, a pipe is read to its end, and
  standard input only when a path names it, as in `tokfold compress -i a.json | tokfold
  verify a.json /dev/stdin`. On Unix two paths to one file — the same path twice, a link,
  or `/dev/stdin` and the file redirected to it — are read once. On Unix a standard output
  that is either file is refused before either is read. It prints one line on standard
  output, `equal: …` or `different: …` with the two paths, and nothing of either file. It
  checks that a rendering gives back the original's values; it is not a security control,
  and says nothing of who wrote the rendering.

Exit codes are normative: `0` success, `2` bad input (usage, I/O, an input the
compressor rejects on `stats`, or a transcript `expand --tool-use-id` cannot take one
rendering from), `3` a corrupt, empty, or otherwise unrecoverable
archive on `expand`, a rendering `expand --rendering` or `verify` cannot decode, or an
archive in whose header `inspect` finds a fault, `4` a `verify` whose two files differ.
A downstream that closes the pipe early (`… | head`) is treated
as a clean exit. So is a standard output that was already closed when the process
started (`tokfold compress >&-`): Rust reopens a closed descriptor 0, 1 or 2 on
`/dev/null` before `main` runs, so the payload is written there, nothing reports it,
and the exit is `0` — with `--archive` the archive is still written. A standard
output that is open but not writable (`tokfold compress 1<file`) is not that case:
on Unix the write fails and the exit is `2`, for every subcommand that has
something to write and for `--help` and `--version` written anywhere but a
terminal. A `compress` or `expand` whose payload is zero bytes writes nothing and
exits `0` even then. The same holds for input: a
standard input that is open but not readable (`tokfold compress 0>>file`) is a read
failure and exits `2` on Unix, not an empty document. A standard input that was
already *closed* when the process started (`tokfold compress 0<&-`) is different: it
has been reopened on `/dev/null` the same way, so it reads as an empty document,
which the compressor rejects — and a rejected pass with `--archive` clears a stale
archive at that path, exactly as `< /dev/null` would. A rejected `compress` announces
its passthrough on stderr only once the passthrough write has returned, so a run
that exits `2` never claims one; a reader that closed the pipe early counts as a
returned write, so behind `| head -c1` the announcement still says the input was
passed through, although the reader took only part of it.

Those are the codes the process *chooses*. A process killed by a signal returns none
of them, and tokfold cannot make it otherwise: under an `RLIMIT_FSIZE` low enough to
cut a file write short — the archive, or a standard output redirected to a file — the
binary dies on `SIGXFSZ` with an empty standard error, and a shell reports `153`,
that signal being 25 on macOS. That is the signal's default disposition, and `exec`
preserves an *ignored* one: under a parent that ignores it (`trap '' XFSZ` in a
shell, or Python's `os.system`, which runs its command with the interpreter's own
ignored `SIGXFSZ`) the same write fails with `File too large` instead, and tokfold
reports it and exits `2`. A redirected standard output keeps the part that was
written either way; what the archive path keeps is under
[*The `--archive` path belongs to tokfold*](#the---archive-path-belongs-to-tokfold). A caller that
treats any code outside `0`/`2`/`3`/`4` as "tokfold misbehaved" will misread the signal
death; treat it as what it is, the operating system stopping the process before it
could report anything.

Inheriting an ignore is not what happens through the npm launcher, and the `128 + N`
it exits is not that `153` arriving by another route. Node ignores `SIGXFSZ` for
itself, and the binary it spawns dies of it anyway, because a spawned child's
dispositions are reset to their defaults before `exec` rather than inherited. The
launcher reproduces a signal death by re-raising the signal on itself, which a signal
the runtime ignores cannot do, so it falls back to `128 + N`: the same number the
shell reports, reached by the opposite mechanism. Measured on macOS under zsh, whose
`ulimit -f 1` is 512 bytes, with Node v22.23.2, using `dd` as the writing child — a
plain child of the shell dies and the shell reports `153`; under `trap '' XFSZ` it
survives a 512-byte short write and exits `1`, and Python's `os.system` returns
`256`, which is that same exit `1` and not a signal; Node's own `fs.writeFileSync`
past the limit raises `EFBIG` and Node lives; and `spawnSync` of the writing child
reports
`status: null, signal: "SIGXFSZ"`.

`mcp` exits `0` when the client hangs up — on clean end-of-input and on a broken
pipe alike — and `2` when its stdio fails any other way, which on Unix includes a
standard input it cannot read and a standard output it cannot write. On Unix too
it exits `2` before reading anything when its standard output is a regular file it
would be writing into the same file its standard input reads from (`tokfold mcp <
requests >> requests`); elsewhere standard output has no identity to compare
against and that redirect is not refused, which *The `--archive` path belongs to
tokfold* states for all four guarded commands. Earlier in development this subcommand was an
unimplemented stub that always exited `69`.

`hook` is outside every rule above except the signal deaths and the usage error. Run
as a hook, with arguments it accepts, it exits `0` whatever happens — an unreadable
standard input, a standard output it cannot write, an event it cannot parse — so that
the hook's own failure is never what Claude Code reports beside a tool result that was
fine. The call itself is not at stake: Claude Code's hooks reference (read 2026-12-22)
says a `PostToolUse` hook cannot block, because the tool has already run, and that the
standard error of a hook that exits `2` is shown to the model. Both were seen in
a real session of Claude Code 2.1.355 on 2026-12-23. That exit `2` is what a command line this build refuses gives — an unknown flag,
a misspelt `--profile`, an empty `--log`, `--matcher` without `--print-config`,
`--dry-run` without `--log` — with
a usage message on standard error and nothing on standard output, before the event is
read. `hook --print-config` is a setup step, not a hook run, and exits `2` when it
cannot write the snippet, when this build cannot count with its `--tokenizer`, and
when a `--log` path cannot be made absolute or is not UTF-8.

## Using it as a Claude Code hook

`tokfold hook` reads one Claude Code hook event on standard input. When the event is
`PostToolUse`, its `tool_response` is a string or an array of content blocks, and for
that string, or for the text of at least one text block, the engine accepts the text, an
encoder other than passthrough wins and the rendering is cheaper than the text, it prints
one line —

```json
{"hookSpecificOutput":{"hookEventName":"PostToolUse","updatedToolOutput":"<rendering>"}}
```

— and Claude Code shows the model the rendering in place of the tool's result. In
every other case it prints nothing, and the model sees the original result.

For a result that came as an array, `updatedToolOutput` is that array. Each text block is
judged on its own text, as if it were the whole result; the texts that win are replaced
where they stand, and every other block and field — an image, a text that did not win, a
block's `annotations` — keeps its value and its place. The texts are never joined, and
there is no second rule for the result as a whole: every replaced block is cheaper, so
the result is. Together, one event's blocks hand the engine at most 16 MiB of text, the
most it accepts in one; blocks are taken in order and one that no longer fits is left
alone.

An MCP tool's result reaches a hook in one of two forms, measured in real sessions of
Claude Code 2.1.355 on 2026-12-23: an array of content blocks, or, when
the server returned `structuredContent`, a string holding that value's JSON text. Text
blocks arrive as the server sent them. An image is followed by a text block naming the
file Claude Code saved it to, and an embedded text resource arrives as a text block that
opens with `[Resource from …]`; neither of those texts is JSON, so both are left alone, even
when the resource itself is JSON: a resource is a document the model may go on to edit or
quote, and the line in front of it is Claude Code's own format, which can change. In
one such session a result of prose, a table, an image and a second table reached the model
with only the two tables changed, and it answered the same questions as without the hook,
correctly both times. A tool error does
not reach the hook at all: it is a `PostToolUseFailure` event. Nor does a result over
Claude Code's own size limit, which arrives as the string of its notice that the output
was saved to a file. A built-in tool's result arrives as an object with a tool-specific shape (Bash's is
`{stdout, stderr, interrupted, isImage}`), and Claude Code ignores a replacement that
does not match it, so the hook leaves objects alone: in practice it acts on MCP tools
only. Install it for every MCP tool with

```sh
tokfold hook --print-config
```

and merge the printed object into `~/.claude/settings.json` or a project's
`.claude/settings.json`. The matcher `mcp__.*` is a regular expression; narrow it to
one server with `mcp__<server>__.*`. A matcher made only of letters, digits, `_` and
`|` is compared exactly, so `mcp__` alone matches no tool. `--profile` selects the
encoders as it does for `compress` (default `balanced`). `--matcher REGEX` prints the
fragment with `REGEX` in place of `mcp__.*`, as given and unchecked, so one server can
get its own profile:

```sh
tokfold hook --print-config --matcher 'mcp__servicenow__.*' --profile aggressive
```

Merge each such entry into the `PostToolUse` list, and keep the matchers disjoint so
that one tool is handled by one entry. `--matcher` is not written into the command,
and outside `--print-config` it is a usage error (exit `2`).

`--log PATH` makes every run append one line of JSON to `PATH`, after the reply:

```json
{"tool":"mcp__demo__query","outcome":"replaced","encoder":"grid","bytesBefore":153,"bytesAfter":81,"estTokensBefore":56,"estTokensAfter":40,"realTokensBefore":null,"realTokensAfter":null,"texts":1,"outcomeTexts":1}
```

The `outcome` is `replaced` (the reply was written without an error), `write_failed`
(a replacement was decided, with the numbers of one, and writing the reply returned an
error: its reader had gone, or standard output was not open for writing),
`would_replace` (a replacement was decided and `--dry-run` withheld it), `not_cheaper`
(an encoder won, but its rendering was not
cheaper by the `--tokenizer` measure), `passthrough` (no encoder won), `rejected` (the
engine refused the text, or it did not fit in the 16 MiB an event's texts share),
`no_tokenizer`, `not_a_string` (no non-empty text: every built-in tool's object result, and
an MCP result without a text block), `other_event`, `unreadable` or `panicked`. `replaced` is about the
write and nothing after it: what Claude Code then showed the model is not something
the hook can see. `write_failed` was measured on Unix, where the reply is written
through a duplicate of descriptor 1; elsewhere it goes through the standard library's
handle, and a failure that handle reports as a success is logged `replaced`. A number the run did not
measure is `null`: `bytesBefore` exists for every text judged, a `rejected` one included,
`bytesAfter` and the engine's estimates once the engine accepted the text, and the
`real` counts only where `cl100k` or `o200k` priced a rendering.

A result of several texts is still one line. Each text gets its own outcome, and the line
takes the first of `replaced`, `no_tokenizer`, `not_cheaper`, `passthrough` and `rejected`
that any of them got. `texts` is how many non-empty texts the result held, `outcomeTexts`
how many got that outcome, and every number is the sum over those `outcomeTexts` texts
alone. So on a `replaced` line before minus after is what the replacement saved, and the
size of the texts left alone is not in it. On a `would_replace` line, which takes the
place of a `replaced` one in a dry run, it is what the replacement would have saved.
`encoder` is the one that won all of them, or
`mixed`. For a single text both counts are `1`; where nothing was judged they are `null`.

The tool name is the only text from the event in the line; the result and the rendering
are never written. A new log is created with mode `0600` on Unix. A log that cannot be
written is skipped without a word and costs the call nothing — exit `0` and the same
reply. That includes a path that is not a regular file once resolved: a directory, a
FIFO (which would block the open), or `/dev/stdout` while standard output is a pipe, as
it always is under Claude Code (otherwise the line would go into the reply). The log
is not compared with the hook's own streams, so a hook run by hand can write into them.
With standard output redirected to a regular file, `--log /dev/stdout` resolves to that
file, and the line follows the reply there. `--log ev.json < ev.json` appends the line
to the event file the hook read. With `--print-config` the path is made absolute against the current directory
and written into the installed command as one POSIX shell word, because the hook runs
wherever Claude Code starts it: unchanged when it holds only ASCII letters, digits and
`/._-+:@%,=`, otherwise in single quotes with each `'` written `'\''`. That is the
quoting of `sh` and of Git Bash, which Claude Code's hooks reference (read 2026-12-22)
names as the shells a command hook runs in unless its settings, or a Windows machine
without Git Bash, select PowerShell. PowerShell quotes a `'` differently and was not
tried; the printed command was run through `sh` only. A path that is not UTF-8 is
refused there with exit `2`, and so is a relative path when the current directory
cannot be resolved, as after it was deleted.

`--dry-run` tries the hook on live sessions without changing them. It decides and logs as
a run without the flag does and writes no reply, so the model sees every original result.
Where a run without it would have written a replacement, the line says `would_replace`
with that replacement's encoder and numbers; the other outcomes are logged unchanged, and
`write_failed` cannot occur. It needs `--log`, since the log is all it leaves behind:
alone it is a usage error (exit `2`). Only the flag is checked. A log that cannot be
written is skipped without a word here too, and then nothing says what was decided. To
install it, and later the real hook by printing the fragment again without the flag:

```sh
tokfold hook --print-config --dry-run --log ~/tokfold-hook.jsonl
```

`--tokenizer` decides what "cheaper" means. Under `heuristic`, the default, the
rendering must be shorter in bytes. Under `cl100k` or `o200k` it must have strictly
fewer tokens in that tokenizer than the original string; a tie leaves the result
alone. The encoder is still chosen by the engine's heuristic estimate either way, so
`--tokenizer` only withholds or forwards what the engine produced. Counting in
`cl100k` or `o200k` needs a build with the `tiktoken` feature, which the release and
npm binaries do not have. In a build without it, `--print-config --tokenizer cl100k`
refuses with exit `2` — installing a hook that cannot count is a setup mistake — while
a hook already running with that flag reports no failure: it leaves every
result alone, prints nothing and exits `0`. `--print-config` writes `--profile` and
`--tokenizer` into the command it prints whenever they differ from their defaults, and
`--dry-run` when it is given.

A passthrough rendering is the input itself, so there is nothing to forward. In
`0.0.1` it was the input behind an 18-byte `⟦tkfd:v1:raw⟧` line, and a hook that
forwarded every `compress` output made most results longer: measured with that frame
on one user's Claude Code transcripts (2 194 results that are one whole JSON
document, 246 of them from a single MCP server), in `o200k_base` tokens — a GPT
vocabulary, not Claude's — over the original, forwarding every `compress` output gave
1.047 on all of them and 0.949 on the MCP ones.

What `--tokenizer` changes, measured with a release build with `tiktoken` from the
working tree of 2026-11-14 (before the sentinel became `#tkfd1 <tag>`, so every
replacement still carried the `⟦tkfd:v1:<tag>⟧` line), `--profile balanced`, over the same kind of corpus taken
again that day (2 180 whole-JSON results of at least 200 bytes from the 40 largest
transcripts, 246 of them MCP), counted with Python `tiktoken` 0.14.0. Tokens the model
is shown over the original, all results / MCP only:

| `--tokenizer` | replaced (MCP) | `o200k_base` | worse in `o200k_base` | `cl100k_base` | worse in `cl100k_base` |
|---|---|---|---|---|---|
| `heuristic` | 165 (141) | 0.9718 / 0.9394 | 43 (42 MCP) | 0.9751 / 0.9476 | 44 (43 MCP) |
| `o200k` | 122 (99) | 0.9709 / 0.9371 | 0 | 0.9739 / 0.9447 | 2 (2 MCP) |
| `cl100k` | 120 (97) | 0.9709 / 0.9372 | 0 | 0.9739 / 0.9447 | 0 |

These figures also predate the current estimate and the margin a table must now clear
(see `--explain` above), so a current build replaces a different set of results.

So comparing bytes forwards about a quarter of its replacements at a loss, and an
exact tokenizer removes those losses in its own vocabulary — but the saving moves by
less than a point, because each of those losses is small. On this corpus the exact
tokenizers only withheld: neither forwarded a result the byte rule left alone.
Neither vocabulary is Claude's. That is one workload and one server; measure your own
before relying on a figure.

The hook writes no recovery archive: what it replaces is what the model is shown.
Claude Code's hooks documentation states that its telemetry still records the
original output. The session's transcript holds the rendering, and
`tokfold expand --rendering --tool-use-id ID -i <transcript>` prints the JSON it
describes, equal to the original result as a value tree (see `expand` under
*Subcommands*).

## The size ceiling is 16 MiB, and reaching it is quiet

The engine refuses an input larger than **16 MiB** — 16 777 216 bytes, inclusive:
that exact size is accepted and one byte more is not. It also refuses JSON nested
deeper than **512** levels: 512 is accepted and 513 is not. Those are the defaults.
`--max-input-bytes BYTES` and `--max-depth LEVELS` on `compress` and `stats` set
either limit from 1 to 4 294 967 295, lower or higher; the library sets them through
`ConfigBuilder::max_input_bytes` and `ConfigBuilder::max_depth`. A value out of that
range is a usage error, exit `2`, that names the range, and `0` is refused rather than
read as "no limit". The top is the parser's own: its offsets are 32-bit, so it refuses
a longer input whatever the limit says. Raising the size limit does not change what is
read: the input is read into memory whole before any limit applies, and a raised limit
lets the engine work on all of it, the rendering and the archive held beside it.
Raising the depth limit does not move nesting onto the call stack: the parser and the
decoder keep their own, and 200 000 nested arrays compress, are measured by
`stats --explain` and decode at `--max-depth 4294967295` (pinned by
`the_highest_depth_limit_does_not_overflow_the_stack` in `tests/limits.rs`, on a debug
build).

Both limits apply to what `compress` and `stats` take in. `expand` of an archive
has neither, and takes neither flag: it decodes an archive of any size the machine can
hold, and an archive of a 20 MiB original expands at exit `0` (measured 2026-11-08 on a
working-tree build, macOS arm64), holding the archive and the output in memory at once.
An archive `compress` wrote under a raised `--max-input-bytes` therefore expands with
no flag.

`expand --rendering` has both, and takes both flags; `verify` decodes its `RENDERING` the
same way and takes them too, and puts no limit on its `ORIGINAL`. A rendering `compress` wrote
decodes under the limits it was written with (the engine's decoder promises that), so
give `expand --rendering` or `verify` the same `--max-input-bytes` and `--max-depth`, or larger
ones. At the defaults, a rendering whose JSON is longer than the number below or nests
deeper than 512 is refused with exit `3`, whatever it was written under.
At the defaults the number for size is **16 777 218** bytes, the
ceiling plus the two brackets a JSON Lines input's records array adds. It refuses
rebuilt JSON longer than that, and a passthrough text — one with no sentinel line, or
the body after a legacy `⟦tkfd:v1:raw⟧` line — longer than that on its own length,
before parsing it, so a JSON Lines text whose blank lines would drop out of a shorter
records array is refused too. A passthrough JSON Lines text within it is then held to
the limit on the array it rebuilds as well, which can be up to two bytes longer than
the text. Nesting is refused deeper than 512 levels, or 513 for a records array,
whose records are each held to 512; under `--max-depth N`, deeper than `N` or `N + 1`.
Every refusal exits `3` and emits nothing.
Measured 2026-11-29 on a debug build of the working tree on top of commit `84200d8`,
macOS arm64: a passthrough rendering of 16 777 218 bytes comes back whole and one of
16 777 219 is refused ("passthrough body is 16777219 bytes, over the 16777218-byte
limit"); a `#tkfd1 min` rendering that rebuilds 16 777 218 bytes decodes and one that
rebuilds 16 777 219 is refused ("decoded output exceeds limit 16777218 bytes"); 512
nested arrays decode and 513 are refused; two JSON Lines records 512 deep decode into
an array 513 deep, and two 513 deep are refused. Like every input, the rendering is
read into memory whole before any of this applies.

Neither refusal is loud. `compress` forwards the input unchanged, exits `0` and
explains itself on standard error, so a caller that pipes stdout onward and drops
stderr sees a successful run that saved nothing; if `--archive` was given, no
archive is written and that is reported on stderr too. `stats` exits `2` and reports
the engine's own explanation of the refusal, which is the same text; the line it sits
on is not. `compress` announces it after
`tokfold: passing input through uncompressed:` and `stats` after
`tokfold: cannot compute stats:`. When a large payload seems not to compress at all,
check its size against this ceiling before looking anywhere else.

## Reading `archive corrupted at byte N`

`tokfold inspect <ARCHIVE>` does what this section describes by hand: it prints each
field below with its offset and its bytes, names the field a fault is in and why, and
quotes what `expand` says. It does not verify the checksum (see its bullet under
*Subcommands*). The rest of this section is the reading behind it.

`expand` reports a rejected archive by the offset at which decoding stopped, counted
from the first byte of the file. Every offset it can name is a **header** position,
never a payload byte, so the number is only useful next to the layout:

| Offset | Bytes | Field |
|---|---|---|
| 0 | 4 | magic, `TKFD` |
| 4 | 1 | format version (`1`) |
| 5 | 1 | encoder id (`0`, passthrough) |
| 6 | 2 | tokenizer id, little-endian (`0`) |
| 8 | 2 | flags, little-endian (`0`) |
| 10 | 1–10 | original length, ULEB128 |
| after the length | 32 | `SHA-256` of the original |
| after the checksum | rest | payload |

A real archive cut to 4 to 9 bytes ends at or inside a fixed field and is reported
at the field the cut falls in (4, 5, 6 or 8); any other file of that size that starts
with `TKFD` is reported at the first field it gets wrong instead — a version byte of
`0` at 4, one above `1` as `format version N > supported 1`; one of 1 to 3 bytes is reported as a bad
magic, and an empty one as empty rather than as corruption -- measured at 0, 1, 2 and 3
bytes, and stated the same way in the `expand` bullet above. Otherwise `archive
corrupted at byte 8` is a flag bit this build knows
and never sets, not a damaged payload; byte 4 is a version `0`, and a *higher* version
reports `format version N > supported 1` instead; byte 5 or 6 is a metadata field
that disagrees with what `0.0.2` emits; byte 10 is the length field disagreeing with
the bytes that follow it, which is what a copy cut short in the payload looks like;
byte 11 to 20 is a copy cut short inside the checksum, reported where the checksum
should begin (cut the archive of `{"k":"hello"}` to 20 bytes and it says byte 11; to
43 and it says byte 10); and byte 10 to 19 is also where a length field mis-spelled
at that byte is reported — a byte missing, an overlong spelling, or one that would
overflow — with byte 20, one past the field, when the tenth byte is `0x80` or `0x81`,
the only two values that still ask for an eleventh byte without overflowing (overflow
is checked first: nine `0x80` bytes and a `0x82` say byte 19, nine and a `0x81` say
byte 20). An offset equal to the file's length (it is never larger) usually means the decoder needed a
byte the archive does not have, but not always, and byte 20 is where the two part
company: a 20-byte archive whose length field is ten `0x80` bytes reports byte 20,
which is the end of that file, having found every byte it asked for — it stopped
because the field had reached its maximum width, not because one was missing (the same
ten bytes followed by twenty more report byte 20 as well, well inside the file).
Either way the value is a position in the format, not an index into your file.

Three neighbouring failures are deliberately *not* this one. `not a recognized
payload (bad magic)` means the file is not a tokfold archive at all; `reserved header
bits are not zero` means a flag bit this build has no meaning for is set, which a
later format version might write and this one refuses rather than ignores; and
`integrity checksum mismatch` means the payload was exactly the recorded length and
still did not hash to the recorded digest.

## Not a security boundary

tokfold is **not** a prompt-injection filter and must not be placed in a threat
model as one. It does not inspect, sanitize, score or neutralize adversarial
content; it preserves content faithfully, hostile content included, because
faithful preservation is the entire point.

**A recovery archive is not a protective wrapper.** Every archive `--archive`
writes at v0.0.2 is a passthrough blob: the header above followed by the original
bytes verbatim — not encrypted, not encoded, not obfuscated. An archive is exactly
as sensitive as the input it came from, so choose its path with the same care you
would choose one for the input itself. It is not smaller than the input either: it
is the input plus a header of 43 to 46 bytes (47 for an original of 2^28 bytes or
more, which needs a raised `--max-input-bytes`), so `--archive` puts the input's own
size on disk once more rather than saving anything there. The saving is in tokens,
on stdout. On Unix a new archive is readable by its owner only (mode `0600`), and an
existing file keeps its mode. `0.0.1` leaves the mode of a new
archive to the umask.

## The `--archive` path belongs to tokfold

`--archive PATH` is written destructively, and how far that goes depends on the
outcome of the pass:

- A successful pass **overwrites** what is at `PATH` when it can: it checks that the
  file opens for writing and replaces it, a document of any kind, but it refuses a path that is
  not a regular file or a directory, and it fails with exit `2` on a file it lacks
  write permission for. A **directory** is outside that classification on purpose —
  the rejected pass hands one to the open to report the platform's own error instead
  of claiming there is nothing to clear — but it is no more writable for that: an
  accepted input with `--archive adir` exits `2` saying `writing archive to adir: Is a
  directory`, the platform's own diagnostic rather than tokfold's own "not a regular
  file" refusal (`os error 21` where the measurement was taken, macOS; the test that
  pins the sentence without the number is `#[cfg(unix)]`, and both the sentence and the
  number are the platform's to choose -- on Windows the open fails with an access
  denial that names nothing about the path being a directory). Both outcomes
  are exit `2` with nothing on standard output; only the message differs. It also
  refuses, with exit `2`, a path whose opening does not empty it, because the archive
  would land after whatever the file already held: on macOS `/dev/fd/N`, `/dev/stdin`,
  `/dev/stdout` and `/dev/stderr` hand back a duplicate of a descriptor that is
  already open, keeping its offset and its append mode. **The spelling is not itself
  the refusal**; bytes behind the descriptor are. A descriptor open on an *empty* file
  is written like any other regular file and exits `0` with a valid archive:
  `--archive /dev/fd/3 3>fresh.tkfd` (which the shell emptied before tokfold started),
  the same with `3>>` onto an empty file, and `--archive /dev/stderr 2>fresh.tkfd`
  were each measured doing so, while the same `/dev/fd/3` spelling over a file with
  bytes in it (`3<>notes.bin`) is refused. It is not unconditional, and it is not a
  superset of what the rejected pass does to the same path — see "The rejected pass is
  not contained by the successful one" below. A pass the *passthrough encoder* wins is
  a successful pass and writes an archive like any other: the engine accepted the
  input and merely found no encoder that paid, so the archive it writes still
  reconstructs the document. Only an input the engine **rejects** writes none. The two
  read alike on stdout — both emit bytes that round-trip — but they differ at `PATH`,
  and `tokfold stats` tells them apart: the first reports an `encoder:` row whose
  value is `passthrough (id 0)` — the report pads every label to 20 columns, so the
  value begins at column 21 and not after a single space — and the second exits `2`.
- A pass the engine rejects **deletes** what is at `PATH` only when it opens with the
  `TKFD` archive magic, and says so on standard error. That deletion is what keeps
  the archive honest: a rejected input is not a failure, so an archive left over
  from an *earlier*, successful run would still verify its own checksum,
  and a later `tokfold expand` would hand back a completely different document with
  no signal that it was stale. A damaged or truncated archive is deleted too: four
  bytes are all it takes for `expand` to *start* reading a file as a document, even
  though reading one back to the end takes a header of at least 43 bytes and a matching
  checksum. Forty-three is a floor, not a size: the length in the table above is a
  ULEB128, so the header gains a byte for every 7 bits the original grows — 43 bytes
  while the original is under 128, 44 under 16 384, 45 under 2 097 152, and 46 from
  there up to the default 16 MiB input ceiling, which is where the ladder ends unless
  `--max-input-bytes` raises it: 46 up to 268 435 455 bytes, and 47 from 2^28. The
  field can occupy ten bytes, but the tenth needs a declared length of 2^63, and no
  input to this binary produces one: the flag, like the engine's `max_input_bytes`,
  stops at 47, because the parser refuses anything past `u32::MAX`.
  An embedder who builds a header through `Header::new` instead passes that length
  directly and can write any width up to 52, which `expand` refuses at the length
  field. Subtracting the input size from
  the archive size measures it — 43, 44, 45, 46 and 46 for originals of 127, 128,
  2 097 151, 2 097 152 and 16 777 216 bytes. The magic is a necessary condition for the
  hazard, not a sufficient one, and the check is over-inclusive in that direction on
  purpose.
- A pass the engine rejects **leaves any other readable file alone**, byte for byte, and
  reports that on standard error instead. "Readable" is load-bearing: a file the slot
  check cannot open at all — no read permission, an unsearchable parent — is equally
  untouched, but there is no `left ... untouched` report and no passthrough either --
  stderr names the path the failing step was given and the platform's own error instead,
  and stdout is empty -- because the check fails before the payload is written and the
  command exits `2`. A `chmod 000` slot on a rejected input was measured printing `the
  input was rejected (...) and not passed through: inspecting the archive path ...:
  Permission denied (os error 13)` with 0 bytes on stdout; the rule is the one in the
  bullet beginning "If the path cannot even be read". A file whose opening bytes are not
  the magic, or that is too short to carry it, is not tokfold's to delete: `compress
  --archive notes.md` on a rejected input does not touch `notes.md`, as long as its
  first four bytes are not `TKFD` — which is a condition on the bytes and not on the
  extension, since nothing here reads the name. No stale document survives that
  restraint, because `expand` fails closed with exit `3` on anything that is not an
  archive. A FIFO, a socket or a device is left alone without even being opened — stderr
  says it is not a regular file, not that it is not an archive, since nothing read it:
  it cannot hold bytes a later `expand` would read back, and opening a FIFO would block
  until a writer appeared. A directory is the one exception — it is handed to the open
  on purpose, so the command exits `2` with the platform's own diagnostic rather than
  reporting nothing to clear at a path that plainly is not empty. Which call fails is
  the platform's, and so is how much the message says: on Unix the open succeeds and
  the read fails with `Is a directory` (`os error 21` where this was measured, macOS);
  on Windows the open itself is refused, because `File::open` passes no
  `FILE_FLAG_BACKUP_SEMANTICS` — the flag `CreateFileW` needs before it will return a
  directory handle — so there the exception buys an access denial that names nothing
  about the path being a directory.
- Both the overwrite and the deletion follow symlinks to the **target**, because a
  successful pass replaces the file behind the link and it is the target that would go
  stale.
  A rejected pass therefore clears the archive behind the link and leaves the link
  itself (every link of a chain survives; the warning names the file that went, as
  the one the typed link *resolves to*); it re-checks that the file it is about to unlink is still the one it
  inspected, and refuses rather than deletes if something swapped it in between.
  That narrows the window, it does not close it: the check and the unlink are two
  steps. An
  inspection that *fails* names both spellings, for the same reason the removal names
  the target: the `stat` after the resolution, the open and the read of the magic are
  each handed the resolved file, so the error reads `inspecting the archive path
  <typed>, which resolves to <target>` and the platform's diagnostic belongs to the
  target — a link aimed at a `chmod 000` file reports "Permission denied" for a file
  whose own mode is `lrwxr-xr-x`, and one aimed at a directory reports "Is a
  directory" for a path that is a symlink. A caller who typed a path that resolves to
  itself sees the one spelling it always showed.
- If the path cannot even be read, or the deletion itself fails, nothing is emitted
  and the command exits `2` — the same rule as a failed archive write. The context
  then reads `the input was rejected (…) and not passed through`; `… and passing it
  through failed` is kept for a failed write to stdout, which may have emitted part
  of the input first.
- On macOS a `/dev/fd/N`, `/dev/stdin`, `/dev/stdout` or `/dev/stderr` spelling names
  a descriptor, not a file, so there is nothing to unlink (measured on macOS only;
  where the spelling resolves to the file behind it, that file is cleared like any
  other). A rejected pass inspects what is behind it without removing anything, and
  reads it at offset `0` without moving the offset the caller shares with it. It first
  asks whether the archive write could reach the file: a file behind a read-only
  descriptor (`--archive /dev/stdin < a.tkfd`) cannot be written by a successful pass
  either, so no archive of this run's would have stood there, and whatever it holds is
  left as it is, reported on stderr as not openable for writing, and the input is
  passed through. Behind a descriptor the write reaches, a file shorter than the magic
  — the one `--archive /dev/fd/3 3>fresh.tkfd` has just emptied included — or one that
  is readable and does not open with the magic is left as it is, reported as not a
  tokfold archive, and the input is passed through. A file that does carry the magic
  is refused with exit `2` and no output, and stderr gives the reason the check
  actually reached: the path names a descriptor rather than a file, so there is no
  name to unlink and the archive cannot be removed. That it would otherwise survive
  and still verify is why refusing is the right answer, not what was checked.
  A write-only descriptor (`3>>log`) on a file of four bytes or more cannot be read to
  find out, and exits `2` too, whatever the file holds. A pipe, socket or device is
  not read at all, and stderr says it is not a regular file; a directory exits `2` with
  the platform's own diagnostic, which is why the rejected pass hands one to the open
  at all. What kind of file stands behind the spelling is asked through an
  open of it, which on macOS duplicates the descriptor and cannot block, rather than
  through `stat`: while another process `stat`s its own descriptor of the same number,
  macOS was measured answering a `stat` of `/dev/fd/3` with that process's file type or
  with `Bad file descriptor`, which had made a stale archive look like "not a regular
  file" and be left in place. Under the same conditions a write open of the spelling
  was measured failing with `Is a directory` for a regular file, so that one answer is
  asked again, up to 64 times, before it is believed: no descriptor open for writing
  is a directory.
- **The rejected pass is not contained by the successful one.** It is tempting to
  reason that deleting is safe because a successful pass would have overwritten the
  same path anyway. That is not true, because the two use different system calls with
  different requirements. Overwriting an existing file needs write permission on
  *the file*, even where a rename would not; deleting needs write permission on *the directory*. So a `chmod 444`
  archive in a writable directory survives every successful pass with exit `2` and is
  deleted by the first rejected one at exit `0` — and, the mirror case, an archive in
  a read-only directory is rewritten in place by a successful pass while a rejected
  one cannot unlink it and exits `2` with the archive intact. The path itself is read the same way
  by both: `--archive a.tkfd/` names no file either pass can reach, so a successful
  pass is refused and a rejected one deletes nothing. The deletion is still the right
  default — an archive that outlives its run is a *silent* wrong answer, two clean
  exits and a different document, where this is a loud one that names the file on
  standard error — but if you keep an archive you cannot afford to lose, keep it
  somewhere `--archive` does not point.
- **The archive is written beside its destination and renamed into place.** A write
  that fails partway — a full volume, an `RLIMIT_FSIZE` — or a process killed during it
  leaves the previous run's archive byte for byte, and leaves no partial archive at a
  path that had none. A failed write removes its temporary file. A killed process
  cannot: it can leave `.tokfold-<16 hex digits>.tmp` in the archive's directory, which
  holds the input's bytes and is as sensitive as the archive. tokfold never cleans up
  one left by an earlier run; delete it by hand. What follows from replacing the file
  rather than rewriting it:
  - the old and the new archive are on disk together until the rename, so an overwrite
    needs room for both;
  - the mode is kept, and on Unix the owner and group, but not access control lists or
    extended attributes;
  - another hard link to the old archive keeps the old bytes.
- **Some existing files are still rewritten in place**, and there an interrupted write
  loses what the file held. That is a file you can write but not replace, or not with
  the same owner, group and mode — one in a directory you cannot write to, one that
  belongs to another user — and a file named by a `/dev/fd/N` spelling. tokfold does
  not say which way it wrote. `expand` fails closed on the remains (exit `3`, never a
  best-effort document), so this costs availability rather than correctness.
- **The deletion removes a name, not the file.** A rejected pass unlinks the path it
  was given. A stale archive with a second hard link elsewhere survives under that
  other name and still verifies, and so does one a successful pass replaced, so do not
  keep hard links to an `--archive` slot.
- **A successful pass writes only to a regular file.** `--archive /dev/null`,
  `--archive >(gzip > a.gz)` and a named FIFO are refused with exit `2` and nothing
  on standard output — the FIFO would otherwise block until something reads it.
  Write the archive to a file and pipe it from there.

Because both outcomes are destructive to that path, `--archive` may not name the same
file as `--input`. tokfold refuses such an invocation with exit `2` before reading or
writing anything — which is before it can know whether the pass would succeed, so an
input that would be rejected and left untouched (one that does not open with the
archive magic) is refused too, where `0.0.1` passed it through with exit `0`. The
refusal is a rule about the two paths, not a prediction of the outcome, and its
message says only that. It is given where neither outcome could have touched the file:
on macOS a non-empty input reached through a **read-write** `/dev/fd/N` or
`/dev/stdin` spelling (`3<>`, `0<>`) is refused by a successful pass, because opening
it does not empty it, and left by a rejected one, which will not unlink a path naming
a descriptor. It is given over a read-only (`chmod 444`) input as well, which `0.0.1`
neither overwrote (it stopped at "Permission denied") nor deleted (it passed the input
through at exit `0`, having no clearing step) — but in this binary only the successful
pass is barred there. The rejected pass would reach it: `fs::remove_file` needs write
permission on the directory and ignores the file's own mode, so with the magic at its
head a read-only input named as its own archive is exactly what the refusal saves,
which is the asymmetry set out under "The rejected pass is not contained by the
successful one". A read-only spelling of the same file is not compared at all:
`--input /dev/stdin --archive /dev/stdin < log.json` draws no same-file refusal. That
is the rule stated in the sentence "a spelling that operation cannot open is not
compared", not an exception to it. What happens afterwards depends on the input, and
only one of the two outcomes reaches the archive at all: an input the engine accepts
is read and then fails at the archive write with the platform's `Permission denied`
and exit `2`, while one it rejects is passed through at exit `0`, reporting
`no recovery archive written` and never attempting the write. The two are compared by
the identity the operating system gives the files (device and inode on Unix), so a
symlink, a relative spelling and a second hard link to the same file are all caught:
`--input ./log.json --archive log.json` is refused, and so is `--archive` naming a
hard link to the input. Where no such identity is available the comparison falls back
to the two paths with symlinks and relative spellings resolved, which still catches
the spellings but no longer catches a hard link. On Unix, an input redirected onto
standard input is compared the same way, by the identity of the file behind the
descriptor, so `tokfold compress --archive log.json < log.json` is refused too;
elsewhere standard input has neither an identity nor a path to compare, so a redirect
is not refused, any more than a pipe is. What the guard cannot see is a pipe:
`cat log.json | tokfold compress --archive log.json` carries the bytes of `log.json`
and no file to compare, so it is not refused — a successful pass then replaces
`log.json` with its archive, which `tokfold expand` turns back into the document, and
a rejected one leaves it untouched unless it opens with the archive magic, in which
case it *deletes* it. Name the input with `--input` or redirect it; do not pipe it to
the path it lives at.

Standard output is guarded the same way on Unix: `tokfold compress --archive
a.tkfd >> a.tkfd` (or `> a.tkfd`) is refused with exit `2` before tokfold reads or
writes anything, because a successful pass would write the archive and the rendering
into one file (on macOS, through a `/dev/stdout` or `/dev/fd/N` spelling of a
non-empty file, it would refuse instead, and is refused all the same) and a rejected one would delete the file its own passthrough is being
appended to whenever that file opens with the archive magic. A rejected input over a
file without the magic would only have been appended, and is refused all the same:
the check runs before tokfold knows which outcome it will have. Elsewhere that redirect is not refused. A `>` redirect is truncated by
the shell before tokfold starts, so the refusal cannot bring back what `>` removed;
it saves a `>>` or `1<>` target, and it stops the run before it can do more.

The identities are those of the files behind the descriptors, so a `/dev/stdin`,
`/dev/stdout` or `/dev/fd/N` spelling of a redirected descriptor is the same file as
the redirect: `--input /dev/stdin --archive log.json < log.json` and `--archive
/dev/stdout >> a.tkfd` are refused like their plain spellings. Standard error
redirected into the archive path is not compared. Only regular files are compared,
because only a regular file can be destroyed: `--input /dev/null --archive
/dev/null` names one device twice and is not refused, a standard input opened
write-only on the archive (`0>> a.tkfd`) fails as the unreadable input it is, and a
standard output opened read-only fails at its first write. For the same reason each
side is asked the way its own operation reaches it — the input by a read, the archive
by a write — and on macOS, where opening a `/dev` spelling duplicates the descriptor
behind it, a spelling that operation cannot open is not compared: `--archive
/dev/stdin` over a read-only standard input passes a rejected input through, and
`--input /dev/stdin` over a write-only one fails as an unreadable input.

`compress`, `expand`, `stats` and `mcp` also refuse, on Unix and with exit `2`, a
standard output redirected into their own input — `tokfold compress -i log.json >> log.json`, `tokfold expand <
a.tkfd >> a.tkfd`, `tokfold stats < notes.txt >> notes.txt`, and `tokfold mcp <
requests >> requests`, which
would otherwise read its own replies back as requests and answer them without end.
The check runs before anything is read, so it is given even where the run would have
written nothing: `tokfold expand < bad.tkfd >> bad.tkfd` over a corrupt archive exits
`2` with this refusal where `0.0.1` exited `3` with the decoding error, and `tokfold
stats < notes.txt >> notes.txt` over non-JSON is refused where `0.0.1` failed to
compute stats (exit `2` both times). The same `>` caveat applies: `tokfold compress -i log.json > log.json` has lost
`log.json` before tokfold runs, and the refusal only keeps a rejected empty input
from also deleting the archive at `--archive`.
`tokfold report run.log >> run.log` is refused by the same comparison, also on Unix and
with exit `2`; after `tokfold report run.log > run.log` the log is empty all the same.
`tokfold bench` compares each file it is about to read, with `--payloads` too, so
`tokfold bench session.jsonl >> session.jsonl` and `tokfold bench sessions/ >>
sessions/a.jsonl` are refused, and so is `tokfold bench sessions/ > sessions/new.jsonl`,
which leaves the empty file the shell made. A file `bench` does not read is not refused,
even inside the tree: `tokfold bench sessions/ > sessions/report.txt` works.

## Licence

Dual-licensed under either of MIT ([LICENSE-MIT](https://github.com/IvanBBaev/tokfold/blob/main/LICENSE-MIT)) or Apache
License 2.0 ([LICENSE-APACHE](https://github.com/IvanBBaev/tokfold/blob/main/LICENSE-APACHE)) at your option. The two files
are symlinks here to the workspace root, and `cargo package` resolves them: the
tarball it builds carries their texts as regular files beside this README, byte-identical
to the root copies (`cargo package --list -p tokfold-cli`, then `tar tvzf` the
`.crate`). Nothing has published that tarball: crates.io is still on hold.

Minimum supported Rust version: 1.85 (edition 2024).
