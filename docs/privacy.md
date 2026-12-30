# Privacy

This document covers what tokfold does with the data it is given, and what it does
not do. Every statement about what the code *does* names the code that makes it true,
the measurement that showed it, or a section of this document that names one of those
— the *Summary* restates what the sections below hold and is anchored by them, and
where a sentence draws an inference it says "therefore" and is drawn from the
statement above it. Four sentences do: one in this header, and one each in *What the
CLI writes*, *What the archive contains* and *What the MCP server sends back*, each
read back against the statement above it on 2026-10-14. A grep for the word answers
six, not four — this clause names it, and the sentence quoted at the end of this
paragraph no longer stands. Until 2026-10-14 the rule reached only a sentence that
*opens* with the word, and none here does: unwrap every paragraph, split on sentence
ends, and 0 of 249 open with it, so the clause covered nothing — while the one
inference that did not follow sat mid-sentence outside it, "Outputs are therefore free
of timestamps, and a run leaves no record of when it happened", whose second half
`ac7c08c` measured false. For the attacks this design does and does not resist, see
[`threat-model.md`](threat-model.md).

A statement below marked **enforced** is checked by CI on every push to `main` and on
every pull request. A statement marked **true today** was read back against the
**working tree**, not against a commit, and the statements were not all read back on
the same day — a measurement here carries its own date. The tree is not clean: at the
most recent read-back (2026-10-10) it held uncommitted changes on top of `main` at
`c6f800e`, and `git diff --shortstat` reported 16 files changed; both of those move
with every commit, so re-derive them rather than trusting the two values here. This
document is tracked — `df6a0fc` added it, and that same commit carried a
sentence calling it untracked, false the moment it landed. A statement here can
therefore differ from what `main` contains, and for a statement marked **true today**
nothing fails the build if a change breaks it — review is the only guard. The one
marked **enforced** is the exception, which is what the mark means: a change that adds
a network-capable dependency fails `cargo deny --locked check` in the `deny` job.
Until 2026-10-14 this said "nothing fails the build" of every statement here, which
the sentence after it contradicted. No check *blocks* the change either: `main` has no
branch protection (`gh api repos/IvanBBaev/tokfold/branches/main/protection` answered
"Branch not protected" again on 2026-10-14), so a failing run reports a broken
**enforced** statement but does not stop it landing.

A SHA-1 or a byte size beside a build command below names **bytes**, not this tree. The
commit named with it is the tree they were built from: `git archive <commit> | tar -x -C
<dir>` followed by the command quoted beside the hash produced those bytes on macOS
Darwin 27.0.0 arm64 with rustc 1.97.0 on 2026-10-14, and on 2026-11-08 the same recipe
on the same machine gave the same sizes and different hashes, so it does not pin every
input the build reads (`docs/threat-model.md`, *Where this document can go stale*,
names the ones measured). Two commits appear below for one command, because the bytes moved
between the measurements. A release build does not depend on where it is built — one
commit built as `--workspace --all-features` in two directories outside the repository
gave `30e93939…` both times — while a *debug* build's size does, which is why no size
below is a debug build's. So re-derive a hash here before trusting it to describe the
binary in hand, and read a build command as naming a build only together with a commit.
Until 2026-10-14 the bullet below called `834c01f2…` "a release build of the **working
tree**" and *Token counting* measured "on this tree"; at `181ec00` that tree builds
`637795cf…`, and `834c01f2…` is what `166873f` builds.

This document describes `0.0.2`. The npm `0.0.1` CLI predates some of it: it has no
`hook` and no `bench`, no stale-archive deletion and no same-file guards (see
[`threat-model.md`](threat-model.md), the paragraph on `0.0.1`). Where a measurement
below names a published binary, that is the `0.0.1` one; no `0.0.2` binary
has been published or measured (checked 2026-12-24). `tokfold report` and `hook
--dry-run` came after `0.0.2` was prepared (`44c32dd`, `7ad4ed6`) and are described
here too, and so are `tokfold inspect`, `tokfold doctor` and `tokfold verify`, which are
newer still (under *Unreleased* in the changelog).

## Summary

- tokfold makes no network connections.
- It sends no telemetry or usage data anywhere.
- It keeps no cache and no history, and it writes no log file unless `hook --log PATH`
  is in the installed command.
- It opens two files *to write*, each only when you name it: the `--archive` path and
  the `hook --log` path, which it only appends to — or, when a name is a symlink, the
  file it resolves to. `doctor` opens such a log for appending as well, only when it is a
  regular file already, and writes nothing to it. The archive is first written to a temporary file in the same
  directory and renamed into place (*Caches and temporary files*). It opens the one you name with `--input`, where a symlink is
  followed too, the log you name to `report`, where a symlink is followed as well, the
  archive you name to `inspect`, where one is followed too and of which it reads only the
  header, the two files you name to `verify`, followed the same way, and
  the transcripts, or with `--payloads` the saved results, under `bench`'s `PATH`, and only reads them. The
  archive is read as well as written — at most four bytes of it, on the one path that
  clears a stale archive, and on one spelling of that path none at all. Until
  2026-10-14 this bullet said "opens by name", which the input read falsifies, and
  neither it nor the two bullets `7a005e3` rescoped alongside it — *What the CLI
  writes* on "the only function that opens a file to write it", *Caches and temporary
  files* on "no file of its own other than the `--archive` path" — said the archive is
  read at all. The quoted phrase was this bullet's alone: the note that attributed it
  to all three was written by `7a005e3` itself, and only its last clause held of the
  other two. See *What the CLI reads*.
- `tokfold hook --log PATH` appends one line of JSON per tool call to `PATH`: the
  tool's name, an outcome code and byte and token counts. It writes no tool result and
  no rendering. The tool name is the only text from Claude Code's event that reaches the
  file. It is off unless you put the flag in the installed command, and a new file is
  created with mode `0600` on Unix. See *What the CLI writes*.
- `tokfold bench <PATH>` is the one subcommand that opens files it was not given by
  name: every regular `*.jsonl` file under the directory you name, which are Claude
  Code transcripts and hold your conversations. It only reads them, writes no file,
  reads standard input only if `PATH` names it, and prints aggregates and tool and server names (a server
  name is cut from a tool name), never a result, a message or a path inside the tree. The
  transcripts of subagents are among those files; their results are measured too, and the
  names of the tools that gave them are not printed. With `--since` or `--project` it
  also reads each record's `timestamp` or `cwd` to decide whether to count it, prints
  back the `--since` moment and the `--project` directory you gave, and prints no `cwd`
  or timestamp from a transcript. `--base-price` adds amounts computed from the same
  aggregates and the price you gave, and nothing else. With `--payloads` the files
  are instead every regular `*.json` file under that directory, taken as saved tool
  results; nothing is written then either, and what is printed is aggregates alone, with
  no name from the tree. See *What the CLI reads*.
- `tokfold report <LOG>` reads the one file you name, meant to be a log that `hook
  --log` wrote, and writes no file. It prints counts and sums and, from the log, names:
  of tools, of the servers cut from them, and of outcomes and unknown keys. See *What
  the CLI reads*.
- `tokfold inspect <ARCHIVE>` reads the length of the one file you name and its header,
  at most 52 bytes and no payload byte, and writes no file. It prints that header in
  hexadecimal and numbers, but the header's checksum is the SHA-256 of your original
  input, and it is in the report. See *What the CLI reads*.
- `tokfold doctor` reads your Claude Code settings file, `~/.claude/settings.json` unless
  `--settings` names another, without being given it by name, and writes no file. It
  prints only what concerns `tokfold hook`: the event, the matcher and the flags of each
  hook command that runs `tokfold`, and whether `disableAllHooks` is set — never another
  setting, the rest of a command, or a variable a command sets. It reads `HOME` and
  `PATH`, compares the `tokfold` files on `PATH` with its own executable byte by byte,
  and opens a log path that is a regular file for appending and closes it with nothing
  written. It runs no other program. See *What the CLI reads*.
- `tokfold verify <ORIGINAL> <RENDERING>` reads the two files you name and writes no
  file. It prints one line, `equal` or `different` and the two paths as you typed them,
  and nothing of either file. See *What the CLI reads*.
- `tokfold expand --rendering --tool-use-id ID` reads a Claude Code transcript, which
  holds your conversation, from `--input` or standard input, and writes no file. On
  standard output it prints the JSON that the rendering in one tool result describes, so
  the values of that result reach it, and nothing else of the transcript. See *What the
  CLI reads*.
- A redirect is the other way your data reaches disk: `tokfold expand > restored.json`
  writes your original bytes into `restored.json` verbatim. tokfold never names that
  file and never sets its mode; your shell does both.
- That archive contains your input **verbatim**, unencrypted.
- The MCP server returns that same archive to its client by default.

## Network

**tokfold opens no network connections, in any mode.**

- **Dependencies — enforced, with one deliberate carve-out.** `deny.toml` bans a
  fixed list of *named crates* — HTTP, RPC and WebSocket stacks, socket wrappers and
  DNS resolvers — from the entire workspace dependency graph, and denies tokio's
  `net` feature. It evaluates the graph with `all-features = true`, so optional
  features are covered too, and it allows no source other than crates.io. Read "bans
  socket primitives" as the list and not as the capability: `deny.toml`'s own comment
  says `libc` and `nix` are deliberately *not* banned, because they are the substrate
  of ordinary non-network crates. `libc 0.2.186` is in the default graph today,
  through `sha2 → cpufeatures` (`cargo tree -p tokfold-cli -e normal -i libc`), so
  the raw socket syscalls are reachable from the graph and this gate does not see
  them. What answers that is this section's *The binary* bullet and `nm -u` on the
  built binary, not `cargo deny`.
  The `deny` job in `.github/workflows/ci.yml` runs `cargo deny --locked check` on
  every push to `main` and on every pull request. It does not run on the scheduled
  build.
