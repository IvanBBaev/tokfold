//! `tokfold bench` — measure what the engine would save on a directory of Claude Code
//! transcripts, per tool and as a share of the bill those transcripts record.
//!
//! It answers one question before anyone installs the hook: is this workload one where
//! tool results are a large, compressible part of the bill, or one where they are not?
//! The answer is a report and nothing else. **The engine is not changed by it**: every
//! result is compressed by the same [`Compressor`] `compress` uses, with the profile
//! named, and the do-no-harm gate, the encoder choice and the archive format are the
//! engine's own. `--tokenizer` only chooses what the before and after texts are
//! *counted* with, as it does for `stats`.
//!
//! # What it reads, and what it prints
//!
//! It reads the regular `*.jsonl` files under the path it is given, or that path itself when
//! it is a regular file: no network, no file written, and standard input only when the path
//! names it. (`bench /dev/stdin < session.jsonl` measures `session.jsonl`; a pipe there is
//! not a regular file and is refused.) (`--payloads` reads the `*.json` files
//! instead, by the same walk; [`payloads`] documents that mode, and the rest of this page
//! is about transcripts.) It prints aggregates — counts, token
//! sums, ratios, shares — and the names of the tools whose main-chain results it measured,
//! which come from the transcripts. It never prints a tool result, a message, a path inside
//! the tree, or any other content; with `--project` it prints back the directory it was
//! given. A tool name is untrusted text, so the text report
//! prints it through [`str::escape_debug`]: a control character in a name cannot move
//! the terminal's cursor or change its colours. A server name is cut from a tool name
//! and printed the same way, and so is the `--project` directory.
//!
//! The walk opens nothing that is not a regular file. Entries are classified with
//! [`fs::DirEntry::file_type`], which does not follow symbolic links, so a link is
//! skipped rather than followed (no loop, no escape from the tree), and so is a FIFO,
//! a socket or a device, which could block an `open` or never reach end of file. Each
//! is counted as a skipped entry. A file is read up to the length it had when it was
//! opened, so a transcript a live session is still appending to cannot keep the read
//! going; a record cut at that length fails to parse and is counted as an unparsed
//! line. So is a record holding an unpaired surrogate escape (`"\ud83d"` with no low half
//! after it), which Claude Code can write and this crate's JSON parser refuses: its results
//! and its usage are out of the report.
//!
//! On Unix a run whose standard output is redirected into a file it would read is refused
//! before any is read, by the comparison `report` makes for its log: `>>` would append the
//! report to a transcript, and after `>` the shell has emptied that file already. It is
//! asked of every file the walk found and of no other, so a report written beside the
//! transcripts under a name the walk does not take is not refused. Nor is a file that enters
//! the tree after the walk, which is not read either.
//!
//! One race is narrowed, not closed: an entry classified as a regular file can be
//! replaced between that check and the `open`. A replacement by a link to a device is
//! caught after the `open` — the opened file's own metadata must still say regular
//! file, or it is not read — but a replacement by a FIFO blocks the `open` itself
//! until a writer appears. Closing that needs an `O_NONBLOCK` open, which this crate
//! cannot ask for without a platform constant it does not carry. The same race exists,
//! and is documented, on `compress --archive`.
//!
//! # The model
//!
//! The analysis this follows is the 2026-11-12 measurement of a real Claude Code
//! corpus; the arithmetic is the same, so a run here reproduces its shape on the
//! caller's own data.
//!
//! * **The main chain, and sidechains apart from it.** A record with a truthy
//!   `isSidechain` is a subagent's. Its results are judged by the same rule and reported in
//!   rows of their own, in tokens and without a price; [`sidechain`] says how they are
//!   paired and what a repeat is there. Its requests are not in the bill, and nothing it
//!   holds is in any other table: the rest of this model is about the main chain. The JSON
//!   key `sidechainRecordsSkipped` counts the records left out that way, as it did before
//!   their results were measured, and equals `sidechain.records`.
//! * **A tool result** is a `tool_result` block in the `message.content` of a record
//!   whose `type` is `user`. Other records can hold a copy of the same block — Claude
//!   Code 2.1.355 writes the messages it sent as `api-request-blob` records (seen
//!   2026-12-23) — and a copy is not a second result. Its
//!   texts are the block's `content` when that is a string, or the `text` of each of its
//!   `"type": "text"` parts when it is a list; other parts (images) are ignored, and so
//!   are empty texts, without which there is no result. Its tokens are the sum over its
//!   texts, each counted alone. Its tool is the `name` of the
//!   `tool_use` block in the same file whose `id` is its `tool_use_id`, or
//!   [`UNKNOWN_TOOL`].
//! * **A repeated result counts once.** Claude Code can write one result into a file
//!   several times. Within a file, a result whose `tool_use_id` was already measured since
//!   the last compaction boundary is skipped and counted as repeated; the first copy is
//!   the one measured. A copy after a boundary is measured again, because the requests
//!   after it carry it again, and a result without a `tool_use_id` is never a repeat. A
//!   copy in *another* file (a resumed session starts from its parent's records) is in the
//!   result and token counts of both, but costs only what the next bullets charge it.
//! * **The replacement rule** is `tokfold hook`'s under its default `--tokenizer
//!   heuristic`, whatever `--tokenizer` this report counts with: each text of a result
//!   is judged alone, and is replaced only when the engine accepts it and an encoder
//!   other than passthrough wins with a rendering shorter in bytes than the text, within
//!   the hook's allowance of text per result ([`Budget`]). A result counts once, as
//!   replaced when at least one of its texts is; its tokens after are the renderings' for
//!   the texts replaced and the tokens before for the rest. So a ratio
//!   below `1` is a saving the hook would deliver, and a ratio above `1` is possible
//!   only under an exact tokenizer that disagrees with the heuristic the gate prices
//!   with.
//! * **A text that is a rendering already** is not judged, under any of the three profiles:
//!   a transcript recorded with the hook installed holds the renderings, not the results
//!   they replaced, and it does not record the profile that made them. Such a text opens
//!   with the `#tkfd1` sentinel, or with the frame of version 0.0.1, and
//!   [`tokfold_core::decode()`] reads it within its default limits. That is all the report
//!   claims for it: the hook, an MCP `compress` reply and a person can each have written
//!   it. One that opens so and does not decode is judged like any other text. The rule
//!   holds for main-chain results, sidechain results and payload files.
//!   * *Every row, median, share and cost counts it as found*, with its tokens after equal
//!     to its tokens before, so no figure mixes measured texts with reconstructed ones.
//!     On a transcript recorded with the hook a ratio is what is still to save, not what
//!     the hook has saved.
//!   * *The tokens before it was replaced* are in the class `already replaced` alone, and
//!     are those of the JSON it decodes to: **a reconstruction**. That JSON equals the
//!     original as a value tree; its whitespace, the spelling of its string escapes and,
//!     for JSON Lines, the line layout can differ, and so can the token count.
//! * **The hook's reach** is its default matcher, `mcp__.*`: Claude Code hands an MCP
//!   tool's result to the hook as a string or as content blocks, which it can replace,
//!   and a built-in tool's as an object, which it leaves alone. It is not
//!   given a failed call either: Claude Code runs `PostToolUse` after a tool succeeds and
//!   `PostToolUseFailure`, whose output cannot replace anything, after it fails. (Its
//!   documentation names one exception, a hook from managed settings, which also runs
//!   after some failed calls; this report does not model it.) So a
//!   `tool_result` block with `"is_error": true` is out of the hook's side whatever its
//!   tool, and those of hook-matched tools are counted as failed MCP results. The
//!   `all tools` row is therefore what the engine *could* save if every result reached
//!   it; the `mcp__` row is what the installed hook reaches. A tool's own row holds all
//!   its results, failed ones included, so the rows of the hook-matched tools sum to
//!   more than the `mcp__` row when one of their calls failed.
//! * **Requests** are assistant records carrying `message.usage`, identified by
//!   `requestId` or, failing that, `message.id`. One request spans several records, so
//!   usage is kept once per identifier over the whole run, the last record's winning,
//!   and a request already met in an earlier file is not a later request of any result
//!   either: what a result costs is counted in the requests the bill holds. The bill sums
//!   `input_tokens`, `output_tokens`, `cache_read_input_tokens` and the two
//!   `cache_creation` buckets (`ephemeral_1h_input_tokens`,
//!   `ephemeral_5m_input_tokens`), reading `cache_creation_input_tokens` as 5-minute
//!   writes when there is no `cache_creation` object. It is priced in base-input units
//!   at the multipliers in [`MULTIPLIERS`]; `--base-price` turns units into an amount in
//!   the caller's currency, and [`price`] says what such an amount is and is not.
//! * **Compaction** ends every earlier result's life. A record with a truthy
//!   `isCompactSummary` or `compactMetadata`, or with `subtype` `compact_boundary`, is
//!   a boundary; consecutive boundaries count once.
//! * **A result's cost.** A result followed by `N ≥ 1` requests before the next
//!   boundary (or the end of its file) is written once, by the first of them, and read
//!   from the cache by the other `N − 1`. One of its tokens costs `W + r × (N − 1)`,
//!   where `r` is the cache-read multiplier and `W` the write multiplier the bill
//!   itself shows — uncached input, 5-minute and 1-hour writes, weighted by their
//!   volume. A result no request followed costs nothing. A resumed session's file starts
//!   with its parent's records, so a result it inherited is not written again: when a
//!   request of one file wrote it, the new requests of the other read it. That holds
//!   whichever file is read first. Two results are one when their `tool_use_id` and the
//!   request before them are the same, since an id alone does not show it. (The analysis wrote
//!   `W + r × N`, counting the writing request as a read too; the difference is one
//!   cache read per token.)
//! * **Shares** divide those costs by the bill. They mix units, and say so: tool
//!   results are counted with the chosen tokenizer, the bill is in the tokens Claude
//!   reported.
//!
//! # Filters, and the largest tools
//!
//! `--since` and `--project` test each record, main chain and sidechain alike, by its own
//! `timestamp` and `cwd`. [`select`] defines both tests, what a left-out record still does
//! (its structure applies, nothing of it is counted) and what the report says about the
//! records left out. With them every figure below counts the admitted records alone, the
//! bill included; without them every record is admitted and the report says nothing of
//! filters. `--top N` lists the `N` tools with the most tokens before in the tool table and
//! sums the others in one row; the sums, the server table and every later table still hold
//! every tool. None of the three goes with `--payloads`.
//!
//! # Why a ratio is what it is
//!
//! Three breakdowns explain the ratio instead of only stating it.
//!
//! * **Classes.** Under the named profile every result falls in exactly one class: the
//!   engine refused it — not JSON or JSON Lines, over the input size limit, nested too
//!   deep, or another reason (none today: the engine's fourth error is for bytes that are
//!   not UTF-8, and a transcript's text is a `str`); it accepted it and passthrough won; an encoder won but
//!   its rendering is not shorter in bytes, so the hook would leave the result alone;
//!   it holds a rendering already, by the rule above; or it was replaced. The class of an
//!   encoder that won without a shorter rendering and the class of the replaced results
//!   are split by encoder, and carry the renderings' tokens beside the results'; the class
//!   of the results already replaced carries the reconstructed tokens. A result of several texts is in the class of the text
//!   that got furthest — replaced, then already replaced, then won but not shorter, then
//!   passthrough, then refused, for the first text's reason. So a result with one text
//!   that is a rendering and one that the hook would replace is in the class `replaced`,
//!   and no reconstruction is given for it. Its rendering tokens are the whole result's
//!   with the renderings of that class in place, and its encoder is `mixed` when those
//!   texts were won by different ones. The classes partition a row: their results and tokens
//!   before sum to the row's, and the row's tokens after are its tokens before with
//!   each replaced result's swapped for its rendering's.
//! * **Servers.** The results the hook reaches are rolled up by MCP server, the text
//!   between `mcp__` and the next `__` (all of the rest when there is none), so the
//!   servers sum to the `mcp__` row. Each carries its classes and the number of its tools
//!   with such a result; a server whose every call failed is not listed.
//! * **Profiles.** Every result is compressed under all three profiles whatever
//!   `--profile` names, and each profile's replaced count, tokens after, ratio and
//!   saving share are reported side by side. A text that is a rendering already is
//!   the exception: it is left as found under all three. The classes and the tool and server
//!   tables use the named profile. A rendering two profiles produce alike is counted
//!   once.
//!
//! # How the results spread
//!
//! A ratio of sums weighs a result by its tokens, so a few large savings can hide that most
//! results are left alone. The [`distribution`] table weighs every result the same. For
//! `all tools` and for the `mcp__` row, under each of the three profiles, it gives the
//! number of results, the median of tokens after over tokens before, and the share left
//! unchanged, over all of them and over those of [`distribution::LARGE_TOKENS`] tokens
//! before or more.
//!
//! * **The median** of an even number of results is the mean of the middle two. A set
//!   without a result has none.
//! * **Unchanged** means not replaced by the rule above, so it is the results less the
//!   replaced ones. A result that holds a rendering already is unchanged, at a ratio of
//!   `1`. It is not a comparison of token counts: under an exact tokenizer a
//!   replacement can hold as many tokens as the result did.
//! * **The size** is counted with `--tokenizer`, whose name the row carries. Under the
//!   default that is the engine's estimate, not a model's count.
//! * **A result** is what the model above counts on the main chain (the sidechain section
//!   has a table and a definition of its own): a repeat of a `tool_use_id` inside one
//!   file is dropped until the next compaction, a copy in another file is one more result,
//!   and the tokens before are those of the text as the transcript holds it. A distribution over distinct texts, or
//!   over input minified first, is another measurement and gives other numbers.

