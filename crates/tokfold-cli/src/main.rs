//! `tokfold` — the one shipped binary for the reversible context-compression engine.
//!
//! Ten subcommands sit on top of [`tokfold_core`]:
//!
//! * `compress` — read input, emit the token-reduced rendering, optionally persist a
//!   recovery archive. Compression is an optimization, never a gate: a
//!   [`CompressError`](tokfold_core::CompressError) forwards the original bytes
//!   unchanged and exits `0`. That path also *deletes* an archive left at
//!   `--archive` by an earlier run, because an archive that no longer describes the
//!   bytes on stdout is worse than no archive at all. It deletes nothing else: it
//!   resolves the path first, opens nothing that is neither a regular file nor a
//!   directory, and removes only a file that opens with the `TKFD` magic and still
//!   has the identity it was inspected under. Anything else it can inspect — and any
//!   file behind a descriptor spelling the archive write cannot open — is left as it
//!   was found and reported on stderr. Clearing the slot can still fail the command: if the
//!   slot cannot be inspected or cleared, nothing is emitted and the exit
//!   is `2`, the same rule as a failed archive write. It is not the only thing that
//!   can — writing the passthrough to stdout can too, on any I/O error that does not
//!   mean the reader has gone, which is two kinds and not one: see [`is_reader_gone`].
//!   What survives a `CompressError` is the *payload*, not the command.
//! * `expand` — reconstruct the exact original from a recovery archive. Fail-closed:
//!   any integrity error exits `3` and emits nothing. With `--rendering` it reads a
//!   rendering instead and emits the JSON it describes through
//!   [`tokfold_core::decode`](fn@tokfold_core::decode) — semantically equal to the
//!   compressed input, not necessarily its bytes — and a text it cannot decode exits
//!   `3` the same way. With `--tool-use-id` as well it reads a Claude Code transcript,
//!   finds the result of that tool call, and decodes the rendering `hook` left there as
//!   it decodes the same text alone; a transcript from which it cannot take one rendering
//!   exits `2`. See the `transcript` module.
//! * `inspect` — print the header fields of a recovery archive without expanding it:
//!   it reads the file's length and its header, at most 52 bytes and no payload byte,
//!   checks what `expand` checks before the checksum, and exits `3` on a fault. It
//!   verifies no checksum; see the `inspect` module.
//! * `stats` — report what a compression pass would achieve, without emitting the
//!   payload.
//! * `mcp` — serve the engine as Model Context Protocol tools over stdio. It prints
//!   the crate's experimental notice to stderr before serving anything: the server
//!   sits in the secrets path and has never been through a hardening audit. It
//!   shipped in the 0.0.1 npm release, and is in 0.0.2, in exactly that state — labelled
//!   experimental at every layer a user can meet (the stderr notice, the subcommand's help text,
//!   the README, and this paragraph) rather than held back until it is hardened.
//! * `hook` — act as a Claude Code `PostToolUse` hook: replace an MCP tool's result
//!   with its rendering when an encoder shrinks it, and otherwise print nothing; with
//!   `--dry-run` it only logs what it would have done. Once
//!   its arguments parse it exits `0` whatever the event holds, so that the hook's own
//!   failure is never what Claude Code reports beside a result that was fine; see the
//!   `hook` module.
//! * `bench` — measure what the engine would save on a directory of Claude Code
//!   transcripts: per tool, per result class, per MCP server and per profile, and as
//!   a share of the bill those transcripts record. It reads only the files its path
//!   names, standard input when that is the path, writes nothing but its report, and
//!   prints aggregates and tool and server names, never content; see the `bench` module. A result that is a rendering already is counted as found, in a
//!   class of its own. With `--payloads` it measures a directory of saved results
//!   instead, one per `.json` file, and prints aggregates alone.
//! * `report` — sum the lines `hook --log` wrote: per outcome, per tool and per MCP
//!   server, with the bytes and tokens the replaced results saved. It reads that one
//!   file and prints names and numbers; see the `report` module.
//! * `doctor` — check an installation and change nothing: this build's features, the
//!   `tokfold` on `PATH`, the hook in the Claude Code settings file and whether its log
//!   can be appended to. It writes no file and runs no other program; see the `doctor`
//!   module.
//! * `verify` — decode a rendering as `expand --rendering` does and say by the exit code
//!   whether the JSON it describes equals an original as a value tree. It reads the two
//!   files it names and prints one line; see the `verify` module.
//!
//! Exit codes are normative: `0` success, `2` bad input (usage, I/O, an input the
//! compressor rejects on `stats`, or a transcript `expand --tool-use-id` cannot take one
//! rendering from), `3` a corrupt, empty, or otherwise unrecoverable
//! archive on `expand`, a rendering `expand --rendering` or `verify` cannot decode, or
//! an archive in whose header `inspect` finds a fault, `4` a `verify` whose two files
//! differ. Those are the codes the process *chooses*: a process killed by a signal returns none of
//! them, and the CLI README says what a caller should make of a code outside that
//! set.
//! A downstream that closes the pipe early (`… | head`) is a clean exit, never an
//! error. `anyhow` is confined to this binary; the library crates never depend on it.
//!
//! `mcp` exits `0` when the client closes the stream — on clean end-of-input and on a
//! broken pipe alike, since a client that hangs up has ended the session rather than
//! failed it. Earlier in development this subcommand was an unimplemented stub that
//! always exited `69`; that code is gone now that it does something.

#![forbid(unsafe_code)]

use std::fmt::{self, Write as _};
use std::fs;
use std::io::{self, Read, Seek as _, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand, ValueEnum};
use tokfold_core::format::MAGIC as ARCHIVE_MAGIC;
use tokfold_core::{
    Candidate, CandidateVerdict, Compressor, Config, EncoderId, Profile, Stats, TokenEstimator,
};

mod bench;
mod doctor;
mod hook;
mod inspect;
mod replace;
mod report;
mod transcript;
mod verify;

/// Bad usage, an I/O failure, an input the compressor rejects on `stats`, or a transcript
/// `expand --tool-use-id` cannot take one rendering from.
const EXIT_BAD_INPUT: u8 = 2;

/// A corrupt, empty, or otherwise unrecoverable archive handed to `expand`, or a
/// text `expand --rendering` or `verify` cannot decode.
const EXIT_CORRUPT: u8 = 3;

/// Left-hand column width for the aligned `stats` report.
const STATS_LABEL_WIDTH: usize = 20;

/// The exit-code half of the stream contract, identical on every screen that claims
/// it.
///
/// A macro rather than a `const` because the screens below are assembled with
/// `concat!`, which takes literals only, and clap's `after_help` wants a
/// `&'static str` it can print as-is.
macro_rules! exit_codes {
    () => {
        "Exit codes: 0 success, including a `compress` whose input the engine rejects \
         and forwards unchanged; 2 usage, I/O, an input rejected by `stats`, or a \
         transcript `expand --tool-use-id` cannot take one rendering from; 3 a \
         corrupt, empty, or otherwise unrecoverable archive on `expand`, or a \
         rendering `expand --rendering` cannot decode."
    };
}

/// The stream and exit-code contract for `compress` and `expand`, appended to their
/// `--help` screens.
///
/// It lives in the help output rather than only in a README because the callers who
/// most need it — shell pipelines and agent harnesses that branch on `$?` — are
/// exactly the ones that will never open the README, and those callers reach for
/// `tokfold compress --help`, not the bare root screen. clap does not propagate
/// `after_help` down a subcommand tree, so each screen has to opt in by hand.
///
/// There are three screens rather than one because one text was not true of all of
/// them. `stats` gets [`STATS_STREAM_AND_EXIT_HELP`]: it writes no payload, which is
/// the whole difference between it and `compress`, and this text used to tell its
/// callers the opposite, below the subcommand's own description on the same screen. The root
/// screen gets [`ROOT_STREAM_AND_EXIT_HELP`], because it also lists `mcp`, which is
/// not in this contract at all.
const STREAM_AND_EXIT_HELP: &str = concat!(
    "Input is read from standard input unless --input names a file. The payload goes \
     to standard output and every diagnostic to standard error, so it can be piped \
     onward without filtering.\n\n",
    exit_codes!()
);

/// The same contract as [`STREAM_AND_EXIT_HELP`], corrected for the one payload
/// subcommand that emits no payload.
const STATS_STREAM_AND_EXIT_HELP: &str = concat!(
    "Input is read from standard input unless --input names a file. `stats` writes no \
     payload: the measurement report goes to standard output and every diagnostic to \
     standard error. The pass still runs the compressor and drops the rendering it \
     builds; none of it reaches either stream.\n\n",
    exit_codes!()
);

/// The contract as stated on the root screen, which lists a subcommand the other two
/// texts do not cover.
///
/// `mcp` is deliberately outside the contract: it speaks a JSON-RPC stream rather
/// than reading a payload, has no `--input`, and never exits 3, so most of this text
/// would be false there rather than merely redundant. It can still exit 2 — a
/// transport failure reaches the same error arm as any other — which is why the
/// exclusion rests on the stream description and not on the exit codes alone. The
/// root screen is the one place a reader sees `mcp` listed beside the others, so it
/// is the one place that has to say so.
const ROOT_STREAM_AND_EXIT_HELP: &str = concat!(
    "For `compress`, `expand` and `stats`: input is read from standard input unless \
     --input names a file, and every diagnostic goes to standard error. `compress` and \
     `expand` write their payload to standard output; `stats` writes a measurement \
     report there and no payload. `mcp` is outside this contract: it speaks a JSON-RPC \
     stream, takes no --input, and never exits 3. So is `hook`: it reads one Claude \
     Code hook event and, run as a hook with arguments it accepts, always exits 0. And \
     so is `bench`: it reads the \
     Claude Code transcripts (with --payloads, the saved tool results) under PATH, takes \
     no --input, reads standard input only when PATH names it, and \
     writes nothing but its report. And so is `report`: it reads the log file LOG, takes \
     no --input, reads standard input only when LOG names it, and writes nothing but its \
     report. And so is `inspect`: it reads the header of the archive file ARCHIVE, takes no \
     --input, reads standard input only when ARCHIVE names it, writes nothing but its \
     report, and exits 3 when it finds a fault in that header. And so is `doctor`: it takes no \
     --input, never reads standard input, reads the Claude Code settings file and writes \
     nothing but its report. And so is `verify`: it reads the files ORIGINAL and RENDERING, takes no \
     --input, reads standard input only when one of them names it, writes nothing but one \
     line, and exits 4 when the two differ and 3 when RENDERING does not decode.\n\n",
    exit_codes!()
);

/// The contract for `hook`, which shares none of the payload subcommands' stream text.
const HOOK_HELP: &str = "Reads one Claude Code hook event (JSON) on standard input. When the \
     event is PostToolUse, its tool_response is a string or an array of content blocks, and \
     an encoder other than passthrough wins on that string, or on the text of at least one \
     text block, with a rendering cheaper than that text -- shorter in bytes, \
     or with --tokenizer cl100k|o200k strictly fewer tokens in that tokenizer -- prints \
     {\"hookSpecificOutput\":{\"hookEventName\":\"PostToolUse\",\"updatedToolOutput\":\"<rendering>\"}} \
     on standard output. For an array, updatedToolOutput is the same array: each text block \
     is judged on its own text, the winners' texts are replaced in place, and every other \
     block and field keeps its value and its place. Otherwise it prints nothing and Claude Code keeps the original \
     result. A built-in tool's result arrives as an object and is always left alone.\n\n\
     Exit code: always 0 as a hook once its arguments parse, so the hook never reports \
     a failure of its own beside the result; a malformed \
     event, a read error, a rejected input and a --tokenizer this build cannot count \
     with all leave the result unchanged, and so does a --log that cannot be written, \
     which is skipped without a word. Arguments this build refuses -- an unknown flag, \
     a misspelt value, --matcher without --print-config, --dry-run without --log -- exit 2 with a usage message \
     before the event is read, as for every subcommand. --print-config exits 2 if this \
     build cannot count with its --tokenizer, if a --log path cannot be made absolute \
     or is not UTF-8, or if it cannot write the snippet.\n\n\
     Log: with --log PATH each run appends one line of JSON to PATH -- the tool's name, \
     an outcome code and the byte and token counts, never the result itself. For a result \
     of several texts the outcome is the best any of them got, the counts are sums over the \
     outcomeTexts texts that got it, and texts is how many there were.\n\n\
     Dry run: with --dry-run, which needs --log, the hook decides and logs in the same way \
     but writes no reply, so Claude Code keeps every original result. A run that would have \
     replaced a result logs would_replace in place of replaced, with the same numbers.\n\n\
     Install: tokfold hook --print-config, and merge the printed object into \
     ~/.claude/settings.json or a project's .claude/settings.json. The command it prints \
     carries --profile and --tokenizer when they differ from their defaults, --dry-run \
     when it is given and --log as an absolute path; --matcher \
     REGEX installs it for the tools REGEX selects instead of every MCP tool.";

/// The contract for `bench`, which reads a tree of transcripts rather than one input.
const BENCH_HELP: &str = "Without --payloads: reads the regular *.jsonl files under PATH (or PATH itself, when it \
     is a regular file) as Claude Code transcripts; standard input only when PATH names it, \
     as /dev/stdin does with a file redirected to it; no network, no file written. Symbolic \
     links and special files inside the tree are skipped and counted, never opened, and each file is read only up to the length it had when it \
     was opened. The report prints counts, token sums, ratios and shares, and the names of \
     the tools whose main-chain results it measured and of the MCP servers those names carry; \
     never a result, a message or a path inside the tree. On Unix a run whose standard output \
     is redirected into a file it would read is refused before any is read, with --payloads \
     too; with > the shell has emptied that file by then.\n\n\
     Every main-chain tool result (a copy the same file repeats before the next compaction \
     counts once) is compressed with --profile, each of its text blocks on \
     its own, and a text is replaced only when an \
     encoder other than passthrough wins with a rendering shorter in bytes (the rule tokfold \
     hook applies under its default --tokenizer heuristic); a result counts as replaced when \
     one of its texts is; --tokenizer only chooses what the texts are counted with. Each number is \
     printed beside the tokenizer and the profile it was measured with. A failed MCP call does \
     not reach the hook, so its result is counted apart and left out of the hook matcher and \
     server rows. Shares of the bill \
     mix units: tool results in the chosen tokenizer's tokens, the bill in the tokens Claude \
     reported in each request's usage.\n\n\
     Three breakdowns explain each ratio: the results by class under --profile (refused by \
     the engine and why, no encoder won, already replaced, an encoder won but the rendering is \
     not shorter in bytes, replaced -- the last two per encoder), the mcp__ results rolled up by server (the \
     name between mcp__ and the next __ or the end), and all three profiles side by side \
     whichever one --profile names.\n\n\
     A transcript recorded with the hook installed holds renderings where the results were. A \
     text that opens as a rendering and decodes is compressed under no profile, and every row, \
     distribution and share counts it as found: they show what is still to save, not what the \
     hook has saved. The class already replaced holds such results, and gives beside their \
     tokens those of the JSON they decode to. That is a reconstruction, equal to the original \
     as JSON values and not in every byte, and it enters no other figure. That a text decodes \
     does not show who wrote it. The same holds in sidechain records and with --payloads.\n\n\
     A distribution follows, where every result weighs the same: under each profile, the \
     number of results, the median of tokens after over tokens before (of an even number, the \
     mean of the middle two) and the share left unchanged, over all results and over those of \
     1000 tokens or more, counted with --tokenizer.\n\n\
     Results in sidechain records, which are subagents', are in none of those tables. A last \
     section judges them by the same rule and gives, for all their tools and for the hook \
     matcher, the results, tokens and ratio under each profile and the distribution. There an \
     id counts once per file, and not when the main chain of that file holds it too; a copy \
     in another file counts again. They are measured in tokens and not priced: the bill and \
     its shares are the main chain's.\n\n\
     --since and --project test each record, main chain and sidechain alike, by its own \
     timestamp and cwd; the file's modification time is not read. A record that fails either \
     is read for its structure only (its tool_use names a call, its compaction ends earlier \
     results' lives, its result ids make later copies repeats) and counted in no figure: its \
     results are not measured, and its request is not billed nor charged to any result. A \
     line under the header says what was left out, by reason, and how many results and \
     requests that was. So a share is of the bill of the admitted requests. --top cuts the \
     tool table alone: the sums, the server table and every later table hold every tool.\n\n\
     --base-price PRICE prints the bill, the tool results' cost and the savings in money as \
     well: PRICE is what one million base-input units (uncached input tokens) cost, in any \
     currency; no price or currency is built in. The amounts are a model, not an invoice: \
     the recorded usage at the fixed multipliers, the results counted with --tokenizer, and \
     nothing a transcript does not record. The sidechain section is not priced.\n\n\
     With --payloads, PATH holds saved tool results instead: every regular file whose name \
     ends in .json (or PATH itself, when it is a regular file) is one result, its bytes taken \
     as found, judged by the same rule. The same entries are skipped, and the same limits on \
     reading hold. An empty file is counted apart and is no result; a file that is not UTF-8, \
     or that the engine refuses, is a result left unchanged. Files with equal bytes are \
     separate results. The report is the three profiles side by side and the distribution; a \
     file records no request and no tool name, so it holds no bill, no tool or server rows and \
     no hook matcher column, and --json leaves their keys out. No file name is printed.\n\n\
     Exit codes: 0 report printed, with every file or subdirectory that could not be read \
     counted in it; 2 a PATH that is missing, not a directory or regular file, a directory \
     that cannot be listed or in which no .jsonl file (with --payloads, no .json file) was \
     found, a standard output redirected into a file it would read, a --tokenizer this \
     build cannot count with, a --since, --project, --top or --base-price that is malformed \
     or given with --payloads, or a report that cannot be written.";

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => return parse_failure(&err),
    };
    match run(&cli) {
        Ok(code) => code,
        Err(err) => {
            // I/O and usage failures land here; `{err:#}` prints the whole context
            // chain on one line. Everything reaching this arm is a bad-input error.
            warn(format_args!("tokfold: {err:#}"));
            ExitCode::from(EXIT_BAD_INPUT)
        }
    }
}