- **First-party code — true today, not enforced.** `std::net` is part of the standard
  library, and a dependency ban cannot reach it (`deny.toml`, header comment;
  `crates/tokfold-mcp/src/lib.rs`, module docs). No non-test source file in the
  workspace uses `std::net`, `TcpStream`, `UdpSocket` or `std::process::Command`.
  Process spawning lives entirely in the test targets, and it is more than "the
  binary under test": the source files with a `Command::new` are `cli.rs`,
  `doctor.rs`, `expand_transcript.rs`, `hook_dry_run.rs`, `inspect.rs`, `json_keys.rs`, `limits.rs`, `report.rs` and `verify.rs` in
  `crates/tokfold-cli/tests` (`grep -rn
  'Command::new' crates --include='*.rs'`). `tokfold doctor` in particular does not run
  the `tokfold` it finds on `PATH`. `expand_transcript.rs`, `hook_dry_run.rs`, `inspect.rs`, `json_keys.rs`, `limits.rs`
  and `verify.rs` start the
  binary under test alone, `report.rs` and `doctor.rs` that and `mkfifo`, and `cli.rs` starts four programs — the
  binary under test
  (`env!("CARGO_BIN_EXE_tokfold")`), `/bin/sh`, to arrange descriptor redirections
  the Rust API cannot express, `mkfifo`, and `sh`, which the umask test spells
  without a path. `cli.rs` also re-runs *itself*: one test spawns two further copies of
  the suite binary through `std::env::current_exe()`. Two of those four names are
  bare, so `std::process::Command` searches `PATH` for them at run time, and the
  two spellings of the shell are not interchangeable. Under `PATH=/nonexistent` the
  suite binary fails `a_new_archive_is_its_owners_alone_and_an_existing_one_keeps_its_mode` with a
  `NotFound` panic and exits `101`, while
  `a_short_file_behind_a_read_only_descriptor_is_reported_like_a_long_one`, which
  spawns `/bin/sh`, passes unchanged; the two `mkfifo` tests there take a third course and
  return early when the spawn fails, saying so in a comment, so a box without
  `mkfifo` on its `PATH` reports them as passes that assert nothing (measured
  2026-10-14, macOS Darwin 27.0.0 arm64). The `mkfifo` test in `report.rs`
  returns early in the same way (measured 2026-12-27, macOS Darwin 27.3.0 arm64), and
  so do the FIFO cases in `doctor.rs` (by reading of the code: `mkfifo` returning
  `false` on a failed spawn; not measured without `mkfifo`). Every run of the binary
  under test in `doctor.rs` clears its environment and sets `HOME` and `PATH` to scratch
  directories, so none reads the real `~/.claude` or finds an installed `tokfold`.
  A `cargo test` run also forks through a
  dev-dependency: `proptest`'s default features include `fork`, which pulls in
  `rusty-fork 0.3.1` (`cargo tree -p tokfold-core -e features --all-features`). None
  of that is compiled into a released binary.