mod distribution;
mod payloads;
mod price;
mod select;
mod sidechain;

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fmt::{self, Write as _};
use std::fs;
use std::io::{self, BufRead as _, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum as _;
use tokfold_core::{CompressError, Compressor, EncoderId, HeuristicEstimator, TokenEstimator};
use tokfold_mcp::json::{self, Object, Value};
use tokfold_mcp::tools;

use crate::hook::{Budget, MIXED, Winner};
use crate::{BenchArgs, ProfileArg};
use distribution::{Distribution, Side};
use price::Amounts;
pub use price::base_price_arg;
use select::Selection;
pub use select::{Moment, project_arg, since_arg};
use sidechain::Sidechain;

/// The most characters of an escaped name a table prints; `--json` prints it whole.
const MAX_LABEL_CHARS: usize = 120;

/// The tool name a result is filed under when no `tool_use` in its file names it.
///
/// Parenthesised so it cannot be mistaken for a tool really called `unknown`: Claude
/// Code tool names are identifiers, and an MCP tool's starts with `mcp__`.
pub const UNKNOWN_TOOL: &str = "(unknown)";

/// The prefix every tool name the default hook matcher `mcp__.*` selects starts with.
pub const HOOK_MATCHER_PREFIX: &str = "mcp__";

/// How the bill is priced, in base-input units per token.
///
/// List-price multipliers: an uncached input token is the unit, a 5-minute cache
/// write costs `1.25`, a 1-hour write `2`, a cache read `0.10` and an output token `5`.
/// They are stated in every report rather than taken on trust.
pub const MULTIPLIERS: Multipliers = Multipliers {
    input: 1.0,
    write_5m: 1.25,
    write_1h: 2.0,
    cache_read: 0.10,
    output: 5.0,
};

/// The price of each usage bucket in base-input units; see [`MULTIPLIERS`].
#[derive(Debug, Clone, Copy)]
pub struct Multipliers {
    /// Uncached input.
    pub input: f64,
    /// A 5-minute cache write.
    pub write_5m: f64,
    /// A 1-hour cache write.
    pub write_1h: f64,
    /// A cache read.
    pub cache_read: f64,
    /// Output.
    pub output: f64,
}

/// `bench`: walk the path, measure every tool result, print the report.
///
/// `--tokenizer` is resolved first, before anything is read, so a build without the
/// `tiktoken` feature refuses `cl100k` and `o200k` with exit `2` exactly as `stats`
/// does. A path that is neither a directory nor a regular file, a root directory that
/// cannot be listed, a tree with no `*.jsonl` file in it, and on Unix a standard output
/// redirected into one of the files the walk found also exit `2`. A file or
/// subdirectory that cannot be read is counted in the report, not fatal. With
/// `--payloads` the same holds of `.json` files; see [`payloads`].
pub fn run(args: &BenchArgs) -> Result<ExitCode> {
    let counter: Box<dyn TokenEstimator> =
        crate::exact_tokenizer(args.tokenizer)?.unwrap_or_else(|| Box::new(HeuristicEstimator));
    let compressors = PerProfile::build(|profile| Compressor::new(crate::config_for(profile)));
    if args.payloads {
        return payloads::run(args, &compressors, counter.as_ref());
    }
    let mut walk = collect(&args.path, |path| {
        path.extension() == Some(OsStr::new("jsonl"))
    })?;
    walk.ensure_files(&args.path, ".jsonl transcript")?;
    walk.ensure_none_is_the_output(&args.path)?;
    let mut tally = Tally::new(&compressors, args.profile, counter.as_ref());
    tally.select = Selection::new(args.since, args.project.as_deref());
    for path in &walk.files {
        let read = read_file(path, &mut tally);
        tally.end_file();
        if read.is_err() {
            walk.unreadable += 1;
        }
    }
    let report = Report {
        tokenizer_id: counter.tokenizer_id(),
        named: args.profile,
        profile: profile_name(args.profile),
        files: walk.files.len(),
        skipped: walk.skipped,
        unreadable: walk.unreadable,
        top: args.top.map(|n| usize::try_from(n).unwrap_or(usize::MAX)),
        base_price: args.base_price,
        tally,
    };
    let out = if args.json {
        report.json()
    } else {
        report.text()?
    };
    crate::write_stdout(out.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}

/// What the walk found: the files to read, in sorted order, and the entries it would not
/// open.
#[derive(Debug, Default)]
struct Walk {
    files: Vec<PathBuf>,
    /// Symbolic links and special files, never opened.
    skipped: u64,
    /// Subdirectories that could not be listed, entries that could not be classified,
    /// and files that could not be read to the end.
    unreadable: u64,
}

impl Walk {
    /// Refuse a walk of `root` that found no file; `what` names what it looked for.
    fn ensure_files(&self, root: &Path, what: &str) -> Result<()> {
        ensure!(
            !self.files.is_empty(),
            "no {what} under {}{}",
            root.display(),
            match self.unreadable {
                0 => String::new(),
                1 => " (1 entry could not be read)".to_owned(),
                n => format!(" ({n} entries could not be read)"),
            }
        );
        Ok(())
    }

    /// Refuse a walk of `root` that found the file standard output is redirected to; Unix
    /// only, like [`crate::stdout_is_the_input`].
    ///
    /// Before the first read. After `>` that file is empty already, so the message says what
    /// was compared and nothing about the bytes. A file inside the tree is not named: no
    /// path inside the tree is printed.
    fn ensure_none_is_the_output(&self, root: &Path) -> Result<()> {
        let output = self
            .files
            .iter()
            .find(|path| crate::stdout_is_the_input(Some(path)));
        if let Some(path) = output {
            // The walk of a directory never lists the directory itself.
            let which = if path == root { "" } else { "a file under " };
            bail!(
                "{which}PATH {} is the file standard output is redirected to; \
                 output may not be written into a file it is read from",
                root.display()
            );
        }
        Ok(())
    }
}

/// Find the regular files under `root` that `wanted` accepts by their path.
///
/// `root` itself is `stat`ed, which follows a link the caller typed: a named regular
/// file is read whatever its name, a directory is walked, and anything else is
/// refused before it is opened. Inside the tree nothing is followed; see the module
/// docs.
fn collect(root: &Path, wanted: impl Fn(&Path) -> bool) -> Result<Walk> {
    let meta = fs::metadata(root).with_context(|| format!("reading {}", root.display()))?;
    let mut walk = Walk::default();
    if meta.is_file() {
        walk.files.push(root.to_path_buf());
        return Ok(walk);
    }
    ensure!(
        meta.is_dir(),
        "{} is neither a directory nor a regular file",
        root.display()
    );
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if dir == root => {
                return Err(err).with_context(|| format!("listing {}", root.display()));
            }
            Err(_) => {
                walk.unreadable += 1;
                continue;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                walk.unreadable += 1;
                continue;
            };
            let Ok(kind) = entry.file_type() else {
                walk.unreadable += 1;
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                if wanted(&path) {
                    walk.files.push(path);
                }
            } else {
                walk.skipped += 1;
            }
        }
    }
    walk.files.sort();
    Ok(walk)
}

/// Open a file the walk found, to be read up to the length it has now. What was opened
/// must still be a regular file.
fn open_regular(path: &Path) -> io::Result<io::Take<fs::File>> {
    let file = fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    Ok(file.take(meta.len()))
}

/// Feed one transcript to `tally`, a line at a time, up to the length it had when it
/// was opened.
fn read_file(path: &Path, tally: &mut Tally<'_>) -> io::Result<()> {
    let mut reader = BufReader::new(open_regular(path)?);
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        tally.line(&line);
    }
}

/// Python's truthiness, which is how the analysis read the transcript's flags: absent,
/// `null`, `false`, `0`, `""`, `[]` and `{}` are false.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Int(n)) => *n != 0,
        Some(Value::Float(x)) => *x != 0.0,
        Some(Value::Str(s)) => !s.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(fields)) => !fields.is_empty(),
    }
}

/// Whether a record is a compaction boundary.
fn is_boundary(record: &Value) -> bool {
    truthy(record.get("isCompactSummary"))
        || record.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
        || truthy(record.get("compactMetadata"))
}

/// The `id` and `name` of a `tool_use` block that has both.
fn tool_use(block: &Value) -> Option<(&str, &str)> {
    let field = |key| block.get(key).and_then(Value::as_str);
    field("id").zip(field("name"))
}

/// The texts of a `tool_result` block that are not empty; see the module docs.
fn result_texts(block: &Value) -> Vec<&str> {
    let mut texts: Vec<&str> = match block.get("content") {
        Some(Value::Str(text)) => vec![text],
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect(),
        _ => Vec::new(),
    };
    texts.retain(|text| !text.is_empty());
    texts
}

/// The `tool_use_id` of a `tool_result` block, unless it is empty.
pub fn result_id(block: &Value) -> Option<&str> {
    block
        .get("tool_use_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

/// Whether a `tool_result` block is a failed call's, which the hook is not given.
fn is_failed(block: &Value) -> bool {
    block.get("is_error") == Some(&Value::Bool(true))
}

/// A non-negative integer field, or `0`.
fn count_field(value: &Value, key: &str) -> u64 {
    value
        .get(key)
        .and_then(Value::as_i64)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(0)
}

/// One request's `usage`, in Claude tokens.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Usage {
    input: u64,
    output: u64,
    cache_read: u64,
    write_1h: u64,
    write_5m: u64,
}

impl Usage {
    fn from_value(usage: &Value) -> Self {
        let creation = usage.get("cache_creation").filter(|c| truthy(Some(c)));
        let (hour, five_minutes) = creation.map_or_else(
            || (0, count_field(usage, "cache_creation_input_tokens")),
            |c| {
                (
                    count_field(c, "ephemeral_1h_input_tokens"),
                    count_field(c, "ephemeral_5m_input_tokens"),
                )
            },
        );
        Self {
            input: count_field(usage, "input_tokens"),
            output: count_field(usage, "output_tokens"),
            cache_read: count_field(usage, "cache_read_input_tokens"),
            write_1h: hour,
            write_5m: five_minutes,
        }
    }

    fn add(&mut self, other: &Self) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.write_1h = self.write_1h.saturating_add(other.write_1h);
        self.write_5m = self.write_5m.saturating_add(other.write_5m);
    }

    /// The bill in base-input units.
    fn units(&self, m: &Multipliers) -> f64 {
        priced(&[
            (self.input, m.input),
            (self.write_5m, m.write_5m),
            (self.write_1h, m.write_1h),
            (self.cache_read, m.cache_read),
            (self.output, m.output),
        ])
    }

    /// The write multiplier this bill shows: what one token entering the context costs,
    /// averaged over uncached input and the two cache-write buckets by their volume.
    /// `None` when the bill has none of the three.
    #[allow(clippy::cast_precision_loss)]
    fn write_multiplier(&self, m: &Multipliers) -> Option<f64> {
        let tokens = self
            .input
            .saturating_add(self.write_5m)
            .saturating_add(self.write_1h);
        (tokens > 0).then(|| {
            priced(&[
                (self.input, m.input),
                (self.write_5m, m.write_5m),
                (self.write_1h, m.write_1h),
            ]) / tokens as f64
        })
    }
}

/// The sum of `tokens × multiplier` over `terms`, in base-input units.
#[allow(clippy::cast_precision_loss)]
fn priced(terms: &[(u64, f64)]) -> f64 {
    terms.iter().fold(0.0, |sum, &(tokens, multiplier)| {
        (tokens as f64).mul_add(multiplier, sum)
    })
}

/// One side (before or after) of a set of results, with what their cost needs.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Tokens {
    /// Every token.
    total: u64,
    /// The tokens of results some later request wrote to the cache.
    written: u64,
    /// Token reads from the cache: a result's tokens times its later requests
    /// that did not write it.
    reread: u64,
    /// Tokens times `N`, for the token-weighted mean of later requests.
    turns: u64,
}

impl Tokens {
    fn add(&mut self, tokens: u64, later: Later) {
        let writes = u64::from(later.writes);
        let reads = later.requests.saturating_sub(writes);
        self.total = self.total.saturating_add(tokens);
        self.turns = self
            .turns
            .saturating_add(tokens.saturating_mul(later.requests));
        self.written = self.written.saturating_add(tokens.saturating_mul(writes));
        self.reread = self.reread.saturating_add(tokens.saturating_mul(reads));
    }

    fn merge(&mut self, other: &Self) {
        self.total = self.total.saturating_add(other.total);
        self.written = self.written.saturating_add(other.written);
        self.reread = self.reread.saturating_add(other.reread);
        self.turns = self.turns.saturating_add(other.turns);
    }

    /// The cost in base-input units at write multiplier `write`.
    fn cost(&self, write: f64, m: &Multipliers) -> f64 {
        priced(&[(self.written, write), (self.reread, m.cache_read)])
    }
}

/// The three profiles, in the order the report lists them.
const PROFILES: [ProfileArg; 3] = [
    ProfileArg::Conservative,
    ProfileArg::Balanced,
    ProfileArg::Aggressive,
];

/// A profile's name as `--profile` spells it.
fn profile_name(profile: ProfileArg) -> String {
    profile
        .to_possible_value()
        .map_or_else(String::new, |value| value.get_name().to_owned())
}

/// One value per profile.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct PerProfile<T> {
    conservative: T,
    balanced: T,
    aggressive: T,
}

impl<T> PerProfile<T> {
    fn build(mut f: impl FnMut(ProfileArg) -> T) -> Self {
        Self {
            conservative: f(ProfileArg::Conservative),
            balanced: f(ProfileArg::Balanced),
            aggressive: f(ProfileArg::Aggressive),
        }
    }

    fn get(&self, profile: ProfileArg) -> &T {
        match profile {
            ProfileArg::Conservative => &self.conservative,
            ProfileArg::Balanced => &self.balanced,
            ProfileArg::Aggressive => &self.aggressive,
        }
    }

    fn get_mut(&mut self, profile: ProfileArg) -> &mut T {
        match profile {
            ProfileArg::Conservative => &mut self.conservative,
            ProfileArg::Balanced => &mut self.balanced,
            ProfileArg::Aggressive => &mut self.aggressive,
        }
    }
}

/// Why the engine refused a result, by the [`CompressError`] it returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// `InvalidJson`: neither one JSON document nor JSON Lines of at least two records.
    NotJson,
    /// `InputTooLarge`: over the input size limit.
    TooLarge,
    /// `DepthExceeded`: nested deeper than the depth limit.
    TooDeep,
    /// Any other error. Today that is `NotUtf8`, which a payload file can raise and a
    /// transcript's text, a `str`, does not. [`CompressError`] is non-exhaustive, so a
    /// variant added later lands here too.
    Other,
}

/// What one profile's compressor and the hook's rule make of one text, or of a result's
/// texts together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// The engine returned an error; the hook forwards the original.
    Refused(Refusal),
    /// The engine accepted the text and passthrough won: no encoder passed the gate.
    Passthrough,
    /// An encoder won, but its rendering is not shorter in bytes than the text; the
    /// hook forwards the original. `rendering` is the rendering's token count.
    NotShorter { encoder: Winner<u8>, rendering: u64 },
    /// The text is already a rendering: it opens as one and decodes, see
    /// [`reconstruction`]. No profile judges it, and the hook forwards it as it is.
    /// `reconstructed` is the token count of the JSON it decodes to.
    AlreadyReplaced { reconstructed: u64 },
    /// An encoder won with a rendering shorter in bytes; the hook replaces the text.
    /// `rendering` is the rendering's token count, so the text's tokens after.
    Replaced { encoder: Winner<u8>, rendering: u64 },
}

impl Outcome {
    /// How far the text got; a result of several texts is classed by the furthest.
    fn rank(self) -> u8 {
        match self {
            Self::Refused(_) => 0,
            Self::Passthrough => 1,
            Self::NotShorter { .. } => 2,
            Self::AlreadyReplaced { .. } => 3,
            Self::Replaced { .. } => 4,
        }
    }

    /// The tokens after when the hook replaces the result, `None` when it leaves it alone.
    fn replacement(self) -> Option<u64> {
        match self {
            Self::Replaced { rendering, .. } => Some(rendering),
            Self::Refused(_)
            | Self::Passthrough
            | Self::NotShorter { .. }
            | Self::AlreadyReplaced { .. } => None,
        }
    }

    /// `self` with the encoder and the rendering tokens, or the reconstructed ones, of
    /// more texts taken in.
    fn with(self, more: Option<Winner<u8>>, tokens: u64) -> Self {
        let join = |encoder: Winner<u8>| more.map_or(encoder, |other| encoder.join(other));
        match self {
            Self::NotShorter { encoder, rendering } => Self::NotShorter {
                encoder: join(encoder),
                rendering: rendering.saturating_add(tokens),
            },
            Self::Replaced { encoder, rendering } => Self::Replaced {
                encoder: join(encoder),
                rendering: rendering.saturating_add(tokens),
            },
            Self::AlreadyReplaced { reconstructed } => Self::AlreadyReplaced {
                reconstructed: reconstructed.saturating_add(tokens),
            },
            Self::Refused(_) | Self::Passthrough => self,
        }
    }

