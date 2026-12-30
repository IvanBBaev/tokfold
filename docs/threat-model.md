# Threat model

This document describes the threats tokfold faces in each of the nine ways it can
be deployed, and names the code that answers each one. Where nothing answers a
threat, it says so. Its claims were read back against the **working tree**, not
against a commit, and **not all on the same day** — a measurement here carries its
own date, and an undated sentence was read back whenever it was last touched. The
claims measured against a *built binary* are the exception: each of those names the
commit whose bytes it was measured on, because a binary's SHA-1 rots on a commit the
working tree cannot name — see *Where this document can go stale*. The tree is not
clean: at the most recent read-back (2026-10-10) it held uncommitted changes on top
of `main` at `c6f800e`, and `git diff --shortstat` reported 16 files changed. Both of
those move with every commit, so re-derive them (`git log -1 --format=%h`, `git diff
--shortstat`) rather than trusting the two values here. This
document is tracked — `df6a0fc` added it, and that same commit carried a
sentence calling it untracked, false the moment it landed — but no gate leg checks it
against the code, so a sentence here can describe code that `main` does not contain. It is not an audit: the
`tokfold-mcp` crate in particular is declared **EXPERIMENTAL, unhardened and
unaudited** (`crates/tokfold-mcp/src/lib.rs`, `EXPERIMENTAL_NOTICE`), and nothing
here changes that status.

This document describes `0.0.2`, the version in this repository, not `0.0.1`, which is
what npm installs (checked 2026-12-24), and five things added after `0.0.2` was prepared:
`tokfold report` (`44c32dd`), `hook --dry-run` (`7ad4ed6`), and `tokfold inspect`,
`tokfold doctor` and `tokfold verify` (under *Unreleased* in the changelog). The published `0.0.1` platform
binaries (registry `gitHead` `81c7681`; `git diff 81c7681 87fb332 -- crates` is empty)
predate the archive-path protections described under *Archive path handling*:
`clear_stale_archive`, `ensure_archive_is_not_the_input`,
`ensure_output_is_not_the_input` and `identity_of` do not exist in
`git show 81c7681:crates/tokfold-cli/src/main.rs`. Measured with the published
`tokfold-darwin-arm64` binary (`bin/tokfold` SHA-1 `8e2ed283…`): a rejected pass left
an earlier archive at the `--archive` path in place, and
`tokfold compress --input r.json --archive r.json` exited `0` and replaced `r.json`
with its archive.

For what tokfold does and does not do with the data it handles — network, files,
environment, telemetry — see [`privacy.md`](privacy.md). For how to report a
vulnerability, see [`SECURITY.md`](../SECURITY.md).

## What tokfold is, in one paragraph

tokfold takes a document (JSON or JSON Lines today; anything it cannot parse is passed
through)
and produces two things: a **rendering** — a shorter text meant to be read by a
language model — and an optional **recovery archive** — a header followed by the
original bytes verbatim, from which the original is reconstructed exactly. The
rendering is what enters the model's context. The archive is what lets a person
or a tool get back what was really there.

## Deployment modes and trust boundaries

### 1. Library (`tokfold-core`)

- **Shape.** An embedder calls `Compressor::compress` / `Compressor::decompress`
  (re-exported from `crates/tokfold-core/src/lib.rs`) on byte slices it already
  holds.
- **I/O.** None. Core has no file, socket, process or environment access in its
  non-test sources, and no error variant wraps `std::io::Error`
  (`crates/tokfold-core/src/error.rs`, module docs).
- **Trust boundary.** Everything core is handed is untrusted input. That covers the
  document on compress and the archive on decompress. Core trusts the `Config` it is
  built with, and the embedder chooses it.
- **Who writes the input.** The embedder, usually by forwarding tool output. That
  output can contain text written by anyone the tool read from.

### 2. CLI (`tokfold compress | expand | stats`)

- **Shape.** One process per invocation (`crates/tokfold-cli/src/main.rs`). It reads
  one input from `--input` or standard input, writes one payload to standard output,
  and writes diagnostics to standard error. `compress` can also write an archive to
  the path given by `--archive`.
- **Trust boundary.** The invoking user is trusted: they choose the paths and the
  flags. The input's *content* is not trusted.
- **Who writes the input.** Whatever the user redirects in, which is typically tool
  output.
- **A transcript (`expand --rendering --tool-use-id`).** The input can be a Claude Code
  transcript instead (`crates/tokfold-cli/src/transcript.rs`). It is read a line at a
  time, each line parsed by `tokfold_mcp::json::parse` (at most 128 levels deep and a
  bounded number of values), and one `tool_result` block's rendering is decoded as
  `expand --rendering` decodes it. The transcript's content is not trusted: it holds
  tool output and anything else the session took in. A line that does not parse is
  skipped unless it holds the id as typed, which refuses the run; copies of the result
  that differ, a result with no rendering and a result with several and no `--block`
  are refused too, exit `2`, so that nothing is printed that the command had to guess. What it prints is what
  the transcript says the model was sent, decoded: anyone who can write the transcript
  decides that output, and it is no evidence of what the tool returned.

### 3. MCP stdio server (`tokfold mcp`)

- **Shape.** A long-lived process speaking line-framed JSON-RPC on standard input and
  output (`crates/tokfold-mcp/src/stdio.rs`, `serve_stdio`). It exposes three tools:
  `tokfold_compress`, `tokfold_decompress` and `tokfold_estimate`
  (`crates/tokfold-mcp/src/tools.rs`). Nothing a request carries outlives it. The
  `Server` struct (`crates/tokfold-mcp/src/server.rs`) holds three fields, and only
  two are written while requests are handled: the handshake flag and the negotiated
  protocol revision, both set in `initialize` and nowhere else. The third,
  `max_message_bytes`, is a limit fixed at construction through
  `Server::with_max_message_bytes` — the only assignment to it — so no request moves
  it. It is not inert either: it is the bound every answer is rendered against —
  `handle_batch` and `render` in the same file, and the panic-rescue frame in
  `crates/tokfold-mcp/src/stdio.rs` through `Server::max_message_bytes` — so it is
  what decides whether a reply is refused, and one of the readings under *MCP
  transport and protocol* turns on its value: the `-32602` for an oversized reply. The oversized *request* named in that same bullet
  does not, because the read side holds the incoming line to the `MAX_LINE_BYTES`
  constant in `stdio.rs`, which is this field's default rather than this field — so
  an embedder that raises the field moves one direction only. The server has no
  persistence and opens no connections. Until 2026-10-14 this bullet called the first
  two "the only state it keeps across requests" while citing a struct with three
  fields.
- **Trust boundary.** Every byte on standard input is untrusted. The MCP client (the
  agent host) writes it. The tool arguments inside it are chosen by the model, which
  may be steered by content it has read.
- **What reaches the model.** Nothing directly: the server answers the client, and
  the client decides what enters the prompt. A `tokfold_compress` reply carries the
  rendering twice, as `content` text and as `structuredContent.rendering`. When there
  is an archive, it also carries `structuredContent.archive`, the archive in base64,
  which holds the original bytes. So by default the full original goes back to the
  client beside the rendering (measured 2026-10-10 against a release build of commit
  `166873f` (`cargo build --release -p tokfold-cli`, SHA-1 `834c01f2…`) with `{"a":1}`:
  the reply's `structuredContent` held `compressed`, `stats`, `rendering` and
  `archive`, the `rendering` was the `⟦tkfd:v1:raw⟧` marker plus the input and equal to
  `content[0].text`, and the base64 `archive` decoded to 50 bytes opening `TKFD` and
  ending in `{"a":1}`). Since the sentinel became `#tkfd1 <tag>` (in `0.0.2`), a
  passthrough rendering is the input itself with no marker; the archive is unchanged.
- **Not implemented here.** The *proxy* shape — an upstream connection, a
  content-addressed archive store and a `retrieve` tool — is out of scope by design
  and needs a threat model of its own before any of it is written
  (`crates/tokfold-mcp/src/lib.rs`, module docs). This document does not cover it.

### 4. Claude Code hook (`tokfold hook`)