- **The binary.** A macOS arm64 release build of commit `181ec00` (SHA-1 `637795cf…`,
  `cargo build --release -p tokfold-cli` with default features, measured 2026-10-14).
  What moves that hash is the **feature set**, and the package selection only decides
  which packages a feature flag can reach; five builds of that commit, measured the
  same day, separate the two: `-p tokfold-cli` and `--workspace` both give
  `637795cf…` at 1 262 112 bytes
  with default features, so widening the selection alone changes nothing;
  `-p tokfold-cli --all-features` also gives `637795cf…`, because `--all-features`
  applies to the *selected* packages and `tokfold-cli` declared no `[features]` table
  of its own at that commit (it declares `tiktoken` now, for `stats --tokenizer`, so
  the same command today links the exact tokenizers — see *Token counting* below);
  `-p tokfold-cli --features tokfold-core/tiktoken` gives `d8910026…` at
  1 263 776 without `tokfold-core` being selected at all; and `--workspace
  --all-features` gives `30e93939…`, the same 1 263 776 bytes by a different route,
  because the wider selection puts `tokfold-core` in reach of `--all-features` and so
  turns on both `tiktoken` and the unimplemented `hf`. Selecting a package never
  enables its non-default features; `tiktoken` is not in core's `default` list. Those
  five builds of `166873f` give the values this bullet carried while it called them the
  working tree's: `834c01f2…` at 1 261 712 for the first three, then `a65170a2…` and
  `ca2cfc4a…`, both at 1 263 392. The count was "four" over the same enumeration of
  five until 2026-10-14.
  `637795cf…` imports none of these symbols: `socket`, `connect`, `getaddrinfo`, `sendto`,
  `bind`, `listen`, `fork`, `execv`, `posix_spawn`. The same holds for the `0.0.1` binary npm
  serves for that platform (`tokfold-darwin-arm64`, `bin/tokfold` SHA-1
  `8e2ed283…`). The measurement is `nm -u <binary>` filtered for those nine names as
  whole symbols rather than as substrings:
  `grep -E '^_?(socket|connect|getaddrinfo|sendto|bind|listen|fork)(\$.*)?$|^_(execv|posix_spawn)'`,
  where the last two match by prefix so that `execve`, `execvp` and `posix_spawnp`
  are caught as well, and the optional suffix admits macOS spellings like
  `_connect$UNIX2003`. It matches nothing in either binary. A filter that matches
  nothing proves nothing by itself, so it was run against controls: fed the thirteen
  underscored spellings those nine names generate — the nine bases each prefixed with
  `_`, plus `_execve`, `_execvp`, `_posix_spawnp` and `_connect$UNIX2003` — it matches
  all thirteen, and fed
  `dyld_stub_binder`, `_realpath$DARWIN_EXTSN`, `_pthread_get_stackaddr_np`, `_read`
  and `_write` it matches none (re-run 2026-10-14: 13 fed, 13 matched; 5 fed, 0
  matched). This sentence said "twelve" twice until that date, over the same
  enumeration of thirteen — count the bases rather than trusting either number.
  Spelled as a bare substring search instead, the same
  nine names do match one symbol in both binaries, and it is not a socket call:
  `bind` occurs inside `dyld_stub_binder`, dyld's lazy-binding helper, which every
  dynamically linked Mach-O imports, so a reader who re-runs the obvious spelling and
  sees that one hit has not found a regression (measured 2026-10-14, macOS Darwin
  27.0.0 arm64). The unfiltered lists are 83 undefined symbols for the `181ec00`
  build — and 83 for `166873f`'s, measured the same day — and 76 for the published `0.0.1` one,
  so the filter had something to
  reject. Of those two, only the published one is stripped — not because a local build
  cannot be, but because nothing in the repository strips one by default: the workspace
  `Cargo.toml` declares no `[profile.release]` table, and `release.yml` passes
  `--config 'profile.release.strip="symbols"'` as a one-off so that a developer's
  build keeps its backtrace symbols. Passing that same override here does strip a
  local build, and with the rest of `release.yml`'s flags — `--target
  aarch64-apple-darwin` among them, which moves the bytes on its own — it gives
  `ab8315f3…` at 1 002 928 bytes for `181ec00` and `2a17afd0…` at 1 002 896 for
  `166873f` (both measured 2026-10-14).
  Stripping is not what makes the published list shorter, and the two numbers above are
  not like for like. Stripped the way `release.yml` strips, this tree's binary
  (`ab8315f3…`) reports 82 undefined names rather than 83, and the one the strip costs
  is `__tlv_bootstrap`, which no first-party source asks for (`thread_local` matches 0
  files under `crates`). It is the *link* that drops it, not the stripping: running
  `/usr/bin/strip -x` over the already-linked unstripped bytes removes 202 712 bytes and
  no undefined symbol at all — 83 before, 83 after, `9cdb13e0…` — while building with
  `profile.release.strip="symbols"` removes 259 056 bytes and exactly that one name. So
  "only the published one is stripped" accounts for the defined side of the list and for
  none of the undefined side.
  Compared like with like — 82 against the published binary's 76 — the gap is six names,
  and all six are filesystem calls: `lseek`, `lstat`, `pread`, `realpath$DARWIN_EXTSN`,
  `stat` and `unlink`. The published `0.0.1` binary is an older program, not a narrower
  measurement. The APIs behind those calls are this document's own subject matter under
  *Files* — the same-file guards, the archive clearing and the positional magic read —
  and the 0.0.1 CLI contained none of them: in `crates/tokfold-cli/src`,
  `fs::canonicalize` has 3 call sites on this tree and 0 at `81c7681`, the `gitHead` the
  registry records for that package, `fs::metadata` 6 and 0, `symlink_metadata` 2 and 0,
  `fs::remove_file` 2 and 0, and `FileExt::read_exact_at` 1 and 0 (`git grep -c -F`,
  measured 2026-10-14). Which undefined symbol each API emits is the standard library's
  business and is not pinned here. What does not move is the conclusion: the nine-name
  filter matches nothing in any of the four binaries — unstripped, stripped at the link,
  stripped after it, and published.
  So for the published `0.0.1` binary this says what it *imports* and not what it
  contains, while the `181ec00` build still carries 2 570 defined
  symbols, 443 of them mangled Rust names containing `tokfold`, that this measurement
  does not look at (`166873f`'s carries 2 562 and 440 — the two numbers this sentence
  held until 2026-10-14). Those names are Rust **v0** symbols, spelled `__R…`, so the
  legacy spelling `grep '_ZN.*tokfold'` answers 0 on the same binary and is not
  evidence of absence. The other four platform binaries were not measured.
- **Token counting.** The optional `tiktoken` feature of `tokfold-core` (off by
  default, and not enabled in the release build — `release.yml` builds `--package
  tokfold-cli` with no feature flags) embeds its encoding tables at compile time
  through `tiktoken-rs`, which `include_str!`s them, so nothing is fetched at run
  time. It does not follow that those tables reach *this* binary: unless the CLI's
  own `tiktoken` feature is on, no CLI code constructs an exact estimator, so the
  linker drops them. Measured
  2026-10-14 on commit `181ec00` with one variable moved — the same `-p tokfold-cli`
  selection, the feature off and then on — `cargo build --release -p tokfold-cli
  --features tokfold-core/tiktoken` grows the binary by 1 664 bytes (1 262 112
  → 1 263 776, SHA-1 `637795cf…` → `d8910026…`) — a thousandth of the 1 681 126
  bytes of `cl100k_base.tiktoken` alone. The same pair at `166873f` grows it by 1 680
  (1 261 712 → 1 263 392), which is what this sentence reported for "this tree".
  The CLI's own `tiktoken` feature, added for `stats --tokenizer cl100k|o200k`,
  forwards to core's and does construct both estimators, so it links the tables:
  measured 2026-11-14 on the working tree that added it (parent `56ac228`, macOS
  arm64), `cargo build --release -p tokfold-cli` gives 1 305 296 bytes (SHA-1
  `34910d61…`), `--features tokfold-core/tiktoken` 1 306 832 (`da6e4245…`), and
  `--features tiktoken` 8 769 232 (`5cc3b53b…`). Neither `release.yml` nor the npm
  packages turn it on. Either way it downloads nothing.
- **Installing through npm** uses the network, as any `npm install` does: npm fetches
  the launcher package and one platform package from the registry. That is npm's
  traffic, not tokfold's. See *The npm launcher*.

## Telemetry

**None — true today, not enforced.**

- No crate contains code that collects, stores or transmits usage data. The three
  verbs are held in different places: *Network* above for transmitting, both by the
  enforced dependency ban and by the first-party `std::net` review, and *Files* and
  *Caches and temporary files* below for collecting and storing.
- **No clock is read — first-party review, and the binary's imports.** No non-test
  source in the workspace uses `std::time`, `SystemTime` or `Instant`. The one match a
  grep for those three returns in `crates/*/src` is a doc comment in
  `crates/tokfold-mcp/src/lib.rs`, which names `std::time` to say a dependency ban
  cannot reach it; "non-test" is load-bearing, because
  `cli.rs` and `report.rs` in `crates/tokfold-cli/tests` import `Duration` and
  `Instant` and poll a deadline with them. As with `std::net` above, no gate enforces this, and a grep over
  first-party sources says nothing about the dependency graph — so what answers for the
  graph is the measurement *Network* uses for sockets. `637795cf…` imports none of
  `time`, `times`, `clock`, `clock_gettime`, `clock_gettime_nsec_np`, `gettimeofday`,
  `mach_absolute_time`, `mach_continuous_time`, `getrusage`, `utimes`, `futimes` or
  `utimensat` as whole symbols, and neither does the `0.0.1` binary npm serves for this platform
  (`tokfold-darwin-arm64`, `bin/tokfold` SHA-1 `8e2ed283…`, taken from a
  tarball checked against the registry's `dist.shasum` `2ffdfaf3…`). The measurement is
  `nm -u <binary>` filtered with
  `grep -E '^_?(times?|clock(_gettime(_nsec_np)?)?|gettimeofday|mach_(absolute|continuous)_time|getrusage|f?utimes|utimensat)(\$.*)?$'`,
  and because a filter that matches nothing proves nothing it was run against controls:
  fed the thirteen underscored spellings those twelve names generate — the twelve bases
  each prefixed with `_`, plus `_time$UNIX2003` — it matches all thirteen, and fed
  `dyld_stub_binder`, `_realpath$DARWIN_EXTSN`, `_pthread_get_stackaddr_np`, `_read`
  and `_write` it matches none. Here the naive spelling agrees with the careful one: a
  case-insensitive substring search for `time` or `clock` over either list also answers
  0, so a reader who re-runs the obvious grep has nothing to explain away, which is not
  true of the socket filter and its `bind` inside `dyld_stub_binder` (83 undefined
  symbols in the local build, 76 in the published one; measured 2026-10-14, macOS
  Darwin 27.0.0 arm64, rustc 1.97.0).
- **What that grep would have missed.** Swept over the library sources of the CLI's
  34-crate graph — `src/` in each crate as cargo extracts it, the only target of a
  dependency this workspace ever builds — the three Rust tokens match four third-party
  crates and no clock: every hit is the substring `Instant` inside "Instantiate"
  (`clap_builder`, twice), "Instantiates" (`typenum`, eight times) or "Instantaneous"
  (`libc`, once), except a doc example in `syn`'s `src/mac.rs` that really does write
  `Instant::now()` — `syn` is a proc-macro dependency, so that file runs only during the
  build, and a doc example does not run at all — and `libc`'s `sceKernelGetSystemTime`
  declarations, which are PSP-only.
  That scope is load-bearing and until 2026-10-14 the sentence did not state it.
  crates.io ships each crate's `benches/` and `tests/` as well, and over the whole
  extracted directory of each of the 31 third-party crates the three tokens match six
  crates, with real uses rather than substrings in four files: `use std::time::Instant`
  and `Instant::now()` in `syn`'s `tests/test_round_trip.rs`, `tests/repo/progress.rs`
  and `benches/rust.rs`, and `use std::time::Duration` in `unicode-ident`'s
  `benches/xid.rs`. None of those four compiles here — cargo builds a dependency's `lib`
  target and neither its benches nor its tests — so the conclusion is unchanged; what
  the narrower sweep may not do is report them as absent.
  `libc` declares 18 functions whose name contains `clock` in version 0.2.186, the one
  `Cargo.lock` pins: 116 declarations across its platform modules, counted as
  file-and-name pairs, and 45 distinct names if the match is case-insensitive. The extra
  27 are eight QNX Neutrino names (`ClockAdjust`, `ClockId`, `ClockPeriod`, `ClockTime`
  and their `_r` variants) in `src/unix/nto/neutrino.rs` and nineteen PSP `sceKernel`,
  `scePower` and `sceRtc` names in `src/psp.rs`. The measurement is
  `grep -rhoE 'pub fn [A-Za-z0-9_]*clock[A-Za-z0-9_]*' --include='*.rs' src` over `sort
  -u`, with and without `-i`. Until 2026-10-14 this read "declares 51 clock functions
  across its platforms", a number with no published derivation that no reading of the
  locked source reproduces. The distinct-name counts are the durable part: both are the
  same in the 0.2.189 and 0.2.190 sources this box also holds, while the declaration
  count moves to 118 and 123. No crate in the graph calls one.
  The npm launcher is not a crate, so the sentence above leaves it out, and
  over everything the launcher package contains the five JavaScript tokens `Date`,
  `hrtime`, `performance`, `setTimeout` and `setInterval` return exactly one match: a
  comment in `npm/tokfold/bin/tokfold` explaining why `pause` does *not* use
  `setTimeout`. **That comment names what it uses instead, and none of the five tokens
  can match it.** `pause` sleeps with
  `Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms)`, and a finite
  timeout is a duration the engine has to measure: the call returns only when the wait
  is over, and it returns the string `"timed-out"` to say which way it ended. Measured
  on Node v26.7.0, macOS Darwin 27.0.0 arm64, one run each under
  `node -e 'console.log(Atomics.wait(new Int32Array(new SharedArrayBuffer(4)),0,0,N))'`:
  `"timed-out"` after 0.305 s, 0.551 s and 1.058 s for N of 250, 500 and 1000, against a
  0.075 s baseline for `node -e 'process.exit(0)'`, and the launcher's own budget --
  `EAGAIN_ATTEMPTS` (1000) pauses of `EAGAIN_PAUSE_MS` (1) -- cost 1.337 s. That budget
  is reachable without a debugger: `writeStderr` is the launcher's only stderr writer,
  and `fs.writeSync` raises EAGAIN whenever fd 2 is a non-blocking pipe whose reader has
  stopped, which is the caller's choice and not tokfold's. So the launcher reads no
  clock *value* -- `Atomics.wait` hands back a verdict, not a time -- but it does ask
  the engine to measure elapsed time, and a grep for those five tokens is a claim about
  those five tokens and not about the category in this bullet's heading. One case sits
  outside both: on Linux the process report `isMusl()` asks Node for, enumerated under
  *The npm launcher*, arrives with a wall-clock `header.dumpEventTime` and
  `header.dumpEventTimeStamp` filled in — a clock value the launcher causes to be read
  and never reads itself.
- **Outputs carry no timestamp; the filesystem records the run anyway.** Neither the
  rendering on standard output nor the archive holds a date. A twelve-row fixture
  compressed with `--archive` gives 323 bytes on stdout and an 831-byte archive, and
  searching both for `20[0-9]{2}-[01][0-9]-[0-3][0-9]` or a ten-digit epoch matches
  nothing. What is not free of timestamps is the filesystem. `write_file` writes the
  archive to a new file and renames it into place, so tokfold brings that file into
  being and the kernel stamps it, on an overwrite too: the same run left the archive an mtime and a birth time of the
  second it ran, seventeen seconds after the mtime of the input it read. A *rejected*
  pass leaves a record too, although it writes no archive at all — clearing a stale one
  unlinks it, and that moves the containing directory's mtime (measured 2026-10-14:
  `18:44:34Z` before the run, `18:44:37Z` after, exit `0`, nine bytes of passthrough on
  standard output). Until 2026-10-14 this bullet ended "and a run leaves no record of
  when it happened", which both of those falsify. tokfold reads no clock to do any of
  it: every timestamp here is the kernel's, set because a file was written or removed,
  which is why the first half of this bullet holds while the second did not.

## Files

### What the CLI reads

- The input, from `--input <path>` or standard input (`read_source` in
  `crates/tokfold-cli/src/main.rs`). It reads the whole input into memory, except the
  transcript `expand --tool-use-id` reads a line at a time (below).
- When `--archive` is given, the CLI inspects the named path's metadata on every pass,
  to decide whether that path is the same file as the input or the output
  (`ensure_archive_is_not_the_input` and `ensure_output_is_not_the_input` in `main.rs`).
  It reads *bytes* out of that file on one path only: when the input is rejected,
  `clear_stale_archive` has `inspect_archive_slot` decide whether a previous archive
  there must be cleared, and on the plain path that function opens the *resolved* target
  read-only and reads up to four bytes (the `TKFD` magic) sequentially, from a fresh
  handle — fewer if the file is shorter than the magic, which it answers as a foreign
  file and leaves alone (*Caches and temporary files* lists the measured slots). A
  successful pass reads nothing there — it opens the file for writing to see that it may,
  and then replaces it.
  Measured against a release build of this tree (`cargo build --release -p tokfold-cli`,
  SHA-1 `637795cf…`, macOS Darwin 27.0.0 arm64, rustc 1.97.0) with a 12-byte
  `TKFD`-prefixed file at mode `0200` — writable, not readable — at the `--archive`
  path: a valid input exits `0` and overwrites it, while a rejected input exits `2` with
  "inspecting the archive path b.tkfd, which resolves to <path>: Permission denied (os
  error 13)" and nothing on standard output. Until 2026-10-14 this bullet said those
  four bytes are read "when `--archive` is given", which every successful pass
  falsifies.
- **On one spelling those four bytes may never be read at all.** On macOS a
  `--archive` path whose resolved form falls under `/dev/fd` is routed to
  `inspect_descriptor_slot` instead, which works on the path *as typed* — the only
  spelling that reaches the file, as the rustdoc of `inspect_archive_slot` derives —
  and asks the write question first: a slot it
  cannot open for writing is answered from that alone, with nothing read. Measured
  against the release build named above, with a 6 107-byte archive from a successful
  pass behind the descriptor and a 2-byte non-JSON input: `compress --input bad.txt
  --archive /dev/fd/3 3< b.tkfd` exits `0`, leaves `b.tkfd` byte-identical and says
  "left /dev/fd/3 untouched: it cannot be opened for writing" — the archive survives
  because the write could not reach it, not because its bytes said anything. The
  mirror case reads nothing either, because it cannot: with `3>> c.tkfd` the
  descriptor is write-only, the read-only open is refused, and the pass exits `2` with
  "inspecting the archive path /dev/fd/3: Permission denied (os error 13)", the
  rejected document lost. (The append form is what was measured; `3>` would have had
  the shell truncate the file before tokfold started.) Where the read does happen on
  this branch it is positional, at offset `0` (`read_head_at_start`), because opening
  a `/dev/fd` spelling on macOS duplicates the descriptor and a duplicate shares the
  caller's file offset. Until 2026-10-14 the bullet above said this inspection "opens
  the path read-only", naming neither the write open that precedes it nor the branch
  that answers without reading — while *What the CLI writes* recorded that same write
  open. Both halves were written by one commit, `b5aad2a`.
- **`bench` reads a tree of transcripts** (`collect` and `read_file` in
  `crates/tokfold-cli/src/bench.rs`). Its `PATH` argument is followed if it is a
  symlink and must be a directory or a regular file; anything else is refused before
  it is opened. Under a directory it lists every subdirectory and opens every regular
  file whose name ends in `.jsonl`, read-only, one at a time, line by line, up to the
  length the file had when it was opened. Symbolic links and special files inside the
  tree are counted and never opened, so a FIFO named `x.jsonl` cannot block it. It
  keeps no line after it has been counted: what survives a file is per-tool token
  sums, the token counts of each result before and after compression, for a result that is a
  rendering already the token count of the JSON it decodes to, the usage figures Claude recorded
  for each request keyed by its request id, the ids of the tool calls whose results it read,
  the names of the tools with a main-chain result, and under `--since` or `--project` the
  request ids met in the records those filters left out, all in memory and gone at exit.
  Under those filters each record's `timestamp` and `cwd` are compared with the flag and
  not kept. Those
  names, which come from the transcripts, and the MCP server names cut from them (the
  text between `mcp__` and the next `__`, or all of the rest when there is none) are the
  only text from them that reaches standard output, and the text report prints both
  escaped. A rendering found in a transcript is decoded, so the JSON it stands for is in
  memory, beside the rendering, until its tokens are counted; that JSON is not printed and
  not kept. Between the type check
  and the open a file can be replaced; the open is then checked again, so a swapped-in
  special file is counted as unreadable, but a FIFO swapped in at that instant blocks
  the open. That window is documented in the rustdoc of `bench.rs`, not closed.
  With `--payloads` the same walk opens the regular files whose name ends in `.json`
  instead (`crates/tokfold-cli/src/bench/payloads.rs`), under the same rules for links,
  special files and length, and with the same window. In both modes standard input is read
  only if `PATH` names it: `bench /dev/stdin < session.jsonl` measures `session.jsonl`,
  and a pipe there is refused as not a regular file. On Unix a standard output that is one of
  the files the walk found is refused before any of them is read, exit `2`
  (`ensure_none_is_the_output` in `bench.rs`), so `>>` does not append a report to a
  transcript; the message prints `PATH` and not the file. After `>` the shell has emptied
  that file already. Elsewhere nothing is compared. Each file is held in memory whole
  while it is measured, and a file that is a rendering is decoded as above; what
  survives it is token counts and class totals, and neither a text nor a file name from the tree reaches standard output.
- **`report` reads one log** (`run` and `read_log` in
  `crates/tokfold-cli/src/report.rs`). A symlink at its `LOG` argument is followed, and
  a path that does not resolve to a regular file is refused before it is opened, exit
  `2`. The file is opened read-only, checked again, and read line by line up to the
  length it had when it was opened. Standard input is read only if `LOG` names it:
  `report /dev/stdin < run.log` reports on `run.log`. What it keeps, in memory and until
  exit, is counts, sums and names, and the names are the only text from the log that
  reaches standard output: each `tool`, the server name cut from it, each `outcome`, and
  each key this build does not know. The value under such a key is not printed, and
  neither is a line that is not a record, which is only counted. The text form escapes
  the names and cuts each after 120 characters; `--json` prints them whole. The file is
  not checked to be a log of the hook's, so in another file of JSON lines with a string
  `outcome` those names are whatever that file holds. A FIFO swapped in between the
  check and the open blocks the open, as with `bench`: documented in the rustdoc of
  `report.rs`, not closed.
- **`inspect` reads one archive's header** (`run` and `read_head` in
  `crates/tokfold-cli/src/inspect.rs`). It opens its `ARCHIVE` the way `report` opens
  its `LOG`: a symlink is followed, a path that does not resolve to a regular file is
  refused before it is opened, exit `2`, and the opened file is checked again. It takes
  the file's length from the opened file's metadata and reads from offset `0`,
  positionally on Unix (`read_head_at_start` in `main.rs`): first 20 bytes, which reach
  the end of the widest original-length field, then, when they hold the magic, version
  `1` and a length field that ends, the header up to the end of its checksum
  (`header_len` in `inspect.rs`, which its test `the_read_ends_where_the_header_ends`
  compares with `Header::decode`). That is at most 52 bytes and no payload byte; a file
  that is shorter is read whole. Of a file that does not start with `TKFD` and version
  `1`, at most 20 bytes are read and only the first four are printed, in hexadecimal, as
  the magic, with the version after them when the magic is `TKFD`. `inspect
  /dev/stdin < a.tkfd` reads `a.tkfd` from its start and leaves the offset it shares with
  the shell as it was (`dev_stdin_reads_the_file_behind_it_from_its_start` in
  `crates/tokfold-cli/tests/inspect.rs`). What reaches standard output is the
  file's length, the header's bytes in hexadecimal with their values, the faults found
  and fixed text. Among the header's bytes is the checksum, the SHA-256 of the original:
  it hides the input, but it confirms a guess of a short or predictable one, so a report
  pasted elsewhere tells as much about the input as that hash does. On Unix a standard
  output that is the file `ARCHIVE` names is refused before it is read, exit `2`
  (`standard_output_redirected_into_the_archive_is_refused`). The window `report` has
  between the check and the open is here too: a FIFO swapped in then blocks the open.
- **`doctor` reads the Claude Code settings file, and compares program files** (`run`,
  `read_settings`, `check_path` and `compare` in `crates/tokfold-cli/src/doctor.rs`).
  This is the one file the CLI reads by default without being given it: `settings.json`
  under `.claude` in `HOME`, unless `--settings` names another. A symlink is followed; a
  path that does not resolve to a regular file is not opened, and a FIFO there does not
  block it (`a_settings_path_that_is_not_a_regular_file_is_not_opened`); one larger than
  1 MiB is refused by its length before it is opened, and the opened file is checked
  again and read to at most 1 MiB and one byte. What it keeps of the file is the parsed
  JSON, in memory until exit, and what reaches standard output is only this: the file's
  path, whether `disableAllHooks` is `true`, and for each hook command that runs
  `tokfold hook`, its event, its matcher, the program path when the command names one,
  and the `--profile`, `--tokenizer`, `--dry-run` and `--log` this build parses from it,
  printed as parsed. No other key is read. A command is split into words as a POSIX
  shell would split it; one holding shell syntax doctor does not interpret is counted
  and not printed, and so is one that runs `tokfold` through another program. Leading
  `NAME=value` words are counted, their names and values not printed; a command line
  this build refuses is reported by clap's fixed description of the error kind, never
  with the word behind it (`other_settings_env_values_and_secrets_are_never_printed`
  puts a marker in every other place and finds it in neither stream). A parse error of
  the file prints a byte offset and a fixed description, no content. Every text and
  path is printed with control characters and the characters that reorder text
  escaped, and cut after 1 024 characters. On `PATH` it `stat`s `tokfold` in each
  directory and opens none but the first executable one, and a program path an
  installed hook names, read-only, to compare their bytes with its own executable's,
  which it opens too; only when the lengths are equal. Nothing read there is kept or
  printed but the verdict. Each of these opens has the window `bench` has: a file
  replaced by a FIFO between the check and the open blocks that open, documented in the
  rustdoc of `doctor.rs` and not closed. It runs none of those programs. On Unix a
  standard output that is the settings file is refused before the file is read, exit
  `2`, as `report` refuses its log.
- **`verify` reads two files** (`run` in `crates/tokfold-cli/src/verify.rs`), each whole
  and into memory, through `read_source`, the reader of `--input`: a symlink is followed,
  a directory is refused, and a FIFO or a pipe is read to its end, so a FIFO with no
  writer blocks it as it blocks `--input`. Standard input is read only if a path names
  it, as in `tokfold compress -i a.json | tokfold verify a.json /dev/stdin`. On Unix two
  paths that `input_identity` in `main.rs` finds to be one file are read once, and a
  standard output that is either file is refused before either is read, exit `2`, by the
  comparison `report` makes. What it keeps until exit is both files, the JSON the
  rendering decodes to, and for a JSON Lines `ORIGINAL` a copy of its records as one
  array; none of it is printed. What reaches standard output is one line, one of six fixed
  sentences around the two paths as typed. On standard error, a rendering that does not decode is reported with
  the decoder's message that `expand --rendering` prints, which can quote a piece of it:
  up to 40 characters of an unknown tag, up to 32 bytes of a reference that names no
  legend entry (`DecodeError` in `crates/tokfold-core/src/error.rs`). An `ORIGINAL` that
  is not JSON is reported by a byte offset and a fixed reason.
- **`expand --rendering --tool-use-id` reads a transcript** (`rendering` and `open` in
  `crates/tokfold-cli/src/transcript.rs`). It is the input of `expand`, from `--input` or
  standard input: a symlink is followed, a directory is refused, a regular file is read
  up to the length it had when it was opened, and a FIFO or a pipe to its end, so a FIFO
  with no writer blocks it as it blocks `--input`. It is read a line at a time. Memory
  holds one line and its parse at a time, the `content` of the first `tool_result` block
  with that id (every block of it, an image included) until the transcript is read,
  then a copy of the rendering and the JSON it decodes to, until exit. Every line that
  parses is searched; nothing else of it is kept.
  What reaches standard output is that decoded JSON alone: the values of the tool's
  result, exactly as sensitive as the result. On standard error a refusal names the
  source as `--input` was typed, the id as typed, line numbers and block positions; a
  line that does not parse is reported by the JSON parser's byte offset and fixed
  reason, and a rendering that does not decode by the decoder's message that `expand
  --rendering` prints, which can quote a piece of it (above). No other text from the
  transcript is printed. On Unix a standard output that is the transcript is refused
  before it is read, exit `2`, as for any `--input`
  (`standard_output_redirected_into_the_transcript_is_refused` in
  `crates/tokfold-cli/tests/expand_transcript.rs`).

### What the CLI writes

- **Standard output:** the rendering (`compress`), the restored original (`expand`), or with `--rendering` the JSON a
  rendering describes (with `--tool-use-id`, the rendering in one result of a
  transcript), every value in it as the input wrote it,
  the measurement report (`stats`), the JSON-RPC replies (`mcp`), the hook's reply or
  its settings fragment (`hook`; under `--dry-run` it writes no reply), the transcript
  or saved-results report (`bench`), the log report (`report`), the header report
  (`inspect`), the installation report (`doctor`), the one-line answer (`verify`), or `--help` and
  `--version` text. Every subcommand output but the JSON-RPC replies goes through
  `write_stdout` in `main.rs` (the hook's, `bench`'s, `report`'s, `inspect`'s, `doctor`'s and
  `verify`'s from `hook.rs`, `bench.rs`, `report.rs`, `inspect.rs`, `doctor.rs` and
  `verify.rs`), the
  replies through `tokfold_mcp::stdio::serve_stdio`, and the help and version text
  through clap's own printer when standard output is a terminal and `write_stdout`
  otherwise — the two writers the rustdoc of the `--help`/`--version` branch in
  `main.rs` sets out against each other. That makes three writers in all, which is
  why a fix to one of them is not a fix to standard output. Until 2026-10-10 this
  bullet listed the four subcommand outputs only, which read as the whole of what
  reaches standard output; until `bench` was added it still omitted `hook`'s.
- **Standard error:** diagnostics, all through one function (`warn` in `main.rs`).
  These can include the paths you passed and sizes. The `mcp` subcommand also prints
  its experimental notice there on start-up.
- **The `hook --log` path**, when that flag is given. `append_log` in `hook.rs` opens
  it to append and create — never to truncate — and writes one JSON line per run: the
  event's `tool_name` (written as a JSON string), an outcome code, and byte and token
  counts. A tool result and a rendering never reach it. It opens nothing that does not
  resolve to a regular file or to nothing: the type is checked before the open and on
  the opened file after it. A file it creates is asked for mode `0600` on Unix, which the
  umask can only narrow; one that exists
  keeps its mode. Every failure to write it is silent.
- **`doctor` opens a log path for appending and writes nothing** (`check_log` in
  `crates/tokfold-cli/src/doctor.rs`): the `--log PATH` given to it and the absolute
  `--log` of each installed hook, only when it resolves to a regular file. The open has
  neither `create` nor `truncate`, and the file is closed with nothing written, so the
  file's content, length, modification time and access time stay as they were; on Unix
  its change time too (`an_existing_log_is_opened_for_appending_and_left_untouched`,
  macOS). A process watching the file for opens sees one. A missing log is not
  created, and anything that is not a regular file is not opened. What the open shows
  is that doctor's own process could append there at that moment, not that the hook
  will.
- **The `--archive` path, and nothing else tokfold opens to write** — beside the log
  above. `write_file` in `main.rs` is the only function that *writes* any other file, and it
  does so through `replace` in `replace.rs`, which writes a temporary file beside the
  archive and renames it over the path, or through `overwrite_in_place` where a rename
  cannot do it. Two others in `main.rs` open one to write and write nothing (a third is
  `doctor`'s, in the bullet above): `archive_identity`, which asks the archive path the way the write
  reaches it, and the writability check in `inspect_descriptor_slot`. Both open
  write-only, without `create` and without `truncate`, so neither can bring a file into
  being, change its mode or shorten it, and neither is reached for anything but a
  regular file — `archive_identity` only for a `/dev/fd` spelling of one. That open is
  observable: against the release build named in *What the CLI reads*, `compress
  --input good.json --archive /dev/fd/3 3< good.json` is not called a collision,
  because a read-only descriptor refuses the open, and it fails on the write instead
  ("writing archive to /dev/fd/3: Permission denied (os error 13)"); the same command
  with `3<> good.json` is refused as one file, before anything is written. Until
  2026-10-14 this bullet called `write_file` the only function that *opens* a file to
  write it, which both probes falsify. A redirect still puts
  standard output on disk — the *Standard output* bullet says what goes there, and on
  `expand` it is your original bytes verbatim (with `--rendering`, your values verbatim
  in rebuilt JSON) — but that file is the caller's: tokfold
  does not name it, create it or set its mode. Read "the `--archive` path" as *the file
  that path resolves to*: both the write and the deletion of a stale archive follow a
  symlink at that path to its target. tokfold does open other files you name, the
  `--input` path, `report`'s `LOG`, `inspect`'s `ARCHIVE`, `verify`'s `ORIGINAL` and
  `RENDERING` and `doctor`'s `--settings`, and only reads them (*What the CLI reads*).
  - On Unix a new archive is asked for mode `0600`, which the umask can only narrow, so
    other local users cannot read it. `0.0.1` leaves the
    mode to the umask, and under `022` that is `0644`. On Windows nothing is set.
  - An existing file keeps its mode when it is overwritten: a file at `0666` stayed
    `0666` under umask `077`. The replacement is created at `0600` and given the old
    file's owner, group and mode before any byte is written to it. Access control lists
    are not copied. To share an archive, create the file with the mode you want
    before the first run, or change it afterwards.
  - A file you redirect standard output into gets its mode from your shell's umask:
    measured under `022`, `077` and `000`, it came out `0644`, `0600` and `0666`. If it
    must be private, set `umask 077` first.
- **One deletion.** When `compress` rejects its input and passes it through, it
  deletes a previous archive at the `--archive` path, so that a stale archive cannot
  be mistaken for this run's. It does this only if the path is a regular file that
  starts with the `TKFD` magic (`clear_stale_archive` in `main.rs`). Two things that
  "only the `--archive` path" does not cover:
  - **A symlink is followed.** The path is resolved first, so `--archive link`
    deletes the file the link resolves to, through however many links, and leaves the
    link itself in place and dangling. The file that goes is therefore not the one
    you named, and standard error says which one went, in full: `tokfold: removed
    <target>, the file the symlink <path> resolves to: it opens with the tokfold
    archive magic`. When the typed path is not itself a symlink the message is the
    shorter `tokfold: removed <path>: it opens with the tokfold archive magic`, and
    then the path named is the file that went.
    Removing the link instead would leave a readable
    archive behind while claiming it was gone, which is the silent substitution this
    deletion exists to prevent. `crates/tokfold-cli/README.md` states the same
    boundary for users; the rustdoc of `clear_stale_archive` derives it.
  - **The magic is the whole test.** A file you never thought of as an archive is
    deleted if it opens with those four bytes: `compress --archive notes.md` leaves
    `notes.md` alone only while `notes.md` does not start with `TKFD`.

### What the archive contains

- The archive is a header of 43–46 bytes (47 at most; see below) followed by the original input
  **verbatim** — not encrypted, not encoded (`tokfold compress --help`, `--archive`).
  The range is the ULEB128 length field's ladder cut off by this binary's default
  16 MiB input ceiling: 43 bytes while the original is under 128, a byte more for every 7
  further bits, 46 from 2 097 152 up to the ceiling. `compress --max-input-bytes`
  raises the ceiling, and an original of 2^28 bytes or more gets a 47-byte header.
  `crates/tokfold-cli/README.md` derives that ladder and gives the five measured
  sizes. Do not read the range off `crates/tokfold-core/src/format.rs`'s module
  docs: they give the field layout, in which the length is 1 to 10 bytes, so the
  *layout* admits 43 to 52. Nothing tokfold writes reaches the top of that:
  `compress` rejects an input longer than `u32::MAX`, whose ULEB128 encoding is five
  bytes, so 47 is the widest header a length `compress` can be made to write. The
  wider headers are not unreachable, only unreachable through compression —
  `Header::new` in `crates/tokfold-core/src/format.rs` takes a `u64`, so an embedder
  writes 48 bytes at 2^35 and 52 at 2^63, and `expand` refuses such an archive at its
  length field. Reading a plaintext out of an archive you did not write therefore
  means skipping the header by the payload offset `Header::decode` reports, not by a
  constant. `format.rs` draws the distinction between the two ceilings itself, in the
  rustdoc that pins `(u64::from(u32::MAX), 47)` as "the longest input the parser
  addresses".
- Any secret in the input is in the archive, readable with any text viewer. Treat the
  archive exactly as you would treat the input.
- The header's SHA-256 is a checksum of the original. It detects corruption, but it
  is not a signature and hides nothing.

### The library and the MCP server

- `tokfold-core` performs no I/O at all. It works on byte slices it is handed and
  returns byte vectors (`crates/tokfold-core/src/error.rs`, module docs: "Core
  performs no I/O").
- `tokfold-mcp` reads standard input and writes standard output. It persists nothing
  (`crates/tokfold-mcp/src/lib.rs`, module docs: "no persistence, no network").

### Caches and temporary files

- **One temporary file, while an archive is written.** `compress --archive` writes the
  archive, which holds your input verbatim, to `.tokfold-<16 hex digits>.tmp` in the
  directory of the file it is to become, and renames it. A write that fails removes it.
  A process killed before the rename leaves it there, and no later run removes it: if
  you delete archives to be rid of their contents, look for these too. The digits are
  random, from the keys the Rust standard library seeds its hash maps with, and appear
  nowhere else. The system's temporary directory is not used.
- **No other file, and no cache, at run time.** The CLI opens no other file than the ones you name —
  the `--archive` path, the `--input` path, the `hook --log` path, `report`'s `LOG` and
  `inspect`'s `ARCHIVE`, and `verify`'s two paths, or, through a
  symlink at any of them, that path's target — and, for `bench`, every regular
  `*.jsonl` file (with `--payloads`, every regular `*.json` file) under the `PATH` you name, read-only;
  and, for `doctor`, the settings file, a `tokfold` on `PATH` or named by an installed
  hook and its own executable, read-only, and the log paths, opened to append and
  closed with nothing written (*What the CLI reads*). The input is only ever read;
  `hook` only appends to the log (*What the CLI writes*), `report` only reads it,
  `verify` only reads its two files, and `inspect` reads only the header of its `ARCHIVE`, at most 52 bytes. The archive at `--archive` takes four verbs, not the two
  this bullet used to give it: a successful pass opens it for writing and then replaces it; a
  rejected pass opens it and reads **at most** four bytes, the `TKFD` magic (*What the
  CLI reads*); if those four bytes are the magic the file is **deleted** (*What the CLI
  writes*); and on the one spelling routed to `inspect_descriptor_slot` a regular file
  there is opened for *writing* first — a probe that writes nothing, and that answers an
  unwritable slot with nothing read at all. "Four bytes" is a ceiling and not a figure:
  `read_exact` fills what it can and then reports `UnexpectedEof`, which that function
  answers `Foreign`. Measured against the release build named under *What the CLI reads*
  (`637795cf…`) with a 2-byte non-JSON input, each slot a regular file at the
  `--archive` path: content of 0, 2 and 3 bytes is each left untouched at exit `0` ("it
  is not a tokfold archive"), a 4-byte `TKFD` is removed at exit `0`, and a *directory*
  there is opened and the read then fails outright, ending the pass at exit `2` ("Is a
  directory (os error 21)") with the rejected document lost. Until 2026-10-14 this
  bullet gave each path a single verb, "the `--archive` path it writes and the `--input`
  path it reads", which the archive's own read falsifies; the commit that corrected it,
  `b5aad2a`, wrote the read in as an exact four bytes and left the deletion and the
  write probe out, and wrote the same figure into the *Summary* bullet and into *What
  the CLI reads* as well; `146393b` corrected the second of those for the branch that
  reads nothing and left its figure unqualified. All three now say *at most*. Neither
  library crate opens a file by name at all — and not only under the three spellings
  this bullet used to cite (`File::open`, `OpenOptions`, `fs::write`), which is a claim
  about three spellings and not about opening a file: `grep -rn 'fs::'
  crates/tokfold-core/src crates/tokfold-mcp/src` returns one line, `use std::fs::File`
  in `stdio.rs`, and `File` over the same two paths returns that line plus the two
  `File::from(…)` calls beside it and nothing else, while the control that both paths
  reach anything at all is `pub fn`, which returns 5 files in the first path and 7 in
  the second. `serve_stdio` in `tokfold-mcp` does build two `std::fs::File` values, but
  from duplicates of the descriptors it inherits on standard input and standard output,
  not from a path. A file you redirect standard output into is not a temporary file of
  tokfold's — it is where you asked the output to go — but it is on disk, and on
  `expand` it holds your original bytes verbatim (with `--rendering`, your values
  verbatim in rebuilt JSON).
- **A `cargo test` run is a different story, and the bullets above are
  about the shipped binary.** The workspace's own sources name a temporary directory in two
  places: `std::env::temp_dir`, in the `#[cfg(test)]` module `archive_identity_tests`
  in `crates/tokfold-cli/src/main.rs`, and `env!("CARGO_TARGET_TMPDIR")` — a
  directory under `target/`, not the system one — in `cli.rs`, `doctor.rs`,
  `expand_transcript.rs`, `hook_dry_run.rs`, `inspect.rs`, `json_keys.rs`, `limits.rs`, `report.rs` and `verify.rs` in `crates/tokfold-cli/tests`. Neither is compiled into a released binary: one
  is behind `#[cfg(test)]`, the other is in a `tests/` target. Two more writers
  arrive with the dev-dependency graph, so "only in tests, in two places" would
  understate it: `proptest 1.11.0` and `rusty-fork 0.3.1` pull in `tempfile 3.27.0`
  (`cargo tree --workspace -i tempfile`), and proptest saves failing seeds **into the
  source tree** — `crates/tokfold-core/tests/hostile.proptest-regressions` and
  `crates/tokfold-core/tests/roundtrip.proptest-regressions` both exist today. All of
  it is `[dev-dependencies]`, so none of it reaches a published binary.

## What the MCP server sends back

Everything the MCP server returns goes to its client, the agent host. The host
decides what enters the model's context and what it logs.

- **`tokfold_compress`** returns the rendering twice, as `content` text and as
  `structuredContent.rendering`. When there is an archive, it also returns
  `structuredContent.archive`, the archive in base64, and that holds the **complete
  original**. Measured on `{"a":1}` against a release build of commit `7827f72`
  (`cargo build --release -p tokfold-cli`, SHA-1 `637795cf…`, 1 262 112 bytes): the
  reply carried a 50-byte archive, base64-encoded, that decodes to a `TKFD` header
  followed by `{"a":1}` at offset 43. A client that logs or stores tool results
  therefore logs or stores the original too.
- **A reply with no archive is not a reply with nothing of yours in it.** That is the
  tool's other outcome, and it is the one a reader is likeliest to misread. When core
  declines to compress, `passthrough_outcome` in `crates/tokfold-mcp/src/tools.rs`
  answers `"compressed": false` with `reason` and `reasonCode` and **no `archive` at
  all** -- and the `rendering` it does return is your input byte for byte, as is the
  `content` text, so the complete original still leaves twice. Measured on a release
  build of commit `7827f72` (SHA-1 `637795cf…`) with the input
  `SECRET-MARKER-7c1d not json at all`: `structuredContent` held exactly `compressed`,
  `reason`, `reasonCode` and `rendering`, the marker appeared once in
  `structuredContent` and once in `content[0].text`, and `rendering` equalled the input.
  The refusal's own fields quote none of it -- `reason` is `CompressError`'s `Display`,
  which names an offset, a size, a depth or a limit and nothing else ("invalid JSON at
  byte 0: expected a JSON value" on that input), and the message it interpolates is one
  of 21 fixed literals in `crates/tokfold-core/src/tape.rs`, none of them built with
  `format!`. So on that path the double echo is the whole of the exposure, not part of
  it.
- **`tokfold_decompress`** returns the original **twice**, like `tokfold_compress`:
  once as `content[0].text` and once as `structuredContent.text`. Measured on a
  release build of commit `166873f` (`cargo build --release -p tokfold-cli`, SHA-1
  `834c01f2…`) with an
  archive of `{"secret":"hunter2","rows":[{"a":1},{"a":2}]}`: both fields carried
  that document in full. A client that stores only one of the two still stores the whole
  original. When the two copies do not fit the 32 MiB frame the reply carries one, in
  `structuredContent.text`; when one does not fit either, it is a `-32602` error that
  carries none of it.
- **`tokfold_estimate`** returns the statistics without the payload: no part of the
  input comes back, neither in the reply nor in either half of the tool result the
  reply is built from. Two tests hold that, one per layer, because neither can see the
  other's: `estimate_reports_stats_without_the_payload` in `tools.rs` reads the tool's
  `Outcome` -- the text block and `structuredContent` before anything wraps them --
  and `an_estimate_reply_carries_no_part_of_the_document` in `server.rs` reads the
  serialized line the server writes, which adds `isError`, `resultType` and `_meta`
  around those two. Each test carries a marker through documents that end in
  passthrough, minify, grid and tabular and asserts which one each reached; the reply
  test adds a fifth document of 108 900 bytes, because a leak conditional on size would
  sail past the other four, of 30, 246, 636 and 317 bytes. The reply test also sends
  each document to `tokfold_compress`, whose reply does carry the marker, so the absence it asserts is
  the tool's doing and not the fixture's. The compressing documents are the cases that
  matter: on a passthrough input there is no rendering for the reply to withhold in
  the first place.
- Every result also carries the server's name and version in `_meta`.
- **The experimental notice is not part of any reply, and the crate does not print
  it.** `EXPERIMENTAL_NOTICE` is a constant in `crates/tokfold-mcp/src/lib.rs`; the
  CLI's `cmd_mcp` (`crates/tokfold-cli/src/main.rs`) writes it to **standard error**
  before the loop starts, so it reaches the terminal or the host's log, not the
  JSON-RPC client. Measured on a release build of commit `166873f`
  (`cargo build --release -p tokfold-cli`, SHA-1 `834c01f2…`) with the input closed:
  standard error held exactly
  one line, byte-identical to that constant,
  saying the server is unhardened and unaudited and must not be used with production
  secrets.

## Environment variables

**tokfold's own code reads two environment variables at run time, both in `tokfold
doctor` alone** (true today): `HOME` — on Windows `USERPROFILE` when `HOME` is unset —
to find the Claude Code settings file and to expand a `~` in a hook command, and `PATH`,
to search it for `tokfold` (`home_dir` and `check_path` in
`crates/tokfold-cli/src/doctor.rs`). Neither value is printed whole: `HOME` appears inside
the settings path and an expanded `--log` path, `PATH` only as the directories that hold
a file named `tokfold`. No other subcommand reads a variable. `grep -rn 'std::env\|env!('
crates/*/src` finds, besides those three `std::env::var_os` calls and the
`std::env::split_paths` over `PATH`, the uses that read no variable: `std::env::temp_dir`
in `crates/tokfold-cli/src/main.rs`, which is inside the `#[cfg(test)] mod
archive_identity_tests` and so not in a released binary at all; `std::env::current_exe()`
in `doctor.rs`, which asks the loader for the binary's own path; and
`env!("CARGO_PKG_VERSION")`, in `crates/tokfold-mcp/src/protocol.rs` and twice in
`doctor.rs`, which cargo substitutes at compile time. That glob
reaches no test target, so it says nothing about them; the rest of this paragraph
comes from running it again over `crates/*/tests`. The test targets add five more
compile-time substitutions — `env!("CARGO_BIN_EXE_tokfold")` and
`env!("CARGO_TARGET_TMPDIR")`, and also `env!("CARGO_PKG_VERSION")` in
`crates/tokfold-cli/tests/cli.rs` and `doctor.rs`, `env!("CARGO_PKG_DESCRIPTION")` in
`crates/tokfold-mcp/tests/experimental_notice.rs` and `env!("CARGO_MANIFEST_DIR")` in
`crates/tokfold-core/tests/golden.rs`. At run time they read two
variables, not one. `PROPTEST_CASES` is read by the test code itself, with
`std::env::var`, in both `crates/tokfold-core/tests/roundtrip.rs` and
`crates/tokfold-core/tests/hostile.rs`, over and above `proptest`'s own sweep of it
and its siblings through `env::vars_os` in
`proptest-1.11.0/src/test_runner/config.rs`. And `PATH` is searched by
`std::process::Command` on behalf of the two programs that
`crates/tokfold-cli/tests/cli.rs` spawns by bare name, one of which `report.rs` beside
it spawns too, as this document's
*First-party code* bullet records. One further `std::env` call in `cli.rs` reads no
variable at all: `std::env::current_exe()` asks the loader. None of this reaches a
released binary, and none of it bears on the sentence this section opens with. The
tests of `doctor` clear the environment of every run of the binary and set `HOME` and
`PATH` themselves (`Env::command` in `crates/tokfold-cli/tests/doctor.rs`). The
shipped binary does read some variables through its dependencies and the standard
library:

| Variable | Read by | Effect |
|---|---|---|
| `NO_COLOR`, `CLICOLOR`, `CLICOLOR_FORCE`, `TERM`, `CI` | `anstream` (via `anstyle-query`), used by `clap` | Whether help and error text is coloured. |
| `RUST_BACKTRACE`, `RUST_LIB_BACKTRACE` | the standard library, for `anyhow` errors and for panic messages | Whether an `anyhow` error captures a backtrace (the CLI prints errors with `{:#}`, which does not show one) and whether a panic message prints one. |

`clap` reads the command line (`std::env::args_os`). It does not read `COLUMNS` or
`LINES`, because its `wrap_help` feature is not enabled: the workspace `Cargo.toml`
adds `derive` to clap's default features, and `wrap_help` is not one of them
(`cargo tree -p tokfold-cli -e features -i clap`). None of these variables changes
what is compressed, and none is sent anywhere.

The table is an enumeration, so here is how it was derived and what it leaves out. The
graph is the CLI's own, 34 crates (`cargo tree -p tokfold-cli`) — 33 of them with
`--edges normal`, the 34th being `version_check 0.9.5`, which enters only as the build
dependency of `generic-array`. It is the graph cargo resolves for this host
(`aarch64-apple-darwin`), and a Windows graph is not this one plus the `cfg(windows)`
entries `anstream` and `anstyle-query` declare. Resolved on its own (`cargo tree -p
tokfold-cli --target x86_64-pc-windows-msvc`) it is 37 crates against 34 here, 36
against 33 with `--edges normal`: four enter and one leaves. The four are
`anstyle-wincon 3.0.11` and `windows-sys 0.61.2`, which are those two declared entries,
then `once_cell_polyfill 1.70.2` and `windows-link 0.2.1`, which come a ring further in
— `anstyle-wincon` declares its own `[target."cfg(windows)".dependencies]` on
`once_cell_polyfill` and `windows-sys`, and `windows-sys` declares one on
`windows-link`. The one that leaves is `libc 0.2.186`, which reaches this host through
`sha2 → cpufeatures` and is in no Windows graph, so neither graph is a subset of the
other. `aarch64-pc-windows-msvc` resolves to the same set as `x86_64-pc-windows-msvc`.
None of the four that enter reads the environment — `env::var`, `env::vars`,
`env::set_var`, `env::remove_var`, `use std::env` and `use core::env` match nothing
anywhere in them, tests and examples included, and none of the four has a build script —
so this table's five variables are the Windows package's five as well, measured on its
graph rather than inferred from this one. None of the feature sets this derivation
quotes is target-conditional. Sweeping all 34 for `env::var`, `env::vars`,
`env::set_var` and `env::remove_var`, with each crate's `src/` tree counted separately
from its build script and with examples, benches and tests skipped, matches nine crates
rather than one, so here are the eight that do not reach the table. A second pass for
`use std::env` and `use core::env` imports — which is what would let an unqualified call
hide from the first — adds no crate and one file, `clap_builder`'s
`src/builder/command.rs`, whose import is for `env::args_os`, the command line.

Seven of the eight read the environment while the build runs, on the build machine, and
none of those reads is compiled into the binary: `clap_derive 4.6.1` is a proc macro
and reads `CARGO_PKG_NAME`, and any variable an attribute names, while it expands the
derive (`src/derives/parser.rs`, `src/item.rs`); `version_check 0.9.5` is a library
that build scripts call — `generic-array`'s does — which is how `RUSTC` and `RUSTFLAGS`
come to be read at all; and `anyhow 1.0.103`, `libc 0.2.186`, `proc-macro2 1.0.106`,
`quote 1.0.46` and `thiserror 2.0.18` read it only in their own `build.rs`. The eighth
crate, `clap_builder 4.6.0`, is the only one whose matches sit in `src/` beside code
that ships, and none of its eight matches is live: six are lines of doc examples, one
is `parse_env` in `src/output/help_template.rs` behind `#[cfg(feature = "wrap_help")]`,
and the last is `Arg::env` in `src/builder/arg.rs` behind `#[cfg(feature = "env")]` —
the one site in this graph that would read a variable named by the program rather than
a fixed one. The features enabled for that crate are `color`, `error-context`, `help`,
`std`, `suggestions` and `usage`
(`cargo tree -p tokfold-cli -e features -i clap_builder`), so neither function is
compiled, and nothing in `crates/tokfold-cli/src` calls `Arg::env` — with the feature
off, such a call would not compile.

That leaves `anstyle-query 1.1.5` as the only crate in the graph that reads the
environment at run time, and it names six variables at eight sites: `CLICOLOR`,
`CLICOLOR_FORCE`, `NO_COLOR`, `TERM` (three sites), `COLORTERM` and `CI`. The table
carries five of them. `COLORTERM` is left out because `anstyle_query::truecolor()` is
the only function that reads it and nothing in this graph calls that function. The
crate is reached only through `anstream`'s `auto` feature
(`cargo tree -p tokfold-cli -e features -i anstyle-query`), and neither `clap` nor
`clap_builder` names `anstyle-query` in its sources or its manifest, so `anstream` is
its only caller — and `anstream`'s sources name seven of its items: the six functions
that read the table's five variables, `clicolor`, `clicolor_force`, `no_color`,
`term_supports_color`, `term_supports_ansi_color` and `is_ci`, plus
`windows::enable_ansi_colors`, which reads none. On this host that leaves one public
function unnamed, `truecolor`, because the crate has eight here; a Windows build has
nine, and `anstream` leaves out two. The ninth is
`windows::enable_virtual_terminal_processing`, which is `#[cfg(windows)]` and so is not
compiled on this host at all, and which `anstream 1.0.0` names in no file of its own. It
reads no variable either — it calls `GetConsoleMode` and `SetConsoleMode` on the stdout
and stderr handles — and on Windows its body runs whether or not it is named, because
the `enable_ansi_colors` anstream does call reaches the same crate-private function one
step further in. The three `TERM` sites are why the variable count is the same on both
platforms: one is `#[cfg(not(windows))]` and the other two `#[cfg(windows)]`, so a build
compiles the one or the two, and `TERM` is read either way; no other read in the crate
sits behind a `cfg` at all. So the Windows package this project publishes reads these
same five variables through `anstyle-query`, and the four crates its graph adds read no
variable at all, which is where the claim that it reads no sixth is measured;
`truecolor` is the only reader of `COLORTERM` on either platform.

Grepping `truecolor` over `anstream`, `clap`, `clap_builder`, `colorchoice` and the
other `anstyle*` sources matches nothing, each of those crate directories measured whole
rather than only its `src/`. Inside `anstyle-query` it matches four times, not three:
its doc line, its signature and the string it compares against, all in `src/lib.rs`, and
a fourth in `examples/query.rs`, which calls `anstyle_query::truecolor()`. That fourth
is the one kind of match the argument is about, and it changes nothing, because cargo
builds a package's examples only for the package being developed, never for a
dependency. The binary says the same from the other end: in a release build of `4c5864a`
(`cargo build --release -p tokfold-cli`, SHA-1 `637795cf…` at 1 262 112 bytes, macOS
Darwin 27.0.0 arm64, rustc 1.97.0), `TERM`, `CLICOLOR`, `NO_COLOR` and `CLICOLOR_FORCE`
are all present in the string data and `COLORTERM` is absent. The table's fifth name,
`CI`, is two bytes and cannot be told from neighbouring text, so it is evidence neither
way; and because Rust string literals carry no terminator, the four that are there sit
inside longer runs — `TERMCLICOLORNO_COLOR` is one of the two — so the search has to be
for a substring, and a whole-line match for any of them finds nothing. The two `RUST_*`
variables are the standard library's, not a dependency's. The optional `tiktoken`
feature was not in the measured graph, so this table does not cover it.

## The npm launcher

The `tokfold` npm package is a small Node.js launcher (`npm/tokfold/bin/tokfold`).
It locates the native binary for your platform and runs it.

- **No install scripts.** Neither the launcher's `package.json` nor any platform
  package's `package.json` has a `scripts` field, so installing runs no tokfold code.
  The platform binary arrives as an `optionalDependencies` entry that npm selects by
  `os` and `cpu`.
- **No network.** `bin/tokfold` requires only `node:fs`, `node:os`,
  `node:child_process` and `lib/resolve.js`; `lib/resolve.js` requires only
  `node:path` and the launcher's own `package.json`. Neither file opens a connection.
- **No environment reads.** Neither file reads `process.env`. The binary is spawned
  with Node's default environment handling, and every variable whose name and value
  are valid UTF-8 reaches it unchanged: with such an environment a child spawned
  through the launcher and the same child run directly see byte-identical entries
  (measured on macOS, 57 of 57). A variable whose bytes are *not* valid UTF-8 does
  not survive the trip, because `spawn` without an `env` option does not hand on the
  caller's `environ` -- it serialises `process.env`, a JavaScript object of decoded
  strings, back into `KEY=value` pairs. Measured: a value of `0xFF 0xFE 0x80` arrives
  as nine bytes, `0xEF 0xBF 0xBD` three times, one U+FFFD per undecodable byte; and a
  name that is not valid UTF-8 is absent from `Object.keys(process.env)` altogether,
  so the pair is never built and the variable does not reach the binary at all. None
  of the variables tokfold itself reads (*Environment variables*) has a name or a
  meaningful value outside ASCII, so this changes no tokfold behaviour -- it is
  recorded because "unchanged" otherwise reads as a promise about every environment.
- **No files written.** `node:fs` is used only to write the launcher's own error
  messages to standard error (`fs.writeSync(2, …)`).
- **Arguments and streams pass straight through, with one decoding caveat on the
  arguments.** The binary receives `process.argv.slice(2)` and the caller's standard
  input, output and error (`stdio: "inherit"`). The streams are inherited
  descriptors -- nothing is copied, decoded or buffered by the launcher, which is why
  it never sees the data. The arguments take the same UTF-8 round trip as the
  environment above, so an argument byte that does not decode is replaced: measured,
  an `--input` path ending `caf` `0xE9` `.json` reaches the binary with that `0xE9`
  rewritten as `0xEF 0xBF 0xBD`. Run directly the bytes survive, because the binary
  takes its paths as `PathBuf` from clap's `args_os`. On this platform no file is
  lost that way: APFS refuses to create a name holding an undecodable byte at all
  (`EILSEQ`, errno 92, measured), so there is nothing for the rewritten path to miss.
  On a filesystem that accepts arbitrary bytes in a name this has not been measured.
- **One process report on Linux.** To tell glibc from musl, `isMusl()` in
  `npm/tokfold/lib/resolve.js` calls `process.report.getReport()`. It does this only
  on Linux. Node builds that report in memory, and the environment variables are one
  of the eleven top-level keys it holds, so naming them alone understates it.
  Enumerated on Node v26.7.0 on this macOS box — where the call is not on the
  launcher's path, and is made here only to see the shape — the report is 45 843 bytes
  of JSON over `header`, `javascriptStack`, `javascriptHeap`, `nativeStack`,
  `resourceUsage`, `uvthreadResourceUsage`, `libuv`, `workers`,
  `environmentVariables`, `userLimits` and `sharedObjects`. Its `header` carries the
  process's whole `commandLine` with every argument, its `cwd`, its `processId` and
  `threadId`, the machine's `host` name, the OS and CPU inventory (10 entries here), a
  wall-clock `dumpEventTime` and `dumpEventTimeStamp`, and 17 `networkInterfaces`
  entries with their MAC and IP addresses — the first of them
  `{"name":"lo0","internal":true,"mac":"00:00:00:00:00:00","address":"127.0.0.1",…}`.
  `sharedObjects` lists 414 loaded library paths, and `environmentVariables` has one
  entry per `process.env` key: 51 here, and the control is that the two counts are
  equal. The byte figure moves run to run with the command line, the stacks and the
  environment it copies, so it is a scale and not a constant. The launcher reads one
  field out of all of that, `header.glibcVersionRuntime`, and discards the rest:
  nothing is written and nothing is sent anywhere. The Linux field set is not measured
  here, and the control that the difference between the platforms is real rather than
  assumed is that `'glibcVersionRuntime' in r.header` is **false** on this box, which
  is why the call sits behind a Linux check at all.

## Keeping this document true

Each statement above about what the code *does* names the code that makes it true,
the measurement that showed it, or a section of this document that names one of those
— the same rule the header states, and it is worth stating twice only if both say the
same thing. A change to a named place can falsify a sentence here.

The network ban on dependencies is the one statement above marked **enforced** and the one
with a gate that exists for it — `deny.toml`'s `[bans]` list, run by the `deny` job in
`.github/workflows/ci.yml` — while the archive modes are pinned by a test answering
for a claim in [`threat-model.md`](threat-model.md), not for this file. No check
anywhere compares a sentence here with the fact behind it, because nothing in the
build reads this document: `git grep 'privacy\.md' -- crates .github fuzz Cargo.toml`
returns nothing, and so does the looser `privacy`, so that silence is not an artefact
of the spelling. The control that the pathspec set reaches code at all is `tokfold`,
and it has to be counted per element, because one total certifies no element of a
four-part pathspec: had `fuzz` been untracked, the total would still look healthy and
the claim about `fuzz` would be empty. It matches 28 of the 43 tracked files under
`crates`, 2 of 3 under `.github`, 16 of 1353 under `fuzz`, and `Cargo.toml` itself —
47 of 1400 in all, measured 2026-10-14 with git 2.54.0. Which matcher ran is worth
naming for this section's two shell greps and not for its two `git grep` runs, because
`git grep` is git's own: the shell `grep` here answers from ugrep 7.8.4 and from BSD
grep 2.6.0, with the same counts from both. This sentence read "four files" between
`f220e42` and this correction, both on 2026-10-14.
Everything marked "true today" needs a reviewer to re-read this file when the named
code changes.