    /// The outcome of a result's texts so far, `self`, whose tokens before are `before`,
    /// and its next text, `next`, whose tokens before are `next_before`. A text outside
    /// the class the result ends up in counts there with its own tokens.
    fn then(self, before: u64, next: Self, next_before: u64) -> Self {
        match next.rank().cmp(&self.rank()) {
            Ordering::Less => self.with(None, next_before),
            Ordering::Greater => next.with(None, before),
            Ordering::Equal => match next {
                Self::NotShorter { encoder, rendering } | Self::Replaced { encoder, rendering } => {
                    self.with(Some(encoder), rendering)
                }
                Self::AlreadyReplaced { reconstructed } => self.with(None, reconstructed),
                Self::Refused(_) | Self::Passthrough => self,
            },
        }
    }
}

/// Compress `text` with `compressor` and classify the outcome by the hook's rule.
///
/// `priced` holds every rendering already counted for this text, with its token
/// count, so profiles that produce the same rendering count it once.
fn judge(
    compressor: &Compressor,
    counter: &dyn TokenEstimator,
    text: &[u8],
    priced: &mut Vec<(String, u64)>,
) -> Outcome {
    let artifact = match compressor.compress(text) {
        Ok(artifact) => artifact,
        Err(CompressError::InvalidJson { .. }) => return Outcome::Refused(Refusal::NotJson),
        Err(CompressError::InputTooLarge { .. }) => return Outcome::Refused(Refusal::TooLarge),
        Err(CompressError::DepthExceeded { .. }) => return Outcome::Refused(Refusal::TooDeep),
        Err(_) => return Outcome::Refused(Refusal::Other),
    };
    if artifact.stats.encoder == EncoderId::PASSTHROUGH {
        return Outcome::Passthrough;
    }
    let encoder = Winner::One(artifact.stats.encoder.0);
    let shorter = artifact.rendering.len() < text.len();
    let cached = priced
        .iter()
        .find(|(seen, _)| *seen == artifact.rendering)
        .map(|&(_, tokens)| tokens);
    let rendering = cached.unwrap_or_else(|| {
        let tokens = to_u64(counter.estimate(&artifact.rendering));
        priced.push((artifact.rendering, tokens));
        tokens
    });
    if shorter {
        Outcome::Replaced { encoder, rendering }
    } else {
        Outcome::NotShorter { encoder, rendering }
    }
}

/// How a rendering opens, with the space that ends its sentinel: the `#tkfd1` sentinel,
/// and the frame version 0.0.1 wrote.
pub const RENDERING_OPENS: [&[u8]; 2] = [b"#tkfd1 ", "\u{27E6}tkfd:v1:".as_bytes()];

/// The tokens of the JSON `text` decodes to, or `None` when `text` is not a rendering:
/// it does not open as one, or [`tokfold_core::decode()`] returns an error for it. The
/// opening is asked for because `decode` also accepts plain JSON, which it returns as it
/// is.
///
/// `Some` says that the text decodes, and no more: anyone can write such a text, and the
/// compressor need not produce it from that JSON. The JSON equals the compressed one as a
/// value tree; it is not its text. The only bounds are the ones `decode` enforces by
/// default. The JSON is dropped once it is counted.
fn reconstruction(counter: &dyn TokenEstimator, text: &[u8]) -> Option<u64> {
    if !RENDERING_OPENS.iter().any(|open| text.starts_with(open)) {
        return None;
    }
    let decoded = tokfold_core::decode(text).ok()?;
    Some(to_u64(counter.estimate(decoded.json())))
}

/// One text's tokens, and what every profile makes of it. A text that is already a
/// rendering is not judged, whatever its size. Another text over what is left of
/// `budget` is not judged either, as in the hook, and is refused for its size. The tokens of
/// bytes that are not UTF-8 are those of the text with `U+FFFD` in place of what does not
/// decode.
fn measure(
    compressors: &PerProfile<Compressor>,
    counter: &dyn TokenEstimator,
    text: &[u8],
    budget: &mut Budget,
) -> (u64, PerProfile<Outcome>) {
    let before = to_u64(counter.estimate(&String::from_utf8_lossy(text)));
    let fits = budget.take(text.len());
    if let Some(reconstructed) = reconstruction(counter, text) {
        let outcome = Outcome::AlreadyReplaced { reconstructed };
        return (before, PerProfile::build(|_| outcome));
    }
    let mut priced = Vec::new();
    let outcomes = PerProfile::build(|profile| {
        if fits {
            judge(compressors.get(profile), counter, text, &mut priced)
        } else {
            Outcome::Refused(Refusal::TooLarge)
        }
    });
    (before, outcomes)
}

/// A result's tokens over all its texts, and what every profile makes of it; `None`
/// without a text. The texts share one [`Budget`], as in the hook.
fn judge_texts(
    compressors: &PerProfile<Compressor>,
    counter: &dyn TokenEstimator,
    texts: &[&str],
) -> Option<(u64, PerProfile<Outcome>)> {
    let mut budget = Budget::new();
    let mut measured: Option<(u64, PerProfile<Outcome>)> = None;
    for text in texts {
        let (before, outcomes) = measure(compressors, counter, text.as_bytes(), &mut budget);
        measured = Some(match measured {
            None => (before, outcomes),
            Some((sum, so_far)) => (
                sum.saturating_add(before),
                PerProfile::build(|profile| {
                    so_far
                        .get(profile)
                        .then(sum, *outcomes.get(profile), before)
                }),
            ),
        });
    }
    measured
}

/// A number of results, their tokens before, and their renderings' tokens.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Count {
    results: u64,
    before: u64,
    /// `0` in a class whose results have no rendering.
    rendering: u64,
}

impl Count {
    fn add(&mut self, before: u64, rendering: u64) {
        self.results = self.results.saturating_add(1);
        self.before = self.before.saturating_add(before);
        self.rendering = self.rendering.saturating_add(rendering);
    }

    fn merge(&mut self, other: &Self) {
        self.results = self.results.saturating_add(other.results);
        self.before = self.before.saturating_add(other.before);
        self.rendering = self.rendering.saturating_add(other.rendering);
    }
}

/// The sum of `counts`.
fn sum_counts<'c>(counts: impl IntoIterator<Item = &'c Count>) -> Count {
    let mut sum = Count::default();
    for count in counts {
        sum.merge(count);
    }
    sum
}

/// A row's results by what the named profile and the hook's rule made of them. Every
/// result is in exactly one class.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Classes {
    not_json: Count,
    too_large: Count,
    too_deep: Count,
    refused_other: Count,
    passthrough: Count,
    /// By the encoder that won, `Mixed` last.
    not_shorter: BTreeMap<Winner<u8>, Count>,
    /// Results that hold a rendering already. `before` is their tokens as found, and
    /// `rendering` is the tokens of the JSON decoded from them, not of a rendering.
    already_replaced: Count,
    /// By the encoder that won, `Mixed` last.
    replaced: BTreeMap<Winner<u8>, Count>,
}

impl Classes {
    fn add(&mut self, outcome: Outcome, before: u64) {
        match outcome {
            Outcome::Refused(refusal) => {
                let count = match refusal {
                    Refusal::NotJson => &mut self.not_json,
                    Refusal::TooLarge => &mut self.too_large,
                    Refusal::TooDeep => &mut self.too_deep,
                    Refusal::Other => &mut self.refused_other,
                };
                count.add(before, 0);
            }
            Outcome::Passthrough => self.passthrough.add(before, 0),
            Outcome::NotShorter { encoder, rendering } => self
                .not_shorter
                .entry(encoder)
                .or_default()
                .add(before, rendering),
            Outcome::AlreadyReplaced { reconstructed } => {
                self.already_replaced.add(before, reconstructed);
            }
            Outcome::Replaced { encoder, rendering } => self
                .replaced
                .entry(encoder)
                .or_default()
                .add(before, rendering),
        }
    }

    fn merge(&mut self, other: &Self) {
        self.not_json.merge(&other.not_json);
        self.too_large.merge(&other.too_large);
        self.too_deep.merge(&other.too_deep);
        self.refused_other.merge(&other.refused_other);
        self.passthrough.merge(&other.passthrough);
        self.already_replaced.merge(&other.already_replaced);
        for (encoder, count) in &other.not_shorter {
            self.not_shorter.entry(*encoder).or_default().merge(count);
        }
        for (encoder, count) in &other.replaced {
            self.replaced.entry(*encoder).or_default().merge(count);
        }
    }

    /// Every refused result, whatever the reason.
    fn refused(&self) -> Count {
        sum_counts([
            &self.not_json,
            &self.too_large,
            &self.too_deep,
            &self.refused_other,
        ])
    }
}

/// What one profile leaves of a row's results.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ProfileSum {
    replaced: u64,
    after: Tokens,
}

impl ProfileSum {
    fn add(&mut self, outcome: Outcome, before: u64, later: Later) {
        let replacement = outcome.replacement();
        if replacement.is_some() {
            self.replaced = self.replaced.saturating_add(1);
        }
        self.after.add(replacement.unwrap_or(before), later);
    }

    fn merge(&mut self, other: &Self) {
        self.replaced = self.replaced.saturating_add(other.replaced);
        self.after.merge(&other.after);
    }
}

/// The results of one tool, or of a set of tools.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Row {
    results: u64,
    before: Tokens,
    /// By class, under the named profile.
    classes: Classes,
    /// What each profile would replace, and the tokens after it.
    profiles: PerProfile<ProfileSum>,
}

impl Row {
    /// Add one result: its tokens before, what each profile makes of it, and the requests
    /// that carried it.
    fn add(
        &mut self,
        before: u64,
        outcomes: &PerProfile<Outcome>,
        later: Later,
        named: ProfileArg,
    ) {
        self.results += 1;
        self.before.add(before, later);
        self.classes.add(*outcomes.get(named), before);
        for profile in PROFILES {
            self.profiles
                .get_mut(profile)
                .add(*outcomes.get(profile), before, later);
        }
    }

    fn merge(&mut self, other: &Self) {
        self.results = self.results.saturating_add(other.results);
        self.before.merge(&other.before);
        self.classes.merge(&other.classes);
        for profile in PROFILES {
            self.profiles
                .get_mut(profile)
                .merge(other.profiles.get(profile));
        }
    }

    /// Tokens after under `profile` over tokens before, `1` when there are none (the
    /// `stats` convention).
    #[allow(clippy::cast_precision_loss)]
    fn ratio(&self, profile: ProfileArg) -> f64 {
        if self.before.total == 0 {
            1.0
        } else {
            self.profiles.get(profile).after.total as f64 / self.before.total as f64
        }
    }
}

/// A result waiting for its file's next compaction boundary or end.
#[derive(Debug)]
struct Pending {
    tool: Rc<str>,
    before: u64,
    /// What each profile makes of it.
    outcomes: PerProfile<Outcome>,
    /// The file's request count when the result appeared.
    at: u64,
    /// Whether the installed hook would have been given this result.
    hooked: bool,
    /// Its `tool_use_id` and the request before it, which a copy in another file repeats.
    /// A later copy in this file, after a compaction, has another request before it.
    origin: Option<(String, String)>,
}

/// The requests that carried a result, as its cost counts them.
#[derive(Debug, Clone, Copy)]
struct Later {
    requests: u64,
    /// Whether the first of them wrote the result to the cache. It did not when an
    /// earlier file's request had.
    writes: bool,
}

/// Everything measured so far, plus the state of the file being read.
struct Tally<'a> {
    compressors: &'a PerProfile<Compressor>,
    /// The profile `--profile` named: the one the classes are kept for.
    named: ProfileArg,
    counter: &'a dyn TokenEstimator,
    /// Every result, by tool.
    tools: BTreeMap<String, Row>,
    /// The results the hook reaches, by tool: a hook-matched tool's successful ones.
    hooked: BTreeMap<String, Row>,
    /// The results of `tools`, and those of `hooked`, one by one.
    spread: Distribution,
    hooked_spread: Distribution,
    usage: HashMap<String, Usage>,
    /// Main-chain records.
    records: u64,
    /// The sidechain records and their results, which no other field here holds.
    sidechain: Sidechain,
    unparsed: u64,
    /// Results skipped because the same `tool_use_id` was already measured.
    repeated: u64,
    /// Failed results of hook-matched tools, which the hook is not given.
    failed_mcp: u64,
    compactions: u64,
    /// The results a request has written to the cache, as [`Pending::origin`] names them.
    written: HashSet<(String, String)>,
    /// `--since` and `--project`, and what they left out.
    select: Selection,
    // Per-file state, reset by `end_file`.
    names: HashMap<String, Rc<str>>,
    requests_seen: HashSet<String>,
    /// The `tool_use_id`s measured since the last boundary.
    results_seen: HashSet<String>,
    /// The last request read.
    last_request: Option<String>,
    /// Requests of this file that no earlier file held.
    requests: u64,
    pending: Vec<Pending>,
    at_boundary: bool,
}

/// Saturating `usize` to `u64`, for token counts.
fn to_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

impl<'a> Tally<'a> {
    fn new(
        compressors: &'a PerProfile<Compressor>,
        named: ProfileArg,
        counter: &'a dyn TokenEstimator,
    ) -> Self {
        Self {
            compressors,
            named,
            counter,
            tools: BTreeMap::new(),
            hooked: BTreeMap::new(),
            spread: Distribution::default(),
            hooked_spread: Distribution::default(),
            usage: HashMap::new(),
            records: 0,
            sidechain: Sidechain::default(),
            unparsed: 0,
            repeated: 0,
            failed_mcp: 0,
            compactions: 0,
            written: HashSet::new(),
            select: Selection::default(),
            names: HashMap::new(),
            requests_seen: HashSet::new(),
            results_seen: HashSet::new(),
            last_request: None,
            requests: 0,
            pending: Vec::new(),
            at_boundary: false,
        }
    }

    /// Take one line of a transcript.
    fn line(&mut self, bytes: &[u8]) {
        let Ok(text) = std::str::from_utf8(bytes) else {
            self.unparsed += 1;
            return;
        };
        let text = text.trim_ascii();
        if text.is_empty() {
            return;
        }
        let Ok(record) = json::parse(text) else {
            self.unparsed += 1;
            return;
        };
        if record.as_object().is_none() {
            self.unparsed += 1;
            return;
        }
        // A record the filters leave out is read for its structure and not counted; see
        // the docs of `select`.
        let admitted = self.select.admits(&record);
        if truthy(record.get("isSidechain")) {
            self.sidechain.record(
                &record,
                admitted,
                &self.names,
                self.compressors,
                self.counter,
                &mut self.select,
            );
            return;
        }
        if admitted {
            self.records += 1;
        }
        if is_boundary(&record) {
            self.boundary(admitted);
            return;
        }
        let Some(message) = record.get("message").filter(|m| m.as_object().is_some()) else {
            return;
        };
        if record.get("type").and_then(Value::as_str) == Some("assistant") {
            self.request(&record, message, admitted);
        }
        let Some(content) = message.get("content").and_then(Value::as_array) else {
            return;
        };
        // Only a `user` record is a turn that carries results: an `api-request-blob`
        // record holds a copy of a message already in the transcript.
        let from_user = record.get("type").and_then(Value::as_str) == Some("user");
        for block in content {
            match block.get("type").and_then(Value::as_str) {
                Some("tool_use") => {
                    if let Some((id, name)) = tool_use(block) {
                        self.names.insert(id.to_owned(), Rc::from(name));
                    }
                }
                Some("tool_result") if from_user => self.result(block, admitted),
                _ => {}
            }
        }
    }