- **Shape.** One process per tool call, started by Claude Code as a `PostToolUse`
  hook (`crates/tokfold-cli/src/hook.rs`). It reads the whole hook event from
  standard input (`read_to_end`, with no size bound of its own), parses it with the
  MCP crate's JSON parser, and, when `tool_response` is a string, or an array with a text
  block, that the engine
  compresses to a cheaper non-passthrough rendering — shorter in bytes under the
  default `--tokenizer heuristic`, strictly fewer tokens under `cl100k` or `o200k` —
  writes one JSON line with the result as `updatedToolOutput`, that text replaced by its
  rendering. Each text block of an array is judged alone, and the line repeats the blocks
  left alone, images included, from the parsed event. Otherwise, and always under
  `--dry-run`, it writes no reply. Once its arguments parse it exits `0` in every case but a signal
  death: a read error, a parse failure, a write error, an exact tokenizer this build
  lacks (no `tiktoken` feature) and a panic (caught by `catch_unwind` in `run`) all end
  with no reply on standard output, or with a truncated one when the write failed
  part-way (a panic still prints Rust's default panic message on standard error). A
  command line clap refuses exits `2` with a usage message, before the event is read. It writes no
  archive.
- **`--log PATH`.** Off unless the flag is in the installed command. Each run then
  appends one JSON line to `PATH` after the reply (`append_log` in `hook.rs`): the event's
  `tool_name`, an outcome code and counts — never `tool_response`, the rendering or any
  other text from the event. It is the only text from the event that reaches disk, and
  it is written as a JSON string. A path that does not resolve to a regular file, or
  to nothing, is skipped before the open, so a reader-less FIFO does not hang the hook
  and, under Claude Code, whose stdout is a pipe, `/dev/stdout` does not put a line into
  the reply; the opened file is checked again. The log is never compared with the
  hook's own streams. Run by hand with stdout redirected to a regular file,
  `--log /dev/stdout` appends the line after the reply, and `--log ev.json < ev.json`
  appends it to the event file.
  A FIFO swapped in between the check and the open blocks the hook: not closed, the
  same window `bench` documents. A new file is created `0600` on Unix; an existing
  file's mode and owner are left alone, and a symlink is followed. Every failure is
  silent and leaves the reply and the exit code as they were.
- **`--dry-run`.** The hook judges the event as it does without the flag and writes no
  reply (`deliver` in `hook.rs`), so its `--log` line is all the run leaves. Where a
  reply was due the line says `would_replace`; the other outcomes are the same as
  without the flag. It is a usage error without `--log`, exit `2`. A log that cannot be
  written is still silent, so such a run leaves nothing at all.
- **Trust boundary.** Claude Code writes the event and is trusted for its envelope;
  the `tool_response` text inside it is tool output, so A1 applies to it as it does to
  any input.
- **Work and memory.** A server decides how many blocks a result has. The engine is
  handed at most `MAX_JUDGED_BYTES` (16 MiB, its own limit for one input) of text per
  event across all blocks, one text at a time; a block that does not fit is left alone.
  The number of blocks has no limit but the parser's `json::MAX_NODES`. Measured on
  2026-12-23 (release build, macOS arm64): a million 8-byte blocks took 3.4 s and
  355 MiB, one 16.5 MB text 1.5 s and 214 MiB. What `read_to_end` and the parsed event
  hold is bounded only by what Claude Code sends, and a reply writes out every block
  again, so a result with large images costs their size once more.
- **What reaches the model.** Under `--dry-run`, the original. Otherwise the
  rendering, in place of the text it stands for: the
  rendering's meaning (*Semantic integrity of the rendering*) is the asset at stake.
  Nothing in this process keeps the original, so the model cannot recover it through
  tokfold.

### 5. Transcript benchmark (`tokfold bench`)

- **Shape.** One process per invocation (`crates/tokfold-cli/src/bench.rs`). It takes
  one `PATH`, a directory of Claude Code transcripts or one transcript, and reads every
  regular `*.jsonl` file under it line by line, read-only, each up to the length it had
  when it was opened. It writes no file and opens no network connection, and reads
  standard input only if `PATH` names it (`/dev/stdin`). It compresses each tool result in memory, prices those of the main
  chain and not those of subagents (sidechain records), and prints one report: counts, token sums, ratios and shares beside the tokenizer and
  profile they were measured with, and the name of each tool with a main-chain result and of
  each MCP server cut from those names. It keeps no
  result, no message and no path after the line is counted, and prints none of them.
  `--since` and `--project` compare each record's `timestamp` and `cwd` with the flag and
  decide what is counted, nothing else (`crates/tokfold-cli/src/bench/select.rs`): a
  transcript can date or place a record anywhere, which moves it into or out of the
  report and no further. The report prints the `--project` directory back, escaped in the
  text form like a tool name; it prints no `cwd` from a transcript.
  With `--payloads` (`crates/tokfold-cli/src/bench/payloads.rs`) `PATH` holds saved tool
  results instead: every regular `*.json` file under it is read whole, up to the same
  length, and measured as one result. That report has no price, no tool and no server,
  and prints no text from the files and no file name.
- **Renderings in the input.** A text that opens as a rendering is handed to the rendering
  decoder under its default limits, so transcript content (A1) reaches that decoder here
  without an `expand` by the user. `bench` adds no limit of its own. A text the decoder
  refuses, for its form, its rebuilt size or its depth, is judged like any other text
  (`a_rendering_over_the_limits_of_decode_is_refused`). One it reads is counted as already
  replaced, and that says only that the text decodes: a tool can return such a text
  itself, and `bench` then counts its result as found and does not compress it. The
  decoded JSON is counted and dropped, and none of it is printed.
- **Trust boundary.** The invoking user is trusted for `PATH`. The transcripts'
  *content* is not: it is tool output and conversation (A1), and a tool name is text a
  transcript supplies, so the text report escapes it and the server name cut from it
  (`escape_debug`) before either reaches a terminal, and cuts each after 120
  characters, since every row is padded to the widest (`label`;
  `a_long_name_is_cut_in_the_tables`). The JSON form escapes it as any JSON string.
- **What it walks.** Directories are listed; symbolic links and special files inside
  the tree are counted as skipped and never opened, and a file is checked again after
  its open, so a FIFO named `*.jsonl`, or `*.json` under `--payloads`, does not block the walk. A root that is neither a
  directory nor a regular file is refused before it is opened. One window is left: a
  regular file replaced by a FIFO between the type check and the open blocks that open.
  The rustdoc of `bench.rs` names it; nothing closes it. On Unix a standard output
  redirected into a file the walk found, `PATH` itself or one inside the tree, is refused
  before any file is read, exit `2`, by the comparison `compress` makes
  (`bench_refuses_a_standard_output_it_would_read` and
  `bench_refuses_a_standard_output_inside_the_tree`). With `>>` that leaves the file as it
  was; with `>` the shell emptied it before tokfold started. A file in the tree that the
  walk does not take is not compared.
- **What it decides.** Nothing. The replacement rule it counts is `hook`'s default
  byte rule, the do-no-harm gate prices with the heuristic whichever `--tokenizer` is
  named, and the encoders, the gate and the archive format are those of every other
  subcommand.

### 6. Log report (`tokfold report`)

- **Shape.** One process per invocation (`crates/tokfold-cli/src/report.rs`). It takes
  one `LOG`, meant to be a file `tokfold hook --log` wrote, reads it line by line, read-only, up to
  the length it had when it was opened, and prints one report: counts, sums and names.
  It writes no file and opens no network connection, and reads standard input only if
  `LOG` names it (`/dev/stdin`).
- **Trust boundary.** The invoking user is trusted for `LOG`. The names in it are not: a
  tool name is text from the hook's event, and nothing checks that the hook wrote the
  file, so an outcome or a key can be any text. The text report escapes and cuts each
  name with the function `bench` uses (`label`;
  `a_name_is_escaped_and_cut_in_the_tables_and_whole_in_json`). The JSON form prints
  names whole, as JSON strings: control characters below U+0020 are escaped, while DEL,
  U+009B and U+202E were measured to come out as they are (2026-12-26, debug build,
  macOS), so a name there can still carry characters a terminal acts on.
- **What it opens.** A `LOG` that does not resolve to a regular file is refused before
  it is opened, exit `2`, so a FIFO does not block it
  (`a_fifo_is_refused_without_being_opened`); a symlink is followed, and the file is
  checked again after its open. The window `bench` has is here too: a regular file
  replaced by a FIFO between the check and the open blocks that open. The rustdoc of
  `report.rs` names it; nothing closes it. On Unix a `LOG` that is the
  regular file standard output is redirected to is refused before it is read, exit `2`,
  by the comparison `compress` makes (`stdout_is_the_input` in
  `crates/tokfold-cli/src/main.rs`;
  `standard_output_redirected_into_the_log_is_refused`). With `>>` that leaves the log as
  it was; with `>` the shell emptied it before tokfold started.
- **What it decides.** Nothing. It compresses nothing and prices nothing: its numbers
  are the ones in the log, and a log someone else can write reports what they wrote.

### 7. Archive inspection (`tokfold inspect`)

- **Shape.** One process per invocation (`crates/tokfold-cli/src/inspect.rs`). It takes
  one `ARCHIVE`, reads its length and its header, never a payload byte and never more
  than 52 bytes, and prints one report: the header's fields in hexadecimal with their
  values, the faults found and the message `expand` gives. It writes no file and opens no
  network connection, and reads standard input only if `ARCHIVE` names it (`/dev/stdin`).
- **Trust boundary.** The invoking user is trusted for `ARCHIVE`; its bytes are not. The
  framing is read by `Header::decode` in `crates/tokfold-core/src/format.rs`, the reader
  `expand` uses, and every other byte inspect looks at is read through `get`, so a
  hostile header is answered with a fault and not a panic. No byte of it is printed but
  in hexadecimal or as a number, so it carries no text to a terminal.
- **What it opens.** As `report` opens its `LOG`: a path that does not resolve to a
  regular file is refused before it is opened, exit `2`
  (`a_path_that_is_not_a_regular_file_is_refused`), a symlink is followed, the opened
  file is checked again, and the window between the check and the open is the one
  `report` has. On Unix an `ARCHIVE` that is the regular file standard output is
  redirected to is refused before it is read, exit `2`, through `stdout_is_the_input`
  (`standard_output_redirected_into_the_archive_is_refused`), so `>>` does not append
  the report to the archive; with `>` the shell emptied it before tokfold started.
- **What it decides.** Whether `expand` would refuse the archive before it reaches the
  checksum, and nothing else. It checks no checksum, so it cannot tell a damaged payload
  from a good one, and a fault-free report is not a promise that `expand` succeeds. The
  checksum has no key, so neither command can tell an archive rewritten with a
  recomputed checksum from one `compress` wrote (*Integrity of reconstruction*). The
  order of its checks after the framing is written in `inspect.rs` from
  `Compressor::decompress`. Three tests in `crates/tokfold-cli/tests/inspect.rs` pin it
  to that function: `every_cut_and_every_header_byte_agrees_with_the_reader` on every cut
  of one archive and on six values of each of its 43 header bytes,
  `every_combination_of_faults_after_the_framing_agrees_with_the_reader` on the sixteen
  combinations of the four faults after the framing, and
  `a_wide_length_field_agrees_with_the_reader` on eight headers with a wide length field,
  whole and cut at every shorter length from 10 bytes up to 59. That is on those fixtures, not on
  every possible header.

### 8. Installation check (`tokfold doctor`)

- **Shape.** One process per invocation (`crates/tokfold-cli/src/doctor.rs`). It reads
  no standard input, writes no file, runs no other program and opens no network
  connection, and prints one report of lines marked `ok`, `problem` or `note`. It exits
  `0` whatever it found.
- **What it opens.** The Claude Code settings file — `~/.claude/settings.json`, from
  `HOME`, unless `--settings` names another — read-only, only when it resolves to a
  regular file of at most 1 MiB, and read to that length; anything else is reported and
  not opened, so a FIFO does not block it. The first executable `tokfold` on `PATH`, a
  program path an installed hook names, and its own executable, read-only and only when
  their lengths are equal, to compare bytes. A log path that resolves to a regular file,
  for appending without create or truncate, closed with nothing written. Each is checked
  to be a regular file before the open and again after it; a file replaced by a FIFO in
  between blocks that open, the window `bench` documents, not closed. On Unix a
  standard output that is the settings file is refused before it is read, exit `2`.
- **What it runs.** Nothing. The version of a `tokfold` on `PATH` that is not this build
  is not learnt, because learning it means executing a program doctor cannot vouch for;
  the report names the command that prints it. No first-party process spawn is added,
  so the *Confidentiality* row on network connections still holds of the non-test
  sources.
- **Trust boundary.** The invoking user is trusted for `--settings`, `--log`, `HOME` and
  `PATH`. The settings file holds other settings, other hooks' commands and environment
  values that may be secrets, and a doctor report is text a user pastes into an issue,
  so doctor prints only what concerns `tokfold hook`: event, matcher, program path and the flags this build parses.
  Environment assignments in a command are counted and never printed, a command doctor
  cannot split as a shell would is counted and not printed, and a refused command line
  is reported by clap's fixed description of the error kind, not by its words
  (`other_settings_env_values_and_secrets_are_never_printed`). Matchers, event names and
  paths are printed with control and text-reordering characters escaped and cut after
  1 024 characters (`a_matcher_is_printed_escaped`), because a settings file named with
  `--settings` can come from a cloned project (A1).
- **What it decides.** Nothing. A hook command is parsed with this build's own argument
  parser and no hook runs. What the log check shows is bounded: an append-open by
  doctor's process at one moment, not the hook's; a missing log is not created, so
  whether the hook can create it is not checked.

### 9. Rendering check (`tokfold verify`)

- **Shape.** One process per invocation (`crates/tokfold-cli/src/verify.rs`). It takes an
  `ORIGINAL` and a `RENDERING`, reads each whole through `read_source`, the reader of
  `--input`, decodes the rendering as `expand --rendering` does, compares the JSON it
  describes with the original by `tokfold_core::value_tree_eq`, and prints one line. It
  writes no file and opens no network connection, and reads standard input only if a
  path names it (`/dev/stdin`). Exit `0` equal, `4` different, `2` or `3` when there is
  no answer.
- **Trust boundary.** The invoking user is trusted for both paths. Neither file's content
  is: the rendering is decoded under the decoder's limits, the defaults unless
  `--max-input-bytes` or `--max-depth` sets another, and the comparison is
  iterative and linear, with no recursion to overflow (module docs of
  `tokfold_core::value_tree`; linear from the code, not measured). No text from either
  file reaches standard output; a decoding error on standard error is the one `expand
  --rendering` prints.
- **What it opens.** The two paths, read-only, a symlink followed, a directory refused; a
  FIFO or a pipe is read to its end, as `--input` is, so a FIFO with no writer blocks it.
  On Unix two paths to one file by `input_identity` are read once, and a standard output
  that is either file is refused before either is read, exit `2`, by `stdout_is_the_input`
  (`standard_output_redirected_into_either_file_is_refused` in
  `crates/tokfold-cli/tests/verify.rs`).
- **What it decides.** Only whether the values agree. It is a check of the rendering's
  reversibility and not a security control: a rendering anyone edited into another
  well-formed one that decodes to the original's values is reported equal, and nothing
  says who wrote either file or what a model reads in the rendering.

## Assets

| Asset | Why it matters |
|---|---|
| **The original bytes** | Tool output, logs and transcripts routinely contain secrets and personal data. tokfold sees all of it. |
| **The archive** | It holds the original bytes verbatim — not encrypted, not encoded, not obfuscated (`tokfold compress --help`, `--archive`). It is exactly as sensitive as the input. |
| **The rendering's meaning** | The model acts on the rendering. A rendering that reads differently from the original misleads the agent, even if the archive is intact. |
| **Availability of the host** | tokfold runs inside, or next to, an agent. A crash, a hang or a runaway allocation takes the agent's tool path down with it. |
| **Files at the `--archive` path** | `compress` overwrites that path, and can delete it (see *Archive path handling*). |
| **The file standard output is redirected to** | All ten subcommands write there: `expand` the original bytes verbatim (with `--rendering`, the JSON the rendering describes, which is not the original bytes: see `crates/tokfold-cli/README.md`; with `--tool-use-id` as well, the JSON described by the rendering in one tool result of a transcript), `compress` the rendering, `mcp` its JSON-RPC replies, `hook` one JSON line carrying the rendering of the tool result it replaced (or nothing, when it leaves the result alone or runs under `--dry-run`), and `stats` a report whose eight lines carry six numbers and a name-with-id for the encoder and the tokenizer (`format_stats` in `crates/tokfold-cli/src/main.rs`) and, with `--tokenizer cl100k|o200k`, four more carrying three numbers and the exact tokenizer's name-with-id (`format_exact_counts`); or with `--json` one line holding the same numbers plus the minimum-saving bar and the fidelity (`format_stats_json`, the MCP `stats` object, followed by the four exact counts under `--tokenizer cl100k|o200k`); with `--explain` a `min saving:` row and one row per encoder the profile offered, each an encoder's name-with-id, a fixed verdict word and at most two numbers (`format_candidates`), or under `--json` the same as a `candidates` array (`candidate_value`) — with `verify`, one of the two of the ten that put nothing from the input there; `bench` counts, token sums, ratios and shares beside their tokenizer and profile (and with `--base-price` the amounts that price makes of the bill and the savings, with the price itself), in aligned text or with `--json` in one line (`Report` in `crates/tokfold-cli/src/bench.rs`), whose only text from its input is the name of each tool it measured and the MCP server name cut from each `mcp__` one, both escaped in the text form (with `--payloads` it prints no text from its input), and which with `--project` prints back the directory the caller typed, escaped in the text form too; and `report` counts and sums (`Tally` in `crates/tokfold-cli/src/report.rs`), whose only text from its input is the tool names, the server names cut from them, the outcomes and the keys it does not know, escaped in the text form; `inspect` the header of an archive in hexadecimal and numbers with fixed text around them (`Inspection` in `crates/tokfold-cli/src/inspect.rs`), among them the checksum, which is a SHA-256 of the original input; `doctor` its findings (`Report` in `crates/tokfold-cli/src/doctor.rs`), whose only text from the settings file is the event, matcher, program path and parsed flags of each `tokfold hook` command, escaped, beside the paths it checked; and `verify` one line, one of six fixed sentences around the two paths as typed (`run` in `crates/tokfold-cli/src/verify.rs`). `--help` and `--version` land there too, through clap's printer or `write_stdout` depending on the stream (`parse_failure` in the same file). The CLI does not name that file and does not set its mode (see *Archive path handling*). Until 2026-10-14 this row named three of the four subcommands, omitting the only one whose output is content-free. |

## Attacker capabilities considered

- **A1 — hostile document content.** The attacker controls some or all of the text
  that tokfold compresses. For example, they wrote a web page, a log line or an
  issue body that a tool later returned. This is the common case in every mode.
- **A2 — a compression-aware attacker.** A1, plus knowledge of how tokfold renders.
  The attacker shapes content so that it reads differently once folded.
- **A3 — a hostile or confused MCP client.** The attacker controls the bytes on the
  server's standard input: framing, sizes, batch shape and tool arguments. That
  includes a model that has been steered into calling a tool with chosen arguments,
  such as a forged archive.
- **A4 — a hostile archive.** The attacker supplies an archive to `expand` or to
  `tokfold_decompress`. The archive may be corrupted, truncated, or deliberately
  forged with a recomputed checksum.
- **A5 — a compromised dependency.** Code that arrives through the dependency graph.
- **A6 — another local user on the same machine.** The attacker has an account on the
  host and no more: they read, and where the mode allows it write, the files whose
  permissions let them, but they do not run code as tokfold's user. This is the
  shared-machine case that *The archive leaks through file permissions* and *Archive
  path handling* reason about.

Out of scope: an attacker who already runs code as the same user as tokfold. They
can read the input without tokfold's help, which is the reason that case is excluded
and A6 is not — a different local user has no such shortcut, so what tokfold leaves
readable beside the input is a question about tokfold. Until 2026-10-15 this list
stopped at A5 and this note covered only the same-user attacker, while the two
sections named in A6 reasoned about "any local user" and "a shared machine" — a
capability no entry on the list named, under a *Confidentiality* heading that
labelled its rows A1 and A5.

## Threats and mitigations

Each entry names the code that holds the line. "Open" means that nothing in the
code holds it today.

### Availability (A1, A3, A4)

| Threat | Mitigation in code |
|---|---|
| Oversized input to the engine | Core refuses input over `max_input_bytes`, which defaults to 16 MiB (`DEFAULT_MAX_INPUT_BYTES` in `crates/tokfold-core/src/compressor.rs`). `compress`, `stats`, `expand --rendering` and `verify` take `--max-input-bytes`, which sets it from 1 to `u32::MAX` bytes. The invoking user chooses the flags (see *Deployment modes*); `hook`, `bench` and `mcp`, where the input comes from a tool or a client, take no such flag and keep the default. The CLI then passes the input through unchanged and exits `0` **unless something on the `--archive` path stops it first**. Measured with a 17,825,802-byte input and no `--archive`: exit `0`, the input echoed byte for byte, and on standard error "tokfold: passing input through uncompressed: input 17825802 bytes exceeds limit 16777216". With `--archive` the passthrough can fail instead, and then nothing reaches standard output at all. Three measured with that same 17,825,802-byte input (2026-10-03, macOS): a directory at `--archive` is fatal (exit `2`, 0 bytes on standard output, "the input was rejected (...) and not passed through: inspecting the archive path adir: Is a directory (os error 21)"), a stale archive the process cannot unlink is fatal (`--archive` naming a `TKFD` file in a mode-`555` directory: exit `2`, 0 bytes on standard output, "the input was rejected (...) and not passed through: removing stale archive ...: Permission denied (os error 13)"), and an archive aimed at its own input is refused before the read (exit `2`, 0 bytes on standard output, the input left at its full size). The *shape* of all three — exit `2`, nothing on standard output, and the failing step named in the message — is pinned by a test: `a_directory_at_the_archive_path_of_a_rejected_pass_costs_the_passthrough`, `a_stale_archive_whose_removal_fails_is_named_and_left_intact` and `the_guard_stops_a_rejected_pass_from_deleting_its_own_input`, all in `crates/tokfold-cli/tests/cli.rs`. None of those three pins the case measured here, though: each drives a small invalid-JSON input, so what rejects the document in the test is the parse and not the 16 MiB ceiling, and the oversized reading above rests on the measurement alone. The clearing needs the *directory* writable, which a successful pass does not — see *Archive path handling*. **On the MCP path the input is not passed through, and the ceiling is usually not what the client is told about.** Measured against a release build of commit `166873f` (`cargo build --release -p tokfold-cli`, SHA-1 `834c01f2…`) with a single JSON string argument: `tokfold_compress` is refused with `-32602` and "the reply exceeds the 33554432 byte frame limit" at **both** 16 777 217 bytes (over the engine ceiling) and 16 777 100 bytes (under it), because a passthrough reply carries the text twice — `content[0].text` and `structuredContent` — so the 32 MiB frame limit is reached before the 16 MiB engine ceiling can be reported, and a client never learns which of the two stopped it. Only `tokfold_estimate`, whose reply stays small, surfaces the ceiling: at 16 777 217 bytes it answered `isError: false` with the text "not compressed: input 16777217 bytes exceeds limit 16777216" — a refusal reported as a *successful* result — and at 16 777 100 bytes it answered with an ordinary estimate. |
| A small input that renders into a huge header | E5 declines an array when the paths of its header exceed its source bytes (`path_bytes` in `crates/tokfold-core/src/encoder/e5_grid.rs`; the `a_long_flattened_key_over_many_leaves_is_declined` test). E5 is not in `0.0.1`. |
| Keys chosen to collide in a hash table | The maps the encoders and the rendering decoder key by input text are `BTreeMap`s, so there is no hash to aim at (`e5_grid.rs`, `e3_refs.rs`, `decode.rs`; E2's shape table too). Held by the type, with no test on time. |
| Deep nesting in the engine | Core's parser refuses nesting past `max_depth`, which defaults to 512 (`DEFAULT_MAX_DEPTH` in `compressor.rs`; the check is in `open_container` in `crates/tokfold-core/src/tape.rs`). `compress`, `stats`, `expand --rendering` and `verify` take `--max-depth`, from 1 to `u32::MAX`. The limit bounds work, not the call stack: the parser and the rendering decoder keep an explicit stack, and E5's key flattening, which recurses, stops at `MAX_FLATTEN_LEVEL` (3) whatever the limit. 200 000 nested arrays compress, are measured and decode at the highest limit on a debug build (`the_highest_depth_limit_does_not_overflow_the_stack` in `crates/tokfold-cli/tests/limits.rs`). |
| Oversized MCP frame | Messages over `MAX_MESSAGE_BYTES` (32 MiB) are refused and skipped, and the stream resynchronises on the next newline (`read_line` and `skip_to_newline` in `stdio.rs`). Reading goes through `take`, so an unterminated line cannot grow the buffer without bound. The same constant bounds every reply (`render_bounded` in `crates/tokfold-mcp/src/jsonrpc.rs`, applied by `Server::handle_line`), and has done since commit `36b771e`. Both directions compare the message without its newline. |
| A small frame that parses into a huge tree | The MCP JSON parser caps materialised values at `json::MAX_NODES` (`MAX_MESSAGE_BYTES / 8`) and nesting at `json::MAX_DEPTH` (128) (`crates/tokfold-mcp/src/json.rs`). The frame limit alone does not bound memory, and `MAX_MESSAGE_BYTES`'s rustdoc says so. |
| A panic takes down the server | Every inbound line runs inside `catch_unwind` (`handle` in `stdio.rs`) and a panic becomes an `INTERNAL_ERROR` reply addressed to the recovered id. Unwinding stays enabled for this: `panic = "abort"` is deliberately not set (workspace `Cargo.toml`, profile comment). An allocation failure aborts rather than unwinds, so it bypasses the bulkhead; that is why `MAX_NODES` exists. |
| Panics in the first place | Workspace lints: `unsafe_code = "forbid"`; clippy `unwrap_used`, `expect_used` and `panic` are `deny`, and `indexing_slicing` is `warn` (workspace `Cargo.toml`, `[workspace.lints]`). Each crate root also carries `#![forbid(unsafe_code)]`. |
| Regex denial of service | The `never_compress` table matches case-folded literal substrings, with no regex (`crates/tokfold-core/src/never_compress.rs`, module docs). No regex engine is in the default graph. Two arrive with the optional `tiktoken` feature of `tokfold-core` (off by default and not enabled in the release build), both through `tiktoken-rs`: `fancy-regex` and `regex` (`cargo tree --workspace --all-features -i regex`). With it, a long run of one kind of character would cost quadratic time or panic `fancy-regex`, so the exact counters cut a run after 1 024 characters (`run_limit` in `crates/tokfold-core/src/estimator.rs`; `a_long_run_is_counted_in_parts_without_a_panic`). |
| Invalid UTF-8 or malformed JSON on the MCP stream | Both are answered with `PARSE_ERROR` and the session continues (`serve` in `stdio.rs`; the `malformed_input_is_answered_and_the_session_continues` and `invalid_utf8_is_answered_and_the_session_continues` tests). |
| One large answer costs a batch its other answers | Once an answer does not fit, `BatchFrame` in `server.rs` keeps room for a refusal of every later member (the `a_batch_answers_every_member_by_id_once_the_refusals_fit` test). `0.0.1` keeps none, and the whole batch can become one id-less error. |
| Two peers answering each other's errors without end | A message with a `result` or an `error` and no `method` is a JSON-RPC response and is dropped, whatever its id (`is_response` in `jsonrpc.rs`, applied by `handle_message` in `server.rs`; the `responses_are_never_answered` test). `0.0.1` answers one that carries an id with `-32600`. |
| A misspelt or invented tool argument is silently ignored | Each tool refuses a key its schema does not declare with a tool error, `invalid_arguments`, naming at most `MAX_ECHO_BYTES` of it (`refuse_unknown` in `tools.rs`; the `an_argument_the_schema_does_not_declare_is_refused_by_name` test). `0.0.1` ignores the key. |
| A client that stops reading | **Open.** Nothing in the code holds this one: the serve loop never reads while it writes, and that is recorded as a documented precondition rather than fixed (see *Known limitations*). The server waits without using CPU or more memory, and the only session it stalls is that client's own. Until 2026-10-14 this row carried the cross-reference alone, with no **Open**, so the legend above read it as a mitigation in code. |

The CLI reads its whole input into memory before the engine's size ceiling applies
(`read_source` in `main.rs` uses `fs::read` or `read_to_end`), except a transcript
`expand --tool-use-id` reads: that is read a line at a time, so it holds the line being
read and its parse, the first copy of the result found and, once the transcript is read,
the JSON its rendering decodes to; the ceiling and `--max-depth` bound that decode and
not the transcript, whose longest line is held whole. The ceiling, 16 MiB
unless `--max-input-bytes` sets another, therefore bounds what the engine compresses,
not what the CLI reads — and not what
it expands: `decompress` applies no size ceiling, so `expand` reads and decodes an
archive of any size, holding the archive and the decoded copy in memory together.
`expand --rendering` is bounded on its output instead: the rendering decoder refuses
rebuilt JSON past the input ceiling plus 2 bytes as it is built, and preallocates
nothing from a count the rendering states, so a row count or a constant column cannot
make it allocate without bound (`Out::raw` and the module docs in
`crates/tokfold-core/src/decode.rs`). It still reads the whole rendering first. `verify`
reads both of its files whole the same way and decodes the rendering under the same
bound; its comparison adds no limit and needs none, being iterative and linear, and for a
JSON Lines original it holds one more copy of that original, as the array of its
records. The CLI's input
is chosen by the trusted invoking user, so this is recorded here rather than treated
as a threat.

### Integrity of reconstruction (A4)

| Threat | Mitigation in code |
|---|---|
| A corrupted or truncated archive decodes to wrong bytes | The header carries SHA-256 of the *original*, and it is verified against the reconstructed bytes before anything is returned. Bad magic, an unknown version, a set reserved bit, a malformed varint and a checksum mismatch each fail closed (`crates/tokfold-core/src/format.rs`, module docs). `tokfold expand` exits `3` on an unrecoverable archive (`tokfold --help`). Measured through `tokfold_decompress` with the archive's last byte changed: `isError: true` and `"code":"checksum_mismatch"`. |
| A **forged** archive | **Not mitigated, by design.** The checksum is unkeyed and travels inside the archive it covers, so anyone who can modify an archive can recompute it. It detects corruption, not tampering (`format.rs`, module docs). An archive is only as trustworthy as the place it was stored. In particular, an archive that passed through the model's context (for example as an argument the model supplies to `tokfold_decompress`) can be substituted, and it will decode "successfully" to whatever the forger chose. |

### Semantic integrity of the rendering (A1, A2)

This is the threat reversibility does not answer.

**The model acts on the compressed view.** Reversibility — an archive that restores
the original exactly — protects **auditability**: afterwards, a person or a tool can
compare what the model was shown with what was really there. It does not protect
**decision integrity**. Whatever the model did with the rendering, it did before
anyone decompressed anything. If a rendering reads differently from its source,
whether through a defect or because an attacker shaped the input, the agent may act
on the difference, and a perfect archive does not undo that action.

What the code does, and does not do, about it:

- **`never_compress` is a fidelity safeguard. It is not a security control and not an
  injection filter.** It names case-folded literal substrings of the output an agent
  most needs to read back accurately — among them compiler errors, `EACCES`, `denied`,
  certificate failures, panic and stack-trace markers, and `warning:`. Two things about
  that are narrower than they sound. The unit protected on a hit is the JSON string
  lexeme that contains the substring, not the line: E1 copies that one lexeme
  byte-for-byte and minifies everything around it, so a sibling lexeme on the same
  source line still has its escapes canonicalized (`never_compress.rs`, "What v0.0.2
  actually implements"; pinned by
  `a_protected_lexeme_keeps_its_escapes_while_its_neighbour_loses_theirs`). And the HTTP
  literals are reason phrases rather than codes, so `500 Internal Server Error` is
  matched while a bare `500` is not, and neither is `HTTP/1.1 500 Oops` (the
  `http-status` rows of the table, pinned by
  `http_rules_are_reason_phrases_and_never_bare_codes`). Two encoders consult the
  table: minify (E1) and, after `0.0.1`, the `Aggressive` profile's value dictionary
  (E3, `refs`), which never moves a protected value lexeme into its legend and leaves
  it verbatim at its own position. The tabular encoders (E2 and the E5 grid) never
  read it. E3's body is an E5 rendering, so the gaps below for E5 hold for it too, or,
  when no array fits a grid, minified JSON that copies every lexeme as written. A phrase spelled with
  `\u` escapes misses the match. Nothing about it inspects, blocks or neutralises
  hostile content, and it must not be relied on to.
- **Known fidelity gaps an A2 attacker could aim at** (all recorded, all
  owner-gated, none fixed):
  - E2 hoists an array's dominant key set into the table header once. A protected
    string among those keys is therefore written once rather than per row
    (`never_compress.rs`, "What v0.0.2 actually implements").
  - E5 (grid, after `0.0.1`) goes further: it writes the union of the elements'
    keys once, a flattened sub-object's key once as a path segment, and a column
    whose value is the same in every plain row once, as `path=<cell>`. A protected
    key or constant value there is written once rather than per row (same section).
- **No injection defence.** tokfold is not a prompt-injection filter and does not
  claim to reduce injection risk (`SECURITY.md`). Hostile text in the input reaches
  the rendering, and therefore the model, like any other text.

### Confidentiality (A1, A5, A6)

| Threat | Mitigation in code |
|---|---|
| A dependency opens a network connection | **Partly.** `deny.toml` bans a fixed list of *named crates* — HTTP, RPC and WebSocket stacks, socket wrappers and DNS resolvers — from the whole workspace graph, evaluated with `all-features = true`, and denies tokio's `net` feature. CI runs `cargo deny --locked check` on every push to `main` and every pull request (the `deny` job in `.github/workflows/ci.yml`). Only crates.io is an allowed source. Read "socket primitives" as that list and not as the capability: `deny.toml`'s own comment exempts `libc` and `nix` deliberately, as the substrate of ordinary non-network crates, and `libc 0.2.186` is in the default graph through `sha2 → cpufeatures`. The raw socket syscalls are therefore reachable from the graph, and this gate does not see them; what answers that is the *First-party code opens a network connection* row and `nm -u` on the binary. |
| First-party code opens a network connection | **Held by review, not by the build.** `std::net` is part of the standard library and cannot be banned (`deny.toml`, header comment; `crates/tokfold-mcp/src/lib.rs`, module docs). No `std::net`, `TcpStream`, `UdpSocket` or process spawn exists in the non-test sources today; the test sources do spawn (`/bin/sh`, `sh`, `mkfifo`, the binary under test and — through `std::env::current_exe()` — two further copies of the suite binary, all in `crates/tokfold-cli/tests/cli.rs`, and in `report.rs`, `doctor.rs`, `expand_transcript.rs`, `hook_dry_run.rs`, `inspect.rs`, `json_keys.rs`, `limits.rs` and `verify.rs` beside it the binary under test and, in the first two, `mkfifo`; the two bare names are resolved through `PATH`) and are not compiled into a released binary. A macOS arm64 release build of commit `166873f` (`cargo build --release -p tokfold-cli`, SHA-1 `834c01f2…`, default features — that package selection is the one `release.yml` ships. The package selection is *not* what moves the hash, though: `cargo build --release --workspace` with default features is byte-identical to that `-p tokfold-cli` build, `834c01f2…` at 1 261 712 bytes (measured 2026-10-10). The feature set moves it, and `--all-features` moves two features at once — core's `tiktoken` and its unimplemented `hf` — so `--workspace --all-features` gives `ca2cfc4a…` while `tiktoken` alone gives `a65170a2…`, the same 1 263 392 bytes as each other and different bytes. It is not the shipped *build*: `release.yml` adds `--target aarch64-apple-darwin --locked` and the `strip`/`crt-static` `--config` pair, which on that commit give `2a17afd0…` at 1 002 896 bytes. Every symbol count in this row is identical across that axis — 2 645 total, 83 undefined, 440 `tokfold` names unstripped and 83 / 82 / 0 stripped, with or without `--target`) imports no `socket`, `connect`, `bind`, `listen`, `getaddrinfo`, `sendto`, `fork`, `execv` or `posix_spawn` symbol; so does the published `tokfold-darwin-arm64` `0.0.1` binary (`bin/tokfold` SHA-1 `8e2ed283…`). The measurement is `nm -u <binary>` filtered for those names **as whole symbols, with `execv` and `posix_spawn` matched by prefix** (`grep -E '^_?(socket|connect|getaddrinfo|sendto|bind|listen|fork)(\$.*)?$|^_(execv|posix_spawn)'`, which is empty for both). The prefix is load-bearing rather than cosmetic: a binary that really does spawn imports `_execvp` and `_posix_spawnp`, and imports neither `_execv` nor `_posix_spawn` at all, so anchoring on the whole names alone sees one of the eleven process-spawn symbols this workspace's own `cli` integration-test binary imports — `_fork`, missing `_execvp`, `_posix_spawnp`, three `_posix_spawn_file_actions_*` and five `_posix_spawnattr_*` — where the spelling above sees all eleven (measured 2026-10-14, macOS Darwin 27.0.0 arm64; locate that binary with `cargo test -p tokfold-cli --test cli --no-run --message-format=json` and read the `executable` field, because a `target/debug/deps/cli-*` glob also matches stale builds). Filtering for the nine names as bare substrings is *not* empty either, because `bind` matches dyld's own `dyld_stub_binder`, so an unanchored re-run contradicts this row's "imports no `bind`" claim without finding anything a caller could use. Against unfiltered lists of 83 and 76 undefined symbols respectively, so the filter had something to reject. **Of the two binaries this row's symbol counts come from, only the published one is stripped** — not because a local build cannot be, but because nothing in the repository strips one by default: the workspace `Cargo.toml` declares no `[profile.release]` table, and `release.yml` passes `--config 'profile.release.strip="symbols"'` as a one-off so that a developer's build keeps its backtrace symbols. `nm` lists 77 symbols for the published binary — 76 undefined, 1 defined, none naming `tokfold` — against 2,645 for the commit-`166873f` build, of which 2,562 are defined and 440 are mangled Rust names containing `tokfold`. For the published binary this measurement therefore says what it *imports* and not what it contains; for the commit-`166873f` build that limit is the measurement's, not the binary's. Stripping moves the undefined count too, so 83 against 76 spans two variables at once: the same commit built with that override lists 82 undefined symbols, the one it drops being `__tlv_bootstrap`. The other four platform binaries were not measured. |
| The archive leaks through file permissions | **Held on Unix for a file tokfold creates** (`0600`); an existing file keeps its mode, and Windows is not covered. See *Archive path handling*. |
| Diagnostics leak content | Read this per crate and then per binary, because the two differ. **Crates:** `tokfold-core` writes to neither stream; `tokfold-mcp` writes nothing to standard error and to standard output only the protocol replies of `serve_stdio`. The derivation is `grep -rn 'eprint!\|eprintln!\|stderr()\|io::stderr\|Stderr' crates/tokfold-mcp/src`, which matches nothing; the same pattern plus `print!\|println!\|stdout()` matches nothing in `crates/tokfold-core/src`. Grepping the bare word `stderr` in `crates/tokfold-mcp/src` instead is *not* empty — it finds two module-doc lines, in `lib.rs` and `stdio.rs`, one of which states the rule that diagnostics belong on stderr; in `crates/tokfold-core/src` even the bare word matches nothing (measured 2026-10-03). Name the directory: this sentence read as a claim about `crates/tokfold-core/src`, the one it was written next to, where the count is zero. So match the macros and the handle, not the word. **The `tokfold` binary running `mcp`** does write one line to standard error, but the CLI does it, not the crate: `cmd_mcp` in `crates/tokfold-cli/src/main.rs` prints `EXPERIMENTAL_NOTICE` — a constant in `crates/tokfold-mcp/src/lib.rs` — before the loop starts. Measured with the input closed: standard error held exactly that one line and nothing else, so no content passes through it. The CLI's own diagnostics go to standard error through one function (`warn` in `main.rs`) and do quote paths and sizes. Some MCP error messages echo client-supplied text back to that same client, such as `unknown tool: <name>` in `tools.rs`. |

### Archive path handling (CLI)

The only file the CLI *writes* by name, besides the `hook --log` path that
`append_log` in `hook.rs` only appends to (§4), is the `--archive` path, through
`write_file` in `main.rs`. It deletes only a stale archive at that same path, through
`clear_stale_archive`. Both resolve a symlink at that path and act on its target, so
"that same path" names the file the path resolves to and not always the file you
typed: through a chain `l1 -> l2 -> real` it is `real` that is written or removed,
and both links survive. That is a claim about both operations, and until 2026-10-10
only the removing half was held, by
`a_symlink_chain_at_the_archive_path_names_the_file_it_resolves_to`. The writing half
is pinned by
`a_successful_pass_writes_through_a_symlink_chain_and_keeps_both_links`, which drives
the chain twice — once with a file already at the end of it, and once with nothing
there, where the file is born at the end of the chain — and reads the original back
through `expand`. `write_file` resolves the link by asking `fs::metadata`, which
follows symlinks, so a link aimed at something that is not a regular file is refused
exactly as its target would be: exit `2`, nothing on standard output, and the refusal
names the path the caller typed, because that is the path `metadata` was asked about
and no write ever happened
(`a_symlink_aimed_at_a_fifo_is_refused_by_the_write_path`). The guards around both are
documented in `crates/tokfold-cli/README.md` and in the rustdoc of the functions named
here.

It is not the only file the CLI *opens* by name. The `--input` path is opened
read-only, through `fs::read` in `read_source`, by each of the three subcommands that
take the flag — `compress`, `expand` and `stats`, while `mcp` takes no arguments — and
a symlink there is followed exactly as one at the archive path is. `expand
--tool-use-id` opens it read-only too, through `File::open` in `open` in
`crates/tokfold-cli/src/transcript.rs`, and reads it a line at a time, a regular file
up to the length it had when it was opened. `report` opens its
`LOG` read-only and follows a symlink there too (`read_log` in
`crates/tokfold-cli/src/report.rs`), `inspect` opens its `ARCHIVE` the same way
(`read_head` in `crates/tokfold-cli/src/inspect.rs`), and `verify` opens its `ORIGINAL`
and `RENDERING` the way `--input` is opened (`read_source`, from `run` in
`crates/tokfold-cli/src/verify.rs`). `bench` opens
files it was not given by name: every regular `*.jsonl` file under its `PATH`, or
with `--payloads` every regular `*.json` file,
read-only, never a symlink or special file inside the tree (`collect` in
`crates/tokfold-cli/src/bench.rs`). Until 2026-10-14
the sentence this section opens with said "opens by name", and that wording was itself
a fix: it replaced "the only file the CLI writes", which the redirected standard output
falsifies and which the paragraph below answers. The input read falsifies the
replacement instead, and nothing in that edit looked at it. Measured against a release
build of commit `181ec00` (`cargo build --release -p tokfold-cli`, SHA-1 `637795cf…`,
macOS Darwin 27.0.0 arm64, rustc 1.97.0): `compress --input missing.json` exits `2` with
"reading input file missing.json: No such file or directory (os error 2)", `expand` and
`stats` name the same step for their own missing paths, an input at mode `000` exits
`2` with "Permission denied (os error 13)", and `--input link` with `link -> real`
compresses the bytes of `real`. The same-file guards reach that path a second way, by
`stat` rather than by name, opening it only for a `/dev/fd` spelling of a regular file
(`input_identity` and `reached_identity` in `main.rs`).

It is not the only file the CLI *writes*. Every command writes to standard output
(`hook` only when it replies or prints its settings), and
a redirect puts that on disk: the CLI then writes a file it never names, through a
descriptor it inherits, and it neither creates the file, nor chooses its mode, nor can
refuse the write. `expand` puts the original bytes there verbatim (with `--rendering`,
the input's values verbatim in rebuilt JSON), so that file is as
sensitive as the archive — measured on macOS arm64 against `cargo build --release`, a
1,551-byte input round-tripped through `compress --archive a.tkfd` and `expand >
restored.json` left `restored.json` equal to the input byte for byte, at `0644` under
umask `022`. Its mode is the shell's: under `022`, `077` and `000` it came out `0644`,
`0600` and `0666`. The `0600` tokfold asks for on a new archive does not reach this file:
the shell creates it, and nothing in tokfold could set its mode. `ensure_output_is_not_the_input` refuses a run whose standard output is
the file it reads, first thing in all four commands (`cmd_compress`, `cmd_expand`,
`cmd_stats`, `cmd_mcp`) and Unix-only like the other descriptor guards; its rustdoc
states what the refusal saves. With `>>` the input survives (measured: exit `2`, the
1,551 bytes intact); with `>` the shell emptied the file before tokfold started
(measured: exit `2`, 0 bytes), so there the refusal saves the rest of the run and not
the bytes — including a `compress --archive` that would otherwise read the emptied
input as a rejected document and clear the stale archive beside it.

- A rejected pass deletes a previous archive at the path only if that path is a
  regular file that opens with the `TKFD` magic. This keeps a stale archive from
  verifying against a new document. Foreign files are left alone.
- "Not a regular file" is a category, and its members do not behave alike on a
  rejected pass. A FIFO is left where it is and the passthrough still runs: exit `0`,
  the input echoed, "tokfold: left <path> untouched: it is not a regular file". A
  **directory** is fatal: exit `2`, nothing on standard output, "inspecting the
  archive path <path>: Is a directory (os error 21)" on macOS — the clearing lets a directory
  through to the magic probe on purpose (the check it delegates to,
  `inspect_archive_slot`, settles "not a regular file" on `!meta.is_file() &&
  !meta.is_dir()`), and on Unix `File::open` succeeds on a directory and the read of it
  fails. On Windows the open itself fails, since `File::open` passes no
  `FILE_FLAG_BACKUP_SEMANTICS`, so the message there is an access denial that names
  nothing about the path being a directory. The
  `is_file() || is_dir()` spelling is `write_file`'s and governs the successful pass
  below, not the clearing. On a *successful* pass both are fatal, with
  different messages: a FIFO is refused before the write ("refusing to write the
  archive to <path>: it is not a regular file"), a directory reaches the write and
  reports the platform error ("writing archive to <path>: Is a directory"). All four
  measured 2026-10-03 against the macOS arm64 release build the *First-party code
  opens a network connection* row fingerprints (commit `166873f`, `cargo build
  --release -p tokfold-cli`, SHA-1 `834c01f2…`), and pinned in
  `crates/tokfold-cli/tests/cli.rs` by
  `a_fifo_at_the_archive_path_neither_hangs_nor_is_removed` (both FIFO legs),
  `a_directory_at_the_archive_path_of_a_successful_pass_reports_the_platform_error`
  and `a_directory_at_the_archive_path_of_a_rejected_pass_costs_the_passthrough`.
  Two of the four were unpinned when this bullet first named two tests as covering all
  of them: no test drove a directory on a rejected pass at all, and the FIFO test
  asserted a message only on its winning leg — the "left <path> untouched" wording was
  held for `/dev/fd/3` and `/dev/null`, never for a FIFO.
- The CLI refuses to use the same regular file for the input and the archive, or for
  the output and the input (`ensure_archive_is_not_the_input` and
  `ensure_output_is_not_the_input`). On Unix these guards compare device and inode
  numbers. `report`, `inspect`, `bench` and `verify` ask the same of standard output and
  the files they read.
  Off Unix `identity_of` returns `None`, so **the guards that ask a
  descriptor — standard input or standard output against the archive, standard
  output against the input — do not apply on Windows**. What remains there is the
  `--input`/`--archive` pair, which `is_same_file` compares by `fs::canonicalize`
  (read from the source; not measured on Windows).
- **A new archive is readable by its owner only, on Unix.** `write_file` asks for mode
  `0600`, which the umask can only narrow, because the archive holds the input verbatim
  and the input may be a file only its owner can read. An existing file keeps its own
  mode: a pre-existing `0666` file stays `0666` under umask `077`, and an archive an
  earlier release wrote at `0644` stays `0644` until its mode is changed or it is
  removed. Both halves are pinned in `crates/tokfold-cli/tests/cli.rs` by
  `a_new_archive_is_its_owners_alone_and_an_existing_one_keeps_its_mode`, which drives
  each pass under `sh -c 'umask N; …'` because std cannot set a umask. On Windows
  nothing is set, and a new file gets the access rules of its directory. `0.0.1`
  leaves the mode to the umask, so under `022` it writes an archive any local user can
  read.
- The archive is written to a temporary file in the same directory and renamed into
  place, so a write that fails or is killed leaves the earlier archive as it was
  (`a_failed_archive_write_leaves_the_earlier_archive_whole`,
  `a_process_killed_in_the_archive_write_leaves_the_earlier_archive_whole`). A killed
  process can leave the temporary file, `.tokfold-<16 hex digits>.tmp`, which holds the
  input verbatim; `create_new` makes it, so a file or link planted at that name is not
  written through. The write is **not** atomic where a rename cannot do it: an existing
  file whose directory refuses the rename, or whose owner, group or mode cannot be
  given to a new file, and a `/dev/fd/N` spelling. Those are rewritten in place, as
  every archive was before the rename was added, and an interrupted overwrite there can
  leave a truncated file where a good archive was. `expand` refuses a
  truncated archive rather than decoding it wrongly, and the offset it names is
  usually the first byte of the field that came up short — but not always, and not
  always where the cut fell either. Measured against a release build of commit
  `166873f` (`cargo build --release -p tokfold-cli`, SHA-1 `834c01f2…`) on a 1664-byte
  archive of a 1620-byte JSON original. The layout is the one
  `crates/tokfold-core/src/format.rs` owns as named `*_OFFSET` constants: the 4-byte
  magic at 0, `version` at 4, `encoder_id` at 5, the little-endian `tokenizer_id` at
  6–7, the little-endian `flags` at 8–9, the `original_len` ULEB128 at 10–11 (1620
  needs two bytes), the 32-byte SHA-256 at 12–43, and the 1620 verbatim payload bytes
  from 44. Truncating to every length from 1 to 1664 and running `expand` on each cut
  gives ten bands and no other answer:

  | cut to | exit | message | the field that is short |
  |---|---|---|---|
  | 0 | `3` | `the archive is empty (0 bytes)` | — (spell it `: > cut`; macOS `head -c 0` refuses) |
  | 1–3 | `3` | `not a recognized payload (bad magic)` | the magic itself |
  | 4 | `3` | `archive corrupted at byte 4` | `version` |
  | 5 | `3` | `archive corrupted at byte 5` | `encoder_id` |
  | 6–7 | `3` | `archive corrupted at byte 6` | `tokenizer_id` |
  | 8–9 | `3` | `archive corrupted at byte 8` | `flags` |
  | 10 | `3` | `archive corrupted at byte 10` | the varint, absent entirely |
  | 11 | `3` | `archive corrupted at byte 11` | its second byte, which the first asks for |
  | 12–43 | `3` | `archive corrupted at byte 12` | the checksum |
  | 44–1663 | `3` | `archive corrupted at byte 10` | no field — the payload is short |
  | 1664 | `0` | — | the original, byte for byte |

  So do not read the offset as "where the file ends" — but do not read it as
  independent of the cut either. It equals the cut at 4, 5, 6, 8, 10, 11 and 12 —
  at 4, 5, 6, 8, 10 and 12 because the cut fell on the first byte of the field that
  came up short, and at 11 because a varint missing its continuation byte is reported
  at that missing byte and not at the field's start. It lags the cut by exactly one
  byte at 7, 9 and 13, the second byte of `tokenizer_id`, of `flags` and of the
  checksum, because a multi-byte field is reported at its own first byte and not at
  the byte that is missing; inside a wider field that lag widens with it, so a cut to
  43 is reported at 12, thirty-one bytes behind. A cut below 4 names no offset at
  all: at 1 to 3 the magic is what fails, and 0 is refused as empty.
  `expand_offsets_equal_the_cut_only_where_a_field_opens` in
  `crates/tokfold-cli/tests/cli.rs` builds an archive of this shape and pins both
  sets, the checksum band's 12, the payload band's 10 and that silence below 4.

  The rule is the format's; the band boundaries in that table are this fixture's. They
  move with the width of the `original_len` varint, because every field after it moves.
  `expand_names_the_corrupt_offsets_the_readme_quotes` in
  `crates/tokfold-cli/tests/cli.rs` is the one-byte counterpart — a 13-byte original,
  so the checksum starts at 11 and the payload at 43 — and it pins a cut to 20 bytes
  at offset 11 where this fixture reports 12, and a cut to 43 at offset 10 where this
  fixture is still inside the checksum. Quote a band only together with the original's
  size.

  The last band is the one that differs in kind. There the whole frame reads and only
  the payload is short, so no digest is computed and the error is aimed at the
  `original_len` field at offset 10 — the field the payload disagrees with — for every
  one of the 1620 cuts inside the payload. That makes it the widest band by far —
  fifty times the next widest, the 32 cuts inside the checksum — so it is where an
  interrupted in-place write of a large archive lands; the header bands are reachable
  only by a write that died inside its first 44 bytes.

## Known limitations and open issues

These are known, measured and **not fixed**. Most are one of two things: a change of
behaviour on a binary already published, or a wire-contract question. No decision is
pending on any of them: each was settled by 2026-12-24 as its entry describes. Two are
neither: they are limitations of the runtime the npm launcher sits on, and both are in
*Process and platform*. A
signal Node cannot name arrives as the same `exit(0, null)` Node reports for a clean
exit, so the launcher has nothing to tell the two apart by; and the Node 18 hang
reproduces with a plain Node script starting `/bin/sleep` and no tokfold at all.
Whether either could be worked around was not measured. They are listed so that nobody
mistakes any of them for an undiscovered defect.

### MCP transport and protocol

- **The serve loop never reads while it writes.** It is one thread running
  read → handle → write → flush, so a client must drain standard output while it
  writes standard input. A client that pipelines a burst and only then reads will
  deadlock. Measured on macOS against `serve_stdio`, with 41-byte `ping` calls:
  2,195 pipelined calls completed and 2,200 deadlocked (`serve` rustdoc in
  `stdio.rs`). The crate docs treat this as a documented precondition rather than a live
  bug, on the grounds that mainstream MCP client SDKs read a stdio server's output on
  a separate task (`crates/tokfold-mcp/src/lib.rs`, "What the transport expects of a
  client"). It is kept on purpose: the server holds at most one unread answer beyond
  what the pipe takes, while an unbounded queue would let the peer grow its memory. Measured on
  2026-12-23 on macOS, with the binary alone and behind the npm launcher (Node 22): the
  blocked server used no CPU; a client that then read got every answer in order; closing
  stdout or killing the client ended the server within 0.1 s; and so did `SIGTERM`.
  Closing stdin alone does not end it until its output is read or closed. `SIGKILL` on
  the launcher leaves the binary blocked until the client closes that pipe or exits.
  Linux and Windows were not measured.
- **Batches are accepted, and `ping` is answered** (measured: a two-`ping` batch
  returned a two-member array). Both are deliberate in the code the revision does not
  ask for: `handle_batch` walks a top-level array, and `dispatch` answers
  `method::PING` with an empty result object, both in
  `crates/tokfold-mcp/src/server.rs`.
- **An oversized reply is refused with `-32602` ("invalid params")** even though the
  parameters were valid (`jsonrpc.rs`, "Why `INVALID_PARAMS`"). An oversized *request*
  is refused with `-32600` instead (`serve` in `stdio.rs`). Which code a "too large"
  refusal borrows is settled as these two: see *Limits* in `crates/tokfold-mcp/README.md`.
- **A refusal the parser produces carries no id, so that one call waits.**
  An id can be echoed only off a line that parsed: `read_id` in
  `crates/tokfold-mcp/src/jsonrpc.rs` takes an already-parsed value, and `recover_id` in
  `stdio.rs` — the one best-effort path, reached when handling a panic — re-parses the
  line, so neither can address a refusal the parser itself raised. Both `PARSE_ERROR`
  sites pass `None` for that reason: the parse failure in `handle_line` and the
  non-UTF-8 line in `serve`. Measured against `cargo build --release -p tokfold-cli` on
  macOS arm64 (commit `ae065a8`, SHA-1 `637795cf…`, rustc 1.97.0), with a narrow and
  plainly readable id in the text of every fixture: a `tools/list` carrying a duplicate
  key, a trailing comma, an unterminated string, a lone surrogate in an argument, a
  leading-zero number, and one with an invalid UTF-8 byte each came back `-32700` with
  no `id` member, while
  the same server echoed the id on the two faults that do parse — a response envelope
  answered `-32600`, and an unknown tool answered `-32602`. The absence rather than
  `"id":null` is deliberate: MCP admits only a string or a number as a `RequestId`, so a
  null id is not an address, and `properties.rs` pins the absence as what id-less means.
  A request whose id alone is too wide for an addressed refusal reaches the same outcome
  by the other route (`MAX_MESSAGE_BYTES` rustdoc in `crates/tokfold-mcp/src/lib.rs`).
- **A valid-JSON input that saves nothing is reported as compressed.**
  `tokfold_compress` on `{"a":1}` returned `"compressed": true` with encoder
  `passthrough` and, as its rendering, the input itself (in `0.0.1`, the input behind a
  `⟦tkfd:v1:raw⟧` marker line; both measured). Kept: `compressed` says that the engine took
  the input and an archive exists, and `stats.encoder` says whether anything was saved.
- **A client can show the model the archive.** Claude Code 2.1.357 hands the model
  `structuredContent` as JSON text in place of `content` (measured 2026-12-24): a
  318-byte text came back to the model as 938 characters, the base64 archive among them.
  Calling `tokfold_compress` there adds tokens; `tokfold hook` is the form that saves them.
- **No `outputSchema`** is declared for the tools, on purpose: it is optional in the
  specification, and a client that puts it before the model would pay for it in every
  session. **`serverInfo` is duplicated**:
  every result carries it in `_meta` (measured on the `ping` replies).
- **`initialize` never answers `params.protocolVersion` with `-32022`, and it does
  not answer a *supported modern* one with itself either.** It falls back to a
  supported legacy revision, as the older revisions specify. Saying only
  "unsupported" understates it: measured against a release build of commit `166873f`
  (`cargo build --release -p tokfold-cli`, SHA-1 `834c01f2…`), an `initialize` carrying
  `"protocolVersion":"2026-07-28"` — the
  revision this server lists **first** in the `supported` array of its own `-32022`
  errors, measured as `["2026-07-28", "2025-11-25", "2025-06-18", "2025-03-26",
  "2024-11-05"]` — was answered with `"protocolVersion":"2025-11-25"`. Adding a
  `_meta` declaration of `2026-07-28` to the same request did not change that
  answer, so no `initialize` reply ever names the revision the server advertises
  first. `LATEST_LEGACY_VERSION`'s rustdoc in `protocol.rs` says this is deliberate:
  naming the modern revision there would promise handshake semantics the server does
  not implement. What `params._meta` selects is the revision the *per-request*
  checks run under, and that check does fire — a `ping` declaring `1999-01-01` in
  `_meta` was answered `-32022` (measured). `initialize` is held to that check too, on
  purpose (rustdoc of `Server::initialize` in `server.rs`).

### Engine and output

- **F2 (moot since the sentinel change in `0.0.2`).** The do-no-harm gate prices a
  framed candidate against an *unframed* baseline: in `select` in
  `crates/tokfold-core/src/encoder/mod.rs` the two numbers handed to `clears_margin`
  are `estimate(&candidate)` — the rendering with its `#tkfd1 <tag>` line — and
  `est_before`, which is `estimate(input)`. While a passthrough rendering carried a
  `⟦tkfd:v1:raw⟧` line, that baseline was not what the fallback emitted. It is now: a
  passthrough rendering is the input itself, so the gate compares the two texts the
  model could actually be given. What remains is the estimator's own error against a
  real tokenizer, which no change to the frame addresses; `tokfold stats --tokenizer`
  and `tokfold hook --tokenizer` measure it.
- **F6.** E2 can hoist a `never_compress`-protected key, and the E5 grid a protected
  key or constant value (see *Semantic integrity*). Kept on purpose: the copies are
  byte-identical (`never_compress` module docs).
- **Forged archives** decode successfully (see *Integrity of reconstruction*).

### Process and platform

- **The descriptor-based same-file guards are Unix-only** (see *Archive path
  handling*).
- **An existing archive keeps its mode, and on Windows a new one gets the directory's
  access rules** (see *Archive path handling*).
- **The npm launcher cannot always reproduce a signal death.** Each item below is a
  separate measurement and carries the platform it was made on; none of them is
  known to hold on Windows, which was not measured.
  - A signal Node cannot name reaches the launcher as `exit(0, null)`, so the
    launcher exits `0` for a killed binary. `SIGEMT` on macOS; on Linux (aarch64,
    glibc 2.39, Node v22.23.2) every signal from 32 to 64. That pair is also what
    Node reports for a clean exit, so nothing distinguishes the two at the launcher:
    measured on macOS Darwin 27.0.0 arm64 with Node v22.23.2, `child_process.spawn`
    reports `[0, null]` for `/usr/bin/true`, `[0, null]` for a shell killed by
    `kill -EMT`, and `[null, "SIGTERM"]` for one killed by `kill -TERM`.
  - A signal Node *ignores* process-wide cannot be re-raised, so the launcher exits
    `128 + N` instead of dying. Node ignores `SIGPIPE` and `SIGXFSZ`; `SIGXFSZ` is
    reachable (a write past `ulimit -f`), `SIGPIPE` is not, because a Rust binary
    starts with it ignored.
  - A signal the *caller* has set to be ignored is not ignored through the launcher:
    Node replaces the inherited disposition with its own listener and starts the
    binary with every signal at its default. Measured on macOS; the published
    `0.0.1` launcher does the same.
  - Descriptors above 2 do not reach the binary on macOS (Node v22.23.2), so
    `--archive /dev/fd/3` fails with `Bad file descriptor`. On Linux (aarch64,
    glibc 2.39) the measurement was narrower: descriptors 3 and 4 were found closed,
    which is not the same claim as "only 0–2 reach it".

  All four are in the header comments of `npm/tokfold/bin/tokfold`. Three of them
  are also in `npm/tokfold/README.md` under *Exit codes*, at more length. The
  descriptor one is not an exit-code matter and is not in that section: it is under
  *The `--archive` path belongs to tokfold* there, which is also where the paths it
  affects are described.
- **The npm launcher can hang after the binary has exited, on Node 18 under macOS.**
  `npm/tokfold/bin/tokfold` labels this "Known issue, not fixed", so it belongs on
  this list. One measurement on macOS arm64 with Node v18.20.8 saw 32 of 300
  signal-killed runs leave the binary dead and the launcher waiting with nothing on
  stderr; a second attempt on the same machine and runtime reproduced none in 300,
  but under CPU load the launcher's own suite lost one to three of its 76 tests to a
  30-second bound in two of three runs, where Node 20 and 22 passed all 76. It
  reproduces with a plain Node script starting `/bin/sleep` and no tokfold at all.
  Node 18 is this package's `engines` floor, and the only Node 18 CI leg is Linux
  (`.github/workflows/ci.yml`), so CI cannot see it. The floor stays at 18: raising it
  would warn or stop every Node 18 user, Linux included, for a hang seen only on macOS
  after a signal death. Whether the published `0.0.1`
  launcher hangs too was not measured.

## Where this document can go stale

Every claim above about what the code *does* names the function, file or `--help` entry
that holds it, or a section of this document that does. Nine are anchored only through a
section rather than directly: the *Availability* row for a client that stops reading,
the *Confidentiality* row for file permissions, the *Assets* rows for files at the
`--archive` path and for the file standard output is redirected to, F6, E2 shape
interning, forged archives, the Unix-only same-file guards, and the mode of an existing
archive. `grep -nE '[Ss]ee \*' docs/threat-model.md` finds those nine, the
*Availability* row for oversized input, which carries direct anchors as well, and the
opening paragraph's pointer to this section, which anchors no claim about code: eleven
lines in all; match `see \*` rather than a section name, because one of the nine wraps
mid-reference. A change to one of those places can falsify a sentence here. When one changes, re-read the
matching entry rather than assuming it still holds.

The rule does not reach *Attacker capabilities considered* or three of the six
*Assets* rows, and cannot. A1 to A6, the out-of-scope note, and the rows for the
original bytes, the rendering's meaning and the availability of the host say why
something matters, or what an attacker is assumed to control — not what the code
does — so no change to the code falsifies them, and nothing triggers a re-read of
them. Until 2026-10-10 this section claimed the rule for *every* claim above, which
made those sentences look guarded when review is all that holds them.

The rule does not reach a binary's bytes either. Several claims above name the build
they were measured against by its SHA-1, and that hash identifies bytes rather than a
tree: the commit beside it names the tree those bytes were built from, not a claim
that the current tree builds them — and not a guarantee that the recipe below rebuilds
them, since the build reads inputs the commit does not pin. Two hashes appear above for one build command, because
the bytes moved between the commits the measurements were taken at. The recipe is `git
archive <commit> | tar -x -C <dir>` followed by `cargo build --release -p tokfold-cli`,
and on macOS Darwin 27.0.0 arm64 with rustc 1.97.0 it gives
`834c01f2be12ebacab13057ed40aa570742dcddc` at 1 261 712 bytes for `166873f` and
`637795cf1c33ddb91c414c04c4a8409633d4765e` at 1 262 112 for `ae065a8` (both measured
2026-10-14, each in its own directory outside the repository and with its own
`target/`). On 2026-11-08 the same recipe on the same machine and the same rustc
1.97.0 gave the same sizes and different hashes: `6f8f7c86…` for `166873f` and
`4f4e7d98…` for `ae065a8`. The input that moved is not identified. One input that
did move is the `rust-src` component, installed into the stable toolchain on
2026-10-15: with it present the release binary embeds 21 standard-library paths under
`~/.rustup/toolchains/` where it would otherwise carry `/rustc/<hash>/`. It is not the
only one — a build of `166873f` with a copy of the toolchain that lacks `rust-src`
gave a third hash, `f70e7f2e…`, still at 1 261 712 bytes. The build directory is not
it either: on 2026-11-08 `166873f` built in three directories of different depths, each
with its own `target/`, gave `6f8f7c86…` all three times. The release binary does
embed dependency paths under `~/.cargo/registry/src/`, so it depends on the home
directory even where it does not depend on the build directory. The hashes cited in
this document therefore identify the bytes each measurement ran against; they are not
something this recipe is known to reproduce. That a value does not depend on where it is built takes a second
measurement of *one* commit, not one measurement each of two: `--workspace
--all-features` gave `30e9393951f14769ecd0b2279a064d86aac4097a` at 1 263 776 bytes in
two different directories, and that is the support for it. It holds for the release
profile only — a **debug** binary embeds the absolute path it was built at, so `cargo
build -p tokfold-cli` at `181ec00` gave four sizes: 5 198 424 bytes in the repository,
5 245 736 and 5 247 416 in two scratch directories, and 5 267 816 in a third whose path
is 34 characters longer than the first of those (all measured 2026-10-14). Until that
date this paragraph argued path-independence from "each in its own directory", which
does not reach it. What moves a hash is the
compiled code and not the commit count: `bfc47ec`, `980ff80` and `ae065a8` all build to
`637795cf…`, across 94 changed lines in four files under `crates/*/src`, because every
one of those lines is a doc comment or sits after its file's `#[cfg(test)]`, and
neither is linked into the binary. So re-derive a hash here before trusting it to
describe the binary in hand, and read a build command as naming a build only together
with a commit. Until 2026-10-14 six of these sites called their binary "the built
binary" or "a release build of the working tree" and named `834c01f2…`, while two
others named `637795cf…` for the same command, so the document contradicted itself
about what one command produces.

The other three *Assets* rows do say what the code does, and carry an anchor: **The
archive** cites the `--archive` entry of `tokfold compress --help`, which holds the
verbatim-and-unencrypted wording itself, and **Files at the `--archive` path** and **The
file standard output is redirected to** both cite *Archive path handling*. Nor is *What
tokfold is, in one paragraph* free of code claims: the passthrough of anything the
engine cannot parse, and an archive that is a header followed by the original bytes
verbatim from which the original is reconstructed exactly, are both behaviour. It
restates them rather than anchoring them — the passthrough is held by `cmd_compress` in
`crates/tokfold-cli/src/main.rs` and, on the MCP path, by the `compressed: false` reply
built in `crates/tokfold-mcp/src/tools.rs`; the archive half by *Integrity of
reconstruction* — so re-read the summary when either changes. Until 2026-10-14 this
section counted that paragraph and the whole *Assets* table as beyond the rule's reach,
and named two of the then eight indirect anchors as though they were all of them.