/// Finish a command line that did not parse into a command: `--help`, `--version`, or
/// a usage error.
///
/// Text bound for a terminal goes through clap's own printer, which picks colours for
/// the stream it writes to and exits `2` or `0`. Help and version text bound for
/// anything else is written through [`write_stdout`] instead; a usage error bound for
/// anything else goes to [`usage_failure`], which is this branch's mirror on standard
/// error. clap prints through `io::stdout()`, which treats `EBADF` as success, so
/// `tokfold --help 1<file` exited `0` having printed nothing; through [`write_stdout`]
/// that is a write failure and exits `2`.
///
/// One carve-out survives, and it belongs to clap's printer rather than to terminals in
/// general. A *terminal* opened read-only as stdout still takes clap's path, so the help
/// or version text is lost and nothing is reported. Measured on macOS arm64 against the
/// release binary `cargo build --release --workspace --all-features` produces (SHA-1
/// `ca2cfc4a`, 2026-10-01; that hash is what commit `166873f` builds, measured
/// 2026-10-14, while `181ec00` builds `30e93939`) through
/// `openpty()` plus a read-only `open()` of `ttyname(slave)`:
/// `--help` and `--version` exit `0` with no byte on the master and nothing on standard
/// error, with `TERM` unset and with `TERM=xterm-256color` alike. `compress` and `stats`
/// fed a real document through that same read-only pty exit `2` and name the stream
/// (`writing to standard output: Bad file descriptor (os error 9)`), exactly as they do
/// through a read-only regular file, so the carve-out does not widen to the commands
/// that write a payload.
///
/// The build command is part of that binary's identity, and a hash names bytes rather
/// than a tree: `cargo build --release -p tokfold-cli` gives `834c01f2` for commit
/// `166873f` and `637795cf` for `181ec00`. The **feature set** is what
/// separates the two, not the package selection, which only decides which packages a
/// feature flag can reach — measured 2026-10-14 at `181ec00`, `--release --workspace`
/// with default features is byte-identical to `637795cf`, and so is `-p tokfold-cli
/// --all-features`, since `--all-features` applies to the selected packages and this
/// crate declared no `[features]` table at that commit. It declares `tiktoken` now,
/// forwarding to the core feature for `stats --tokenizer`, so the same command links
/// the exact tokenizers today and is not a default-feature build. Widening to `--workspace` puts `tokfold-core`
/// in reach of `--all-features`, which turns on both its `tiktoken` and its
/// unimplemented `hf`; `tiktoken` alone, as `-p tokfold-cli --features
/// tokfold-core/tiktoken`, gives `d8910026` at the same 1 263 776 bytes as `30e93939`
/// and different bytes. Until 2026-10-14 this paragraph said "the same tree gives
/// `834c01f2`" — true of `166873f`, not of the tree the sentence sits in. A source fingerprint
/// is *not* part of it. This sentence used to name one, `9ee10cd2` over
/// `find crates fuzz -name '*.rs' | sort | xargs cat`; that derivation covers the test
/// files, which no binary links, so an edit to `tests/cli.rs` retired the fingerprint
/// while `ca2cfc4a` stayed byte-identical.
///
/// The two printers are not interchangeable, which is what the terminal branch is for.
/// On a read-write pty `--help` renders 1 185 bytes with `TERM` unset: the 1 167 of the
/// [`write_stdout`] path plus the 18 `\r` the pty's `ONLCR` inserts, byte-identical once
/// those are removed. With `TERM=xterm-256color` it renders 1 301, whose 1 283 carry
/// ANSI escapes the [`write_stdout`] path never emits. A rendering measured without its
/// `TERM` is a claim about one environment, not about the branch.
///
/// No test reaches the carve-out. Driving it needs a pty, so it needs `openpty`, so it
/// needs a `libc` dev-dependency on this crate, and that is the owner's call; the probe
/// is described here so it can be rebuilt without rediscovering its shape. The spelling
/// `tokfold --help 1</dev/tty` is *not* what was measured: it needs a controlling
/// terminal, which a test harness does not have.
fn parse_failure(err: &clap::Error) -> ExitCode {
    use clap::error::ErrorKind;
    use std::io::IsTerminal as _;
    let is_text = matches!(
        err.kind(),
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
    );
    if !is_text {
        return usage_failure(err);
    }
    if io::stdout().is_terminal() {
        err.exit();
    }
    match write_stdout(err.render().to_string().as_bytes()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(write) => {
            warn(format_args!("tokfold: {write:#}"));
            ExitCode::from(EXIT_BAD_INPUT)
        }
    }
}

/// Print a clap usage error to standard error in one write and return its exit code.
///
/// The mirror of [`parse_failure`]'s own branch. That branch renders help and version
/// to a string and hands it to one `write_stdout` rather than letting clap print it,
/// and the same reason applies on standard error: `err.exit()` uses clap's printer,
/// which issues one `write` per rendered fragment. A reader that takes each `write`
/// as a record therefore sees a usage error in pieces. Measured against a datagram
/// standard error, clap's printer sent `tokfold --bogus` as ten datagrams (`b"error:"`,
/// `b" unexpected argument '"`, `b"--bogus"`, …) and `compress --profile nope` as
/// fourteen, none of them a whole line — only the last ended at a line boundary —
/// while every diagnostic [`warn`] formats arrived as a single whole-line datagram.
/// Through here each of those is one datagram.
///
/// The bytes are unchanged: clap renders without ANSI when the stream is not a
/// terminal, which is exactly what `render().to_string()` produces. All six usage
/// errors the tests drive are byte-identical to what `err.exit()` wrote.
///
/// A terminal keeps `err.exit()`, because `render().to_string()` would drop the colour
/// that path has. A fixture has to ask for it: on a pty, `tokfold --bogus` carries 12
/// ANSI escapes under `TERM=xterm-256color` and none under `TERM=dumb`, since anstream
/// and not clap makes that choice.
///
/// The write is dropped if it fails, for the reason [`warn`] drops its own: the exit
/// code is worth more than the text. `err.exit()` already behaved that way — a clap
/// usage error with standard error closed exits `2`, not `101` — and this keeps it.
fn usage_failure(err: &clap::Error) -> ExitCode {
    use std::io::IsTerminal as _;
    if io::stderr().is_terminal() {
        err.exit();
    }
    let _ = io::stderr()
        .lock()
        .write_all(err.render().to_string().as_bytes());
    // Every clap error that is not help or version exits 2, which is `EXIT_BAD_INPUT`
    // already; ask clap rather than assume it, and fall back to the same value.
    ExitCode::from(u8::try_from(err.exit_code()).unwrap_or(EXIT_BAD_INPUT))
}

/// Dispatch a parsed command line to its handler.
fn run(cli: &Cli) -> Result<ExitCode> {
    match &cli.command {
        Command::Compress(args) => cmd_compress(args),
        Command::Expand(args) => cmd_expand(args),
        Command::Inspect(args) => inspect::run(args),
        Command::Stats(args) => cmd_stats(args),
        Command::Mcp => cmd_mcp(),
        Command::Hook(args) => cmd_hook(args),
        Command::Bench(args) => bench::run(args),
        Command::Report(args) => report::run(args),
        Command::Doctor(args) => doctor::run(args),
        Command::Verify(args) => verify::run(args),
    }
}

/// `compress`: emit the rendering to stdout and, when asked, the recovery archive to
/// a file. A `CompressError` is not fatal — the original bytes pass through unchanged
/// and the command exits `0`, because dropping an agent's tool output would be worse
/// than shipping it uncompressed. What a `CompressError` cannot fail is the payload;
/// it can still fail the command. [`clear_stale_archive`] runs before the passthrough
/// is written, so a slot that cannot be inspected or cleared exits `2` and emits
/// nothing, and [`write_stdout`] itself returns an error for any I/O failure that
/// does not mean the reader has gone — the two kinds [`is_reader_gone`] names, not
/// the pipe case alone. The stderr line that announces the
/// passthrough is written only after the passthrough write has returned, so a run
/// that exits `2` never claims one; its error carries the rejection reason instead.
/// A reader that closed early counts as a returned write, so the announcement can
/// follow a passthrough that reader took only part of.
fn cmd_compress(args: &CompressArgs) -> Result<ExitCode> {
    ensure_output_is_not_the_input(args.input.as_deref())?;
    ensure_archive_is_not_the_input(args.input.as_deref(), args.archive.as_deref())?;

    let input = read_source(args.input.as_deref())?;
    let compressor = Compressor::new(tuned_config(args.profile, args.limits, args.min_saving_bps));

    match compressor.compress(&input) {
        Ok(artifact) => {
            // Persist the archive first: if that I/O fails we exit before writing any
            // rendering, so a caller never sees output without its recovery blob.
            if let Some(path) = args.archive.as_deref() {
                write_file(path, &artifact.archive)?;
            }
            write_stdout(artifact.rendering.as_bytes())?;
        }
        Err(err) => {
            // Clear, then emit, then announce. The clearing comes before the
            // passthrough reaches stdout: it is what makes "no recovery archive
            // written" true, and a caller must never be able to read that line while
            // a contradicting archive is still on disk. The announcement comes last
            // because every line of it says the input *was* passed through, and
            // either step before it can still exit `2` — the clearing having emitted
            // nothing, the write possibly having emitted part of the input before it
            // failed — so the failure carries the rejection reason instead: "not
            // passed through" when the clearing refused, since nothing has reached
            // stdout yet, and "passing it through failed" when the write did, because
            // part of the input may already be out.
            let declined =
                || format!("the input was rejected ({err}) and passing it through failed");
            let not_passed = || format!("the input was rejected ({err}) and not passed through");
            let cleared = match args.archive.as_deref() {
                Some(path) => Some(clear_stale_archive(path).with_context(not_passed)?),
                None => None,
            };
            write_stdout(&input).with_context(declined)?;
            warn(format_args!(
                "tokfold: passing input through uncompressed: {err}"
            ));
            if let (Some(path), Some(cleared)) = (args.archive.as_deref(), cleared) {
                announce_no_archive(path, cleared);
            }
        }
    }
    // Both arms reach here: a rejected input that was passed through uncompressed
    // exits `0` exactly as a compressed one does, and the only way out of this
    // function with a different code is a `?` above.
    Ok(ExitCode::SUCCESS)
}

/// Refuse a `compress` that would aim its recovery archive at its own input.
///
/// Both `compress` outcomes can be destructive to the archive path — a successful
/// pass replaces a regular file there, a rejected one deletes it when it opens with
/// the `TKFD` magic — so pointing it at the source document can destroy the very
/// bytes the archive exists to recover. The check runs before the input is read and
/// before anything is written, so the refusal cannot arrive after the damage — and,
/// for the same reason, it cannot know which outcome the pass would have had. It
/// refuses both, so a rejected input that does not open with the magic, which the
/// pass would have left untouched, is refused too. The same holds where *neither*
/// outcome could touch the file: a read-only input (a successful pass fails on
/// "Permission denied"), and on macOS a non-empty input behind a `/dev/fd/N` or
/// `/dev/stdin` spelling (a successful pass refuses a descriptor whose open did not
/// empty it). The messages therefore state the rule that was checked — "the archive
/// may not be aimed at its own input" — and predict no outcome; the tests pin them
/// whole.
///
/// The input has a path only under `--input`. On standard input it has a descriptor
/// instead, and on Unix a descriptor has an identity too: `tokfold compress --archive
/// log.json < log.json` is refused by [`stdin_is_the_file_at`], which asks the
/// descriptor. What the guard cannot see is an input that reaches stdin through a
/// pipe — `cat log.json | tokfold compress --archive log.json` — because the bytes in
/// a pipe have no file behind them to compare.
///
/// Standard output is the mirror: `tokfold compress --archive a.tkfd >> a.tkfd` hands
/// the binary a descriptor on the archive path, and a success writes the archive and
/// the rendering into one file, while a rejection deletes the file the passthrough is
/// being appended to whenever it opens with the magic, so both the stale archive and
/// the payload are lost. A rejection over a file without the magic would only have
/// appended the passthrough, and is refused all the same. On Unix that is refused the same way, by
/// [`stdout_is_the_file_at`].
///
/// The archive path is compared by [`archive_identity`] and the input path by
/// [`input_identity`], so a `/dev/stdin`, `/dev/stdout` or `/dev/fd/N` spelling of the
/// same descriptor is the same file on macOS as well as on Linux — when the operation
/// that path is given to can open it. A spelling the archive write cannot open, such
/// as `/dev/stdin` over a read-only descriptor on macOS, destroys nothing and is not
/// refused. Standard error is not compared: a diagnostic appended into the archive
/// path is the only thing it could lose, and a success writes no diagnostic.
fn ensure_archive_is_not_the_input(input: Option<&Path>, archive: Option<&Path>) -> Result<()> {
    let Some(archive) = archive else {
        return Ok(());
    };
    ensure!(
        !stdout_is_the_file_at(archive),
        "--archive {} names the file standard output is redirected to; \
         the archive may not be aimed at the output",
        archive.display()
    );
    match input {
        Some(input) => ensure!(
            !is_same_file(input, archive),
            "--archive {} and --input {} name the same file; \
             the archive may not be aimed at its own input",
            archive.display(),
            input.display()
        ),
        None => ensure!(
            !stdin_is_the_file_at(archive),
            "--archive {} names the file on standard input; \
             the archive may not be aimed at its own input",
            archive.display()
        ),
    }
    Ok(())
}

/// Refuse a run whose standard output is redirected into the file it reads.
///
/// These commands write to standard output, and a regular file there that is also the
/// input — `tokfold compress -i log.json >> log.json`, `tokfold expand < a.tkfd >
/// a.tkfd` — is overwritten or appended to by the very run reading it, whenever that
/// run writes anything. The check runs before the input is read, so it cannot know
/// whether it would: an `expand` of a corrupt archive or a `stats` of non-JSON writes
/// nothing to standard output and is refused all the same (the former exits `2` here
/// where `0.0.1` exited `3`). The message states the rule, not a predicted write. Under `mcp` the
/// server reads its own replies back as requests and answers each one, so the file
/// grows until the disk is full. With `>` the shell has already emptied the file
/// before tokfold starts, so the refusal cannot save its bytes; what it saves is the
/// rest of the run. A `compress --archive` that read that emptied input as a rejected
/// document would otherwise delete the stale archive at its archive path — which, in
/// that command line, was the last copy of the document.
///
/// Runs first in `compress`, `expand`, `stats` and `mcp`, before anything is read,
/// cleared or written; `hook`, `bench`, `report` and `inspect` do not call it. `report` and
/// `inspect` make the same comparison first, through [`stdout_is_the_input`], under a
/// message that names their `LOG` or `ARCHIVE`, and `bench` makes it for each file its walk found, before it reads one. Unix only, like the other same-file guards: elsewhere [`stdout_identity`] is
/// `None` and nothing is refused.
fn ensure_output_is_not_the_input(input: Option<&Path>) -> Result<()> {
    ensure!(
        !stdout_is_the_input(input),
        "{} is the file standard output is redirected to; \
         output may not be written into the input it is read from",
        input.map_or_else(
            || "standard input".to_owned(),
            |path| format!("--input {}", path.display())
        )
    );
    Ok(())
}

/// Whether standard output is the regular file the input is read from — the file at
/// `input`, or the file behind standard input when there is no `input`.
fn stdout_is_the_input(input: Option<&Path>) -> bool {
    let Some(stdout) = stdout_identity() else {
        return false;
    };
    let input = input.map_or_else(stdin_identity, input_identity);
    input == Some(stdout)
}

/// A file's identity as the operating system understands it, independent of any path
/// used to reach it.
///
/// `None` where the standard library exposes no such identity, which makes every
/// caller fall back to comparing paths. That is a real narrowing rather than a
/// portability detail, so each caller says what it loses.
// The `Option` is load-bearing on the platforms this is compiled for, but clippy only
// ever sees one `cfg` arm at a time and reads the Unix one as a function that cannot
// fail. Unwrapping the return type here would make the non-Unix arm unwritable.
#[allow(clippy::unnecessary_wraps)]
fn identity_of(meta: &fs::Metadata) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// The `stat` identity of whatever `path` resolves to, or `None` if it cannot be
/// reached.
///
/// Its one caller, [`removal_is_still_the_inspected_file`], passes the canonical
/// target of an [`ArchiveSlot::Archive`], and [`inspect_archive_slot`] has already
/// routed every target under `/dev/fd` to the descriptor path, so this never sees a
/// descriptor spelling — the guards that compare two sides ask each side the way its
/// own operation reaches it, through [`input_identity`] and [`archive_identity`]. Should
/// a swap between the inspection and the unlink put a `/dev/fd` spelling there, its
/// `stat` identity carries the `fdesc` device on macOS, never equals the inspected
/// identity, and the removal is refused.
fn file_identity(path: &Path) -> Option<(u64, u64)> {
    identity_of(&fs::metadata(path).ok()?)
}

/// The identity of `path` as the input read reaches it, or `None` if that read
/// cannot reach it.
///
/// The input read opens read-only, and so does this, so a write-only descriptor the
/// read can never open is not an input to protect: `-i /dev/stdin 0>>a.tkfd` fails
/// with the error the read itself reports. Any other path is its [`path_metadata`]
/// identity, which away from `/dev/fd` is its `stat` identity.
fn input_identity(path: &Path) -> Option<(u64, u64)> {
    reached_identity(path, |path| fs::File::open(path))
}