    /// Record an assistant record's request, if it carries usage and an identifier. A
    /// left-out record's is still the request before a later result, and is not billed.
    fn request(&mut self, record: &Value, message: &Value, admitted: bool) {
        let Some(usage) = message.get("usage").filter(|u| u.as_object().is_some()) else {
            return;
        };
        let id = record
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .or_else(|| {
                message
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
            });
        let Some(id) = id else {
            return;
        };
        if self.requests_seen.insert(id.to_owned()) {
            self.at_boundary = false;
        }
        self.last_request = Some(id.to_owned());
        if !admitted {
            self.select.left_out_request(id);
            return;
        }
        let known = self.usage.insert(id.to_owned(), Usage::from_value(usage));
        if known.is_none() {
            self.requests += 1;
        }
    }

    /// Measure one `tool_result` block under every profile; of a left-out record, only
    /// note its id and count it.
    fn result(&mut self, block: &Value, admitted: bool) {
        let texts = result_texts(block);
        if texts.is_empty() {
            return;
        }
        let id = result_id(block);
        if let Some(id) = id {
            self.sidechain.main_result(id);
            if !self.results_seen.insert(id.to_owned()) {
                if admitted {
                    self.repeated += 1;
                }
                return;
            }
        }
        if !admitted {
            self.select.left_out_result(false);
            self.at_boundary = false;
            return;
        }
        let tool = id
            .and_then(|id| self.names.get(id))
            .map_or_else(|| Rc::from(UNKNOWN_TOOL), Rc::clone);
        let Some((before, outcomes)) = judge_texts(self.compressors, self.counter, &texts) else {
            return;
        };
        let origin = id.map(str::to_owned).zip(self.last_request.clone());
        let matched = hook_matches(&tool);
        let failed = is_failed(block);
        if matched && failed {
            self.failed_mcp += 1;
        }
        self.pending.push(Pending {
            tool,
            before,
            outcomes,
            at: self.requests,
            hooked: matched && !failed,
            origin,
        });
        self.at_boundary = false;
    }

    /// A compaction boundary: every pending result's life ends here, whether the filters
    /// admit the boundary or not; only an admitted one is counted.
    fn boundary(&mut self, admitted: bool) {
        if !self.at_boundary {
            if admitted {
                self.compactions += 1;
            }
            self.at_boundary = true;
        }
        self.results_seen.clear();
        self.settle();
    }

    /// Close every pending result at the current request count.
    fn settle(&mut self) {
        let named = self.named;
        for mut pending in self.pending.drain(..) {
            let requests = self.requests - pending.at;
            let origin = pending.origin.take();
            let later = Later {
                requests,
                writes: requests > 0 && origin.is_none_or(|origin| self.written.insert(origin)),
            };
            add_to(&mut self.tools, &pending, later, named);
            self.spread.add(pending.before, &pending.outcomes);
            if pending.hooked {
                self.hooked_spread.add(pending.before, &pending.outcomes);
                add_to(&mut self.hooked, &pending, later, named);
            }
        }
    }

    /// The end of a file: settle what is pending and forget the file's state.
    fn end_file(&mut self) {
        self.settle();
        self.sidechain.end_file(self.named, &mut self.select);
        self.names.clear();
        self.requests_seen.clear();
        self.results_seen.clear();
        self.last_request = None;
        self.requests = 0;
        self.at_boundary = false;
    }

    /// The results the hook reaches summed per server, as `(server, tools, row)`: most
    /// tokens first, ties by name.
    fn servers(&self) -> Vec<(&str, u64, Row)> {
        let mut servers: BTreeMap<&str, (u64, Row)> = BTreeMap::new();
        for (tool, row) in &self.hooked {
            if let Some(server) = server_of(tool) {
                let (tools, sum) = servers.entry(server).or_default();
                *tools += 1;
                sum.merge(row);
            }
        }
        let mut servers: Vec<(&str, u64, Row)> = servers
            .into_iter()
            .map(|(server, (tools, row))| (server, tools, row))
            .collect();
        servers.sort_by(|a, b| b.2.before.total.cmp(&a.2.before.total).then(a.0.cmp(b.0)));
        servers
    }

    fn bill(&self) -> Usage {
        let mut bill = Usage::default();
        for usage in self.usage.values() {
            bill.add(usage);
        }
        bill
    }
}

/// Add one settled result to its tool's row in `rows`.
fn add_to(rows: &mut BTreeMap<String, Row>, pending: &Pending, later: Later, named: ProfileArg) {
    let tool: &str = &pending.tool;
    if let Some(row) = rows.get_mut(tool) {
        row.add(pending.before, &pending.outcomes, later, named);
    } else {
        let mut row = Row::default();
        row.add(pending.before, &pending.outcomes, later, named);
        rows.insert(tool.to_owned(), row);
    }
}

/// The sum of every row.
fn sum(rows: &BTreeMap<String, Row>) -> Row {
    let mut sum = Row::default();
    for row in rows.values() {
        sum.merge(row);
    }
    sum
}

/// The MCP server a tool belongs to, read from Claude Code's `mcp__<server>__<tool>`
/// naming: the text after the `mcp__` prefix up to the next `__`, or all of it when
/// there is no further `__`. `None` for a tool the default hook matcher does not reach.
///
/// A server whose own name contains `__` is filed under the part before it: a tool
/// name alone cannot tell the two readings apart.
pub fn server_of(tool: &str) -> Option<&str> {
    let rest = tool.strip_prefix(HOOK_MATCHER_PREFIX)?;
    Some(rest.split_once("__").map_or(rest, |(server, _)| server))
}

/// Whether the default hook matcher reaches `tool`.
fn hook_matches(tool: &str) -> bool {
    server_of(tool).is_some()
}

/// What the bill section derives from the tally.
#[derive(Debug, Clone, Copy)]
struct Bill {
    usage: Usage,
    requests: u64,
    units: f64,
    write_multiplier: Option<f64>,
    mean_later_requests: Option<f64>,
}

impl Bill {
    #[allow(clippy::cast_precision_loss)]
    fn new(tally: &Tally<'_>, total: &Row) -> Self {
        let m = &MULTIPLIERS;
        let usage = tally.bill();
        Self {
            usage,
            requests: to_u64(tally.usage.len()),
            units: usage.units(m),
            write_multiplier: usage.write_multiplier(m),
            mean_later_requests: (total.before.total > 0)
                .then_some(total.before.turns as f64 / total.before.total as f64),
        }
    }

    /// `cost(W)` over the bill, where `W` is the bill's write multiplier; `None` when
    /// the bill shows no write multiplier or is zero.
    fn share(&self, cost: impl Fn(f64) -> f64) -> Option<f64> {
        let write = self.write_multiplier?;
        (self.units > 0.0).then(|| cost(write) / self.units)
    }

    /// The share of the bill a row's results cost.
    fn tool_share(&self, row: &Row) -> Option<f64> {
        self.share(|w| row.before.cost(w, &MULTIPLIERS))
    }

    /// The share of the bill `profile` would save on a row's results.
    fn saving_share(&self, row: &Row, profile: ProfileArg) -> Option<f64> {
        let m = &MULTIPLIERS;
        let after = &row.profiles.get(profile).after;
        self.share(|w| row.before.cost(w, m) - after.cost(w, m))
    }
}

/// The finished measurement, ready to print.
struct Report<'a> {
    tokenizer_id: u16,
    /// The profile `--profile` named, and its name.
    named: ProfileArg,
    profile: String,
    files: usize,
    skipped: u64,
    unreadable: u64,
    /// `--top`: how many tools the tool table lists.
    top: Option<usize>,
    /// `--base-price`: what a million base-input units cost.
    base_price: Option<f64>,
    tally: Tally<'a>,
}

/// A `u64` as a JSON integer, saturating at `i64::MAX`.
pub fn int(n: u64) -> Value {
    Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
}

/// An optional ratio as a JSON number, or `null`.
fn opt_float(x: Option<f64>) -> Value {
    x.map_or(Value::Null, Value::Float)
}

/// A count's fields, after any fields already in `object`; `renderingTokens` only for
/// a class whose results have a rendering.
fn count_fields(object: Object, count: &Count, rendering: bool) -> Object {
    let object = object
        .set("results", int(count.results))
        .set("tokensBefore", int(count.before));
    if rendering {
        object.set("renderingTokens", int(count.rendering))
    } else {
        object
    }
}

/// The name the JSON reports give the encoder with wire id `id`. An [`EncoderId`] cannot
/// be built outside its crate, so the id is looked up among the ones this build names.
fn json_encoder_name(id: u8) -> &'static str {
    [
        EncoderId::PASSTHROUGH,
        EncoderId::E1_MINIFY,
        EncoderId::E2_TABULAR,
        EncoderId::E3_REFS,
        EncoderId::E4_JSONL,
        EncoderId::E5_GRID,
    ]
    .into_iter()
    .find(|encoder| encoder.0 == id)
    .map_or("unknown", tools::encoder_name)
}

/// The name the text report gives what won a result: an encoder's, or [`MIXED`].
fn winner_name(winner: Winner<u8>) -> &'static str {
    match winner {
        Winner::One(id) => crate::encoder_name(id),
        Winner::Mixed => MIXED,
    }
}

/// A class kept per encoder: its sum, then one entry per encoder that won, by id, with
/// [`MIXED`] last and its id `null`. The names are the ones `stats --json` and the hook's
/// log use (`grid`), not the text report's (`e5-grid`).
fn by_encoder_json(by_encoder: &BTreeMap<Winner<u8>, Count>) -> Value {
    let encoders = by_encoder
        .iter()
        .map(|(winner, count)| {
            let (name, id) = match winner {
                Winner::One(id) => (json_encoder_name(*id), Value::Int(i64::from(*id))),
                Winner::Mixed => (MIXED, Value::Null),
            };
            count_fields(
                Object::new()
                    .set("encoder", Value::string(name))
                    .set("encoderId", id),
                count,
                true,
            )
            .build()
        })
        .collect();
    count_fields(Object::new(), &sum_counts(by_encoder.values()), true)
        .set("encoders", Value::Array(encoders))
        .build()
}

/// The class of results that hold a rendering already. Its keys are its own, because
/// `tokensBefore` elsewhere is the text as found, and here the text before is known only as
/// a reconstruction.
fn already_replaced_json(count: &Count) -> Value {
    Object::new()
        .set("results", int(count.results))
        .set("tokensFound", int(count.before))
        .set("reconstructedTokensBefore", int(count.rendering))
        .set(
            "foundOverReconstructed",
            opt_float(fraction(count.before, count.rendering)),
        )
        .build()
}

/// The text reports' note on the results of `classes` that hold a rendering already, as
/// lines that start with `indent`; empty without one.
fn already_replaced_note(classes: &Classes, indent: &str) -> String {
    let count = &classes.already_replaced;
    if count.results == 0 {
        return String::new();
    }
    let ratio = fraction(count.before, count.rendering)
        .map_or_else(|| "n/a".to_owned(), |ratio| format!("{ratio:.4}"));
    let (results, them) = match count.results {
        1 => ("1 result holds".to_owned(), "it"),
        n => (format!("{n} results hold"), "them"),
    };
    format!(
        "{indent}already replaced: {results} a text that opens as a tokfold rendering \
         and decodes\n\
         {indent}  (who wrote it is not known): {} tokens as found, {} with the JSON it \
         decodes to\n\
         {indent}  in its place -- a reconstruction, not the original text -- ratio {ratio}. \
         Every other\n\
         {indent}  figure counts {them} as found and unchanged, under all three profiles.\n",
        count.before, count.rendering
    )
}

/// The note on results already replaced for both sums; nothing for a sum without one.
fn text_already_replaced(out: &mut String, all: &Classes, hook: &Classes) -> fmt::Result {
    for (label, classes) in [(ALL_TOOLS, all), (HOOK_MATCHED, hook)] {
        let note = already_replaced_note(classes, "  ");
        if !note.is_empty() {
            write!(out, "{label}:\n{note}")?;
        }
    }
    Ok(())
}

/// A row's classes as a JSON object.
fn classes_json(classes: &Classes) -> Value {
    let plain = |count: &Count| count_fields(Object::new(), count, false).build();
    Object::new()
        .set("notJson", plain(&classes.not_json))
        .set("tooLarge", plain(&classes.too_large))
        .set("tooDeep", plain(&classes.too_deep))
        .set("refusedOther", plain(&classes.refused_other))
        .set("passthrough", plain(&classes.passthrough))
        .set("notShorter", by_encoder_json(&classes.not_shorter))
        .set(
            "alreadyReplaced",
            already_replaced_json(&classes.already_replaced),
        )
        .set("replaced", by_encoder_json(&classes.replaced))
        .build()
}

/// A row's counts under `named` as a JSON object, after any fields already in `object`.
fn row_json(object: Object, row: &Row, named: ProfileArg) -> Value {
    let at = row.profiles.get(named);
    object
        .set("results", int(row.results))
        .set("tokensBefore", int(row.before.total))
        .set("tokensAfter", int(at.after.total))
        .set("ratio", Value::Float(row.ratio(named)))
        .set("replaced", int(at.replaced))
        .set("classes", classes_json(&row.classes))
        .build()
}

/// A share as a percentage with two decimals, or `n/a`.
pub fn percent(x: Option<f64>) -> String {
    x.map_or_else(|| "n/a".to_owned(), |x| format!("{:.2}%", x * 100.0))
}

/// `part` over `whole`, `None` when `whole` is zero.
#[allow(clippy::cast_precision_loss)]
fn fraction(part: u64, whole: u64) -> Option<f64> {
    (whole > 0).then_some(part as f64 / whole as f64)
}

/// A name from a transcript as a table prints it: escaped, and cut after
/// [`MAX_LABEL_CHARS`]. Every row is padded to the widest name, so an uncut one would
/// set the width of the whole table, and a width past `u16::MAX` panics the formatter.
pub fn label(name: &str) -> String {
    let mut chars = name.escape_debug();
    let mut label: String = chars.by_ref().take(MAX_LABEL_CHARS).collect();
    if chars.next().is_some() {
        label.push('…');
    }
    label
}

/// A server name for the text report: escaped like a tool name, `(empty)` for none.
pub fn server_label(server: &str) -> String {
    if server.is_empty() {
        "(empty)".to_owned()
    } else {
        label(server)
    }
}

/// The label of the `all tools` sum.
const ALL_TOOLS: &str = "all tools";
/// The label of the hook-matched sum.
const HOOK_MATCHED: &str = "mcp__.* (hook matcher)";

/// The number of the tools `--top` leaves out of the tool table, and their sum.
type Others = (u64, Row);

/// The label of the row that sums the tools `--top` leaves out of the tool table.
fn other_tools_label(count: u64) -> String {
    match count {
        1 => "(1 other tool)".to_owned(),
        n => format!("({n} other tools)"),
    }
}

/// What one result of the distribution is, as both report forms state it.
const RESULT: &str = "one main-chain tool_result block with text, counted as the transcript holds it (not \
                      minified first); a repeat of its id in one file before the next \
                      compaction is dropped, a copy in another file counts again, and equal \
                      texts under different ids are separate results";

/// What `profile` makes of a row, as the start of a JSON object.
fn profile_fields(row: &Row, profile: ProfileArg) -> Object {
    let at = row.profiles.get(profile);
    Object::new()
        .set("replaced", int(at.replaced))
        .set("tokensAfter", int(at.after.total))
        .set("ratio", Value::Float(row.ratio(profile)))
}

/// The same as the cells of a text row: replaced, tokens after, ratio.
fn profile_cells(row: &Row, profile: ProfileArg) -> String {
    let at = row.profiles.get(profile);
    format!(
        "{:>8}  {:>13}  {:>7.4}",
        at.replaced,
        at.after.total,
        row.ratio(profile)
    )
}

/// The rule a replacement follows, as both kinds of text report state it.
const RULE: &str = "only when an encoder other than passthrough wins with a rendering shorter \
                    in bytes (the default tokfold hook rule); otherwise tokens after = tokens \
                    before";

/// The text report's line on the tokenizer it counts with.
fn tokenizer_line(id: u16) -> String {
    let estimate = if id == tokfold_core::estimator::ids::HEURISTIC {
        " -- the engine's own estimate, not a real tokenizer"
    } else {
        ""
    };
    format!(
        "tokenizer: {} (id {id}){estimate}",
        crate::tokenizer_name(id)
    )
}

/// The two sums under each of the three profiles, as the `profiles` array.
fn profiles_json(bill: &Bill, total: &Row, hooked: &Row) -> Value {
    let profiles = PROFILES
        .iter()
        .map(|&profile| {
            let side = |row: &Row| {
                profile_fields(row, profile)
                    .set("savingShare", opt_float(bill.saving_share(row, profile)))
                    .build()
            };
            Object::new()
                .set("profile", Value::string(profile_name(profile)))
                .set("total", side(total))
                .set("hookMatched", side(hooked))
                .build()
        })
        .collect();
    Value::Array(profiles)
}