/// The identity of `path` as the archive write reaches it, or `None` if that write
/// cannot reach it.
///
/// The write opens write-only, without create or truncate, and so does this. On macOS
/// a `/dev/fd/N` spelling of a read-only descriptor refuses that open, so the archive
/// can destroy nothing through it — `--archive /dev/stdin < log.json` passes a
/// rejected input through as `0.0.1` did, and a successful pass fails on the write
/// instead of being called a collision.
fn archive_identity(path: &Path) -> Option<(u64, u64)> {
    reached_identity(path, |path| {
        open_for_writing(path, fs::OpenOptions::new().write(true))
    })
}

/// The identity of `path` through `open` when it is a regular file reached through
/// `/dev`, or the identity of what [`path_metadata`] reports otherwise; `None` if
/// either fails.
fn reached_identity(
    path: &Path,
    open: impl FnOnce(&Path) -> io::Result<fs::File>,
) -> Option<(u64, u64)> {
    let meta = path_metadata(path).ok()?;
    if meta.is_file() && is_reached_through_dev(path) {
        let file = open(path).ok()?;
        return file.metadata().ok().as_ref().and_then(identity_of);
    }
    identity_of(&meta)
}

/// Whether `path`, with every symlink resolved, is a descriptor spelling under
/// `/dev/fd` — on macOS also where `/dev/stdin`, `/dev/stdout` and `/dev/stderr` resolve.
///
/// Only `/dev/fd`, the prefix [`inspect_archive_slot`] routes to the descriptor path: a
/// regular file elsewhere under `/dev` (Linux's `/dev/shm`) has a real path, and asking
/// it through an open made a read-only one unreachable by the archive write, so a
/// rejected pass named as its own input deleted that input.
fn is_reached_through_dev(path: &Path) -> bool {
    fs::canonicalize(path).is_ok_and(|resolved| resolved.starts_with("/dev/fd"))
}

/// How many times [`open_for_writing`] asks a descriptor spelling before it believes an
/// `EISDIR`.
const DESCRIPTOR_OPEN_ATTEMPTS: u32 = 64;

/// What `fs::metadata` answers for `path`, asked through an open descriptor when `path`
/// is a descriptor spelling under `/dev/fd`.
///
/// On macOS a `stat` of `/dev/fd/N` is not reliable while another process `stat`s its
/// own descriptor `N`: the kernel answers both from one shared `fdesc` node, and the
/// answer can carry the other process's file type or fail `EBADF` for a descriptor
/// that is open. Measured on macOS with three processes each `stat`ing `/dev/fd/3`
/// 200 000 times — a regular file in one, a pipe in another — the file came back as some
/// other type 1 424 times and as `EBADF` 293 times; with the descriptor numbers
/// distinct, or each process alone, 0 times. It made `compress --archive /dev/fd/3`
/// call a stale archive "not a regular file" and pass the input through at exit `0`,
/// with the archive left in place, and fail a pipe slot at exit `2` with `Bad file
/// descriptor`, about one full test run in ten under load.
///
/// An `fstat` of the descriptor a `/dev/fd` open returns does not go through that node,
/// and was measured never wrong under the same load. On macOS that open duplicates the
/// descriptor rather than opening the file again, so it cannot block on a FIFO and
/// reads nothing; the duplicate closes on drop. A read-only open is tried first, since
/// it was also measured never failing spuriously; a descriptor open write-only refuses
/// it and is opened for writing through [`open_for_writing`]. A descriptor neither open
/// can reach is asked by `stat` after all, so its error is the one `stat` has always
/// reported. Every other path is `stat`ed as before — and so is a descriptor spelling
/// on Linux, which resolves to the file's own path and never reaches the open.
fn path_metadata(path: &Path) -> io::Result<fs::Metadata> {
    if !is_reached_through_dev(path) {
        return fs::metadata(path);
    }
    fs::File::open(path)
        .or_else(|_| open_for_writing(path, fs::OpenOptions::new().write(true)))
        .and_then(|file| file.metadata())
        .or_else(|_| fs::metadata(path))
}

/// Open `path` with `options`, which ask for write access, believing an `EISDIR` from
/// a descriptor spelling under `/dev/fd` only after [`DESCRIPTOR_OPEN_ATTEMPTS`] tries.
///
/// The shared `fdesc` node [`path_metadata`] describes also makes a write open of
/// `/dev/fd/N` fail `EISDIR` for a regular file while another process `stat`s a
/// directory at its own descriptor `N`: 2 549 times in 200 000 opens, measured on macOS
/// against two such processes. A descriptor open for writing is never a directory, so
/// that answer is retried; a directory behind a read-only descriptor fails every try
/// and reports `Is a directory` as before. Every other error, and every other path,
/// is returned from the first open.
fn open_for_writing(path: &Path, options: &fs::OpenOptions) -> io::Result<fs::File> {
    let spelling = is_reached_through_dev(path);
    let mut attempts = 1;
    loop {
        match options.open(path) {
            Err(e)
                if spelling
                    && e.kind() == io::ErrorKind::IsADirectory
                    && attempts < DESCRIPTOR_OPEN_ATTEMPTS =>
            {
                attempts += 1;
            }
            result => return result,
        }
    }
}

/// The identity of the regular file standing behind standard input, or `None` when
/// there is no such file — stdin is a pipe, a terminal or a closed descriptor — or
/// when the platform exposes no identity.
///
/// No path is involved and no `unsafe` is needed: the descriptor is duplicated into
/// an owned one through `AsFd`, wrapped in a `File`, and asked for its metadata; the
/// duplicate closes on drop and the original is not read from. Only a regular file
/// is reported, because that is the only kind of stdin an `--archive` path can name
/// and the only kind the guard's refusal describes — and only when the descriptor can
/// read: `0>>file` opens it write-only, nothing is read from it, and the honest
/// failure is the `Bad file descriptor` the first real read reports. A zero-length
/// `read` asks the descriptor without consuming anything: it fails with `EBADF` on a
/// write-only descriptor and returns `0` on a readable one.
fn stdin_identity() -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd as _;
        let identity = regular_file_identity(io::stdin().as_fd())?;
        let fd = io::stdin().as_fd().try_clone_to_owned().ok()?;
        (&fs::File::from(fd))
            .read(&mut [])
            .ok()
            .filter(|&n| n == 0)?;
        Some(identity)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// The identity of the regular file standing behind standard output, on the terms
/// [`stdin_identity`] gives for standard input — and only when that descriptor can
/// write: `1<file` opens it read-only, nothing written through it can reach the file,
/// and the honest failure is the `Bad file descriptor` the first real write reports.
/// A zero-length `write` asks the descriptor without changing the file: it fails with
/// `EBADF` on a read-only descriptor and returns `0` on a writable one.
///
/// The file type is settled first and the probe is made only on a regular file. On
/// anything else a zero-length `write` is not a no-op: a datagram socket delivers it
/// as an empty record ahead of the real output, and a terminal stops a background job
/// under `stty tostop` although the command may never write to it at all.
fn stdout_identity() -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd as _;
        let identity = regular_file_identity(io::stdout().as_fd())?;
        let fd = io::stdout().as_fd().try_clone_to_owned().ok()?;
        // `write_all(&[])` would return before reaching the system call.
        (&fs::File::from(fd)).write(&[]).ok().filter(|&n| n == 0)?;
        Some(identity)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// The identity of the regular file behind `fd`, through an owned duplicate that
/// closes on drop; `None` for anything else.
#[cfg(unix)]
fn regular_file_identity(fd: std::os::fd::BorrowedFd<'_>) -> Option<(u64, u64)> {
    let file = fs::File::from(fd.try_clone_to_owned().ok()?);
    let meta = file.metadata().ok()?;
    if meta.is_file() {
        identity_of(&meta)
    } else {
        None
    }
}

/// Whether the document arriving on standard input is the very file at `archive`.
///
/// The same `(dev, ino)` comparison [`is_same_file`] makes for `--input`, reached
/// through the descriptor instead of a path, so on Unix `< log.json` and `--input
/// log.json` are refused alike. `false` whenever stdin has no identity to compare — see
/// [`stdin_identity`] — which keeps the guard out of the way of every pipe.
///
/// Split out of [`ensure_archive_is_not_the_input`] for the reason
/// [`removal_is_still_the_inspected_file`] gives: a condition inside an `ensure!`
/// body is invisible to this workspace's mutation testing.
fn stdin_is_the_file_at(archive: &Path) -> bool {
    stdin_identity().is_some_and(|stdin| archive_identity(archive) == Some(stdin))
}

/// Whether standard output is redirected into the very file at `archive` — the
/// comparison [`stdin_is_the_file_at`] makes, on the other stream. `false` for a pipe,
/// a terminal, `/dev/null` and every other non-regular file.
fn stdout_is_the_file_at(archive: &Path) -> bool {
    stdout_identity().is_some_and(|stdout| archive_identity(archive) == Some(stdout))
}

/// Whether two command-line paths designate one and the same file.
///
/// Asking the filesystem for each side's identity is what makes this robust, and it
/// is strictly stronger than comparing resolved paths: two *hard links* to one inode
/// are different canonical paths and the same file, and only the identity sees that.
/// `--input real.json --archive alias.json` over one inode would otherwise sail past
/// this guard and let the archive overwrite its own input.
///
/// Each side is asked the way its own operation reaches it — `a` as the input read
/// opens it, `b` as the archive write opens it — through [`input_identity`] and
/// [`archive_identity`]. A side that operation cannot reach is not the same file as
/// anything: the operation fails on its own terms, and a rejected pass, which never
/// writes the archive, passes the input through.
///
/// A path that does not exist, a dangling symlink and a symlink loop are never the
/// same file either. If the input is one of them the read fails with the real reason
/// — `No such file or directory` rather than a collision — and if the archive is one
/// of them there is no file there yet to destroy.
///
/// On a platform with no identity this degrades to comparing canonical paths, which
/// sees symlinks and relative spellings but not hard links.
///
/// Only a regular file can be destroyed by the archive: a successful pass refuses to
/// write anything else, and a rejected one leaves anything else untouched. So two
/// spellings of one device or pipe — `--input /dev/null --archive /dev/null` — are not
/// the same *file* here, and are passed through as `0.0.1` passed them.
fn is_same_file(a: &Path, b: &Path) -> bool {
    let is_a_file = |path: &Path| path_metadata(path).is_ok_and(|meta| meta.is_file());
    if !is_a_file(a) || !is_a_file(b) {
        return false;
    }
    #[cfg(unix)]
    {
        input_identity(a)
            .zip(archive_identity(b))
            .is_some_and(|(a, b)| a == b)
    }
    #[cfg(not(unix))]
    {
        matches!(
            (fs::canonicalize(a), fs::canonicalize(b)),
            (Ok(a), Ok(b)) if a == b
        )
    }
}

/// What a rejected pass finds sitting at the `--archive` path.
enum ArchiveSlot {
    /// Nothing is there — the ordinary first-run case.
    Empty,
    /// A regular file whose first four bytes are the `TKFD` magic.
    ///
    /// That is a **necessary, not a sufficient** condition for the file to be an
    /// archive `expand` can read back: a note that happens to open with the word
    /// `TKFD` lands here too, and `expand` would reject it. The check is
    /// deliberately the looser of the two — see [`clear_stale_archive`] for why
    /// over-inclusion is the safe direction at this path.
    ///
    /// `target` is the `--archive` path with every symlink resolved — the file that
    /// was inspected, and therefore the only file the removal may act on. `identity`
    /// pins the inode behind it, so the removal can refuse a target that was swapped
    /// after the check.
    Archive {
        target: PathBuf,
        identity: Option<(u64, u64)>,
    },
    /// A regular file that is not a `TKFD` archive: different bytes, or too short to
    /// carry the magic at all.
    Foreign,
    /// A FIFO, socket or device. It is never read, and never opened except through a
    /// macOS descriptor spelling, whose open duplicates the descriptor (see
    /// [`path_metadata`]), so nothing is known about its bytes — only that no later
    /// `expand` can read an archive back from it.
    NotAFile,
    /// A regular file behind a descriptor spelling that refuses to be opened for
    /// writing — on macOS, a descriptor open read-only. The archive write cannot reach
    /// it, so it is not a slot a successful pass would have filled; it is never read,
    /// so nothing is known about its bytes.
    Unwritable,
    /// A regular file that opens with the magic but is reached through a descriptor
    /// spelling — on macOS `/dev/fd/N`, `/dev/stdin`, `/dev/stdout`, `/dev/stderr` —
    /// so no name for it is known and it cannot be removed.
    Unremovable,
}

/// Whether the file the removal is about to unlink is still the one that was
/// inspected.
///
/// Split out of [`clear_stale_archive`] because the window it guards opens and
/// closes entirely inside that function: nothing driving the binary from the
/// outside can observe it, and the check itself sits in an `ensure!` body, which
/// this workspace's mutation testing cannot reach. Both blind spots overlapped, and
/// deleting the check outright left the whole end-to-end suite green.
///
/// `None` means the platform exposes no file identity. There is then nothing to
/// compare, and this degrades to the unguarded removal rather than refusing every
/// removal — the check is a narrowing of a race, not a permission.
fn removal_is_still_the_inspected_file(target: &Path, identity: Option<(u64, u64)>) -> bool {
    identity.is_none() || file_identity(target) == identity
}

/// Clear the recovery archive an *earlier* run left at `path`, so a rejected pass
/// cannot leave one behind — and clear nothing else.
///
/// This is the fix for the worst outcome this binary could produce. `compress`
/// treats a `CompressError` as a passthrough and exits `0` when this function is
/// content with the slot; a previous,
/// successful run's archive at the same path used to survive that, and it still
/// verified its own checksum. A pipeline that re-ran `compress` and then `expand`
/// therefore saw two clean exits and reconstructed a *different* document, with no
/// signal anywhere that it was stale — silent, undetectable substitution.
///
/// The deletion is keyed to the magic, and the magic is a *necessary* condition for
/// the hazard, not a sufficient one: only a file carrying it can be expanded into a
/// stale document, but carrying it does not make a file expandable. The check is
/// over-inclusive on purpose, in that direction: a file *without* the magic is left
/// byte-for-byte as it was, and stderr says so. What it is not is a promise about
/// files the user did not name: `compress --archive notes.md` leaves `notes.md`
/// alone only while `notes.md` does not open with `TKFD`. Nothing stale survives
/// either way, because `expand` fails closed with exit `3` on anything it cannot
/// verify.
///
/// This used to be justified with "a successful pass truncates that path anyway, so
/// deleting is never wider than what success does". **That is false, measured** —
/// the two paths do not use the same syscalls. It was false in two ways; the path
/// spelling is now asked the way success asks it, and the permissions remain:
///
/// * **Permissions.** Success is [`write_file`], which `open`s an existing file for
///   writing before it replaces it, so it needs write permission on *the file*, and
///   falls back to rewriting it in place when the directory refuses. This function needs write permission
///   on *the directory*. A mode-`444` archive in a writable directory therefore
///   survives every successful pass — exit `2`, "Permission denied" — and is deleted
///   by the first rejected one, at exit `0`. The mirror runs the other way: an archive
///   in a read-only directory is rewritten in place by a successful pass and cannot be
///   unlinked by a rejected one, which then exits `2` with the archive intact and
///   nothing on stdout — loud, and never a stale answer.
/// * **Path spelling.** Success `stat`s the path as typed, and a trailing `/` or `/.`
///   after a file is `ENOTDIR` there. This now asks the typed path the same way before
///   it resolves anything, so `--archive a.tkfd/` is an empty slot and deletes nothing
///   — it used to be resolved by `realpath` to `a.tkfd` and deleted, which also let
///   `--input x --archive x/` delete its own input.
///
/// The deletion is still the right behaviour, but on its own merits rather than by
/// containment: an archive that outlives the run it belonged to is a *silent* wrong
/// answer — two clean exits and a different document — while a file this deletes that
/// success could not have replaced is a loud one, announced on stderr. Widening a
/// loud failure to prevent a silent one is the trade this makes; it is not the
/// absence of a trade. See the `--archive` section of the crate README, which states
/// the same boundary for users.
///
/// Three things keep "only such a file" honest, and each closes a way the naive
/// spelling gets it wrong:
///
/// * The path is **resolved first**, so a symlink at `--archive` has the archive it
///   resolves to cleared, through however many links. Removing the link instead would leave that archive readable
///   while stderr claimed it was gone — the exact silent substitution above, with a
///   reassuring message on top.
/// * A FIFO, a socket or a device is **never opened** by its own path. Neither can
///   hold a readable archive, and opening a FIFO blocks until a writer appears. A
///   macOS descriptor spelling is opened to learn its file type, because a `stat` of
///   it is unreliable, and that open duplicates the descriptor and cannot block — see
///   [`path_metadata`]. A directory is the
///   one non-file this refuses to skip: it is handed to the open on purpose, so the
///   failure carries the platform's own diagnostic rather than silently reporting
///   nothing to clear at a path that plainly is not empty. Which call fails is the
///   platform's: on Unix the open succeeds and the read fails `EISDIR`, on Windows
///   the open itself is refused, because `File::open` passes no
///   `FILE_FLAG_BACKUP_SEMANTICS` — the flag `CreateFileW` needs before it will
///   return a directory handle — so there the refusal names nothing about the path
///   being a directory.
/// * The **identity is re-checked** immediately before the unlink, so a target
///   swapped after the magic was read is refused rather than deleted.
///
/// A missing file is the normal case, not an error. Any other I/O failure is fatal
/// and propagates: emitting the passthrough while a stale archive still sat there
/// would ship exactly the corruption this clearing exists to prevent.
fn clear_stale_archive(path: &Path) -> Result<Cleared> {
    match inspect_archive_slot(path)? {
        ArchiveSlot::Empty => Ok(Cleared::Empty),
        ArchiveSlot::Archive { target, identity } => {
            // The check read an open handle; the removal names a path, and the two
            // are only the same file for as long as nobody moves anything in
            // between. Re-reading the identity immediately before the unlink turns
            // an unbounded window into a vanishing one, so a swapped target is
            // refused instead of deleted. It is a narrowing, not a proof: nothing
            // here is atomic, and `never_compress`-style fidelity safeguards are not
            // security boundaries. Where the platform exposes no identity the check
            // is vacuous and this degrades to the unguarded removal.
            ensure!(
                removal_is_still_the_inspected_file(&target, identity),
                "the file at {} was replaced between the archive check and its \
                 removal; nothing was deleted",
                path.display()
            );
            fs::remove_file(&target)
                .with_context(|| format!("removing stale archive {}", path.display()))?;
            // Reported now, not with the announcement: the file is gone whether or
            // not the passthrough that follows succeeds. When the typed path is itself
            // a symlink, the removal left it in place, dangling, and took the file it
            // resolved to — so name that file, not the link that is still there. Say
            // "resolves to", not "points at": through a chain `l1 -> l2 -> real` the
            // link typed points at `l2`, which survives, and it is `real` that went. A
            // symlink further up the path needs no such care: the typed path then
            // names the removed file and no longer resolves.
            let typed_is_a_link =
                fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
            if typed_is_a_link {
                warn(format_args!(
                    "tokfold: removed {}, the file the symlink {} resolves to: it \
                     opens with the tokfold archive magic",
                    target.display(),
                    path.display()
                ));
            } else {
                warn(format_args!(
                    "tokfold: removed {}: it opens with the tokfold archive magic",
                    path.display()
                ));
            }
            Ok(Cleared::Removed)
        }
        ArchiveSlot::Unremovable => bail!(
            "a file opening with the tokfold archive magic is open behind {}, which \
             names a descriptor rather than a file, so it cannot be removed",
            path.display()
        ),
        ArchiveSlot::Foreign => {
            warn(format_args!(
                "tokfold: left {} untouched: it is not a tokfold archive",
                path.display()
            ));
            Ok(Cleared::Foreign)
        }
        ArchiveSlot::NotAFile => {
            warn(format_args!(
                "tokfold: left {} untouched: it is not a regular file",
                path.display()
            ));
            Ok(Cleared::Foreign)
        }
        ArchiveSlot::Unwritable => {
            warn(format_args!(
                "tokfold: left {} untouched: it cannot be opened for writing",
                path.display()
            ));
            Ok(Cleared::Foreign)
        }
    }
}