impl Report<'_> {
    fn tokenizer(&self) -> &'static str {
        crate::tokenizer_name(self.tokenizer_id)
    }

    /// The two sets the distribution table shows.
    fn spreads(&self) -> [Side<'_>; 2] {
        [
            Side {
                key: "total",
                label: ALL_TOOLS,
                results: &self.tally.spread,
            },
            Side {
                key: "hookMatched",
                label: HOOK_MATCHED,
                results: &self.tally.hooked_spread,
            },
        ]
    }

    /// Every tool, most tokens first, ties by name.
    fn tools(&self) -> Vec<(&str, &Row)> {
        let mut tools: Vec<(&str, &Row)> = self
            .tally
            .tools
            .iter()
            .map(|(tool, row)| (tool.as_str(), row))
            .collect();
        tools.sort_by(|a, b| b.1.before.total.cmp(&a.1.before.total).then(a.0.cmp(b.0)));
        tools
    }

    /// The tools the tool table lists, in its order, and with `--top` the number of the
    /// others and their sum; `None` without `--top`.
    fn listed_tools(&self) -> (Vec<(&str, &Row)>, Option<Others>) {
        let mut tools = self.tools();
        let Some(top) = self.top else {
            return (tools, None);
        };
        let others = tools.split_off(top.min(tools.len()));
        let mut rest = Row::default();
        for (_, row) in &others {
            rest.merge(row);
        }
        (tools, Some((to_u64(others.len()), rest)))
    }

    /// Whether the request `id` is in the bill.
    fn billed(&self) -> impl Fn(&str) -> bool + '_ {
        |id| self.tally.usage.contains_key(id)
    }

    /// One line of JSON.
    fn json(&self) -> String {
        let named = self.named;
        let (total, hooked) = (sum(&self.tally.tools), sum(&self.tally.hooked));
        let bill = Bill::new(&self.tally, &total);
        let m = &MULTIPLIERS;
        let (listed, others) = self.listed_tools();
        let tools = listed
            .into_iter()
            .map(|(tool, row)| {
                row_json(
                    Object::new()
                        .set("tool", Value::string(tool))
                        .set("hookMatcher", Value::Bool(hook_matches(tool))),
                    row,
                    named,
                )
            })
            .collect();
        let servers = self
            .tally
            .servers()
            .iter()
            .map(|(server, tools, row)| {
                row_json(
                    Object::new()
                        .set("server", Value::string(*server))
                        .set("tools", int(*tools)),
                    row,
                    named,
                )
            })
            .collect();
        let mut value = Object::new()
            .set("tokenizer", Value::string(self.tokenizer()))
            .set("tokenizerId", Value::Int(i64::from(self.tokenizer_id)))
            .set("profile", Value::string(self.profile.as_str()))
            .set("files", int(to_u64(self.files)))
            .set("skippedEntries", int(self.skipped))
            .set("unreadable", int(self.unreadable))
            .set("records", int(self.tally.records))
            .set("sidechainRecordsSkipped", int(self.tally.sidechain.records))
            .set("unparsedLines", int(self.tally.unparsed))
            .set("repeatedResults", int(self.tally.repeated))
            .set("failedMcpResults", int(self.tally.failed_mcp))
            .set("compactions", int(self.tally.compactions));
        if self.tally.select.is_active() {
            value = value.set("filter", self.tally.select.json(self.billed()));
        }
        value = value.set("tools", Value::Array(tools));
        if let Some((count, rest)) = &others {
            value = value.set(
                "toolsLeftOut",
                row_json(Object::new().set("tools", int(*count)), rest, named),
            );
        }
        let mut bill_json = Object::new()
            .set("requests", int(bill.requests))
            .set("inputTokens", int(bill.usage.input))
            .set("cacheWrite5mTokens", int(bill.usage.write_5m))
            .set("cacheWrite1hTokens", int(bill.usage.write_1h))
            .set("cacheReadTokens", int(bill.usage.cache_read))
            .set("outputTokens", int(bill.usage.output))
            .set(
                "multipliers",
                Object::new()
                    .set("input", Value::Float(m.input))
                    .set("cacheWrite5m", Value::Float(m.write_5m))
                    .set("cacheWrite1h", Value::Float(m.write_1h))
                    .set("cacheRead", Value::Float(m.cache_read))
                    .set("output", Value::Float(m.output))
                    .build(),
            )
            .set("units", Value::Float(bill.units))
            .set("writeMultiplier", opt_float(bill.write_multiplier))
            .set("meanLaterRequests", opt_float(bill.mean_later_requests))
            .set("toolResultShare", opt_float(bill.tool_share(&total)))
            .set("savingShare", opt_float(bill.saving_share(&total, named)))
            .set(
                "hookMatchedSavingShare",
                opt_float(bill.saving_share(&hooked, named)),
            );
        if let Some(price) = self.base_price {
            let amounts = Amounts::new(price, &bill, &total, &hooked, named);
            bill_json = bill_json.set("money", amounts.json());
        }
        let value = value
            .set("total", row_json(Object::new(), &total, named))
            .set("hookMatched", row_json(Object::new(), &hooked, named))
            .set("servers", Value::Array(servers))
            .set("bill", bill_json.build())
            .set("profiles", profiles_json(&bill, &total, &hooked))
            .set(
                "distribution",
                distribution::json(self.tokenizer(), RESULT, &self.spreads()),
            )
            .set(
                "sidechain",
                self.tally.sidechain.json(self.tokenizer(), named),
            )
            .build();
        format!("{value}\n")
    }

    /// The aligned text report.
    fn text(&self) -> Result<String> {
        let total = sum(&self.tally.tools);
        let hooked = sum(&self.tally.hooked);
        let bill = Bill::new(&self.tally, &total);
        let mut out = String::new();
        self.text_header(&mut out)?;
        writeln!(out)?;
        self.text_table(&mut out, &total, &hooked)?;
        writeln!(out)?;
        self.text_classes(&mut out, &total, &hooked)?;
        writeln!(out)?;
        self.text_servers(&mut out)?;
        writeln!(out)?;
        self.text_bill(&mut out, &bill, &total, &hooked)?;
        writeln!(out)?;
        self.text_profiles(&mut out, &bill, &total, &hooked)?;
        writeln!(out)?;
        distribution::text(&mut out, self.tokenizer(), RESULT, &self.spreads())?;
        writeln!(out)?;
        self.tally.sidechain.text(&mut out, self.tokenizer())?;
        Ok(out)
    }

    /// What was measured, how, and what was read.
    fn text_header(&self, out: &mut String) -> fmt::Result {
        writeln!(
            out,
            "tokfold bench: tool results in Claude Code transcripts (main chain; sidechain \
             results in tables of their own at the end)"
        )?;
        writeln!(out, "{}", tokenizer_line(self.tokenizer_id))?;
        writeln!(out, "profile:   {}", self.profile)?;
        writeln!(
            out,
            "replaced:  {RULE}; each text block of a result is judged alone"
        )?;
        writeln!(
            out,
            "read:      {} files, {} records, {} sidechain records (apart, at the end), {} unparsed \
             lines, {} repeated results skipped, {} failed mcp__ results (in no hook matcher row), {} entries skipped (links, special files), {} unreadable, {} compactions",
            self.files,
            self.tally.records,
            self.tally.sidechain.records,
            self.tally.unparsed,
            self.tally.repeated,
            self.tally.failed_mcp,
            self.skipped,
            self.unreadable,
            self.tally.compactions
        )?;
        if self.tally.select.is_active() {
            self.tally.select.text(out, self.billed())?;
        }
        Ok(())
    }

    /// One row per tool, or with `--top` per listed tool and one for the others, then the
    /// two sums.
    fn text_table(&self, out: &mut String, total: &Row, hooked: &Row) -> fmt::Result {
        let chosen = self.named;
        let (tools, others) = self.listed_tools();
        let names: Vec<String> = tools.iter().map(|(tool, _)| label(tool)).collect();
        let others = others.map(|(count, row)| (other_tools_label(count), row));
        let w = names
            .iter()
            .chain(others.iter().map(|(name, _)| name))
            .map(|name| name.chars().count())
            .chain([4, ALL_TOOLS.len(), HOOK_MATCHED.len()])
            .max()
            .unwrap_or(4);
        let top = self.top.map_or_else(String::new, |top| {
            format!(", the {top} with the most tokens before (--top) and the others in one row")
        });
        writeln!(
            out,
            "tool results, counted with {}, profile {}{top}:",
            self.tokenizer(),
            self.profile
        )?;
        writeln!(
            out,
            "{:<w$}  {:>8}  {:>13}  {:>13}  {:>7}  {:>8}  hook",
            "tool", "results", "tokens before", "tokens after", "ratio", "replaced"
        )?;
        let line = |out: &mut String, name: &str, row: &Row, hook: &str| {
            let at = row.profiles.get(chosen);
            let text = format!(
                "{name:<w$}  {:>8}  {:>13}  {:>13}  {:>7.4}  {:>8}  {hook}",
                row.results,
                row.before.total,
                at.after.total,
                row.ratio(chosen),
                at.replaced
            );
            writeln!(out, "{}", text.trim_end())
        };
        for (name, (tool, row)) in names.iter().zip(&tools) {
            let hook = if hook_matches(tool) { "yes" } else { "no" };
            line(out, name, row, hook)?;
        }
        if let Some((name, row)) = &others {
            line(out, name, row, "")?;
        }
        line(out, ALL_TOOLS, total, "")?;
        line(out, HOOK_MATCHED, hooked, "")
    }

    /// Both sums by class, under the named profile.
    fn text_classes(&self, out: &mut String, total: &Row, hooked: &Row) -> fmt::Result {
        // results, tokens before, share, rendering tokens: 8 + 2 + 13 + 2 + 7 + 2 + 13.
        const GROUP: usize = 47;
        // Label, the all-tools count, the hook-matched count, whether the class has
        // renderings.
        let mut rows: Vec<(String, Count, Count, bool)> = Vec::new();
        let (all, hook) = (&total.classes, &hooked.classes);
        let mut plain =
            |label: &str, a: Count, h: Count| rows.push((label.to_owned(), a, h, false));
        plain("not JSON or JSON Lines", all.not_json, hook.not_json);
        plain("over the input size limit", all.too_large, hook.too_large);
        plain("nested too deep", all.too_deep, hook.too_deep);
        if all.refused_other.results > 0 {
            plain(
                "refused for another reason",
                all.refused_other,
                hook.refused_other,
            );
        }
        plain(
            "accepted, no encoder won",
            all.passthrough,
            hook.passthrough,
        );
        plain(
            "already replaced",
            all.already_replaced,
            hook.already_replaced,
        );
        for (label, a, h) in [
            (
                "encoder won, not shorter",
                &all.not_shorter,
                &hook.not_shorter,
            ),
            ("replaced", &all.replaced, &hook.replaced),
        ] {
            rows.push((
                label.to_owned(),
                sum_counts(a.values()),
                sum_counts(h.values()),
                true,
            ));
            for (winner, count) in a {
                rows.push((
                    format!("  {}", winner_name(*winner)),
                    *count,
                    h.get(winner).copied().unwrap_or_default(),
                    true,
                ));
            }
        }
        let w = rows
            .iter()
            .map(|(label, ..)| label.len())
            .chain(["class".len()])
            .max()
            .unwrap_or(5);
        writeln!(
            out,
            "results by class, profile {}, counted with {} (share = of the column's tokens \
             before; rendering = the renderings' tokens):",
            self.profile,
            self.tokenizer()
        )?;
        writeln!(out, "{:<w$}  {:<GROUP$}  {HOOK_MATCHED}", "", ALL_TOOLS)?;
        writeln!(
            out,
            "{:<w$}  {:>8}  {:>13}  {:>7}  {:>13}  {:>8}  {:>13}  {:>7}  {:>13}",
            "class",
            "results",
            "tokens before",
            "share",
            "rendering",
            "results",
            "tokens before",
            "share",
            "rendering"
        )?;
        let side = |count: &Count, whole: u64, rendering: bool| {
            let tokens = if rendering {
                count.rendering.to_string()
            } else {
                "-".to_owned()
            };
            format!(
                "{:>8}  {:>13}  {:>7}  {:>13}",
                count.results,
                count.before,
                percent(fraction(count.before, whole)),
                tokens
            )
        };
        for (label, a, h, rendering) in &rows {
            writeln!(
                out,
                "{label:<w$}  {}  {}",
                side(a, total.before.total, *rendering),
                side(h, hooked.before.total, *rendering)
            )?;
        }
        text_already_replaced(out, all, hook)
    }

    /// The hook-matched tools, summed per server.
    fn text_servers(&self, out: &mut String) -> fmt::Result {
        let chosen = self.named;
        let servers = self.tally.servers();
        if servers.is_empty() {
            return writeln!(
                out,
                "mcp__ servers (hook matcher): none in these transcripts"
            );
        }
        let names: Vec<String> = servers
            .iter()
            .map(|(server, ..)| server_label(server))
            .collect();
        let w = names
            .iter()
            .map(|name| name.chars().count())
            .chain(["server".len()])
            .max()
            .unwrap_or(6);
        writeln!(
            out,
            "mcp__ servers (hook matcher; the name between mcp__ and the next __ or the end), \
             counted with {}, profile {}:",
            self.tokenizer(),
            self.profile
        )?;
        writeln!(
            out,
            "{:<w$}  {:>5}  {:>8}  {:>13}  {:>13}  {:>7}  {:>8}  {:>7}  {:>6}  {:>11}  {:>7}",
            "server",
            "tools",
            "results",
            "tokens before",
            "tokens after",
            "ratio",
            "replaced",
            "refused",
            "no win",
            "not shorter",
            "already"
        )?;
        for (name, (_, tools, row)) in names.iter().zip(&servers) {
            let at = row.profiles.get(chosen);
            writeln!(
                out,
                "{name:<w$}  {tools:>5}  {:>8}  {:>13}  {:>13}  {:>7.4}  {:>8}  {:>7}  {:>6}  {:>11}  {:>7}",
                row.results,
                row.before.total,
                at.after.total,
                row.ratio(chosen),
                at.replaced,
                row.classes.refused().results,
                row.classes.passthrough.results,
                sum_counts(row.classes.not_shorter.values()).results,
                row.classes.already_replaced.results
            )?;
        }
        Ok(())
    }

    /// The bill and the shares of it.
    fn text_bill(&self, out: &mut String, bill: &Bill, total: &Row, hooked: &Row) -> fmt::Result {
        const W: usize = 32;
        let m = &MULTIPLIERS;
        let opt = |x: Option<f64>, decimals: usize| {
            x.map_or_else(|| "n/a".to_owned(), |x| format!("{x:.decimals$}"))
        };
        writeln!(
            out,
            "bill, from the usage Claude reported, one entry per request id, in base-input \
             units (input {}, 5-minute write {}, 1-hour write {}, cache read {:.2}, output {}):",
            m.input, m.write_5m, m.write_1h, m.cache_read, m.output
        )?;
        for (label, value) in [
            ("requests:", bill.requests),
            ("input tokens:", bill.usage.input),
            ("5-minute cache writes:", bill.usage.write_5m),
            ("1-hour cache writes:", bill.usage.write_1h),
            ("cache reads:", bill.usage.cache_read),
            ("output tokens:", bill.usage.output),
        ] {
            writeln!(out, "{label:<W$}{value}")?;
        }
        writeln!(out, "{:<W$}{:.1}", "bill (base-input units):", bill.units)?;
        writeln!(
            out,
            "{:<W$}{}",
            "write multiplier:",
            opt(bill.write_multiplier, 4)
        )?;
        writeln!(
            out,
            "{:<W$}{} (token-weighted, until the next compaction)",
            "later requests per result:",
            opt(bill.mean_later_requests, 2)
        )?;
        writeln!(
            out,
            "shares of the bill mix units: tool results in {} tokens (profile {}), the bill \
             in Claude tokens",
            self.tokenizer(),
            self.profile
        )?;
        for (label, share) in [
            ("tool results:", bill.tool_share(total)),
            ("saving, all tools:", bill.saving_share(total, self.named)),
            (
                "saving, mcp__.* (hook matcher):",
                bill.saving_share(hooked, self.named),
            ),
        ] {
            writeln!(out, "{label:<W$}{}", percent(share))?;
        }
        if let Some(price) = self.base_price {
            Amounts::new(price, bill, total, hooked, self.named).text(out, self.tokenizer(), W)?;
        }
        Ok(())
    }

    /// The three profiles side by side, on both sums.
    fn text_profiles(
        &self,
        out: &mut String,
        bill: &Bill,
        total: &Row,
        hooked: &Row,
    ) -> fmt::Result {
        // replaced, tokens after, ratio, saving share: 8 + 2 + 13 + 2 + 7 + 2 + 8.
        const GROUP: usize = 42;
        let w = PROFILES
            .iter()
            .map(|&profile| profile_name(profile).len())
            .chain(["profile".len()])
            .max()
            .unwrap_or(7);
        writeln!(
            out,
            "the three profiles side by side, counted with {}, by the same hook rule; saving = \
             share of the bill (the tables above use profile {}):",
            self.tokenizer(),
            self.profile
        )?;
        writeln!(out, "{:<w$}  {:<GROUP$}  {HOOK_MATCHED}", "", ALL_TOOLS)?;
        writeln!(
            out,
            "{:<w$}  {:>8}  {:>13}  {:>7}  {:>8}  {:>8}  {:>13}  {:>7}  {:>8}",
            "profile",
            "replaced",
            "tokens after",
            "ratio",
            "saving",
            "replaced",
            "tokens after",
            "ratio",
            "saving"
        )?;
        for profile in PROFILES {
            let side = |row: &Row| {
                format!(
                    "{}  {:>8}",
                    profile_cells(row, profile),
                    percent(bill.saving_share(row, profile))
                )
            };
            writeln!(
                out,
                "{:<w$}  {}  {}",
                profile_name(profile),
                side(total),
                side(hooked)
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{
        Budget, Classes, Count, MULTIPLIERS, Outcome, PerProfile, Refusal, Report, Row, Tally,
        Tokens, UNKNOWN_TOOL, Usage, Winner, by_encoder_json, hook_matches, judge, label, measure,
        server_label, server_of, sum, sum_counts, truthy,
    };
    use crate::ProfileArg;
    use tokfold_core::{Compressor, Config, EncoderId, HeuristicEstimator, TokenEstimator};
    use tokfold_mcp::json::Value;

    /// A JSON array the grid encoder wins on under `balanced` and `aggressive`, with a
    /// rendering shorter in bytes; `conservative` passes it through.
    const TABLE: &str = r#"[{"id":0,"name":"item0","active":true},{"id":1,"name":"item1","active":true},{"id":2,"name":"item2","active":true},{"id":3,"name":"item3","active":true}]"#;

    /// Records the JSON Lines encoder wins on in tokens with a rendering longer in bytes
    /// (40 bytes in, 44 out under `balanced`).
    const SMALL_TABLE: &str = "{\"x_y\":8}\n{\"x_y\":3}\n{\"x_y\":3}\n{\"x_y\":9}\n";

    /// An object of one repeated long value: only `aggressive` (E3) wins on it.
    fn repeated() -> String {
        let v = r#""https://example.invalid/some/long/repeated/path/value""#;
        format!(r#"{{"a":{v},"b":{v},"c":{v},"d":{v},"e":{v},"f":{v}}}"#)
    }

    fn compressors() -> PerProfile<Compressor> {
        PerProfile::build(|profile| Compressor::new(crate::config_for(profile)))
    }

    fn assistant(request: &str, tool: Option<(&str, &str)>) -> String {
        let content = tool.map_or_else(String::new, |(id, name)| {
            format!(r#"{{"type":"tool_use","id":"{id}","name":"{name}","input":{{}}}}"#)
        });
        format!(
            r#"{{"type":"assistant","requestId":"{request}","message":{{"id":"m-{request}","usage":{{"input_tokens":10,"output_tokens":2,"cache_read_input_tokens":100,"cache_creation":{{"ephemeral_1h_input_tokens":40,"ephemeral_5m_input_tokens":0}}}},"content":[{content}]}}}}"#
        )
    }

    fn result(id: &str, text: &str) -> String {
        let text = Value::string(text).to_string();
        format!(
            r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"{id}","content":{text}}}]}}}}"#
        )
    }

    fn feed(tally: &mut Tally<'_>, lines: &[String]) {
        for line in lines {
            tally.line(line.as_bytes());
        }
        tally.end_file();
    }

    /// One result per `(tool, text)`, each its own request, in one file.
    fn feed_results(tally: &mut Tally<'_>, results: &[(&str, &str)]) {
        let mut lines = Vec::new();
        for (n, (tool, text)) in results.iter().enumerate() {
            let id = format!("t{n}");
            lines.push(assistant(&format!("r{n}"), Some((&id, tool))));
            lines.push(result(&id, text));
        }
        lines.push(assistant("last", None));
        feed(tally, &lines);
    }

    fn est(text: &str) -> u64 {
        HeuristicEstimator.estimate(text) as u64
    }

    #[test]
    fn a_result_lives_until_the_next_compaction_and_is_written_once() {
        let compressors = compressors();
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        feed(
            &mut tally,
            &[
                assistant("r1", Some(("t1", "mcp__srv__list"))),
                result("t1", TABLE),
                assistant("r2", None),
                assistant("r2", None), // the same request, a second record
                assistant("r3", None),
                r#"{"type":"system","subtype":"compact_boundary"}"#.to_owned(),
                r#"{"isCompactSummary":true,"message":{"content":"summary"}}"#.to_owned(),
                assistant("r4", None),
            ],
        );
        let est = est(TABLE);
        let row = &tally.tools["mcp__srv__list"];
        assert_eq!(row.results, 1);
        assert_eq!(row.profiles.balanced.replaced, 1);
        // Two requests (r2, r3) followed it before the boundary: written once, read once.
        assert_eq!(
            row.before,
            Tokens {
                total: est,
                written: est,
                reread: est,
                turns: est * 2
            }
        );
        let after = row.profiles.balanced.after;
        assert!(after.total < row.before.total);
        assert_eq!(after.turns, after.total * 2, "the same two later requests");
        assert_eq!(tally.compactions, 1, "consecutive boundaries count once");
        assert_eq!(tally.usage.len(), 4);
        assert_eq!(tally.bill().write_1h, 160);
    }

    /// Claude Code 2.1.355 also writes the messages of a request as `api-request-blob`
    /// records. The copy of a result in one is not a second result.
    #[test]
    fn a_copy_of_a_result_in_another_record_is_not_counted() {
        let compressors = compressors();
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        let original = result("t1", "plain text, not JSON");
        let copy = original.replacen(r#""type":"user""#, r#""type":"api-request-blob""#, 1);
        assert_ne!(copy, original);
        feed(
            &mut tally,
            &[
                assistant("r1", Some(("t1", "mcp__demo__query"))),
                original,
                copy,
                assistant("r2", None),
            ],
        );
        let row = &tally.tools["mcp__demo__query"];
        assert_eq!(row.results, 1);
        assert_eq!(row.before.total, est("plain text, not JSON"));
        // Nor is it reported as a repeated one: it is not looked at.
        assert_eq!(tally.repeated, 0);
        assert_eq!(tally.usage.len(), 2);
    }

    #[test]
    fn sidechain_unparsed_and_unnamed_results_are_counted_apart() {
        let compressors = compressors();
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        feed(
            &mut tally,
            &[
                r#"{"isSidechain":true,"type":"assistant","requestId":"side","message":{"usage":{"input_tokens":999},"content":[]}}"#.to_owned(),
                "not json".to_owned(),
                "[1,2]".to_owned(),
                "   ".to_owned(),
                result("nobody", "plain text, not JSON"),
                r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"x","content":[{"type":"text","text":"a"},{"type":"image"},{"type":"text","text":"b"}]}]}}"#.to_owned(),
                result("nobody", ""),
            ],
        );
        assert_eq!(tally.sidechain.records, 1);
        assert_eq!(
            tally.unparsed, 2,
            "invalid JSON and a non-object; blank is neither"
        );
        assert_eq!(tally.records, 3);
        assert!(
            tally.usage.is_empty(),
            "the sidechain request is not billed"
        );
        let row = &tally.tools[UNKNOWN_TOOL];
        assert_eq!(row.results, 2, "an empty result is not a result");
        let plain = est("plain text, not JSON");
        assert_eq!(row.before.total, plain + est("a") + est("b"));
        assert_eq!(row.before.written, 0, "no request followed either result");
        for profile in super::PROFILES {
            let at = row.profiles.get(profile);
            assert_eq!((at.replaced, at.after), (0, row.before), "{profile:?}");
        }
        // Neither text is JSON, and neither is JSON Lines.
        assert_eq!(
            row.classes.not_json,
            Count {
                results: 2,
                before: row.before.total,
                rendering: 0
            }
        );
    }

    /// The lookup names every id the text report names, in the spelling of `stats --json`.
    #[test]
    fn the_json_encoder_names_are_the_ones_stats_prints() {
        let names: Vec<_> = (0..=6).map(super::json_encoder_name).collect();
        assert_eq!(
            names,
            [
                "passthrough",
                "minify",
                "tabular",
                "refs",
                "jsonl",
                "grid",
                "unknown"
            ]
        );
        assert_eq!(crate::encoder_name(5), "e5-grid");
        assert_eq!(crate::encoder_name(6), "unknown");
    }

    #[test]
    fn a_result_written_twice_is_measured_once_until_a_boundary() {
        let compressors = compressors();
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        let unnamed =
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"x"}]}}"#;
        feed(
            &mut tally,
            &[
                assistant("r1", Some(("t1", "Read"))),
                result("t1", "first copy"),
                assistant("r2", None),
                result("t1", "another text under the same id"),
                r#"{"subtype":"compact_boundary"}"#.to_owned(),
                result("t1", "first copy"), // carried again after the boundary
                assistant("r3", None),
                unnamed.to_owned(), // no id, so neither is a repeat of the other
                unnamed.to_owned(),
            ],
        );
        let once = est("first copy");
        let row = &tally.tools["Read"];
        assert_eq!((row.results, tally.repeated), (2, 1));
        assert_eq!((row.before.total, row.before.written), (2 * once, 2 * once));
        assert_eq!(tally.tools[UNKNOWN_TOOL].results, 2);

        // The ids are forgotten at the end of a file.
        feed(&mut tally, &[result("t1", "first copy")]);
        assert_eq!(tally.repeated, 1);
    }

    /// A resumed session's file starts with its parent's records. The bill holds each
    /// request once, so a copy must not cost a second time.
    #[test]
    fn a_copied_transcript_adds_results_and_no_cost() {
        let compressors = compressors();
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        let lines = [
            assistant("r1", Some(("t1", "Read"))),
            result("t1", TABLE),
            assistant("r2", None),
            assistant("r3", None),
        ];
        feed(&mut tally, &lines);
        let one = tally.tools["Read"].before;
        assert_eq!((one.written, one.reread), (est(TABLE), est(TABLE)));
        feed(&mut tally, &lines);
        let two = tally.tools["Read"].before;
        assert_eq!(two.total, 2 * one.total);
        assert_eq!((two.written, two.reread), (one.written, one.reread));

        // A copy that went on: its one new request reads what the parent wrote.
        let mut resumed = lines.to_vec();
        resumed.push(assistant("r4", None));
        feed(&mut tally, &resumed);
        let three = tally.tools["Read"].before;
        assert_eq!(three.written, one.written);
        assert_eq!(three.reread, 2 * one.reread);
        assert_eq!(tally.usage.len(), 4);
    }

    /// A session resumed twice, once after a compaction, costs what one file with the same
    /// history costs, in whatever order its files are read.
    #[test]
    fn a_resumed_session_costs_the_same_in_any_file_order() {
        let compressors = compressors();
        let boundary = r#"{"subtype":"compact_boundary"}"#.to_owned();
        let history = [
            assistant("r1", Some(("t1", "mcp__demo__query"))),
            result("t1", TABLE),
            assistant("r2", None),
            assistant("r3", Some(("t2", "mcp__demo__query"))),
            result("t2", "plain text, not JSON"),
            assistant("r4", None),
            boundary,
            result("t1", TABLE),
            assistant("r5", None),
            assistant("r6", None),
        ];
        let files = [&history[..3], &history[..6], &history[..9], &history[..]];
        let cost = |order: &[usize]| {
            let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
            for &file in order {
                feed(&mut tally, files[file]);
            }
            let row = &tally.hooked["mcp__demo__query"];
            let after = row.profiles.get(ProfileArg::Balanced).after;
            [row.before, after].map(|t| (t.written, t.reread, t.turns))
        };
        let once = cost(&[3]);
        assert_eq!(once[0].0, 2 * est(TABLE) + est("plain text, not JSON"));
        for order in [[0, 1, 2, 3], [3, 2, 1, 0], [1, 3, 0, 2], [2, 0, 3, 1]] {
            assert_eq!(cost(&order), once, "{order:?}");
        }
    }

    /// Two sessions resumed from one parent and compacted apart: each compaction writes the
    /// result again, and only the part before the fork is shared.
    #[test]
    fn two_forks_that_compact_apart_each_write_what_they_carried() {
        let compressors = compressors();
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        for fork in ["a", "b"] {
            feed(
                &mut tally,
                &[
                    assistant("r1", Some(("t1", "Read"))),
                    result("t1", TABLE),
                    assistant(&format!("{fork}2"), None),
                    r#"{"subtype":"compact_boundary"}"#.to_owned(),
                    result("t1", TABLE),
                    assistant(&format!("{fork}3"), None),
                ],
            );
        }
        let row = tally.tools["Read"].before;
        assert_eq!((row.written, row.reread), (3 * est(TABLE), est(TABLE)));
    }

    /// Two sessions with no request in common can use one id for different results.
    #[test]
    fn an_id_two_unrelated_sessions_use_is_written_in_both() {
        let compressors = compressors();
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        for (first, second) in [("a1", "a2"), ("b1", "b2")] {
            feed(
                &mut tally,
                &[
                    assistant(first, Some(("call_1", "Read"))),
                    result("call_1", TABLE),
                    assistant(second, None),
                ],
            );
        }
        let row = tally.tools["Read"].before;
        assert_eq!((row.written, row.reread), (2 * est(TABLE), 0));
    }

    #[test]
    fn a_passthrough_or_longer_rendering_is_not_a_replacement() {
        let compressors = compressors();
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        feed_results(&mut tally, &[("Read", r#"{"a":1}"#), ("Grep", SMALL_TABLE)]);
        let read = &tally.tools["Read"];
        assert_eq!((read.results, read.profiles.balanced.replaced), (1, 0));
        assert_eq!(read.profiles.balanced.after, read.before);
        assert_eq!(read.classes.passthrough.results, 1);
        let grep = &tally.tools["Grep"];
        assert_eq!((grep.results, grep.profiles.balanced.replaced), (1, 0));
        assert_eq!(grep.profiles.balanced.after, grep.before);
        let not_shorter = grep.classes.not_shorter[&Winner::One(EncoderId::E4_JSONL.0)];
        assert_eq!(not_shorter.results, 1);
        assert_eq!(not_shorter.before, est(SMALL_TABLE));
        // The encoder won on tokens, which is why the class exists.
        assert!(
            not_shorter.rendering < not_shorter.before,
            "{not_shorter:?}"
        );
        assert!(grep.classes.replaced.is_empty());
    }

    /// The hook replaces a result only with a rendering *shorter* in bytes, so one
    /// exactly as long is not a replacement. `SMALL_TABLE` padded by four spaces is as
    /// long as its rendering, which whitespace in the input does not change.
    #[test]
    fn a_rendering_as_long_as_the_result_is_not_a_replacement() {
        let text = &format!("{SMALL_TABLE}    ");
        let compressor = Compressor::new(crate::config_for(ProfileArg::Balanced));
        let artifact = compressor.compress(text.as_bytes()).unwrap();
        assert_eq!(artifact.stats.encoder, EncoderId::E4_JSONL);
        assert_eq!(
            artifact.rendering.len(),
            text.len(),
            "{:?}",
            artifact.rendering
        );
        let outcome = judge(
            &compressor,
            &HeuristicEstimator,
            text.as_bytes(),
            &mut Vec::new(),
        );
        assert_eq!(
            outcome,
            Outcome::NotShorter {
                encoder: Winner::One(EncoderId::E4_JSONL.0),
                rendering: est(&artifact.rendering)
            }
        );
    }

    #[test]
    fn every_refusal_has_its_class() {
        let counter = HeuristicEstimator;
        let judge = |config: Config, text: &str| {
            judge(
                &Compressor::new(config),
                &counter,
                text.as_bytes(),
                &mut Vec::new(),
            )
        };
        assert_eq!(
            judge(Config::default(), "not json"),
            Outcome::Refused(Refusal::NotJson)
        );
        assert_eq!(
            judge(Config::builder().max_input_bytes(4).build(), "[1,2,3]"),
            Outcome::Refused(Refusal::TooLarge)
        );
        assert_eq!(
            judge(Config::builder().max_depth(2).build(), "[[[1]]]"),
            Outcome::Refused(Refusal::TooDeep)
        );
        assert_eq!(judge(Config::default(), r#"{"a":1}"#), Outcome::Passthrough);
        let mut classes = Classes::default();
        for (refusal, before) in [
            (Refusal::NotJson, 1),
            (Refusal::TooLarge, 2),
            (Refusal::TooDeep, 4),
            (Refusal::Other, 8),
        ] {
            classes.add(Outcome::Refused(refusal), before);
        }
        let one = |before| Count {
            results: 1,
            before,
            rendering: 0,
        };
        assert_eq!(
            [
                classes.not_json,
                classes.too_large,
                classes.too_deep,
                classes.refused_other
            ],
            [one(1), one(2), one(4), one(8)]
        );
        assert_eq!(
            classes.refused(),
            Count {
                results: 4,
                before: 15,
                rendering: 0
            }
        );
    }

    /// The classes partition a row, and the named profile's tokens after are the
    /// tokens before with each replaced result's tokens swapped for its rendering's.
    #[test]
    fn the_classes_partition_a_row_and_add_up_to_its_tokens_after() {
        let compressors = compressors();
        let refs = repeated();
        let inputs = [
            ("mcp__a__x", TABLE),
            ("mcp__a__y", SMALL_TABLE),
            ("mcp__b__z", r#"{"a":1}"#),
            ("Bash", "total 0"),
            ("mcp__b__z", refs.as_str()),
        ];
        for named in super::PROFILES {
            let mut tally = Tally::new(&compressors, named, &HeuristicEstimator);
            feed_results(&mut tally, &inputs);
            let total = sum(&tally.tools);
            let classes = &total.classes;
            let not_shorter = sum_counts(classes.not_shorter.values());
            let replaced = sum_counts(classes.replaced.values());
            let parts = sum_counts([
                &classes.refused(),
                &classes.passthrough,
                &not_shorter,
                &replaced,
            ]);
            assert_eq!(parts.results, total.results, "{named:?}");
            assert_eq!(parts.before, total.before.total, "{named:?}");
            let at = total.profiles.get(named);
            assert_eq!(replaced.results, at.replaced, "{named:?}");
            assert_eq!(
                at.after.total,
                total.before.total - replaced.before + replaced.rendering,
                "{named:?}"
            );
        }
    }

    #[test]
    fn the_three_profiles_are_measured_side_by_side() {
        let compressors = compressors();
        let refs = repeated();
        let inputs = [("mcp__a__x", TABLE), ("mcp__a__y", refs.as_str())];
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        feed_results(&mut tally, &inputs);
        let replaced = |tool: &str| {
            let profiles = &tally.tools[tool].profiles;
            [
                profiles.conservative.replaced,
                profiles.balanced.replaced,
                profiles.aggressive.replaced,
            ]
        };
        assert_eq!(
            replaced("mcp__a__x"),
            [0, 1, 1],
            "grid is not in conservative"
        );
        assert_eq!(
            replaced("mcp__a__y"),
            [0, 0, 1],
            "refs is in aggressive only"
        );
        // The classes follow the named profile only.
        let y = &tally.tools["mcp__a__y"];
        assert_eq!(y.classes.passthrough.results, 1);
        assert!(y.classes.replaced.is_empty());

        let mut tally = Tally::new(&compressors, ProfileArg::Aggressive, &HeuristicEstimator);
        feed_results(&mut tally, &inputs);
        let y = &tally.tools["mcp__a__y"];
        assert_eq!(y.classes.passthrough.results, 0);
        assert_eq!(
            y.classes.replaced[&Winner::One(EncoderId::E3_REFS.0)].results,
            1
        );
        assert_eq!(
            y.classes.replaced[&Winner::One(EncoderId::E3_REFS.0)].rendering,
            y.profiles.aggressive.after.total
        );
    }

    /// One result whose texts are the blocks of a list, with an image among them.
    fn feed_blocks(tally: &mut Tally<'_>, texts: &[&str]) {
        let mut parts = vec![r#"{"type":"image"}"#.to_owned()];
        for text in texts {
            let text = Value::string(*text).to_string();
            parts.push(format!(r#"{{"type":"text","text":{text}}}"#));
        }
        let content = parts.join(",");
        feed(
            tally,
            &[
                assistant("r1", Some(("t1", "mcp__a__x"))),
                format!(
                    r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t1","content":[{content}]}}]}}}}"#
                ),
                assistant("r2", None),
            ],
        );
    }

    fn rendering_tokens(text: &str) -> u64 {
        let compressor = Compressor::new(crate::config_for(ProfileArg::Balanced));
        est(&compressor.compress(text.as_bytes()).unwrap().rendering)
    }

    /// A result of several texts is one result, judged text by text as the hook does: only
    /// the winners' tokens change, in every order.
    #[test]
    fn each_text_of_a_result_is_judged_alone() {
        let compressors = compressors();
        for texts in [
            ["two rows:", TABLE, SMALL_TABLE, r#"{"a":1}"#],
            [TABLE, r#"{"a":1}"#, "two rows:", SMALL_TABLE],
            [SMALL_TABLE, "two rows:", r#"{"a":1}"#, TABLE],
        ] {
            let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
            feed_blocks(&mut tally, &texts);
            let row = &tally.tools["mcp__a__x"];
            let before: u64 = texts.iter().map(|text| est(text)).sum();
            let after = before - est(TABLE) + rendering_tokens(TABLE);
            assert_eq!((row.results, row.before.total), (1, before), "{texts:?}");
            let balanced = row.profiles.balanced;
            assert_eq!((balanced.replaced, balanced.after.total), (1, after));
            let count = Count {
                results: 1,
                before,
                rendering: after,
            };
            let mut wanted = Classes::default();
            let grid = Winner::One(EncoderId::E5_GRID.0);
            wanted.replaced.insert(grid, count);
            assert_eq!(row.classes, wanted, "{texts:?}");
        }
    }

    /// Texts won by different encoders file the result under `mixed`, with no encoder id.
    #[test]
    fn a_result_won_by_two_encoders_is_mixed() {
        let compressors = compressors();
        let indented =
            "{\n    \"alpha\": 1,\n    \"beta\": [\n        1,\n        2,\n        3\n    ]\n}";
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        feed_blocks(&mut tally, &[TABLE, indented]);
        let replaced = &tally.tools["mcp__a__x"].classes.replaced;
        assert_eq!(replaced.len(), 1);
        assert_eq!(
            replaced[&Winner::Mixed].rendering,
            rendering_tokens(TABLE) + rendering_tokens(indented)
        );
        let json = by_encoder_json(replaced).to_string();
        assert!(
            json.contains(r#"{"encoder":"mixed","encoderId":null,"results":1"#),
            "{json}"
        );
    }

    /// A copy of a result of several texts is skipped whole: none of its texts is measured.
    #[test]
    fn a_repeated_result_of_several_texts_is_skipped_as_a_whole() {
        let compressors = compressors();
        let mut once = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        feed_blocks(&mut once, &[TABLE, "two rows:", TABLE]);
        let part = format!(r#"{{"type":"text","text":{}}}"#, Value::string(TABLE));
        let line = format!(
            r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t1","content":[{part},{{"type":"text","text":"two rows:"}},{part}]}}]}}}}"#
        );
        let mut twice = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        feed(
            &mut twice,
            &[
                assistant("r1", Some(("t1", "mcp__a__x"))),
                line.clone(),
                line,
                assistant("r2", None),
            ],
        );
        assert_eq!((once.repeated, twice.repeated), (0, 1));
        let (once, twice) = (&once.tools["mcp__a__x"], &twice.tools["mcp__a__x"]);
        assert_eq!(twice.results, 1);
        assert_eq!(twice.before.total, once.before.total);
        assert_eq!(twice.classes, once.classes);
    }

    /// A text over the hook's allowance for one result is refused for its size, and a
    /// smaller one after it is still judged.
    #[test]
    fn a_text_over_the_remaining_budget_is_too_large() {
        let compressors = compressors();
        let counter = HeuristicEstimator;
        let mut budget = Budget::new();
        assert!(budget.take(crate::hook::MAX_JUDGED_BYTES - TABLE.len()));
        let padded = format!("{TABLE} ");
        let (_, over) = measure(&compressors, &counter, padded.as_bytes(), &mut budget);
        assert_eq!(over.balanced, Outcome::Refused(Refusal::TooLarge));
        let (_, fits) = measure(&compressors, &counter, TABLE.as_bytes(), &mut budget);
        assert!(matches!(fits.balanced, Outcome::Replaced { .. }));
    }

    /// The rendering of `text` under `profile`.
    fn rendering(profile: ProfileArg, text: &str) -> String {
        let artifact = compressors()
            .get(profile)
            .compress(text.as_bytes())
            .unwrap();
        assert!(artifact.rendering.starts_with("#tkfd1 "), "{text}");
        artifact.rendering
    }

    /// What `measure` makes of `text` under each profile, with a whole budget.
    fn outcomes(text: &[u8]) -> [Outcome; 3] {
        let (_, outcomes) = measure(
            &compressors(),
            &HeuristicEstimator,
            text,
            &mut Budget::new(),
        );
        super::PROFILES.map(|profile| *outcomes.get(profile))
    }

    /// A rendering is recognised whichever profile made it, is judged under none, and its
    /// tokens before are those of the JSON it decodes to, not of the text compressed.
    #[test]
    fn a_rendering_is_already_replaced_under_every_profile() {
        let spaced = "{ \"a\" : 1, \"b\" : [ 1, 2, 3, 4 ] ,   \"c\" : null,  \"d\":   \"x\"}";
        let minified = r#"{"a":1,"b":[1,2,3,4],"c":null,"d":"x"}"#;
        assert_ne!(est(spaced), est(minified));
        let repeated = repeated();
        for (profile, text, json) in [
            (ProfileArg::Conservative, spaced, minified),
            (ProfileArg::Balanced, TABLE, TABLE),
            (ProfileArg::Aggressive, &repeated, &repeated),
        ] {
            let reconstructed = est(json);
            assert_eq!(
                outcomes(rendering(profile, text).as_bytes()),
                [Outcome::AlreadyReplaced { reconstructed }; 3],
                "{text}"
            );
        }
        // The frame of version 0.0.1; its `raw` tag names the passthrough encoder.
        for tag in ["raw", "min"] {
            assert_eq!(
                outcomes(format!("\u{27E6}tkfd:v1:{tag}\u{27E7}\n{minified}").as_bytes()),
                [Outcome::AlreadyReplaced {
                    reconstructed: est(minified)
                }; 3],
                "{tag}"
            );
        }
    }

    /// The report claims that a text decodes, not that the compressor wrote it: a text no
    /// profile renders so from its JSON is in the class too.
    #[test]
    fn a_hand_written_text_that_decodes_is_already_replaced() {
        let text = format!("#tkfd1 min\n{TABLE}");
        for profile in super::PROFILES {
            let artifact = compressors()
                .get(profile)
                .compress(TABLE.as_bytes())
                .unwrap();
            assert_ne!(artifact.rendering, text);
        }
        let reconstructed = est(TABLE);
        assert_eq!(
            outcomes(text.as_bytes()),
            [Outcome::AlreadyReplaced { reconstructed }; 3]
        );
    }

    /// A text that opens like a rendering and does not decode, or decodes only without its
    /// first characters, stays in the class it had, and so does plain JSON, which `decode`
    /// reads as well.
    #[test]
    fn a_text_that_does_not_open_and_decode_is_judged_as_before() {
        let table = rendering(ProfileArg::Balanced, TABLE);
        let cut = &table[..table.len() - 3];
        for text in [
            "#tkfd1",
            "#tkfd1 ",
            "#tkfd1 min\n{\"a\":",
            "#tkfd1 nope\n[1]",
            "\u{27E6}tkfd:v1:min",
            "\u{27E6}tkfd:v1:nope\u{27E7}\n[1]",
            cut,
            &format!(" {table}"),
            &format!("\u{feff}{table}"),
            &format!("note\n{table}"),
        ] {
            assert_eq!(
                outcomes(text.as_bytes()),
                [Outcome::Refused(Refusal::NotJson); 3],
                "{text:?}"
            );
        }
        assert_eq!(
            outcomes(b"#tkfd1 min\n\"\xff\""),
            [Outcome::Refused(Refusal::Other); 3]
        );
        assert!(tokfold_core::decode(TABLE.as_bytes()).is_ok());
        assert!(matches!(
            outcomes(TABLE.as_bytes()),
            [
                Outcome::Passthrough,
                Outcome::Replaced { .. },
                Outcome::Replaced { .. }
            ]
        ));
    }

    /// A short text can ask for a long JSON. `decode` stops at its own limit, and the text
    /// is then one that does not decode. The other bound is its size: a text longer than
    /// `decode` takes is refused for that, as before.
    #[test]
    fn a_rendering_over_the_limits_of_decode_is_refused() {
        let rows = 3000;
        let hostile = |rows: usize| {
            format!(
                "#tkfd1 grid\n\n#{rows}[id,v=\"{}\"]\n{}",
                "x".repeat(8000),
                "+7\n".repeat(rows)
            )
        };
        let text = hostile(rows);
        assert!(text.len() < 20_000);
        let error = tokfold_core::decode(text.as_bytes()).unwrap_err();
        assert!(error.to_string().contains("limit"), "{error}");
        // The same shape within the limit decodes, so the size is what fails above.
        assert!(tokfold_core::decode(hostile(2).as_bytes()).is_ok());
        assert_eq!(
            outcomes(text.as_bytes()),
            [Outcome::Refused(Refusal::NotJson); 3]
        );

        let deep = format!("#tkfd1 min\n{}{}", "[".repeat(600), "]".repeat(600));
        assert_eq!(
            outcomes(deep.as_bytes()),
            [Outcome::Refused(Refusal::NotJson); 3]
        );

        let mut long = String::from("#tkfd1 min\n[1]");
        long.push_str(&" ".repeat(crate::hook::MAX_JUDGED_BYTES));
        assert_eq!(
            outcomes(long.as_bytes()),
            [Outcome::Refused(Refusal::TooLarge); 3]
        );
    }

    /// The hook's allowance is what it compresses, and a rendering is not compressed: one
    /// is recognised after the allowance is spent. It still takes its bytes from it, so the
    /// texts beside it are judged as they were.
    #[test]
    fn a_rendering_is_recognised_whatever_is_left_of_the_budget() {
        let compressors = compressors();
        let table = rendering(ProfileArg::Balanced, TABLE);
        let mut budget = Budget::new();
        assert!(budget.take(crate::hook::MAX_JUDGED_BYTES - table.len()));
        let mut next = |text: &str| {
            measure(
                &compressors,
                &HeuristicEstimator,
                text.as_bytes(),
                &mut budget,
            )
            .1
            .balanced
        };
        let already = Outcome::AlreadyReplaced {
            reconstructed: est(TABLE),
        };
        assert_eq!(next(&table), already);
        assert_eq!(next("[1]"), Outcome::Refused(Refusal::TooLarge));
        assert_eq!(next(&table), already);
    }

    /// A result of several texts: a rendering takes the class from a text the hook leaves
    /// alone, and gives it up to one the hook would replace. The tokens found are those of
    /// all its texts, and so are the reconstructed ones, with the JSON in place of the
    /// rendering alone.
    #[test]
    fn a_result_of_several_texts_is_already_replaced_unless_one_is_replaced() {
        let compressors = compressors();
        let table = rendering(ProfileArg::Balanced, TABLE);
        let (note, found) = ("two tables:", est(&table));
        for blocks in [
            vec![note, &table, "[1]", &table, SMALL_TABLE],
            vec![SMALL_TABLE, &table, &table, "[1]", note],
        ] {
            let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
            feed_blocks(&mut tally, &blocks);
            let row = &tally.tools["mcp__a__x"];
            let rest = est(note) + est("[1]") + est(SMALL_TABLE);
            let expected = Classes {
                already_replaced: Count {
                    results: 1,
                    before: rest + 2 * found,
                    rendering: rest + 2 * est(TABLE),
                },
                ..Classes::default()
            };
            assert_eq!(row.classes, expected);
            assert_eq!(row.before.total, rest + 2 * found);
            for profile in super::PROFILES {
                let at = row.profiles.get(profile);
                assert_eq!((at.replaced, at.after), (0, row.before));
            }
        }

        for blocks in [[table.as_str(), TABLE], [TABLE, table.as_str()]] {
            let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
            feed_blocks(&mut tally, &blocks);
            let row = &tally.tools["mcp__a__x"];
            assert_eq!(row.classes.already_replaced, Count::default());
            assert_eq!(row.profiles.balanced.replaced, 1);
            assert_eq!(row.before.total, found + est(TABLE));
            // The table's rendering for the table, and the rendering found as it is.
            assert_eq!(row.profiles.balanced.after.total, 2 * found);
        }
    }

    /// Counts calls, so a test can see a rendering counted once for two profiles.
    struct Calls(AtomicUsize);

    impl TokenEstimator for Calls {
        fn estimate(&self, text: &str) -> usize {
            self.0.fetch_add(1, Ordering::Relaxed);
            HeuristicEstimator.estimate(text)
        }

        fn tokenizer_id(&self) -> u16 {
            HeuristicEstimator.tokenizer_id()
        }
    }

    #[test]
    fn a_rendering_two_profiles_share_is_counted_once() {
        let compressors = compressors();
        let calls = Calls(AtomicUsize::new(0));
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &calls);
        feed_results(&mut tally, &[("mcp__a__x", TABLE)]);
        // The result once; `balanced` and `aggressive` render it identically, and
        // `conservative` passes it through, so its rendering once.
        assert_eq!(calls.0.load(Ordering::Relaxed), 2);
        let profiles = &tally.tools["mcp__a__x"].profiles;
        assert_eq!(profiles.balanced, profiles.aggressive);
    }

    #[test]
    fn a_server_is_the_name_between_mcp_and_the_next_double_underscore() {
        for (tool, want) in [
            ("mcp__srv__list", Some("srv")),
            ("mcp__srv__a__b", Some("srv")),
            ("mcp__srv", Some("srv")),
            ("mcp__srv_x__y", Some("srv_x")),
            ("mcp____y", Some("")),
            ("mcp__", Some("")),
            ("mcp_srv__list", None),
            ("Read", None),
            ("", None),
        ] {
            assert_eq!(server_of(tool), want, "{tool}");
            assert_eq!(hook_matches(tool), want.is_some(), "{tool}");
        }
    }

    /// No transcript reaches `refused_other` (see [`Refusal::Other`]), so a not-JSON result
    /// is moved into it by hand; and with no `mcp__` result the hook-matched column has
    /// no tokens to share, so its shares read `n/a` rather than a division by zero.
    #[test]
    fn the_class_table_names_another_refusal_and_an_empty_column() {
        let compressors = compressors();
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        feed_results(&mut tally, &[("Bash", "ab")]);
        let bash = tally.tools.get_mut("Bash").unwrap();
        assert_eq!(bash.classes.not_json.results, 1);
        bash.classes.refused_other = std::mem::take(&mut bash.classes.not_json);
        let report = Report {
            tokenizer_id: 0,
            named: ProfileArg::Balanced,
            profile: super::profile_name(ProfileArg::Balanced),
            files: 1,
            skipped: 0,
            unreadable: 0,
            top: None,
            base_price: None,
            tally,
        };
        let text = report.text().unwrap();
        let row = text
            .lines()
            .find(|line| line.starts_with("refused for another reason"))
            .unwrap_or_else(|| panic!("no row: {text}"));
        let cells: Vec<&str> = row
            .trim_start_matches("refused for another reason")
            .split_whitespace()
            .collect();
        let before = est("ab").to_string();
        assert_eq!(
            cells,
            ["1", &before, "100.00%", "-", "0", "0", "n/a", "-"],
            "{row}"
        );
    }

    /// The distribution holds the results of the two sums, for every profile: as many, and
    /// unchanged where the sums' are not replaced. A repeat in one file is in neither, a
    /// copy in another file and a failed MCP call are where the sums have them.
    #[test]
    fn the_distribution_covers_the_results_of_the_sums() {
        let compressors = compressors();
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        let refs = repeated();
        let failed = result("t4", TABLE).replacen(
            r#""type":"tool_result","#,
            r#""type":"tool_result","is_error":true,"#,
            1,
        );
        let lines = [
            assistant("r1", Some(("t1", "mcp__a__x"))),
            result("t1", TABLE),
            result("t1", TABLE), // a repeat
            assistant("r2", Some(("t2", "mcp__a__y"))),
            result("t2", &refs),
            assistant("r3", Some(("t3", "Bash"))),
            result("t3", "plain text, not JSON"),
            assistant("r4", Some(("t4", "mcp__a__x"))),
            failed,
        ];
        feed(&mut tally, &lines);
        feed(&mut tally, &lines); // a copy in another file
        for (rows, spread, results) in [
            (&tally.tools, &tally.spread, 8),
            (&tally.hooked, &tally.hooked_spread, 4),
        ] {
            let sum = sum(rows);
            assert_eq!(sum.results, results);
            for profile in super::PROFILES {
                let at = spread.spread(profile, 0);
                let replaced = sum.profiles.get(profile).replaced;
                assert_eq!((at.results, at.unchanged), (results, results - replaced));
            }
        }
        // Half of the hook's side is replaced by `balanced`: the mean of 1 and the ratio.
        #[allow(clippy::cast_precision_loss)]
        let ratio = rendering_tokens(TABLE) as f64 / est(TABLE) as f64;
        let median = tally.hooked_spread.spread(ProfileArg::Balanced, 0).median;
        assert!((median.unwrap() - f64::midpoint(ratio, 1.0)).abs() < 1e-12);
    }

    #[test]
    fn a_long_name_is_cut_in_the_tables() {
        assert_eq!(label(&"A".repeat(120)), "A".repeat(120));
        // Wide enough to panic the formatter if it set a column's width.
        let cut = label(&"A".repeat(70_000));
        assert_eq!(cut, format!("{}…", "A".repeat(120)));
        assert_eq!(server_label(&"A".repeat(70_000)), cut);
        assert_eq!(label(&"\u{1b}".repeat(70_000)).chars().count(), 121);
    }

    #[test]
    fn a_server_label_is_escaped_and_names_an_empty_server() {
        for (server, want) in [
            ("", "(empty)"),
            ("srv", "srv"),
            ("a\u{1b}[2Jb", "a\\u{1b}[2Jb"),
            ("x\ny", "x\\ny"),
            (" ", " "),
        ] {
            assert_eq!(server_label(server), want, "{server:?}");
        }
    }

    #[test]
    fn the_servers_sum_to_the_hook_matched_row() {
        let compressors = compressors();
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        feed_results(
            &mut tally,
            &[
                ("mcp__a__x", TABLE),
                ("mcp__a__y", SMALL_TABLE),
                ("mcp__b__z", "short"),
                ("mcp____q", TABLE),
                ("Bash", TABLE),
            ],
        );
        let servers = tally.servers();
        let names: Vec<(&str, u64)> = servers.iter().map(|(s, t, _)| (*s, *t)).collect();
        // Sorted by tokens before: "a" holds two tables, "" one, "b" a short text.
        assert_eq!(names, [("a", 2), ("", 1), ("b", 1)]);
        let mut by_server = Row::default();
        for (_, _, row) in &servers {
            by_server.merge(row);
        }
        assert_eq!(by_server, sum(&tally.hooked));
        assert_ne!(by_server, sum(&tally.tools), "Bash is in no server");
    }

    /// Claude Code hands a failed call to `PostToolUseFailure`, never to the hook: the
    /// result is in its tool's row and in the total, and on no part of the hook's side.
    #[test]
    fn a_failed_result_is_measured_and_not_on_the_hook_side() {
        let failed = |id: &str| {
            result(id, TABLE).replacen(
                r#""type":"tool_result","#,
                r#""type":"tool_result","is_error":true,"#,
                1,
            )
        };
        assert!(failed("t").contains(r#""is_error":true"#));
        let compressors = compressors();
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        feed(
            &mut tally,
            &[
                assistant("r1", Some(("t1", "mcp__a__x"))),
                result("t1", TABLE).replacen(
                    r#""type":"tool_result","#,
                    r#""type":"tool_result","is_error":false,"#,
                    1,
                ),
                assistant("r2", Some(("t2", "mcp__a__x"))),
                failed("t2"),
                assistant("r3", Some(("t3", "mcp__b__y"))),
                failed("t3"),
                assistant("r4", Some(("t4", "Bash"))),
                failed("t4"),
                assistant("r5", None),
            ],
        );
        assert_eq!(tally.failed_mcp, 2, "Bash is not hook-matched");
        assert_eq!(tally.tools["mcp__a__x"].results, 2);
        assert_eq!(tally.tools["mcp__b__y"].results, 1);
        let total = sum(&tally.tools);
        assert_eq!(total.results, 4);
        assert_eq!(total.profiles.balanced.replaced, 4);
        let hooked = sum(&tally.hooked);
        assert_eq!(hooked.results, 1);
        assert_eq!(hooked.before.total, est(TABLE));
        assert_eq!(hooked.profiles.balanced.replaced, 1);
        let servers: Vec<(&str, u64)> = tally.servers().iter().map(|(s, t, _)| (*s, *t)).collect();
        assert_eq!(servers, [("a", 1)], "every call of b failed");
    }

    #[test]
    fn usage_without_a_cache_creation_object_reads_the_flat_field_as_five_minute() {
        let flat = tokfold_mcp::json::parse(
            r#"{"input_tokens":3,"cache_creation_input_tokens":7,"cache_creation":{}}"#,
        )
        .unwrap();
        let usage = Usage::from_value(&flat);
        assert_eq!((usage.write_5m, usage.write_1h, usage.input), (7, 0, 3));
        let w = usage.write_multiplier(&MULTIPLIERS).unwrap();
        assert!((w - 11.75 / 10.0).abs() < 1e-12, "(3 + 7 x 1.25) / 10");
        assert!(Usage::default().write_multiplier(&MULTIPLIERS).is_none());
    }

    #[test]
    fn truthiness_matches_the_analysis() {
        for (text, want) in [
            ("null", false),
            ("false", false),
            ("0", false),
            ("\"\"", false),
            ("[]", false),
            ("{}", false),
            ("true", true),
            ("1", true),
            ("\"x\"", true),
            ("{\"a\":1}", true),
        ] {
            let value = tokfold_mcp::json::parse(text).unwrap();
            assert_eq!(truthy(Some(&value)), want, "{text}");
        }
        assert!(!truthy(None));
    }

    #[test]
    fn a_row_without_tokens_has_ratio_one() {
        for profile in super::PROFILES {
            assert!((Row::default().ratio(profile) - 1.0).abs() < f64::EPSILON);
        }
    }
}