/// What [`clear_stale_archive`] found at the archive path, for the announcement that
/// follows a successful passthrough.
#[derive(Clone, Copy)]
enum Cleared {
    /// Nothing was there.
    Empty,
    /// A stale archive was there and has been removed.
    Removed,
    /// A file that is not an archive, not a regular file, or not writable through the
    /// spelling given was there and has been left alone.
    Foreign,
}

/// Tell the caller that a rejected pass wrote no archive. Called only once the
/// passthrough has reached stdout, because the line says it did.
fn announce_no_archive(path: &Path, cleared: Cleared) {
    match cleared {
        Cleared::Empty => warn(format_args!(
            "tokfold: no recovery archive written at {} (the input was passed \
             through unchanged)",
            path.display()
        )),
        Cleared::Removed | Cleared::Foreign => warn(format_args!(
            "tokfold: no recovery archive written (the input was passed through \
             unchanged)"
        )),
    }
}

/// Name the file an inspection step was handed, for the error it may fail with.
///
/// Three of the steps in [`inspect_archive_slot`] are given the *resolved* target
/// rather than the path as typed, because the file that is inspected has to be the file
/// a rejected pass would remove. The typed path is still named -- it is the only
/// spelling the caller wrote, and the only string they can look for in their own
/// command line -- but the resolved one is named beside it when the two differ, because
/// without it the diagnostic describes a file the caller cannot see: `--archive link`
/// aimed at a mode-`000` file reported "inspecting the archive path link: Permission
/// denied" for a link whose own mode is `lrwxr-xr-x`, and aimed at a directory it
/// reported "Is a directory" for a path that is a symlink.
///
/// The steps that hand a syscall the typed path name that path alone, which is the one
/// they acted on: the `canonicalize` above the resolution, every step of
/// [`inspect_descriptor_slot`] -- where the typed spelling is the only one that reaches
/// the file at all -- and the `stat` in [`write_file`]. `canonicalize` returns an
/// absolute path, so the two spellings coincide whenever the caller typed one already,
/// and then this says what it always said.
fn inspecting(path: &Path, target: &Path) -> String {
    if target == path {
        format!("inspecting the archive path {}", path.display())
    } else {
        format!(
            "inspecting the archive path {}, which resolves to {}",
            path.display(),
            target.display()
        )
    }
}

/// Classify the file at `path` by its opening bytes, reading no more of it than the
/// magic is long.
///
/// The magic is [`tokfold_core::format::MAGIC`] itself rather than a copy of it, so
/// a change to the archive header cannot leave this check looking for a header the
/// engine no longer writes.
fn inspect_archive_slot(path: &Path) -> Result<ArchiveSlot> {
    // Ask the path as typed first, the way the successful write reaches it. When `stat`
    // finds nothing there (`ENOENT`), or refuses a trailing `/` or `/.` after a file
    // (`ENOTDIR`), the path names no file this pass could replace, so it names none it
    // may delete either. `canonicalize` would normalise the separator away and hand the
    // removal the file behind it: `--input x --archive x/` deleted its own input at exit
    // `0`, although every same-file guard, asking `stat`, saw no archive. Any other
    // failure — a symlink loop, a name too long, an unsearchable parent — is reported
    // below and ends the pass with exit `2`, which the crate README documents. This is a
    // plain `stat` even for a descriptor spelling, whose `stat` [`path_metadata`] calls
    // unreliable: only `ENOENT` and `ENOTDIR` are acted on here, and the corrupted
    // answers measured were a wrong file type and `EBADF`, never either of those.
    match fs::metadata(path) {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(ArchiveSlot::Empty);
        }
        _ => {}
    }

    // Resolve before anything else, so the file that is inspected and the file that is
    // removed are the same one. The success path follows symlinks and replaces the
    // *target*, keeping the links; the target is
    // therefore what a rejected pass has to clear. `fs::remove_file` does not follow
    // the final component, so acting on the typed path would unlink the link and leave
    // the stale archive behind it fully readable — while stderr reported it removed.
    let target = match fs::canonicalize(path) {
        Ok(target) => target,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(ArchiveSlot::Empty),
        Err(e) => {
            return Err(e)
                .with_context(|| format!("inspecting the archive path {}", path.display()));
        }
    };

    // On macOS `realpath` of a `/dev/fd/N` (or `/dev/stdin`, `/dev/stdout`,
    // `/dev/stderr`) open on a regular file does not return that file's path: it
    // returns `/dev/fd/<the file's basename>`, which names nothing — or, for a file
    // called `0`, `1` or `2`, a *different* descriptor. The typed path is the only
    // spelling that reaches the file, and it cannot be unlinked, so a stale archive
    // behind it is refused rather than left in place. Only `/dev/fd` is routed here:
    // a regular file elsewhere under `/dev` (Linux's `/dev/shm`) has a real path and
    // is cleared like any other, and Linux resolves `/dev/fd/N` to the file's own
    // path, so this branch is reached on macOS alone.
    if target.starts_with("/dev/fd") {
        return inspect_descriptor_slot(path);
    }

    let meta = fs::symlink_metadata(&target).with_context(|| inspecting(path, &target))?;

    // A directory falls through to the open below on purpose, so the caller is told
    // the platform's own answer rather than tokfold's "not a regular file". Which
    // call fails is the platform's, and only Unix gives the better message: there
    // `File::open` succeeds on a directory and the read fails `EISDIR` ("Is a
    // directory (os error 21)" on macOS). On Windows the open itself is refused,
    // since `File::open` passes no `FILE_FLAG_BACKUP_SEMANTICS` — the flag
    // `CreateFileW` needs before it will return a directory handle — so the caller
    // gets an access denial that names nothing about the path being a directory.
    // Exit `2` and the context line are the same either way. Everything else that is
    // not a regular file — FIFO,
    // socket, device — cannot hold bytes a later `expand` would read back, and must
    // not be opened blind: opening a FIFO blocks until a writer appears, which would
    // hang the one path this binary promises always completes.
    if !meta.is_file() && !meta.is_dir() {
        return Ok(ArchiveSlot::NotAFile);
    }

    let mut file = match fs::File::open(&target) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(ArchiveSlot::Empty),
        Err(e) => return Err(e).with_context(|| inspecting(path, &target)),
    };

    let mut head = [0u8; ARCHIVE_MAGIC.len()];
    match file.read_exact(&mut head) {
        Ok(()) => {}
        // Shorter than the magic, so it cannot be an archive whatever else it is.
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(ArchiveSlot::Foreign),
        Err(e) => return Err(e).with_context(|| inspecting(path, &target)),
    }

    if head == ARCHIVE_MAGIC {
        let identity = file.metadata().ok().as_ref().and_then(identity_of);
        Ok(ArchiveSlot::Archive { target, identity })
    } else {
        Ok(ArchiveSlot::Foreign)
    }
}

/// Classify an archive path that resolves under `/dev/fd`: a descriptor spelling that
/// stands for a file, pipe or device already open in this process.
///
/// The file type comes from [`path_metadata`], which opens the spelling rather than
/// `stat`ing it, because a `stat` of `/dev/fd/N` can carry another process's answer;
/// that open duplicates the descriptor, so a FIFO, socket or device is still never
/// opened anew or read, and a directory is handed to the open on purpose, as
/// on the plain path, so the failure reports the platform's own diagnostic — the
/// read's on Unix, the open's on Windows.
///
/// A regular file is first asked the way the successful write reaches it: a write-only
/// open, without create or truncate. On macOS that open duplicates the descriptor and
/// is refused for one open read-only (`< a.tkfd`), which a successful pass therefore
/// cannot write either; a stale archive is something that pass would have replaced,
/// so there is none to clear, and the rejected input passes through as in `0.0.1` —
/// the same answer the same-file guard gives through [`archive_identity`]. That is asked
/// before the length, so every read-only descriptor gets the same answer and the same
/// line on stderr whatever its file holds. A file the write does reach is read for the
/// magic through the typed path, the one spelling that reaches it. One that cannot be
/// read (a descriptor open write-only) is an error: the write reaches it, so it is the
/// slot a successful pass would have filled, and it may hold the stale archive a
/// rejected pass has to clear. The rule is reachability, not identifiability -- the
/// bytes behind a read-only descriptor are just as unknown and that one passes
/// through, which `a_stale_archive_behind_a_read_only_descriptor_is_not_the_archive_slot`
/// pins with a real archive behind it.
///
/// The length shortcut runs after the write-reach question and before that read, so the
/// error has a width. A write-only slot of `ARCHIVE_MAGIC.len()` bytes or more is
/// refused at exit `2` with nothing on stdout; a shorter one is settled as foreign and
/// the input passes through at exit `0`. The wide side is a behaviour change against
/// `0.0.1`, which inspected no slot and passed the input through at either width, so it
/// costs the caller a rejected document `0.0.1` handed back --
/// `the_write_only_descriptor_slot_error_begins_at_the_magics_width` pins both widths
/// and that cost.
///
/// The magic is read at offset `0`, not at the current position. Opening a `/dev/fd`
/// spelling on macOS duplicates the descriptor, and a duplicate shares its file offset:
/// a plain read took four bytes from the caller's own stream (`{ tokfold compress
/// --archive /dev/stdin …; cat; } < notes` lost them from `cat`), and read at wherever
/// that stream stood — past the magic, or at the end of a stdin already consumed — so
/// an archive was classified as foreign and reported "not a tokfold archive".
fn inspect_descriptor_slot(path: &Path) -> Result<ArchiveSlot> {
    let context = || format!("inspecting the archive path {}", path.display());
    let meta = match path_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(ArchiveSlot::Empty),
        Err(e) => return Err(e).with_context(context),
    };
    if !meta.is_file() && !meta.is_dir() {
        return Ok(ArchiveSlot::NotAFile);
    }
    if meta.is_file() {
        if open_for_writing(path, fs::OpenOptions::new().write(true)).is_err() {
            return Ok(ArchiveSlot::Unwritable);
        }
        // Too short for the magic is settled by the length alone. That matters here,
        // not only as a shortcut: a descriptor open write-only — `3>file`, `2>log` —
        // refuses to be opened for reading through its `/dev/fd` spelling, and the file
        // a `>` redirect has just truncated is exactly such a one.
        if meta.len() < ARCHIVE_MAGIC.len() as u64 {
            return Ok(ArchiveSlot::Foreign);
        }
    }
    let mut head = [0u8; ARCHIVE_MAGIC.len()];
    let read = fs::File::open(path)
        .and_then(|file| read_head_at_start(&file, &mut head))
        .map(|()| head == ARCHIVE_MAGIC);
    match read {
        Ok(true) => Ok(ArchiveSlot::Unremovable),
        Ok(false) => Ok(ArchiveSlot::Foreign),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(ArchiveSlot::Foreign),
        Err(e) => Err(e).with_context(context),
    }
}

/// Fill `head` from the start of `file` without moving the offset it shares with any
/// duplicate of its descriptor.
#[cfg(unix)]
fn read_head_at_start(file: &fs::File, head: &mut [u8]) -> io::Result<()> {
    use std::os::unix::fs::FileExt as _;
    file.read_exact_at(head, 0)
}

/// Off Unix the handle is private. `inspect` reads the prefix and then asks the
/// same handle for the entire header, so both reads must start at byte zero.
#[cfg(not(unix))]
fn read_head_at_start(mut file: &fs::File, head: &mut [u8]) -> io::Result<()> {
    file.rewind()?;
    file.read_exact(head)
}

/// `expand`: reconstruct and emit the exact original bytes. Fail-closed — a
/// `DecompressError` exits `3` and never emits best-effort bytes. With `--tool-use-id`
/// the input is a transcript, and the rendering [`transcript::rendering`] finds in it
/// goes to [`expand_rendering`] as a rendering read directly would.
///
/// Every failure names where the archive came from. Without it, a script that
/// expands many archives in a loop reports "cannot expand" with no way to tell which
/// one, and an archive read from standard input is not distinguishable from a file
/// at all.
fn cmd_expand(args: &ExpandArgs) -> Result<ExitCode> {
    ensure_output_is_not_the_input(args.input.as_deref())?;
    // The limits reach only the rendering decoder: `decompress` applies none, so an
    // archive written under any `--max-input-bytes` expands without the flag, and clap
    // refuses the two flags without `--rendering`. They do not bound a transcript either:
    // `transcript::rendering` reads it a line at a time and is given neither.
    let limits = LimitArgs {
        max_input_bytes: args.max_input_bytes,
        max_depth: args.max_depth,
    };
    let compressor = Compressor::new(limits.apply(Config::builder()).build());

    if let Some(id) = args.tool_use_id.as_deref() {
        let found = transcript::rendering(args.input.as_deref(), id, args.block)?;
        return expand_rendering(&compressor, found.rendering.as_bytes(), &found.label);
    }

    let source = source_label(args.input.as_deref());
    let archive = read_source(args.input.as_deref())?;

    if archive.is_empty() && !args.rendering {
        // Zero bytes really do fail the magic check, but "bad magic" sends the reader
        // hunting for corruption inside a file that has no content at all. The usual
        // cause is an archive that was never written — a `compress` that fell back to
        // passthrough, or a redirect that created the file before the writer failed.
        // There is a third cause, and it is the one an operator is most likely to be
        // staring at: where `write_file` cannot replace the file with a rename it
        // truncates before it writes, as it always did before the rename was added, so an
        // overwrite that fails partway — a full volume, an `RLIMIT_FSIZE` — leaves a
        // truncated or empty file where a *previously good* archive was. Nothing here
        // can tell those apart after the fact, which is why the message names the size
        // rather than guessing the cause.
        warn(format_args!(
            "tokfold: cannot expand {source}: the archive is empty (0 bytes)"
        ));
        return Ok(ExitCode::from(EXIT_CORRUPT));
    }

    if args.rendering {
        return expand_rendering(&compressor, &archive, &source);
    }

    match compressor.decompress(&archive) {
        Ok(original) => {
            write_stdout(&original)?;
            Ok(ExitCode::SUCCESS)
        }
        Err(err) => {
            warn(format_args!("tokfold: cannot expand {source}: {err}"));
            Ok(ExitCode::from(EXIT_CORRUPT))
        }
    }
}

/// `expand --rendering`: rebuild the JSON a rendering describes and emit it as
/// [`tokfold_core::decode`](fn@tokfold_core::decode) returns it, with no newline
/// added. Fail-closed like the archive path — a
/// [`DecodeError`](tokfold_core::DecodeError) exits `3` and emits nothing — but not
/// byte-exact: what comes back is semantically equal to the compressed input,
/// minified unless the rendering was passthrough (returned as written) or `min`
/// (returned as its body, a newline added after its end included), and for JSON Lines
/// it is the records array.
fn expand_rendering(compressor: &Compressor, rendering: &[u8], source: &str) -> Result<ExitCode> {
    match compressor.decode(rendering) {
        Ok(decoded) => {
            write_stdout(decoded.json().as_bytes())?;
            Ok(ExitCode::SUCCESS)
        }
        Err(err) => {
            warn(format_args!(
                "tokfold: cannot decode {source} as a rendering: {err}"
            ));
            Ok(ExitCode::from(EXIT_CORRUPT))
        }
    }
}

/// `stats`: report the pass without emitting the payload. Unlike `compress`, an input
/// the compressor rejects is a hard error here (there is nothing to measure): report
/// it and exit `EXIT_BAD_INPUT`.
///
/// `--tokenizer` is resolved first, before anything is read: a build without the
/// `tiktoken` feature refuses `cl100k` and `o200k` there with exit `2`, rather than
/// consuming the input and then reporting heuristic numbers under an exact name.
fn cmd_stats(args: &StatsArgs) -> Result<ExitCode> {
    let counter = exact_tokenizer(args.tokenizer)?;
    ensure_output_is_not_the_input(args.input.as_deref())?;
    let input = read_source(args.input.as_deref())?;
    let compressor = Compressor::new(tuned_config(args.profile, args.limits, args.min_saving_bps));

    match compressor.compress(&input) {
        Ok(artifact) => {
            let exact = counter
                .as_deref()
                .map(|counter| exact_counts(&artifact.stats, &input, &artifact.rendering, counter));
            let report = if args.json {
                format_stats_json(&artifact.stats, exact.as_ref(), args.explain)
            } else {
                let mut report = format_stats(&artifact.stats)?;
                if let Some(exact) = &exact {
                    report.push_str(&format_exact_counts(exact)?);
                }
                if args.explain {
                    report.push_str(&format_candidates(&artifact.stats)?);
                }
                report
            };
            write_stdout(report.as_bytes())?;
            Ok(ExitCode::SUCCESS)
        }
        Err(err) => {
            warn(format_args!("tokfold: cannot compute stats: {err}"));
            Ok(ExitCode::from(EXIT_BAD_INPUT))
        }
    }
}

/// `mcp`: serve the engine as MCP tools on stdin/stdout until the client hangs up.
///
/// The notice goes out before the transport starts, and to stderr, for two separate
/// reasons: an operator who never reads further has still seen it, and stdout belongs
/// entirely to the protocol — one JSON-RPC message per line, nothing else — so a
/// friendly banner there would corrupt the very first exchange.
fn cmd_mcp() -> Result<ExitCode> {
    ensure_output_is_not_the_input(None)?;
    warn(format_args!("{}", tokfold_mcp::EXPERIMENTAL_NOTICE));
    let mut server = tokfold_mcp::Server::new();
    tokfold_mcp::stdio::serve_stdio(&mut server).context("mcp: the stdio transport failed")?;
    Ok(ExitCode::SUCCESS)
}

/// `hook`: act as a Claude Code `PostToolUse` hook, or print the settings that install
/// it.
///
/// A hook run that reaches this function — its arguments have parsed; one clap
/// refuses exits `2` before this — exits `0` whatever happens, see [`hook::run`].
/// `--print-config` is not a hook run but a setup step a person types, so a failure to
/// write the snippet is reported like any other command's and exits `2`.
///
/// The two treat a `--tokenizer` this build cannot count with in opposite ways, for
/// the same reason. `--print-config` refuses it with exit `2` before printing
/// anything, so a build without the `tiktoken` feature does not hand out a
/// `settings.json` entry it cannot honour. A hook run given it anyway — a settings
/// file copied from a `tiktoken` build — leaves every result alone and exits `0`,
/// silently, because a hook run reports no failure of its own.
fn cmd_hook(args: &HookArgs) -> Result<ExitCode> {
    if args.print_config {
        exact_tokenizer(args.tokenizer)?;
        let matcher = args.matcher.as_deref().unwrap_or(hook::DEFAULT_MATCHER);
        write_stdout(hook::settings_snippet(&hook_command(args)?, matcher).as_bytes())?;
    } else {
        let price = match args.tokenizer {
            TokenizerArg::Heuristic => hook::Price::Bytes,
            exact => hook::Price::Tokens(Box::new(move || exact_tokenizer(exact).ok().flatten())),
        };
        hook::run(
            args.profile.into(),
            price,
            args.log.as_deref(),
            args.dry_run,
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// The command `--print-config` installs: `tokfold hook`, followed by `--profile` and
/// `--tokenizer` when either was given a value other than its default, and `--dry-run`
/// and `--log` when they were given, so the hook that runs is the one the person configured.
///
/// The log path is made absolute against the current directory, because the installed
/// hook runs in whatever directory Claude Code starts it in, and quoted as one POSIX
/// shell word ([`shell_quote`]), because Claude Code runs the command through a shell:
/// `sh`, or Git Bash on Windows, unless its settings name PowerShell, whose quoting
/// this is not. A path that cannot be made absolute — a relative one when the current
/// directory cannot be resolved — is refused (exit `2`), and so is one that is not
/// UTF-8, which cannot be written into the JSON string.
fn hook_command(args: &HookArgs) -> Result<String> {
    let mut command = String::from("tokfold hook");
    if !matches!(args.profile, ProfileArg::Balanced) {
        push_flag(&mut command, "--profile", &args.profile);
    }
    if args.tokenizer != TokenizerArg::Heuristic {
        push_flag(&mut command, "--tokenizer", &args.tokenizer);
    }
    if args.dry_run {
        command.push_str(" --dry-run");
    }
    if let Some(log) = &args.log {
        let absolute = std::path::absolute(log)
            .with_context(|| format!("cannot make --log {} absolute", log.display()))?;
        let Some(text) = absolute.to_str() else {
            bail!(
                "--log {} is not UTF-8, so it cannot be written into the settings fragment",
                absolute.display()
            );
        };
        command.push_str(" --log ");
        command.push_str(&shell_quote(text));
    }
    Ok(command)
}

/// `text` as one POSIX shell word: unchanged when every character is one no shell
/// treats specially (ASCII letters, digits and `/._-+:@%,=`), otherwise inside single
/// quotes, with each `'` written as `'\''`.
fn shell_quote(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+:@%,=".contains(c));
    if plain {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// Append ` <flag> <value>` to `command`, `value` in the spelling clap parses back.
fn push_flag<T: ValueEnum>(command: &mut String, flag: &str, value: &T) {
    if let Some(possible) = value.to_possible_value() {
        command.push(' ');
        command.push_str(flag);
        command.push(' ');
        command.push_str(possible.get_name());
    }
}

/// Build a [`Config`] from the shared profile flag; all other knobs stay at their
/// defaults (16 MiB input ceiling, depth 512, heuristic estimator, and the margin that
/// estimator declares, which is 0). `bench` builds its compressors here: it takes none
/// of the limit flags.
fn config_for(profile: ProfileArg) -> Config {
    tuned_config(profile, LimitArgs::default(), None)
}

/// Build a [`Config`] from the profile, the limit flags and `--min-saving-bps`.
///
/// A flag that was not given leaves its setter uncalled, so a run without any of them
/// builds the configuration [`config_for`] builds, and the margin stays the one the
/// estimator declares rather than an explicit `0`.
fn tuned_config(profile: ProfileArg, limits: LimitArgs, min_saving_bps: Option<u32>) -> Config {
    let mut builder = limits.apply(Config::builder().profile(profile.into()));
    if let Some(bps) = min_saving_bps {
        builder = builder.min_saving_bps(bps);
    }
    builder.build()
}

/// Read the whole input from `path`, or from standard input when `path` is `None`.
fn read_source(path: Option<&Path>) -> Result<Vec<u8>> {
    if let Some(path) = path {
        // A directory reaches `fs::read` as a platform-specific errno — "Is a
        // directory" on Unix, "Access is denied" on Windows — and the Windows
        // spelling in particular sends the reader off to check permissions on a
        // path whose real problem is that it is not a file. Name the mistake.
        ensure!(
            !path.is_dir(),
            "input path {} is a directory, not a file",
            path.display()
        );
        fs::read(path).with_context(|| format!("reading input file {}", path.display()))
    } else {
        let mut buf = Vec::new();
        stdin_reader()?
            .read_to_end(&mut buf)
            .context("reading standard input")?;
        Ok(buf)
    }
}

/// A reader of standard input that reports every error the kernel gives.
///
/// It reads through a duplicate of descriptor 0 on Unix, for the reason
/// [`write_stdout`] writes through a duplicate of descriptor 1: `io::stdin()` treats
/// `EBADF` as end of input, so a standard input open but not readable (`tokfold compress
/// 0>>file`) read as an empty document — `compress` passed nothing through and exited `0`
/// (with the stale-archive clearing, deleting a valid `--archive` on the way), and
/// `expand` reported a bad magic. The duplicate returns the kernel's `EBADF` and the
/// command exits `2`.
// Off Unix nothing here can fail, and clippy sees one `cfg` arm at a time; see
// `identity_of`.
#[allow(clippy::unnecessary_wraps)]
fn stdin_reader() -> Result<Box<dyn Read>> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd as _;
        Ok(Box::new(fs::File::from(
            io::stdin()
                .as_fd()
                .try_clone_to_owned()
                .context("reading standard input")?,
        )))
    }
    #[cfg(not(unix))]
    {
        Ok(Box::new(io::stdin().lock()))
    }
}

/// Name a byte source for a diagnostic: the path it came from, or standard input.
fn source_label(path: Option<&Path>) -> String {
    path.map_or_else(
        || "standard input".to_owned(),
        |path| path.display().to_string(),
    )
}

/// Write `bytes` to standard output and flush, so a downstream reader that consumes the
/// whole stream sees the entire payload before the process exits.
///
/// A reader that closes the pipe early (`… | head`, a model harness that stops reading)
/// surfaces as [`io::ErrorKind::BrokenPipe`], because Rust starts every process with
/// `SIGPIPE` ignored — or, when standard output is a socket whose peer has gone, as
/// [`io::ErrorKind::ConnectionReset`], see [`is_reader_gone`]. That is a routine end of consumption, not a `tokfold` failure, so
/// it resolves to a clean exit — otherwise a `set -o pipefail` shell or an agent harness
/// that inspects the exit code would misread a normal early close as an error (exit 2).
///
/// A standard output that is *closed* before the process starts
/// (`tokfold compress >&-`) is not a write failure either, and nothing here can make
/// it one: Rust's start-up code reopens a closed descriptor 0, 1 or 2 on `/dev/null`
/// before `main` runs, so by the time this function writes, stdout *is* `/dev/null`
/// — measured on macOS by comparing the device and inode of a `try_clone_to_owned`
/// of stdout under `>&-` with those of `/dev/null`. The write succeeds, the payload
/// goes nowhere, and the exit is `0`; an `--archive` file is still written.
///
/// A standard output that is *open but not writable* (`tokfold compress 1<file`) is
/// a write failure, and on Unix this reports it as one. `io::stdout()` cannot: it
/// treats `EBADF` as success, because that is how it tolerates a closed descriptor,
/// so writing through it exited `0` with the payload gone. This writes through a
/// duplicate of descriptor 1 instead, which returns the `EBADF` the kernel gives, and
/// the command exits `2`. Every write this binary makes to stdout goes through here —
/// including `--help` and `--version` text not bound for a terminal, see
/// [`parse_failure`] — except `mcp`, whose transport writes through its own duplicate
/// for the same reason, so bypassing the standard handle's buffer loses no ordering.
fn write_stdout(bytes: &[u8]) -> Result<()> {
    match try_write_stdout(bytes) {
        Ok(()) => Ok(()),
        Err(e) if is_reader_gone(e.kind()) => Ok(()),
        Err(e) => Err(e).context("writing to standard output"),
    }
}

/// The write [`write_stdout`] makes, with the error it got and no opinion about it: a
/// reader that has gone is an `Err` here like any other failure.
///
/// `hook` calls this one, because its log says whether the reply went out, and "the
/// reader had gone" is a reply that did not. Off Unix the write goes through
/// `io::stdout()`, so whatever that handle reports as a success is an `Ok` here too.
fn try_write_stdout(bytes: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    let mut out = {
        use std::os::fd::AsFd as _;
        fs::File::from(io::stdout().as_fd().try_clone_to_owned()?)
    };
    #[cfg(not(unix))]
    let mut out = io::stdout().lock();
    out.write_all(bytes).and_then(|()| out.flush())
}

/// Whether a write failed only because the reader of the stream has gone.
///
/// A pipe whose reader has closed fails the write with `EPIPE`. A socket whose peer has
/// closed fails it with `EPIPE` too — every case measured on macOS did, including a
/// peer that closed with unread data queued — but a platform that reports the reset
/// such a peer sends fails it with `ECONNRESET` instead. Both mean the same thing to
/// `tokfold` — nobody is reading any more — so both end the run cleanly.
fn is_reader_gone(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
    )
}

/// Write one diagnostic line to standard error, dropping it if it cannot be delivered.
///
/// Every diagnostic tokfold itself formats goes through here instead of `eprintln!`,
/// because `eprintln!` *panics* when the write fails. clap renders its own usage
/// errors, but off a terminal [`usage_failure`] writes them the same way this does:
/// one `write_all`, and a failed write dropped. Stderr is routinely the stream a caller closes first — a harness that
/// keeps stdout and drops stderr, a `2>` redirect into a reader that exits — and Rust
/// starts every process with `SIGPIPE` ignored, so that close comes back as an error
/// rather than a signal. Panicking on it costs the run its exit code: a `compress` that
/// passed its input through correctly, and a `stats` that correctly reported a
/// rejection, would both report `101` and an "Uncaught panic" instead of the code the
/// caller dispatches on. Losing the text of a diagnostic nobody is reading is the right
/// outcome; losing the exit code is not.
///
/// The line is formatted first and written with one `write_all`. Standard error is
/// unbuffered, so `writeln!` straight to it issues one `write` per formatting
/// fragment — a message with an argument reached a reader as three or four pieces,
/// which a reader that takes each `write` as a record (a datagram socket, a logger
/// reading a pipe one `read` at a time alongside other writers) sees as that many
/// broken lines.
fn warn(args: fmt::Arguments<'_>) {
    let _ = io::stderr()
        .lock()
        .write_all(format!("{args}\n").as_bytes());
}

/// Write `bytes` to `path`, replacing any existing file.
///
/// The bytes go to a temporary file in the directory of the file being replaced, which is
/// then renamed over it ([`replace::replace`]), so a write that fails or is killed before
/// the rename leaves the earlier archive whole. Symbolic links are followed first: the
/// link stays and the file at its end is replaced.
///
/// Where a rename cannot do it, [`overwrite_in_place`] truncates and rewrites the file
/// as it did for every file before the rename was added, and a failure there does lose
/// the earlier archive. That is a descriptor spelling (`/dev/fd/N`), and an existing file
/// that can be written but not replaced: its directory does not allow it, or its owner,
/// group or mode cannot be given to a new file. The last two keep a write working that
/// worked before the rename.
///
/// On Unix a file this creates is asked for mode `0600`, which the umask can only narrow:
/// the bytes are the input's own, and the input may be a file only its owner can read. An
/// existing file keeps its mode, so a caller that wants to share the archive creates the
/// file, or changes its mode, once.
///
/// A path that already exists and is neither a regular file nor a directory is refused
/// before anything is opened, which is the same classification — and the same reason —
/// that [`inspect_archive_slot`] applies on the rejected path. Opening a FIFO for
/// writing blocks until a reader appears, so `--archive` pointed at one would hang the *winning* path
/// forever, having emitted neither the archive nor the rendering; a device or a socket
/// holds no bytes a later `expand` could read back, so writing to one is never what the
/// caller meant. Directories fall through deliberately, so the platform's own error is
/// what the caller sees rather than tokfold's refusal. Which error that is belongs to
/// the platform: on Unix the open fails "Is a directory"; on Windows it fails too, with
/// an access denial, because `File::create` passes no `FILE_FLAG_BACKUP_SEMANTICS` and
/// `CreateFileW` will not return a directory handle without it.
fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    // `metadata` follows symlinks, so a link aimed at a FIFO is refused too, and it
    // only ever `stat`s: unlike `open`, that cannot block on any of the file types it
    // is here to reject. The one exception is a descriptor spelling on macOS, which
    // `path_metadata` asks through an open because a `stat` of it is unreliable; that
    // open duplicates the descriptor and cannot block either.
    let found = match path_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_file() || meta.is_dir(),
                "refusing to write the archive to {}: it is not a regular file",
                path.display()
            );
            Some(meta)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(e)
                .with_context(|| format!("inspecting the archive path {}", path.display()));
        }
    };
    let context = || format!("writing archive to {}", path.display());
    let existing = match found {
        // Opening the file, without emptying it, asks whether it may be written. A
        // rename asks only about the directory, and would replace a read-only archive.
        Some(meta) if !meta.is_dir() => Some(
            open_for_writing(path, fs::OpenOptions::new().write(true))
                .and_then(|file| file.metadata())
                .with_context(context)?,
        ),
        // The open that fails on a directory is the one below.
        Some(_) => return overwrite_in_place(path, bytes),
        None => None,
    };
    if let Some(target) = replace::rename_target(path) {
        let outcome = replace::replace(&target, existing.as_ref(), bytes).with_context(context)?;
        if outcome == replace::Outcome::Replaced {
            return Ok(());
        }
    }
    overwrite_in_place(path, bytes)
}

/// Truncate the file at `path`, creating it if there is none, and write `bytes` to it.
/// [`write_file`] says when this is used instead of a rename.
fn overwrite_in_place(path: &Path, bytes: &[u8]) -> Result<()> {
    let context = || format!("writing archive to {}", path.display());
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = open_for_writing(path, &options).with_context(context)?;
    // An open that truncates does not always empty the file. On macOS `/dev/fd/N`
    // (and `/dev/stdout`, `/dev/stderr`) duplicates the descriptor instead of opening
    // the file: the truncation is ignored and the descriptor's offset and append mode
    // carry over, so the archive landed on top of — or after — the bytes already there
    // and a clean exit left a file `expand` rejects. Refuse before writing anything.
    let emptied = file.metadata().with_context(context)?.len() == 0
        && file.stream_position().with_context(context)? == 0;
    ensure!(
        emptied,
        "refusing to write the archive to {}: opening it did not empty it",
        path.display()
    );
    file.write_all(bytes).with_context(context)
}

/// Render [`Stats`] as a fixed-order, aligned, human-readable report.
///
/// Field order and formatting are deterministic (fixed `{:.4}` ratios, integer
/// counts), so the same input always produces byte-identical output.
fn format_stats(stats: &Stats) -> Result<String> {
    let mut out = String::new();
    let w = STATS_LABEL_WIDTH;
    writeln!(out, "{:<w$}{}", "bytes before:", stats.bytes_before)?;
    writeln!(out, "{:<w$}{}", "bytes after:", stats.bytes_after)?;
    writeln!(out, "{:<w$}{:.4}", "byte ratio:", stats.byte_ratio())?;
    writeln!(
        out,
        "{:<w$}{}",
        "est tokens before:", stats.est_tokens_before
    )?;
    writeln!(out, "{:<w$}{}", "est tokens after:", stats.est_tokens_after)?;
    writeln!(out, "{:<w$}{:.4}", "token ratio:", stats.token_ratio())?;
    writeln!(
        out,
        "{:<w$}{} (id {})",
        "encoder:",
        encoder_name(stats.encoder.0),
        stats.encoder.0
    )?;
    writeln!(
        out,
        "{:<w$}{} (id {})",
        "tokenizer:",
        tokenizer_name(stats.tokenizer_id),
        stats.tokenizer_id
    )?;
    Ok(out)
}

/// An exact tokenizer's count of the input and of the rendering, beside the estimate
/// the pass was priced with: what `stats --tokenizer cl100k|o200k` adds.
///
/// Reporting only. The counter never reaches the compressor, so the encoder the report
/// names, the rows above these and the archive `compress` would write are the ones the
/// heuristic chose. The `after` count follows the convention of [`Stats`]: when a
/// non-passthrough encoder won it is the exact count of the framed rendering
/// `compress` prints, and on the passthrough path it is *set* equal to the `before`
/// count rather than measured. The passthrough rendering is the input itself, so the
/// two would agree anyway; setting it keeps the convention independent of that. A
/// winning rendering can count *more* tokens than the input (a ratio above
/// `1.0000`): the heuristic priced it as a win and the exact tokenizer does not
/// agree.
struct ExactCounts {
    before: usize,
    after: usize,
    ratio: f64,
    tokenizer_id: u16,
}

/// Count `input` and `rendering` with `counter` (see [`ExactCounts`]).
fn exact_counts(
    stats: &Stats,
    input: &[u8],
    rendering: &str,
    counter: &dyn TokenEstimator,
) -> ExactCounts {
    // `compress` accepted the input, so it is valid UTF-8 and this borrows it
    // unchanged; the lossy form only spares an error branch no input reaches.
    let before = counter.estimate(&String::from_utf8_lossy(input));
    let after = if stats.encoder == EncoderId::PASSTHROUGH {
        before
    } else {
        counter.estimate(rendering)
    };
    #[allow(clippy::cast_precision_loss)]
    let ratio = if before == 0 {
        1.0
    } else {
        after as f64 / before as f64
    };
    ExactCounts {
        before,
        after,
        ratio,
        tokenizer_id: counter.tokenizer_id(),
    }
}

/// The four rows `stats --tokenizer cl100k|o200k` appends to the text report.
fn format_exact_counts(exact: &ExactCounts) -> Result<String> {
    let mut out = String::new();
    let w = STATS_LABEL_WIDTH;
    writeln!(out, "{:<w$}{}", "real tokens before:", exact.before)?;
    writeln!(out, "{:<w$}{}", "real tokens after:", exact.after)?;
    writeln!(out, "{:<w$}{:.4}", "real token ratio:", exact.ratio)?;
    writeln!(
        out,
        "{:<w$}{} (id {})",
        "real tokenizer:",
        tokenizer_name(exact.tokenizer_id),
        exact.tokenizer_id
    )?;
    Ok(out)
}

/// The rows `stats --explain` appends to the text report: the margin the gate applied,
/// then one `candidate:` row per encoder the profile offered, in the order they were
/// tried, or one `candidates: none offered` row when the profile offered none (a JSON
/// Lines input under `conservative`). The estimates are the heuristic's, the one the
/// pass was priced with, whatever `--tokenizer` names. The margin is `0 bps` unless
/// `--min-saving-bps` sets one — the heuristic declares none — so without that flag a
/// row that reads `under the margin` was refused by the heuristic's framing or
/// re-encoding margin.
fn format_candidates(stats: &Stats) -> Result<String> {
    let mut out = String::new();
    let w = STATS_LABEL_WIDTH;
    writeln!(out, "{:<w$}{} bps", "min saving:", stats.min_saving_bps)?;
    if stats.candidates.is_empty() {
        writeln!(out, "{:<w$}none offered", "candidates:")?;
    }
    for candidate in &stats.candidates {
        write!(
            out,
            "{:<w$}{} (id {}): {}",
            "candidate:",
            encoder_name(candidate.encoder.0),
            candidate.encoder.0,
            verdict_text(candidate.verdict)
        )?;
        if let (Some(est), Some(bytes)) = (candidate.est_tokens, candidate.bytes) {
            write!(out, ", est {est} tokens, {bytes} bytes")?;
        }
        out.push('\n');
    }
    Ok(out)
}

/// The text report's wording for a [`CandidateVerdict`].
fn verdict_text(verdict: CandidateVerdict) -> &'static str {
    match verdict {
        CandidateVerdict::Declined => "declined",
        CandidateVerdict::NotAWin => "not a win",
        CandidateVerdict::UnderMargin => "under the margin",
        CandidateVerdict::Lost => "lost",
        CandidateVerdict::Won => "won",
        _ => "unknown",
    }
}

/// The JSON code for a [`CandidateVerdict`], in the style of the MCP error codes.
fn verdict_code(verdict: CandidateVerdict) -> &'static str {
    match verdict {
        CandidateVerdict::Declined => "declined",
        CandidateVerdict::NotAWin => "not_a_win",
        CandidateVerdict::UnderMargin => "under_margin",
        CandidateVerdict::Lost => "lost",
        CandidateVerdict::Won => "won",
        _ => "unknown",
    }
}

/// One entry of the `candidates` array `stats --json --explain` adds: `encoder` and
/// `encoderId` as in the MCP `stats` object, `verdict`, and `estTokens` and `bytes`,
/// which are `null` for a declined encoder.
fn candidate_value(candidate: &Candidate) -> tokfold_mcp::json::Value {
    use tokfold_mcp::json::Value;
    let count = |n: Option<usize>| {
        n.map_or(Value::Null, |n| {
            Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
        })
    };
    Value::Object(vec![
        (
            "encoder".to_owned(),
            Value::string(tokfold_mcp::tools::encoder_name(candidate.encoder)),
        ),
        (
            "encoderId".to_owned(),
            Value::Int(i64::from(candidate.encoder.0)),
        ),
        (
            "verdict".to_owned(),
            Value::string(verdict_code(candidate.verdict)),
        ),
        ("estTokens".to_owned(), count(candidate.est_tokens)),
        ("bytes".to_owned(), count(candidate.bytes)),
    ])
}

/// The exact tokenizer `--tokenizer` names, or `None` for `heuristic`, which adds no
/// rows: the report's own token rows are already the heuristic estimate.
#[cfg(feature = "tiktoken")]
fn exact_tokenizer(arg: TokenizerArg) -> Result<Option<Box<dyn TokenEstimator>>> {
    use tokfold_core::{Cl100kEstimator, O200kEstimator};
    Ok(match arg {
        TokenizerArg::Heuristic => None,
        TokenizerArg::Cl100k => Some(Box::new(Cl100kEstimator::new()?)),
        TokenizerArg::O200k => Some(Box::new(O200kEstimator::new()?)),
    })
}

/// The exact tokenizer `--tokenizer` names, which this build does not have: it was
/// compiled without the `tiktoken` feature, so `cl100k` and `o200k` are refused rather
/// than answered with heuristic numbers.
#[cfg(not(feature = "tiktoken"))]
fn exact_tokenizer(arg: TokenizerArg) -> Result<Option<Box<dyn TokenEstimator>>> {
    let name = match arg {
        TokenizerArg::Heuristic => return Ok(None),
        TokenizerArg::Cl100k => "cl100k",
        TokenizerArg::O200k => "o200k",
    };
    bail!(
        "--tokenizer {name} needs a tokfold built with the `tiktoken` feature; \
         this build has only the heuristic estimate"
    )
}

/// Render [`Stats`] as one line of JSON: the same object, with the same keys and the
/// same encoder names, that every MCP tool reply carries as `stats`
/// ([`tokfold_mcp::tools::stats_value`]), followed by a newline.
///
/// The encoder names there are `passthrough`, `minify`, `tabular`, `refs`, `jsonl` and
/// `grid` ([`tokfold_mcp::tools::encoder_name`]), not the text report's `e1-minify`
/// spelling; the ids agree. The ratios are full-precision floats rather than the text
/// report's four decimals, and the object adds the two fields the text report leaves
/// out, `minSavingBps` and `fidelity`. With `--tokenizer cl100k|o200k` the four exact
/// counts follow as `realTokensBefore`, `realTokensAfter`, `realTokenRatio` and
/// `realTokenizerId`, the JSON form of the four rows the text report appends. With
/// `--explain` a `candidates` array comes last ([`candidate_value`]). Without either
/// flag the line is the MCP object exactly.
fn format_stats_json(stats: &Stats, exact: Option<&ExactCounts>, explain: bool) -> String {
    use tokfold_mcp::json::Value;
    let mut value = tokfold_mcp::tools::stats_value(stats);
    if let (Some(exact), Value::Object(fields)) = (exact, &mut value) {
        // A count of an input `compress` accepted fits an `i64` on every target this
        // crate builds for; saturating only spares a branch no input reaches.
        let count = |n: usize| Value::Int(i64::try_from(n).unwrap_or(i64::MAX));
        fields.push(("realTokensBefore".to_owned(), count(exact.before)));
        fields.push(("realTokensAfter".to_owned(), count(exact.after)));
        fields.push(("realTokenRatio".to_owned(), Value::Float(exact.ratio)));
        fields.push((
            "realTokenizerId".to_owned(),
            Value::Int(i64::from(exact.tokenizer_id)),
        ));
    }
    if let (true, Value::Object(fields)) = (explain, &mut value) {
        fields.push((
            "candidates".to_owned(),
            Value::Array(stats.candidates.iter().map(candidate_value).collect()),
        ));
    }
    let mut out = value.to_string();
    out.push('\n');
    out
}

/// Human-readable name for a frozen encoder id, or `unknown` for a value this build
/// does not recognize.
///
/// The numbers are wire constants: an archive written by any build records the id it
/// used, so a name may be added here but an existing pairing may never change.
fn encoder_name(id: u8) -> &'static str {
    match id {
        0 => "passthrough",
        1 => "e1-minify",
        2 => "e2-tabular",
        3 => "e3-refs",
        4 => "e4-jsonl",
        5 => "e5-grid",
        _ => "unknown",
    }
}

/// Human-readable name for a frozen tokenizer id, or `unknown` for a value this build
/// does not recognize.
///
/// Same rule as [`encoder_name`]: the ids are recorded in archives, so they are
/// append-only.
fn tokenizer_name(id: u16) -> &'static str {
    use tokfold_core::estimator::ids;
    match id {
        ids::HEURISTIC => "heuristic",
        ids::BYTE_LEN => "byte-length",
        ids::CL100K_BASE => "cl100k-base",
        ids::O200K_BASE => "o200k-base",
        ids::HUGGING_FACE => "hugging-face",
        _ => "unknown",
    }
}

/// The reversible context-compression engine for LLM agents.
#[derive(Debug, Parser)]
#[command(
    name = "tokfold",
    version,
    long_about = None,
    after_help = ROOT_STREAM_AND_EXIT_HELP
)]
struct Cli {
    /// Which operation to run.
    #[command(subcommand)]
    command: Command,
}

/// The subcommand set. `mcp` is experimental: it works, but it is not hardened.
#[derive(Debug, Subcommand)]
enum Command {
    /// Compress input to a token-reduced rendering (and an optional recovery archive).
    #[command(after_help = STREAM_AND_EXIT_HELP)]
    Compress(CompressArgs),
    /// Reconstruct the exact original bytes from a recovery archive, or with
    /// --rendering the JSON a rendering describes, read alone or, with --tool-use-id, from
    /// a Claude Code transcript.
    #[command(after_help = STREAM_AND_EXIT_HELP)]
    Expand(ExpandArgs),
    /// Print the header fields of a recovery archive without expanding it. Reads its length
    /// and its header, at most 52 bytes and no payload byte; verifies no checksum.
    #[command(after_help = inspect::HELP)]
    Inspect(InspectArgs),
    /// Report what a compression pass achieves, without emitting the payload.
    #[command(after_help = STATS_STREAM_AND_EXIT_HELP)]
    Stats(StatsArgs),
    /// EXPERIMENTAL Model Context Protocol server on stdio. Unhardened; not for
    /// production secrets.
    Mcp,
    /// Claude Code hook run after each tool call: replace an MCP tool's result with its rendering
    /// when an encoder shrinks it. Exits 0 whatever the event holds; prints nothing
    /// when it leaves the result alone. With --dry-run, which needs --log, decide and log
    /// but replace nothing.
    #[command(after_help = HOOK_HELP)]
    Hook(HookArgs),
    /// Measure what tokfold would save on the Claude Code transcripts under PATH, per tool,
    /// per result class, per MCP server and per profile, and as a share of their bill.
    /// Reads only; prints aggregates and tool and server names, never content. With
    /// --payloads, measure a directory of saved tool results instead.
    #[command(after_help = BENCH_HELP)]
    Bench(BenchArgs),
    /// Sum the log that `tokfold hook --log` writes: lines per outcome, per tool and per
    /// MCP server, and the bytes and tokens the replaced results saved.
    #[command(after_help = report::HELP)]
    Report(ReportArgs),
    /// Check an installation and change nothing: this build, the tokfold on PATH, the hook
    /// in the Claude Code settings file and its log. Writes no file and runs no other
    /// program.
    #[command(after_help = doctor::HELP)]
    Doctor(DoctorArgs),

    /// Check that RENDERING decodes to JSON equal to ORIGINAL as a value tree: exit 0
    /// equal, 4 different, 2 or 3 when there is no answer.
    #[command(after_help = verify::HELP)]
    Verify(VerifyArgs),
}

/// Arguments for `verify`.
#[derive(Debug, Args)]
struct VerifyArgs {
    /// The input that was compressed: one JSON text, or JSON Lines.
    #[arg(value_name = "ORIGINAL")]
    original: PathBuf,

    /// The rendering of it, as `tokfold compress` printed it.
    #[arg(value_name = "RENDERING")]
    rendering: PathBuf,

    /// The input limit RENDERING is decoded under, in bytes: 1 to 4294967295. Default
    /// 16777216 (16 MiB). The decoded JSON may be 2 bytes longer, the brackets of a
    /// JSON Lines records array.
    ///
    /// A rendering `compress` wrote under a raised --max-input-bytes decodes under the
    /// same value here. ORIGINAL has no limit.
    #[arg(long, value_name = "BYTES", value_parser = limit_parser(), allow_negative_numbers = true)]
    max_input_bytes: Option<u32>,

    /// The deepest nesting the decoded JSON may have, in levels, one more for a JSON
    /// Lines records array: 1 to 4294967295. Default 512.
    ///
    /// A rendering `compress` wrote under a raised --max-depth decodes under the same
    /// value here. ORIGINAL has no limit.
    #[arg(long, value_name = "LEVELS", value_parser = limit_parser(), allow_negative_numbers = true)]
    max_depth: Option<u32>,
}

/// Arguments for `bench`.
#[derive(Debug, Args)]
struct BenchArgs {
    /// A directory of Claude Code transcripts (searched recursively for *.jsonl), or one
    /// transcript file; with --payloads, of saved tool results (*.json), or one of them.
    #[arg(value_name = "PATH")]
    path: PathBuf,

    /// Read PATH as saved tool results, one per *.json file, instead of transcripts.
    ///
    /// The report is then the profile and distribution tables alone: a file records no
    /// request and no tool name.
    #[arg(long)]
    payloads: bool,

    /// Which encoders may compete for each tool result's rendering.
    ///
    /// The tool, class and server tables use this profile; the profile and distribution
    /// tables measure all three.
    #[arg(long, value_enum, default_value = "balanced")]
    profile: ProfileArg,

    /// What the tool results and their renderings are counted with.
    ///
    /// Reporting only: whether a result is replaced is decided by the engine, which
    /// prices with the heuristic estimate whichever tokenizer is named. cl100k and o200k
    /// need a build with the `tiktoken` feature; a build without it refuses them with
    /// exit 2.
    #[arg(long, value_enum, default_value = "heuristic")]
    tokenizer: TokenizerArg,

    /// Count only the records whose own `timestamp` is at or after WHEN.
    ///
    /// WHEN is YYYY-MM-DD, midnight UTC, or an RFC 3339 date and time with Z or an offset,
    /// such as 2026-12-01T09:30:00+02:00; no time zone is assumed. A record without a
    /// timestamp is left out. Not with --payloads.
    #[arg(long, value_name = "WHEN", value_parser = bench::since_arg, conflicts_with = "payloads")]
    since: Option<bench::Moment>,

    /// Count only the records whose `cwd` is DIR or a directory below it.
    ///
    /// DIR is absolute and compared as text with the directory the transcript records,
    /// case included; it is not resolved on this machine. A record without a cwd is left
    /// out. Not with --payloads.
    #[arg(long, value_name = "DIR", value_parser = bench::project_arg, conflicts_with = "payloads")]
    project: Option<String>,

    /// List only the N tools with the most tokens before in the tool table, and the
    /// others summed in one row.
    ///
    /// The sums and every other table still hold every tool. Not with --payloads.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..), conflicts_with = "payloads")]
    top: Option<u64>,

    /// Also print the bill and the saving in money: PRICE is what one million base-input
    /// units cost, the input price per million tokens of a price list.
    ///
    /// A base-input unit is what one uncached input token costs; the other kinds of token
    /// cost the multipliers the bill states times it. No currency is assumed and no price
    /// is built in: the amounts are in the currency of PRICE. They are a model of the bill,
    /// not an invoice. PRICE is a finite number above zero. Not with --payloads.
    #[arg(long, value_name = "PRICE", value_parser = bench::base_price_arg, conflicts_with = "payloads")]
    base_price: Option<f64>,

    /// Print the report as one line of JSON instead of the aligned text.
    #[arg(long)]
    json: bool,
}

/// Arguments for `inspect`.
#[derive(Debug, Args)]
struct InspectArgs {
    /// A recovery archive, as `tokfold compress --archive` writes it.
    #[arg(value_name = "ARCHIVE")]
    archive: PathBuf,
}

/// Arguments for `report`.
#[derive(Debug, Args)]
struct ReportArgs {
    /// The file `tokfold hook --log PATH` appends to.
    #[arg(value_name = "LOG")]
    log: PathBuf,

    /// Print the report as one line of JSON instead of the aligned text.
    #[arg(long)]
    json: bool,
}

/// Arguments for `doctor`.
#[derive(Debug, Args)]
struct DoctorArgs {
    /// The Claude Code settings file to read, instead of ~/.claude/settings.json.
    #[arg(long, value_name = "PATH")]
    settings: Option<PathBuf>,

    /// A log path to check as `hook --log PATH` would reach it, besides the --log of any
    /// installed hook. Nothing is created or written there.
    #[arg(long, value_name = "PATH")]
    log: Option<PathBuf>,
}

/// Arguments for `hook`.
#[derive(Debug, Args)]
struct HookArgs {
    /// Print the settings.json fragment that installs this hook for every MCP tool,
    /// and exit.
    #[arg(long)]
    print_config: bool,

    /// Which encoders may compete for the rendering.
    #[arg(long, value_enum, default_value = "balanced")]
    profile: ProfileArg,

    /// What a rendering must be cheaper in to replace the result.
    ///
    /// heuristic (the default) replaces a result only with a rendering shorter in
    /// bytes. cl100k and o200k replace it only with a rendering that has strictly fewer
    /// tokens in that exact tokenizer. The encoder is chosen by the heuristic estimate
    /// either way. cl100k and o200k need a build with the `tiktoken` feature; without
    /// it --print-config refuses them with exit 2, and a hook run leaves every result
    /// alone and exits 0.
    #[arg(long, value_enum, default_value = "heuristic")]
    tokenizer: TokenizerArg,

    /// With --print-config, the matcher the snippet installs the hook for, instead of
    /// `mcp__.*` (every MCP tool).
    ///
    /// Claude Code reads it as a regular expression over the tool name, and tools of an
    /// MCP server are named `mcp__<server>__<tool>`, so `mcp__<server>__.*` selects one
    /// server; a value of letters, digits, `_` and `|` alone is compared exactly
    /// instead. Printed as given, unchecked, and not added to the installed command.
    /// Give a server its own --profile by printing one snippet per server and merging
    /// each entry into the `PostToolUse` list. Only with --print-config; a hook run
    /// refuses it as a usage error.
    #[arg(long, value_name = "REGEX", requires = "print_config")]
    matcher: Option<String>,

    /// Append one line of JSON per run to this file: the tool's name, an outcome code
    /// (`replaced`, `write_failed`, `would_replace`, `not_cheaper`, `passthrough`,
    /// `rejected`, `no_tokenizer`, `not_a_string`, `other_event`, `unreadable`,
    /// `panicked`) and the byte and token counts behind it.
    ///
    /// No result or rendering is written, only the tool name and numbers. `replaced`
    /// means the reply was written without an error; a reply whose write failed is
    /// `write_failed`, and one --dry-run withheld is `would_replace`. The line is written
    /// after the reply, created with mode 0600 on Unix, and skipped without a word when
    /// it cannot be written or is not a regular file (a FIFO, a device, or /dev/stdout
    /// while standard output is a pipe, as under Claude Code), so it never fails the
    /// tool call. With --print-config it is made absolute and added
    /// to the installed command.
    #[arg(long, value_name = "PATH")]
    log: Option<PathBuf>,

    /// Decide and log as usual, but write no reply, so every result stays as it was.
    ///
    /// A run that would have replaced a result is logged with the outcome
    /// `would_replace` and the numbers a `replaced` line carries; every other outcome is
    /// logged as without the flag. Needs --log, the only thing a dry run leaves behind:
    /// without it, a usage error. With --print-config it is added to the installed
    /// command.
    #[arg(long, requires = "log")]
    dry_run: bool,
}

/// Arguments for `compress`.
#[derive(Debug, Args)]
struct CompressArgs {
    /// Read input from this file instead of standard input.
    #[arg(short, long, value_name = "PATH")]
    input: Option<PathBuf>,

    /// Also write the binary recovery archive to this path.
    ///
    /// The path belongs to tokfold. A successful pass overwrites what is there when it
    /// can -- it replaces a regular file whatever it contains but refuses a FIFO, a
    /// socket or a device, refuses a path whose opening does not empty it (on macOS, a
    /// /dev/fd/N, /dev/stdin, /dev/stdout or /dev/stderr spelling of a descriptor
    /// already open on a file that has bytes in it; the same spelling over an empty
    /// file, as 3>fresh.tkfd leaves it, is written like any other), and exits 2 on a
    /// path it cannot write -- and a pass the passthrough
    /// encoder wins is a successful pass: it still writes an archive. Only a pass the
    /// engine
    /// *rejects* writes none, and that pass deletes what is there when the file opens
    /// with the TKFD archive magic, so a rejected pass does not leave an earlier
    /// run's archive at the path it was asked to write; any other file it can inspect
    /// is left untouched and reported on stderr, and so, on macOS, is any file behind a
    /// descriptor spelling the archive write cannot open. That deletion can still fail
    /// the command: a slot that cannot be inspected or cleared exits 2 and emits
    /// nothing, as does a file of four bytes or more behind a write-only descriptor
    /// spelling, which cannot be read to tell. So can
    /// writing the passthrough to standard output. Because a successful pass
    /// overwrites the path, it may not name the same file as --input, nor (on Unix) the
    /// regular file standard input reads from or the regular file standard output
    /// writes to, whether spelled as its own path or as a /dev/stdin, /dev/stdout or
    /// /dev/fd/N path the archive write can open; each of those is refused with exit 2
    /// before tokfold reads or writes anything. A spelling that write cannot open is
    /// not compared at all: --archive /dev/stdin over a read-only standard input is
    /// left alone and the input passed through when the engine rejects it, and fails
    /// at the archive write with the platform's Permission denied when it does not. A
    /// `>` redirect has already emptied its file by then -- the shell truncates it
    /// before tokfold starts -- so the refusal saves a `>>` or `1<>` target and the rest
    /// of the run, not the bytes `>` removed. A pipe carries bytes and no file, so `cat
    /// log.json | tokfold compress --archive log.json` is not refused: a successful pass
    /// replaces log.json with its archive, and a rejected one leaves it untouched unless
    /// it opens with the archive magic, in which case it is deleted. Standard error redirected into the archive is not checked.
    ///
    /// The archive is written to a temporary file beside its destination,
    /// .tokfold-<16 hex digits>.tmp, and renamed into place, so a write that fails or is
    /// killed leaves the earlier archive whole; a killed one can leave the temporary
    /// file, which holds the input's bytes. A symbolic link is followed and kept.
    /// Another hard link to the replaced file keeps the old bytes. An existing file that
    /// can be written but not replaced -- in a directory that is not writable, say -- is
    /// rewritten in place instead, as is one named by a /dev/fd/N spelling, and an
    /// interrupted write there loses what the file held.
    ///
    /// What lands there is not a protective wrapper. An archive is a header of 43 to
    /// 46 bytes (47 for an original of 2^28 bytes or more, which needs a raised
    /// --max-input-bytes) followed by the original bytes verbatim -- not encrypted, not
    /// encoded, not obfuscated -- so it is exactly as sensitive as the input it came
    /// from, and larger than it by exactly that header: the saving is in tokens, on
    /// stdout, never on disk. Choose its path with the care you would give the
    /// input's own. On Unix a new archive is readable by its owner only (mode 0600); an
    /// existing file keeps its mode.
    #[arg(long, value_name = "PATH")]
    archive: Option<PathBuf>,

    /// Which encoders may compete for the rendering.
    #[arg(long, value_enum, default_value = "balanced")]
    profile: ProfileArg,

    #[command(flatten)]
    limits: LimitArgs,

    /// The smallest estimated token saving a rendering must show to be kept, in basis
    /// points of the input's estimate: 0 to 10000, where 100 is 1%.
    ///
    /// Without the flag the margin is the one the heuristic declares, 0: any strict
    /// win is kept. The heuristic's framing and re-encoding margins apply either way.
    /// A candidate under the margin is not kept, and when none clears it the pass
    /// falls back to passthrough. 10000 asks for a rendering estimated at zero tokens, which no
    /// rendering with a sentinel line reaches, so every input passes through. The
    /// archive is the same whatever the margin.
    #[arg(long, value_name = "BPS", value_parser = min_saving_bps_parser(), allow_negative_numbers = true)]
    min_saving_bps: Option<u32>,
}

/// The engine limits `compress` and `stats` take, both unset by default.
///
/// `expand` has its own two fields, because there they apply only with `--rendering`
/// and clap's `requires` belongs to one argument, not to a flattened struct.
#[derive(Debug, Clone, Copy, Default, Args)]
struct LimitArgs {
    /// The largest input the engine accepts, in bytes: 1 to 4294967295. Default
    /// 16777216 (16 MiB).
    ///
    /// The engine refuses a longer input as it refuses any input it cannot read:
    /// `compress` passes it through unchanged and `stats` exits 2. The input is read
    /// into memory whole before the limit applies, so the flag bounds what the engine
    /// works on, not what is read. An archive written under a raised limit expands
    /// with plain `expand`; its rendering decodes with `expand --rendering` given the
    /// same --max-input-bytes, and can be refused without it. 0 is refused, not read as
    /// no limit.
    #[arg(long, value_name = "BYTES", value_parser = limit_parser(), allow_negative_numbers = true)]
    max_input_bytes: Option<u32>,

    /// The deepest nesting the engine accepts, in levels of objects and arrays: 1 to
    /// 4294967295. Default 512.
    ///
    /// Deeper input is refused like a longer one. The parser and the decoder keep
    /// their own stack, so deeper input costs heap memory, not call stack. A rendering
    /// of input nested deeper than 512 is refused by `expand --rendering` unless its
    /// --max-depth is at least that deep. 0 is refused, not read as no limit.
    #[arg(long, value_name = "LEVELS", value_parser = limit_parser(), allow_negative_numbers = true)]
    max_depth: Option<u32>,
}

impl LimitArgs {
    /// Set each limit that was given on `builder`, and leave the others at the
    /// builder's defaults.
    fn apply(self, mut builder: tokfold_core::ConfigBuilder) -> tokfold_core::ConfigBuilder {
        if let Some(bytes) = self.max_input_bytes {
            builder = builder.max_input_bytes(widen(bytes));
        }
        if let Some(levels) = self.max_depth {
            builder = builder.max_depth(widen(levels));
        }
        builder
    }
}

/// A `u32` limit as the `usize` the engine takes. Lossless on every target with
/// pointers of 32 bits or more; on a narrower one it saturates.
fn widen(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

/// The values `--max-input-bytes` and `--max-depth` take: 1 to `u32::MAX`.
///
/// The top is the parser's: its offsets are `u32`, so it refuses an input longer
/// than `u32::MAX` bytes whatever the limit says, and no input that fits nests deeper
/// than it is long. The range is spelled out rather than left open, so that a value
/// above it is refused with the range (`… is not in 1..=4294967295`) and not with the
/// text of a failed integer conversion. 0 is refused because many tools read it as
/// "no limit", and here it would refuse every input.
fn limit_parser() -> clap::builder::RangedI64ValueParser<u32> {
    clap::value_parser!(u32).range(1..=i64::from(u32::MAX))
}

/// The values `--min-saving-bps` takes: 0 to 10 000. The engine clamps a larger value
/// to 10 000; the command line refuses it instead, so that what was asked for is
/// what `stats` reports as the margin.
fn min_saving_bps_parser() -> clap::builder::RangedI64ValueParser<u32> {
    clap::value_parser!(u32).range(0..=10_000)
}

/// Arguments for `expand`.
#[derive(Debug, Args)]
struct ExpandArgs {
    /// Read the archive (with --rendering, the rendering) from this file instead of
    /// standard input. With --tool-use-id it is the transcript that is read.
    #[arg(short, long, value_name = "PATH")]
    input: Option<PathBuf>,
    /// Read the input as a rendering, not an archive, and emit the JSON it describes:
    /// semantically equal to the compressed input, not its exact bytes.
    #[arg(long)]
    rendering: bool,

    /// With --rendering: read the input as a Claude Code transcript (JSON Lines) and
    /// decode the rendering in the result of the tool call with this id.
    ///
    /// The result is the `tool_result` block with this `tool_use_id` in the
    /// `message.content` of a `user` record: what the model was sent, where `tokfold hook`
    /// leaves its rendering. Its text is decoded as --rendering decodes the same text given alone.
    /// The command refuses, exit 2 and nothing on standard output, when no result has
    /// the id, when copies of it differ, when a line that does not parse holds the id,
    /// when no text of the result opens with the #tkfd1 sentinel or the 0.0.1 frame, and
    /// when more than one does and --block chooses none. A text that opens so and does
    /// not decode exits 3. The transcript is read a line at a time; --max-input-bytes and
    /// --max-depth bound the rendering's decode, not the transcript.
    #[arg(long, value_name = "ID", requires = "rendering", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    tool_use_id: Option<String>,

    /// With --tool-use-id: decode the block at this position of the result's content
    /// array, counted from 0 as the transcript lists them. Needed only when more than one
    /// text block of the result is a rendering.
    #[arg(long, value_name = "N", requires = "tool_use_id")]
    block: Option<usize>,

    /// With --rendering: the input limit the rendering is decoded under, in bytes: 1
    /// to 4294967295. Default 16777216 (16 MiB). The decoded JSON may be 2 bytes
    /// longer, the brackets of a JSON Lines records array.
    ///
    /// A rendering `compress` wrote under a raised --max-input-bytes decodes under the
    /// same value here. An archive needs none: it expands at any size, so the flag is
    /// refused without --rendering.
    #[arg(long, value_name = "BYTES", value_parser = limit_parser(), allow_negative_numbers = true, requires = "rendering")]
    max_input_bytes: Option<u32>,

    /// With --rendering: the deepest nesting the decoded JSON may have, in levels, one
    /// more for a JSON Lines records array: 1 to 4294967295. Default 512.
    ///
    /// A rendering `compress` wrote under a raised --max-depth decodes under the same
    /// value here. Refused without --rendering, like --max-input-bytes.
    #[arg(long, value_name = "LEVELS", value_parser = limit_parser(), allow_negative_numbers = true, requires = "rendering")]
    max_depth: Option<u32>,
}

/// Arguments for `stats`.
#[derive(Debug, Args)]
struct StatsArgs {
    /// Read input from this file instead of standard input.
    #[arg(short, long, value_name = "PATH")]
    input: Option<PathBuf>,

    /// Which encoders may compete when measuring the pass.
    #[arg(long, value_enum, default_value = "balanced")]
    profile: ProfileArg,

    /// Also count the input and the rendering with an exact tokenizer.
    ///
    /// Reporting only: the pass is priced and its encoder chosen by the heuristic
    /// estimate whichever tokenizer is named, so every other row is unchanged. cl100k
    /// and o200k add four `real ...` rows; on the passthrough path `real tokens after`
    /// is set equal to `real tokens before`, as `est tokens after` is. They need a build
    /// with the `tiktoken` feature; a build without it refuses them with exit 2.
    #[arg(long, value_enum, default_value = "heuristic")]
    tokenizer: TokenizerArg,

    /// Print the report as one line of JSON (the `stats` object of the MCP tools, plus
    /// the four exact counts when `--tokenizer` names an exact tokenizer and the
    /// candidate list with `--explain`) instead of the aligned text.
    #[arg(long)]
    json: bool,

    /// Also list every encoder the profile offered and what became of it: declined
    /// (it does not apply to this input), not a win (refused by the do-no-harm gate:
    /// estimated at least as many tokens as the input), under the margin (refused too:
    /// estimated less than 3 tokens below the input, or by less than --min-saving-bps
    /// of it, or a table, grid or value dictionary
    /// not estimated at least 3 tokens plus 2% below the minified text), lost (cleared the gate; another
    /// was preferred, with a lower estimate or an equal one and fewer bytes) or won, with
    /// its estimate and byte length.
    ///
    /// The estimates are the heuristic ones the encoder was chosen by, whatever
    /// --tokenizer names. The text report adds a `min saving:` row, the margin the gate
    /// applied, and one `candidate:` row per encoder; --json adds a `candidates` array.
    #[arg(long)]
    explain: bool,

    #[command(flatten)]
    limits: LimitArgs,

    /// The smallest estimated token saving a rendering must show to be kept, in basis
    /// points of the input's estimate: 0 to 10000, where 100 is 1%.
    ///
    /// As for `compress`: without the flag the margin is the heuristic's, 0. The
    /// margin is a share of the heuristic estimate, whatever --tokenizer names, and
    /// it is the `min saving` row of --explain and the minSavingBps key of --json.
    #[arg(long, value_name = "BPS", value_parser = min_saving_bps_parser(), allow_negative_numbers = true)]
    min_saving_bps: Option<u32>,
}

/// The tokenizer `stats --tokenizer` and `bench --tokenizer` count with, and the one
/// `hook --tokenizer` prices a replacement in.
#[derive(Debug, Copy, Clone, PartialEq, Eq, ValueEnum)]
enum TokenizerArg {
    /// The engine's own estimate, the one the do-no-harm gate prices with. Adds no
    /// rows to `stats`; `hook` compares bytes under it.
    Heuristic,
    /// Exact `cl100k_base` (GPT-3.5 / GPT-4).
    Cl100k,
    /// Exact `o200k_base` (GPT-4o).
    O200k,
}

/// CLI mirror of [`Profile`], so the enum stays an implementation detail of the core
/// crate and gains its command-line spelling here.
#[derive(Debug, Copy, Clone, ValueEnum)]
enum ProfileArg {
    /// Minification only — the smallest, safest change to the text.
    Conservative,
    /// Minification plus the tabular, JSON Lines and grid encoders. The default.
    Balanced,
    /// Every shipped encoder: `balanced` plus the value dictionary (refs), which
    /// replaces repeated long values with references to a legend.
    Aggressive,
}

impl From<ProfileArg> for Profile {
    fn from(value: ProfileArg) -> Self {
        match value {
            ProfileArg::Conservative => Self::Conservative,
            ProfileArg::Balanced => Self::Balanced,
            ProfileArg::Aggressive => Self::Aggressive,
        }
    }
}

#[cfg(test)]
mod tests {
    //! Unit tests for what `tests/cli.rs` cannot reach.
    //!
    //! Nearly everything else in this binary is covered end to end from
    //! `tests/cli.rs`, which is the better place to assert behaviour; the exceptions
    //! are here and in `reader_gone_tests` and `archive_identity_tests` below. What
    //! lives here, and why each cannot be pinned end to end:
    //!
    //! - The two id→name tables. They translate *frozen wire ids*, and `stats` can only
    //!   ever print the ids the shipped configuration produces. Nothing on the command
    //!   line selects a token estimator — `stats --tokenizer` only counts beside it — so
    //!   ids 1 and 4 have no end-to-end path at all, and ids 2 and 3 have one only
    //!   through `--tokenizer`'s `real tokenizer:` row in a build with the `tiktoken`
    //!   feature — yet an archive written by another build (or by a library caller that
    //!   swapped the estimator) can carry them, which is precisely why the pairings must
    //!   not drift. Testing them here is the only way to pin them in every build.
    //! - The exit-code line every screen that claims the contract repeats — all but
    //!   `mcp`, which is excluded on purpose. `exit_codes!()` spells its numbers inside a
    //!   string literal, so `EXIT_BAD_INPUT` and `EXIT_CORRUPT` could change without a
    //!   single screen following, and `tests/cli.rs` can only check the screen against
    //!   the numbers the process returns one case at a time.
    //! - The `--profile` spellings. `balanced` and `aggressive` differ only by E3, so
    //!   on every input without a repeated value worth a legend they print the same;
    //!   reading the parser is the only check that each spelling selects its own
    //!   profile.
    //! - `stats --tokenizer`. A build without the `tiktoken` feature refuses two of its
    //!   three spellings, so in that build only these tests reach their parse and the
    //!   rows `format_exact_counts` prints.
    //! - The candidate verdict wording of `stats --explain`.

    use super::{
        Cli, Command, EXIT_BAD_INPUT, EXIT_CORRUPT, Parser, Profile, TokenizerArg, encoder_name,
        exact_counts, format_exact_counts, tokenizer_name, verdict_code, verdict_text,
    };
    use tokfold_core::estimator::ids;
    use tokfold_core::{ByteLenEstimator, CandidateVerdict, Compressor, Config, EncoderId};

    /// Every verdict has its own wording in the text report and its own JSON code.
    #[test]
    fn each_candidate_verdict_has_its_own_text_and_code() {
        let table = [
            (CandidateVerdict::Declined, "declined", "declined"),
            (CandidateVerdict::NotAWin, "not a win", "not_a_win"),
            (
                CandidateVerdict::UnderMargin,
                "under the margin",
                "under_margin",
            ),
            (CandidateVerdict::Lost, "lost", "lost"),
            (CandidateVerdict::Won, "won", "won"),
        ];
        for (verdict, text, code) in table {
            assert_eq!(verdict_text(verdict), text, "{verdict:?}");
            assert_eq!(verdict_code(verdict), code, "{verdict:?}");
        }
    }

    #[test]
    fn the_help_spells_the_exit_codes_the_binary_returns() {
        let help = exit_codes!();
        assert!(help.starts_with("Exit codes: 0 success"), "{help}");
        let bad_input = format!(
            "; {EXIT_BAD_INPUT} usage, I/O, an input rejected by `stats`, or a transcript \
             `expand --tool-use-id` cannot take one rendering from; "
        );
        assert!(help.contains(&bad_input), "{help}");
        let corrupt = format!(
            "; {EXIT_CORRUPT} a corrupt, empty, or otherwise unrecoverable archive on `expand`, \
             or a rendering `expand --rendering` cannot decode."
        );
        assert!(help.ends_with(&corrupt), "{help}");
    }

    /// `stats --tokenizer` must parse each documented spelling to its own arm, and an
    /// omitted flag must be `heuristic`, which adds no rows. A build without the
    /// `tiktoken` feature refuses two of these arms only after they parsed, so the
    /// spellings are pinned here for every build rather than end to end.
    #[test]
    fn each_tokenizer_spelling_reaches_its_own_arm() {
        let parse = |args: &[&str]| -> Result<TokenizerArg, String> {
            let mut argv = vec!["tokfold", "stats"];
            argv.extend_from_slice(args);
            match Cli::try_parse_from(&argv) {
                Ok(Cli {
                    command: Command::Stats(a),
                }) => Ok(a.tokenizer),
                other => Err(format!("{argv:?} did not parse to stats: {other:?}")),
            }
        };
        assert_eq!(parse(&[]), Ok(TokenizerArg::Heuristic));
        for (spelling, expected) in [
            ("heuristic", TokenizerArg::Heuristic),
            ("cl100k", TokenizerArg::Cl100k),
            ("o200k", TokenizerArg::O200k),
        ] {
            assert_eq!(
                parse(&["--tokenizer", spelling]),
                Ok(expected),
                "{spelling}"
            );
        }
        assert!(
            Cli::try_parse_from(["tokfold", "compress", "--tokenizer", "cl100k"]).is_err(),
            "--tokenizer is a stats flag only"
        );
    }

    /// The rows `--tokenizer` appends, counted here with [`ByteLenEstimator`] so they
    /// are pinned in every build, not only one with the `tiktoken` feature. On a
    /// winning encoder `real tokens after` counts the framed rendering; on the
    /// passthrough path it is set equal to `real tokens before` -- the convention of
    /// `Stats` -- and the passthrough rendering is the input byte for byte, so a
    /// measured count would agree. The tokenizer row names the counter's id, not the
    /// gate's.
    #[test]
    fn exact_counts_follow_the_stats_passthrough_convention() -> Result<(), String> {
        let input = r#"[{"id":0,"name":"item0","active":true},{"id":1,"name":"item1","active":true},{"id":2,"name":"item2","active":true},{"id":3,"name":"item3","active":true}]"#;
        assert_eq!(input.len(), 153);
        let counter = ByteLenEstimator;
        let report = |profile: Profile| -> Result<(EncoderId, usize, String), String> {
            let artifact = Compressor::new(Config::builder().profile(profile).build())
                .compress(input.as_bytes())
                .map_err(|e| e.to_string())?;
            let rows = format_exact_counts(&exact_counts(
                &artifact.stats,
                input.as_bytes(),
                &artifact.rendering,
                &counter,
            ))
            .map_err(|e| e.to_string())?;
            Ok((artifact.stats.encoder, artifact.rendering.len(), rows))
        };

        let (encoder, rendered, rows) = report(Profile::Balanced)?;
        assert_ne!(
            encoder,
            EncoderId::PASSTHROUGH,
            "balanced must let an encoder win"
        );
        assert_eq!(rendered, 81, "the grid rendering this pins");
        assert_eq!(
            rows,
            "real tokens before: 153\nreal tokens after:  81\nreal token ratio:   0.5294\nreal tokenizer:     byte-length (id 1)\n"
        );

        let (encoder, rendered, rows) = report(Profile::Conservative)?;
        assert_eq!(encoder, EncoderId::PASSTHROUGH);
        assert_eq!(rendered, 153, "the passthrough rendering is the input");
        assert_eq!(
            rows,
            "real tokens before: 153\nreal tokens after:  153\nreal token ratio:   1.0000\nreal tokenizer:     byte-length (id 1)\n"
        );
        Ok(())
    }

    /// `--profile` must reach the core [`Profile`] its spelling names, on both
    /// subcommands that take it. End to end, `balanced` and `aggressive` differ only
    /// on an input the value dictionary folds (`tests/cli.rs` drives one, for `stats`
    /// and `compress`); on every other input their outputs are identical, so the
    /// chain from spelling to profile is pinned here for every spelling, where the
    /// arms are distinguishable on any input -- as the MCP server's `profile`
    /// argument is pinned in its own crate. The `default_value` is parsed through clap rather than restated, so
    /// changing that literal fails here instead of silently redefining the default.
    #[test]
    fn each_profile_spelling_reaches_its_own_core_profile() {
        let parse = |subcommand: &str, args: &[&str]| -> Result<Profile, String> {
            let mut argv = vec!["tokfold", subcommand];
            argv.extend_from_slice(args);
            match Cli::try_parse_from(&argv) {
                Ok(cli) => match cli.command {
                    Command::Compress(a) => Ok(a.profile.into()),
                    Command::Stats(a) => Ok(a.profile.into()),
                    other => Err(format!("{other:?} does not take --profile")),
                },
                Err(e) => Err(format!("{argv:?} was rejected: {e}")),
            }
        };
        for subcommand in ["compress", "stats"] {
            for (spelling, expected) in [
                ("conservative", Profile::Conservative),
                ("balanced", Profile::Balanced),
                ("aggressive", Profile::Aggressive),
            ] {
                assert_eq!(
                    parse(subcommand, &["--profile", spelling]),
                    Ok(expected),
                    "{subcommand} --profile {spelling}"
                );
            }
            assert_eq!(
                parse(subcommand, &[]),
                Ok(Profile::default()),
                "{subcommand}: the --profile default_value must name the core default"
            );
        }
    }

    #[test]
    fn encoder_ids_keep_their_frozen_names() {
        assert_eq!(encoder_name(0), "passthrough");
        assert_eq!(encoder_name(1), "e1-minify");
        assert_eq!(encoder_name(2), "e2-tabular");
        assert_eq!(encoder_name(3), "e3-refs");
        assert_eq!(encoder_name(4), "e4-jsonl");
        assert_eq!(encoder_name(5), "e5-grid");
    }

    #[test]
    fn an_unknown_encoder_id_is_named_rather_than_hidden() {
        // A build that meets an archive from a newer writer must still print a report;
        // the id itself is always shown alongside, so nothing is lost.
        assert_eq!(encoder_name(6), "unknown");
        assert_eq!(encoder_name(u8::MAX), "unknown");
    }

    #[test]
    fn tokenizer_ids_keep_their_frozen_names() {
        assert_eq!(tokenizer_name(ids::HEURISTIC), "heuristic");
        assert_eq!(tokenizer_name(ids::BYTE_LEN), "byte-length");
        assert_eq!(tokenizer_name(ids::CL100K_BASE), "cl100k-base");
        assert_eq!(tokenizer_name(ids::O200K_BASE), "o200k-base");
        assert_eq!(tokenizer_name(ids::HUGGING_FACE), "hugging-face");
    }

    #[test]
    fn the_five_tokenizer_ids_are_five_distinct_names() {
        // A copy-paste that pointed two ids at one name would still satisfy
        // `tokenizer_ids_keep_their_frozen_names` if the expectation were copied with it.
        let names = [
            tokenizer_name(ids::HEURISTIC),
            tokenizer_name(ids::BYTE_LEN),
            tokenizer_name(ids::CL100K_BASE),
            tokenizer_name(ids::O200K_BASE),
            tokenizer_name(ids::HUGGING_FACE),
        ];
        let mut sorted = names;
        sorted.sort_unstable();
        let mut deduped = sorted.to_vec();
        deduped.dedup();
        assert_eq!(
            deduped.len(),
            names.len(),
            "duplicate tokenizer name: {names:?}"
        );
    }

    #[test]
    fn an_unknown_tokenizer_id_is_named_rather_than_hidden() {
        assert_eq!(tokenizer_name(5), "unknown");
        assert_eq!(tokenizer_name(u16::MAX), "unknown");
    }
}

#[cfg(test)]
mod reader_gone_tests {
    //! Unit test for the one predicate that decides which standard-output failures
    //! end a run cleanly. A socket peer that resets instead of closing cannot be
    //! staged portably from `tests/cli.rs`, so the pairing is pinned here.

    use super::is_reader_gone;
    use std::io::ErrorKind;

    #[test]
    fn only_a_gone_reader_is_a_clean_end() {
        assert!(is_reader_gone(ErrorKind::BrokenPipe));
        assert!(is_reader_gone(ErrorKind::ConnectionReset));
        for kind in [
            ErrorKind::ConnectionAborted,
            ErrorKind::NotConnected,
            ErrorKind::PermissionDenied,
            ErrorKind::WriteZero,
            ErrorKind::Other,
        ] {
            assert!(!is_reader_gone(kind), "{kind:?}");
        }
    }
}

#[cfg(test)]
mod archive_identity_tests {
    //! Unit tests for the filesystem-identity guard on the archive slot.
    //!
    //! These live here rather than in `tests/cli.rs` because the race they pin —
    //! the target being swapped between the magic read and the unlink — cannot be
    //! staged from outside the process: it has to happen between two calls the
    //! binary makes back to back. The end-to-end behaviour they protect is covered
    //! from `tests/cli.rs`; what is unit-tested here is the predicate alone.

    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::{file_identity, removal_is_still_the_inspected_file};
    use std::fs;
    use std::path::{Path, PathBuf};

    /// The identity of a file that exists, or `None` only where the platform hands
    /// out no identities at all.
    ///
    /// The tests below skip themselves on `None`, and that skip is legitimate on
    /// exactly one platform. Left unasserted it made every one of them pass in
    /// silence the moment `file_identity` stopped working — the module that claims to
    /// be the predicate's only unit coverage was the module that could disable itself
    /// without saying so.
    fn identity_or_skip(path: &Path) -> Option<(u64, u64)> {
        let identity = file_identity(path);
        assert!(
            identity.is_some() || cfg!(not(unix)),
            "a file that exists has an identity on this platform: {}",
            path.display()
        );
        identity
    }

    /// A private, empty directory to work in.
    ///
    /// `CARGO_TARGET_TMPDIR` is only set for integration tests and benches, so a
    /// binary crate's own unit tests have to build their scratch space by hand.
    fn scratch_dir(name: &str) -> ScratchDir {
        // By process, so that two runs of this suite at once do not remove each other's files.
        let dir =
            std::env::temp_dir().join(format!("tokfold-cli-unit-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create the scratch directory");
        ScratchDir(dir)
    }

    /// Removes the directory when the test ends.
    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn join(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Where the platform hands out no identity there is nothing to compare, and
    /// refusing every removal would break the clearing on that platform rather than
    /// protect it. The guard has to be vacuous, and vacuous on purpose.
    #[test]
    fn a_platform_without_file_identity_refuses_nothing() {
        let dir = scratch_dir("identity_absent");
        let archive = dir.join("recovery.tkfd");
        fs::write(&archive, b"TKFD").expect("write the archive");

        assert!(
            removal_is_still_the_inspected_file(&archive, None),
            "an unknown identity must degrade to the unguarded removal"
        );
    }

    /// The ordinary case, and the one that must never be refused: nothing moved
    /// between the magic read and the unlink.
    #[test]
    fn an_untouched_target_is_still_the_inspected_file() {
        let dir = scratch_dir("identity_unchanged");
        let archive = dir.join("recovery.tkfd");
        fs::write(&archive, b"TKFD").expect("write the archive");

        let Some(identity) = identity_or_skip(&archive) else {
            // No identity on this platform; covered by
            // `a_platform_without_file_identity_refuses_nothing`.
            return;
        };
        assert!(
            removal_is_still_the_inspected_file(&archive, Some(identity)),
            "a file nobody touched was refused"
        );
    }

    /// The race the guard exists for: the path now resolves to a *different* file
    /// from the one whose opening bytes were read. Deleting it would destroy
    /// something that was never inspected, so it has to be refused.
    #[test]
    fn a_target_swapped_after_the_check_is_refused() {
        let dir = scratch_dir("identity_swapped");
        let inspected = dir.join("inspected.tkfd");
        let planted = dir.join("planted.tkfd");
        fs::write(&inspected, b"TKFD").expect("write the inspected file");
        fs::write(&planted, b"TKFD").expect("write the planted file");

        let Some(inspected_identity) = identity_or_skip(&inspected) else {
            return;
        };
        assert!(
            !removal_is_still_the_inspected_file(&planted, Some(inspected_identity)),
            "a different file at the target was accepted for removal"
        );
    }

    /// A target that disappeared is not the file that was inspected either. This is
    /// also the only case where the re-read itself fails, so it pins that a missing
    /// identity on the *target* side is a refusal rather than the vacuous arm.
    #[test]
    fn a_target_that_vanished_after_the_check_is_refused() {
        let dir = scratch_dir("identity_vanished");
        let archive = dir.join("recovery.tkfd");
        fs::write(&archive, b"TKFD").expect("write the archive");

        let Some(identity) = identity_or_skip(&archive) else {
            return;
        };
        fs::remove_file(&archive).expect("remove the archive");

        assert!(
            !removal_is_still_the_inspected_file(&archive, Some(identity)),
            "a target that no longer exists was accepted for removal"
        );
    }
}
