//! `tokfold hook` — a Claude Code `PostToolUse` hook that hands the model the
//! rendering of a tool's result instead of the result itself.
//!
//! Claude Code runs a hook command with one JSON object on standard input. For a
//! `PostToolUse` event that object carries the tool's result in `tool_response`, and
//! a hook that prints
//! `{"hookSpecificOutput":{"hookEventName":"PostToolUse","updatedToolOutput":…}}`
//! on standard output replaces what the model sees with that value. This module
//! decides what, if anything, to print.
//!
//! # The policy
//!
//! A hook sits between every tool result it matches and the model, so the one rule
//! above all others is that it never costs the call anything: every path below that
//! does not end in a replacement prints nothing and exits `0`, and Claude Code then
//! shows the model the original result. The call itself is not what is at stake.
//! Claude Code runs a `PostToolUse` hook after the tool, and its hooks reference (read
//! 2026-12-22) says the event cannot block — "the tool already ran" — and that the
//! standard error of a hook that exits `2` is shown to the model. What a failing hook
//! costs is that: its own failure reported beside a result that was fine. Both were
//! seen in a real session of Claude Code 2.1.355 on 2026-12-23. Nothing in this module exits non-zero;
//! a hook run can still exit `2`, outside it, when clap refuses the command line,
//! before the event is read. A replacement is printed only when `--dry-run` was not given
//! (*The dry run* below) and all of these hold:
//!
//! * standard input is UTF-8 and parses as one JSON object;
//! * `hook_event_name`, when present, is `PostToolUse` — any other event would be
//!   handed a `hookSpecificOutput` it does not define;
//! * `tool_response` holds **at least one non-empty text**: it is a string, or an array
//!   with a `{"type":"text","text":…}` block in it. Those are the two forms an MCP
//!   tool's result arrives in (measured in real sessions of Claude Code 2.1.355,
//!   2026-12-23): an array of content blocks, or, when the server
//!   returned `structuredContent`, that value's JSON text as a string. A built-in tool's
//!   result arrives as an object with a tool-specific shape — Bash's is
//!   `{stdout, stderr, interrupted, isImage}` — and Claude Code ignores a replacement
//!   that does not match that shape, so an object is left alone;
//! * for at least one of those texts, the engine accepts it and an encoder other than
//!   passthrough wins. A passthrough rendering is the text itself, so printing it would
//!   change nothing and cost a replacement;
//! * that rendering is cheaper than the text it replaces, by the measure
//!   `--tokenizer` names ([`Price`]): with `heuristic`, the default, it is shorter in
//!   bytes; with `cl100k` or `o200k` it has strictly fewer tokens in that exact
//!   tokenizer. Bytes and tokens disagree often enough to matter (measured in the
//!   CLI README, *Using it as a Claude Code hook*). The engine's own choice of encoder
//!   is not affected — the do-no-harm gate prices with the heuristic whichever
//!   tokenizer is named — so `--tokenizer` decides only whether the rendering the
//!   engine produced is printed. The token rule replaces the byte rule rather than
//!   adding to it, so it could also print a rendering longer in bytes that has fewer
//!   tokens; no real input doing so was found (2 660 tried on 2026-11-14: 480
//!   synthetic arrays and the 2 180 results of the CLI README's corpus), so that branch
//!   is pinned only with a stand-in tokenizer in the unit tests.
//!
//! # Several blocks
//!
//! Each text block is judged on its own text, as if it were the whole result, and only
//! the ones that win are replaced. The reply is the array Claude Code sent with those
//! `text` fields changed: every other block (an image, a resource, a text that did not
//! win) and every other field is written back with the value it had, in its place. The
//! texts are not joined: a rendering stands for one JSON document, two documents joined
//! are not one, and the block boundaries are the server's. Nor is there a rule for the
//! result as a whole: the measure is a sum over the blocks, so a reply in which every
//! changed block is cheaper is cheaper, and one block that is not cannot hold back
//! another that is.
//!
//! The engine is handed at most [`MAX_JUDGED_BYTES`] of text per event, the size it
//! accepts in one text, so a result split into many blocks cannot ask for more work
//! than one block could. Blocks are taken in order; one that no longer fits is left
//! alone as `rejected`, and a later, smaller one may still fit. One artifact is alive at
//! a time, and the reply is built by changing the parsed event, so an image is not
//! copied before the reply is written out.
//!
//! The blocks are Claude Code's, not quite the server's (same version and day). A text
//! block arrives as sent. An image arrives as `{type, source}` with a text block after it
//! that names the file it was saved to. An embedded text resource and a resource link
//! arrive as text blocks that open with `[Resource from …]` and `[Resource link: …]`, so
//! the engine refuses them as not JSON and they stand, even when the resource is JSON.
//! That is kept: a resource is a document the model may go on to edit or quote, and
//! finding the JSON would mean parsing a line whose format is Claude Code's to change.
//!
//! An exact tokenizer is loaded only once a non-passthrough rendering exists to be
//! priced, and a hook that cannot load one — a build without the `tiktoken` feature,
//! or tables that fail to build — leaves the result alone like every other refusal.
//! `--print-config` is where a build that lacks the tokenizer says so (exit `2`):
//! it is a setup step a person types, so failing there costs no tool call.
//!
//! [`decide`] is that policy as a pure function, so the unit tests below reach every
//! branch without a process; `tests/cli.rs` drives the binary end to end.
//!
//! # The log
//!
//! With `--log PATH` a run also appends one line of JSON to `PATH` saying what it did
//! ([`Record`]): the tool's name, an outcome code, and the sizes and counts behind it.
//! No result, rendering or other text from the event is written but the tool name.
//! A result of several texts is still one line: see [`Record`] for what it sums.
//! The log obeys the policy above: it is written after the reply, every failure to
//! write it is silent, and it never changes the reply or the exit code. A path that is
//! not a regular file once it is resolved — a FIFO, a device, a directory, or
//! `/dev/stdout` while standard output is a pipe, as it always is under Claude Code —
//! is skipped rather than opened, so that a reader-less FIFO cannot hang the hook and
//! a log line cannot land in the reply Claude Code reads. The type is checked on the
//! path before the open and on the opened file after it; a FIFO swapped in between
//! the two blocks the open. That window is the same one `bench` documents, and it is
//! not closed. The log is never compared with the hook's own streams, so a hook run by
//! hand can reach them: with standard output redirected to a regular file,
//! `--log /dev/stdout` resolves to that file and the line follows the reply there
//! (measured on macOS, 2026-12-19), and `--log ev.json < ev.json` appends the line to
//! the event file it read.
//!
//! # The dry run
//!
//! With `--dry-run` the run decides exactly as it would without the flag, writes no reply
//! whatever it decided, and logs the decision: where a run without the flag would have
//! gone on to write a reply, the outcome is `would_replace`, with the encoder and the
//! numbers of that replacement. Every other outcome is logged as it is without the flag,
//! and `write_failed` cannot occur, because nothing is written. The model sees every
//! original result, so a dry run measures live sessions without changing them. The flag
//! requires `--log` — clap refuses it alone, exit `2` — because the log is all a dry run
//! leaves behind. That checks the flag and not the file: a log that cannot be written is
//! skipped without a word here too, and then nobody learns what the run decided.

use std::cmp::Ordering;
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;

use tokfold_core::{Compressor, Config, EncoderId, Profile, TokenEstimator};
use tokfold_mcp::json::{self, Object, Value};

/// The only hook event whose output this module knows how to shape.
pub const EVENT: &str = "PostToolUse";

/// The matcher `--print-config` prints when `--matcher` is not given: every MCP tool.
pub const DEFAULT_MATCHER: &str = "mcp__.*";

/// The most bytes of text one event's blocks may hand the engine together: the engine's
/// own limit for one input (a unit test holds the two together), so a single text meets
/// no limit it did not meet before.
pub const MAX_JUDGED_BYTES: usize = 16 * 1024 * 1024;

/// What is left of [`MAX_JUDGED_BYTES`] for one result. `bench` spends the same budget,
/// so that it counts the replacements the hook would make.
pub struct Budget(usize);

impl Budget {
    /// The whole allowance.
    pub const fn new() -> Self {
        Self(MAX_JUDGED_BYTES)
    }

    /// Spend `bytes`, or spend nothing and return `false` when they do not fit.
    pub fn take(&mut self, bytes: usize) -> bool {
        match self.0.checked_sub(bytes) {
            Some(left) => {
                self.0 = left;
                true
            }
            None => false,
        }
    }
}

/// What the log and `bench` call [`Winner::Mixed`] where an encoder's name goes.
pub const MIXED: &str = "mixed";

/// The encoder behind a result's renderings: the one that won all of them, or `Mixed`
/// when different texts of one result were won by different encoders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Winner<E> {
    One(E),
    Mixed,
}

impl<E: Copy + PartialEq> Winner<E> {
    /// The winner of two sets of texts taken together.
    pub fn join(self, other: Self) -> Self {
        if self == other { self } else { Self::Mixed }
    }
}

/// The `settings.json` fragment `tokfold hook --print-config` prints, installing
/// `command` (`tokfold hook` followed by any flag the caller gave a value other than
/// its default) for the tools `matcher` selects. Both are written as JSON strings, so
/// any text survives the snippet; neither is checked.
///
/// The matcher is a regular expression over the tool name, and [`DEFAULT_MATCHER`]
/// selects every MCP tool and nothing else: Claude Code names MCP tools
/// `mcp__<server>__<tool>`, and a matcher of letters, digits, `_` and `|` alone is
/// compared exactly rather than as a pattern, so `mcp__` by itself would match no
/// tool. Narrow it to one server with `mcp__<server>__.*`, which is what `--matcher`
/// is for: one snippet per server, each with its own `--profile`.
pub fn settings_snippet(command: &str, matcher: &str) -> String {
    let command = Value::string(command);
    let matcher = Value::string(matcher);
    format!(
        r#"{{
  "hooks": {{
    "PostToolUse": [
      {{
        "matcher": {matcher},
        "hooks": [
          {{
            "type": "command",
            "command": {command}
          }}
        ]
      }}
    ]
  }}
}}
"#
    )
}

/// What a rendering must be cheaper in before it replaces the tool's result.
pub enum Price {
    /// Fewer bytes than the original: `--tokenizer heuristic`, the default.
    Bytes,
    /// Strictly fewer tokens than the original in the tokenizer `load` returns:
    /// `--tokenizer cl100k|o200k`. `load` runs only when there is a rendering to
    /// price, and at most once; `None` from it leaves the result alone.
    Tokens(Loader),
}

/// Loads an exact tokenizer, or returns `None` when it cannot.
type Loader = Box<dyn FnOnce() -> Option<Box<dyn TokenEstimator>>>;

/// What one hook run did: the line `--log` appends.
///
/// `outcome` is one of `replaced` (the reply was written), `write_failed` (a
/// replacement was decided and writing the reply returned an error — a reader that had
/// gone, a standard output not open for writing — so Claude Code got no reply, or a
/// truncated one; [`run`] sets it, [`decide`] never does), `would_replace` (a
/// replacement was decided and `--dry-run` withheld the reply, so whether the write would
/// have succeeded is not known; [`run`] sets this one too), `not_cheaper` (an encoder
/// won, the rendering was not cheaper by the `--tokenizer` measure), `passthrough` (no
/// encoder won), `rejected` (the engine refused the text, or it did not fit in what was
/// left of [`MAX_JUDGED_BYTES`]), `no_tokenizer` (an exact
/// tokenizer was needed and could not be loaded), `not_a_string` (`tool_response` is
/// missing, or holds no non-empty text: it is neither a string nor an array with a text
/// block — every built-in tool, and an MCP result of images only), `other_event`,
/// `unreadable` (standard input is not UTF-8 JSON, or could not be read) and `panicked`.
/// The numbers are present only where the run measured them: the bytes before for every
/// text, a `rejected` one included, the bytes after and the engine's estimates once the
/// engine accepted the text, the exact counts only where an exact tokenizer priced a
/// rendering.
///
/// Every text gets one of the outcomes `replaced`, `no_tokenizer`, `not_cheaper`,
/// `passthrough` or `rejected`. The record of several texts takes the first of these, in
/// that order, that any of them got; `outcome_texts` says how many got it, `texts` how
/// many there were, and every number is the sum over those `outcome_texts`. So the
/// difference of two numbers of a `replaced` line is what the reply saved, and of a
/// `would_replace` line what the withheld reply would have saved, whether the
/// result held one text or ten, and no number has to be guessed for a text the engine
/// refused. For one text both counts are `1` and the rest is that text's own record.
/// `encoder` is the encoder that won all of the summed texts, or `mixed`.
///
/// `replaced` says that the write returned no error, not that the model saw the
/// rendering: what Claude Code does with a reply is not visible from here. And only a
/// write that *returns* an error is `write_failed`. On Unix the reply goes through a
/// duplicate of descriptor 1, which reports a read-only standard output; elsewhere it
/// goes through `io::stdout()`, and a failure that handle reports as a success is
/// logged `replaced`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Record {
    tool: Option<String>,
    outcome: &'static str,
    encoder: Option<Winner<EncoderId>>,
    bytes_before: Option<usize>,
    bytes_after: Option<usize>,
    est_tokens_before: Option<usize>,
    est_tokens_after: Option<usize>,
    real_tokens_before: Option<usize>,
    real_tokens_after: Option<usize>,
    texts: Option<usize>,
    outcome_texts: Option<usize>,
}

/// The sum of two counts of texts with the same outcome, which are both measured or
/// both not.
fn plus(a: Option<usize>, b: Option<usize>) -> Option<usize> {
    Some(a?.saturating_add(b?))
}

impl Record {
    /// A record that carries no numbers: the run stopped before the engine measured.
    fn only(tool: Option<String>, outcome: &'static str) -> Self {
        Self {
            tool,
            outcome,
            ..Self::default()
        }
    }

    /// The record of one text, before anything about it is measured.
    fn text(outcome: &'static str, bytes: usize) -> Self {
        Self {
            outcome,
            bytes_before: Some(bytes),
            texts: Some(1),
            outcome_texts: Some(1),
            ..Self::default()
        }
    }

    /// Where a text's outcome stands among the others: a result takes the highest.
    fn rank(&self) -> u8 {
        match self.outcome {
            "replaced" => 5,
            "no_tokenizer" => 4,
            "not_cheaper" => 3,
            "passthrough" => 2,
            "rejected" => 1,
            _ => 0,
        }
    }

    /// Take in the record of one more text, `one`, keeping the tool's name.
    fn absorb(&mut self, one: &Self) {
        let texts = Some(self.texts.unwrap_or(0).saturating_add(1));
        match one.rank().cmp(&self.rank()) {
            Ordering::Less => {}
            Ordering::Greater => {
                let tool = self.tool.take();
                *self = Self {
                    tool,
                    ..one.clone()
                };
            }
            Ordering::Equal => {
                self.encoder = self.encoder.zip(one.encoder).map(|(a, b)| a.join(b));
                self.bytes_before = plus(self.bytes_before, one.bytes_before);
                self.bytes_after = plus(self.bytes_after, one.bytes_after);
                self.est_tokens_before = plus(self.est_tokens_before, one.est_tokens_before);
                self.est_tokens_after = plus(self.est_tokens_after, one.est_tokens_after);
                self.real_tokens_before = plus(self.real_tokens_before, one.real_tokens_before);
                self.real_tokens_after = plus(self.real_tokens_after, one.real_tokens_after);
                self.outcome_texts = plus(self.outcome_texts, one.outcome_texts);
            }
        }
        self.texts = texts;
    }

    /// The record as one line of JSON, newline included. Keys are always present, in
    /// this order; a number the run did not measure is `null`.
    pub fn to_line(&self) -> String {
        let count = |n: Option<usize>| {
            n.map_or(Value::Null, |n| {
                Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
            })
        };
        let object = Object::new()
            .set(
                "tool",
                self.tool.as_deref().map_or(Value::Null, Value::string),
            )
            .set("outcome", Value::string(self.outcome))
            .set(
                "encoder",
                self.encoder.map_or(Value::Null, |e| {
                    Value::string(match e {
                        Winner::One(e) => tokfold_mcp::tools::encoder_name(e),
                        Winner::Mixed => MIXED,
                    })
                }),
            )
            .set("bytesBefore", count(self.bytes_before))
            .set("bytesAfter", count(self.bytes_after))
            .set("estTokensBefore", count(self.est_tokens_before))
            .set("estTokensAfter", count(self.est_tokens_after))
            .set("realTokensBefore", count(self.real_tokens_before))
            .set("realTokensAfter", count(self.real_tokens_after))
            .set("texts", count(self.texts))
            .set("outcomeTexts", count(self.outcome_texts))
            .build();
        format!("{object}\n")
    }
}

/// The value of `key` in `object`, taken out of it.
fn take_field(object: Value, key: &str) -> Option<Value> {
    let Value::Object(fields) = object else {
        return None;
    };
    fields.into_iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// The non-empty texts a `tool_response` holds, in order: the string itself, or the
/// `text` of each text block of an array. Empty for every other shape.
fn texts_of(response: &mut Value) -> Vec<&mut String> {
    let mut texts = match response {
        Value::Str(text) => vec![text],
        Value::Array(blocks) => blocks.iter_mut().filter_map(block_text).collect(),
        _ => Vec::new(),
    };
    texts.retain(|text| !text.is_empty());
    texts
}

/// The `text` of one content block, when it is a text block.
fn block_text(block: &mut Value) -> Option<&mut String> {
    if block.get("type").and_then(Value::as_str) != Some("text") {
        return None;
    }
    let Value::Object(fields) = block else {
        return None;
    };
    fields.iter_mut().find_map(|(key, value)| match value {
        Value::Str(text) if key == "text" => Some(text),
        _ => None,
    })
}

/// A [`Price`] in use: the tokenizer is loaded by the first rendering that needs it, and
/// neither a loaded one nor a failure to load is tried again for the next text.
struct Pricer {
    /// Whether an exact tokenizer decides rather than the length in bytes.
    exact: bool,
    load: Option<Loader>,
    counter: Option<Box<dyn TokenEstimator>>,
}

impl Pricer {
    fn new(price: Price) -> Self {
        let load = match price {
            Price::Bytes => None,
            Price::Tokens(load) => Some(load),
        };
        Self {
            exact: load.is_some(),
            load,
            counter: None,
        }
    }

    /// Whether `rendering` is cheaper than `original`, with the exact counts written to
    /// `record`; `None` when the exact tokenizer cannot be loaded.
    fn cheaper(&mut self, original: &str, rendering: &str, record: &mut Record) -> Option<bool> {
        if !self.exact {
            return Some(rendering.len() < original.len());
        }
        if let Some(load) = self.load.take() {
            self.counter = load();
        }
        let counter = self.counter.as_ref()?;
        let before = counter.estimate(original);
        let after = counter.estimate(rendering);
        record.real_tokens_before = Some(before);
        record.real_tokens_after = Some(after);
        Some(after < before)
    }
}

/// Judge one text on its own: its record, and the rendering when it is to be replaced.
fn judge(
    compressor: &Compressor,
    original: &str,
    budget: &mut Budget,
    pricer: &mut Pricer,
) -> (Record, Option<String>) {
    let mut record = Record::text("rejected", original.len());
    if !budget.take(original.len()) {
        return (record, None);
    }
    let Ok(artifact) = compressor.compress(original.as_bytes()) else {
        return (record, None);
    };
    let stats = &artifact.stats;
    record.outcome = "passthrough";
    record.bytes_before = Some(stats.bytes_before);
    record.bytes_after = Some(stats.bytes_after);
    record.est_tokens_before = Some(stats.est_tokens_before);
    record.est_tokens_after = Some(stats.est_tokens_after);
    if stats.encoder == EncoderId::PASSTHROUGH {
        return (record, None);
    }
    record.encoder = Some(Winner::One(stats.encoder));
    match pricer.cheaper(original, &artifact.rendering, &mut record) {
        None => record.outcome = "no_tokenizer",
        Some(false) => record.outcome = "not_cheaper",
        Some(true) => {
            record.outcome = "replaced";
            return (record, Some(artifact.rendering));
        }
    }
    (record, None)
}

/// Apply the hook policy to the bytes Claude Code wrote on standard input.
///
/// Returns the line to print — the hook output object followed by a newline — or
/// `None` when the original result should stand, together with the [`Record`] of
/// what it decided. It never fails: every reason to leave the result alone is a
/// `None`, an exact tokenizer that cannot be loaded among them.
pub fn decide(stdin: &[u8], profile: Profile, price: Price) -> (Option<String>, Record) {
    let Some(event) = std::str::from_utf8(stdin)
        .ok()
        .and_then(|text| json::parse(text).ok())
    else {
        return (None, Record::only(None, "unreadable"));
    };
    let tool = event
        .get("tool_name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if event
        .get("hook_event_name")
        .is_some_and(|name| name.as_str() != Some(EVENT))
    {
        return (None, Record::only(tool, "other_event"));
    }
    let mut record = Record::only(tool, "not_a_string");
    let Some(mut response) = take_field(event, "tool_response") else {
        return (None, record);
    };
    let compressor = Compressor::new(Config::builder().profile(profile).build());
    let mut budget = Budget::new();
    let mut pricer = Pricer::new(price);
    let mut replaced = false;
    for text in texts_of(&mut response) {
        let (one, rendering) = judge(&compressor, text, &mut budget, &mut pricer);
        record.absorb(&one);
        if let Some(rendering) = rendering {
            *text = rendering;
            replaced = true;
        }
    }
    if !replaced {
        return (None, record);
    }
    let output = Object::new()
        .set(
            "hookSpecificOutput",
            Object::new()
                .set("hookEventName", Value::string(EVENT))
                .set("updatedToolOutput", response)
                .build(),
        )
        .build();
    (Some(format!("{output}\n")), record)
}

/// Carry out what [`decide`] returned and settle the outcome that depends on it. The
/// reply, if there is one, goes to `write`, which says whether it went out; with
/// `dry_run`, `write` is never called and the record says `would_replace` instead.
fn deliver(
    reply: Option<String>,
    mut record: Record,
    dry_run: bool,
    write: impl FnOnce(&[u8]) -> bool,
) -> Record {
    if let Some(line) = reply {
        if dry_run {
            record.outcome = "would_replace";
        } else if !write(line.as_bytes()) {
            record.outcome = "write_failed";
        }
    }
    record
}

/// Run the hook: read standard input, apply [`decide`], print what it returns — or, with
/// `dry_run`, print nothing.
///
/// Nothing here can fail the process. A read error, a panic anywhere in the engine
/// or the tokenizer (none is known — the bulkhead is there because a hook that ends in
/// a panic's exit `101` is the failure this subcommand exists to rule out) and a failed
/// write all end in the same place as "nothing to replace": exit `0`. A write that
/// fails part-way can leave a truncated object on standard output. Claude Code's hooks
/// reference says standard output counts as hook output only when it is one whole JSON
/// object, which a truncated one is not; that the model is then shown the original
/// result was not measured here.
///
/// With `log`, the run's [`Record`] is appended there after the reply has been
/// written — a panic is recorded as `panicked`, a read error as `unreadable`, a reply
/// whose write returned an error as `write_failed` with the numbers of the replacement
/// it decided, a reply `dry_run` withheld as `would_replace` with the same numbers — and
/// a log that cannot be written is skipped without a word.
pub fn run(profile: Profile, price: Price, log: Option<&Path>, dry_run: bool) {
    let mut stdin = Vec::new();
    if io::stdin().lock().read_to_end(&mut stdin).is_err() {
        if let Some(path) = log {
            append_log(path, &Record::only(None, "unreadable"));
        }
        return;
    }
    let decided = panic::catch_unwind(AssertUnwindSafe(|| decide(&stdin, profile, price)));
    let record = match decided {
        Ok((reply, record)) => deliver(reply, record, dry_run, |line| {
            crate::try_write_stdout(line).is_ok()
        }),
        Err(_) => Record::only(None, "panicked"),
    };
    if let Some(path) = log {
        append_log(path, &record);
    }
}

/// Append `record` to the log at `path`, or do nothing: see "The log" in the module
/// docs. Created with mode `0600` on Unix when it does not exist — the mode asked for,
/// which the umask can only narrow; an existing file's
/// mode is left alone. A symbolic link is followed, as for `--archive`.
fn append_log(path: &Path, record: &Record) {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        _ => return,
    }
    let mut options = fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let Ok(mut file) = options.open(path) else {
        return;
    };
    if file.metadata().is_ok_and(|meta| meta.is_file()) {
        let _ = file.write_all(record.to_line().as_bytes());
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{
        Budget, DEFAULT_MATCHER, EVENT, MAX_JUDGED_BYTES, Price, Pricer, Record, Winner, decide,
        deliver, judge, settings_snippet,
    };
    use std::cell::Cell;
    use std::rc::Rc;
    use tokfold_core::{CompressError, Compressor, Config, EncoderId, Profile, TokenEstimator};
    use tokfold_mcp::json::{self, Object, Value};

    /// The reply [`decide`] gives, without its record.
    fn respond(stdin: &[u8], profile: Profile, price: Price) -> Option<String> {
        decide(stdin, profile, price).0
    }

    /// A homogeneous array a table encoder wins on: E5's grid, which also hoists the
    /// constant `active` column into its header.
    const TABLE: &str = r#"[{"id":0,"name":"item0","active":true},{"id":1,"name":"item1","active":true},{"id":2,"name":"item2","active":true},{"id":3,"name":"item3","active":true}]"#;

    /// Build the stdin object Claude Code sends, with `tool_response` set to `response`.
    fn event(response: Value) -> String {
        Object::new()
            .set("session_id", Value::string("s"))
            .set("hook_event_name", Value::string(EVENT))
            .set("tool_name", Value::string("mcp__demo__query"))
            .set("tool_input", Object::new().build())
            .set("tool_response", response)
            .set("tool_use_id", Value::string("toolu_1"))
            .build()
            .to_string()
    }

    fn updated_output(line: &str) -> String {
        assert!(line.ends_with('\n'), "the reply is one line: {line:?}");
        let reply = json::parse(line.trim_end_matches('\n')).expect("the reply is JSON");
        let inner = reply.get("hookSpecificOutput").expect("hookSpecificOutput");
        assert_eq!(
            inner.get("hookEventName").and_then(Value::as_str),
            Some(EVENT)
        );
        inner
            .get("updatedToolOutput")
            .and_then(Value::as_str)
            .expect("updatedToolOutput is a string")
            .to_owned()
    }

    #[test]
    fn a_compressible_string_result_is_replaced_by_its_rendering() {
        let line = respond(
            event(Value::string(TABLE)).as_bytes(),
            Profile::Balanced,
            Price::Bytes,
        )
        .expect("a table win is replaced");
        let expected = Compressor::new(Config::default())
            .compress(TABLE.as_bytes())
            .unwrap()
            .rendering;
        assert!(expected.starts_with("#tkfd1 grid\n"), "{expected}");
        assert_eq!(updated_output(&line), expected);
    }

    /// The shape Claude Code 2.1.355 sends for an MCP result without
    /// `structuredContent`: the reply is the same one block, its other fields kept.
    #[test]
    fn a_single_text_block_is_replaced_in_the_shape_it_arrived_in() {
        let block = |text: &str| {
            Object::new()
                .set("type", Value::string("text"))
                .set("text", Value::string(text))
        };
        let expected = Compressor::new(Config::default())
            .compress(TABLE.as_bytes())
            .unwrap()
            .rendering;
        let meta = Object::new().set("k", Value::Int(1)).build();
        for (sent, wanted) in [
            (block(TABLE).build(), block(&expected).build()),
            (
                Object::new()
                    .set("type", Value::string("text"))
                    .set("_meta", meta.clone())
                    .set("text", Value::string(TABLE))
                    .build(),
                Object::new()
                    .set("type", Value::string("text"))
                    .set("_meta", meta)
                    .set("text", Value::string(&expected))
                    .build(),
            ),
        ] {
            let stdin = event(Value::Array(vec![sent]));
            let (line, record) = decide(stdin.as_bytes(), Profile::Balanced, Price::Bytes);
            assert_eq!(record.outcome, "replaced");
            assert_eq!(record.bytes_before, Some(TABLE.len()));
            let reply = json::parse(line.unwrap().trim_end()).unwrap();
            let updated = reply
                .get("hookSpecificOutput")
                .and_then(|h| h.get("updatedToolOutput"));
            assert_eq!(updated, Some(&Value::Array(vec![wanted])));
        }
    }

    /// A block that is not text and a text block without text are left alone; one text
    /// block is judged on its text like a string.
    #[test]
    fn arrays_without_a_winning_text_are_left_alone() {
        let block = |kind: &str, text: &str| {
            Object::new()
                .set("type", Value::string(kind))
                .set("text", Value::string(text))
                .build()
        };
        let bare = Object::new().set("type", Value::string("text")).build();
        for (blocks, outcome) in [
            (vec![], "not_a_string"),
            (vec![block("text", "")], "not_a_string"),
            (vec![bare], "not_a_string"),
            (vec![block("image", TABLE)], "not_a_string"),
            (vec![Value::string(TABLE)], "not_a_string"),
            (vec![block("text", "plain text, not JSON")], "rejected"),
            (vec![block("text", "{\"a\":1}")], "passthrough"),
        ] {
            let stdin = event(Value::Array(blocks));
            let (line, record) = decide(stdin.as_bytes(), Profile::Balanced, Price::Bytes);
            assert_eq!(line, None, "{stdin}");
            assert_eq!(record.outcome, outcome, "{stdin}");
        }
    }

    /// A text block, with a field of its own after the text.
    fn text_block(text: &str) -> Value {
        Object::new()
            .set("type", Value::string("text"))
            .set("text", Value::string(text))
            .set("annotations", Object::new().build())
            .build()
    }

    fn rendering_of(text: &str) -> String {
        Compressor::new(Config::default())
            .compress(text.as_bytes())
            .unwrap()
            .rendering
    }

    /// The blocks a run hands back, and its record.
    fn blocks_after(blocks: &[Value], price: Price) -> (Option<Vec<Value>>, Record) {
        let stdin = event(Value::Array(blocks.to_vec()));
        let (line, record) = decide(stdin.as_bytes(), Profile::Balanced, price);
        let blocks = line.map(|line| {
            json::parse(line.trim_end())
                .unwrap()
                .get("hookSpecificOutput")
                .and_then(|h| h.get("updatedToolOutput"))
                .and_then(Value::as_array)
                .unwrap()
                .to_vec()
        });
        (blocks, record)
    }

    /// An indented object only minify wins on.
    const INDENTED: &str = "{\n    \"alpha\": 1,\n    \"beta\": [\n        1,\n        2,\n        3\n    ],\n    \"gamma\": \"some words here\"\n}";

    /// Every winner is replaced where it stood; the image, the resource, the prose, the
    /// empty text and the texts without a cheaper rendering come back equal, in order.
    #[test]
    fn each_winning_block_is_replaced_in_place_and_the_rest_is_untouched() {
        let image = Object::new()
            .set("type", Value::string("image"))
            .set("data", Value::string("iVBORw0KGgo="))
            .set("mimeType", Value::string("image/png"))
            .build();
        // Text inside another kind of block is not a text block.
        let resource = Object::new()
            .set("type", Value::string("resource"))
            .set("text", Value::string(TABLE))
            .set(
                "resource",
                Object::new().set("text", Value::string(TABLE)).build(),
            )
            .build();
        let sent = [
            text_block("Found 4 rows:"),
            text_block(TABLE),
            image,
            text_block(""),
            text_block(INDENTED),
            resource,
            text_block("{\"a\":1}"),
            text_block(LONGER_IN_BYTES),
        ];
        let mut wanted = sent.to_vec();
        *wanted.get_mut(1).unwrap() = text_block(&rendering_of(TABLE));
        *wanted.get_mut(4).unwrap() = text_block(&rendering_of(INDENTED));
        let (got, record) = blocks_after(&sent, Price::Bytes);
        assert_eq!(got, Some(wanted));
        assert_eq!(
            (record.outcome, record.texts, record.outcome_texts),
            ("replaced", Some(5), Some(2))
        );
        assert_eq!(record.encoder, Some(Winner::Mixed));
        // The numbers are the two replaced texts' own, and nothing else's.
        assert_eq!(record.bytes_before, Some(TABLE.len() + INDENTED.len()));
        assert_eq!(
            record.bytes_after,
            Some(rendering_of(TABLE).len() + rendering_of(INDENTED).len())
        );
        assert!(record.to_line().contains("\"encoder\":\"mixed\""));
        assert_eq!(record.to_line().matches('\n').count(), 1);
    }

    /// Two JSON documents joined are not one: each is judged alone, and one encoder that
    /// won both is named.
    #[test]
    fn two_tables_are_two_replacements() {
        let one = blocks_after(&[text_block(TABLE)], Price::Bytes).1;
        let (got, two) = blocks_after(&[text_block(TABLE), text_block(TABLE)], Price::Bytes);
        let block = text_block(&rendering_of(TABLE));
        assert_eq!(got, Some(vec![block.clone(), block]));
        assert_eq!(two.encoder, one.encoder);
        assert_eq!(two.bytes_before, one.bytes_before.map(|n| n * 2));
        assert_eq!(two.est_tokens_after, one.est_tokens_after.map(|n| n * 2));
        assert_eq!((two.texts, two.outcome_texts), (Some(2), Some(2)));
    }

    /// With no winner the record takes the outcome that got furthest, whatever the order,
    /// and sums only the texts that share it.
    #[test]
    fn a_result_without_a_winner_records_the_outcome_that_got_furthest() {
        for (texts, outcome, count, before) in [
            (vec!["prose", "more prose"], "rejected", 2, 15),
            (vec!["prose", "{\"a\":1}"], "passthrough", 1, 7),
            (
                vec!["{\"a\":1}", "prose", "{\"b\":2}"],
                "passthrough",
                2,
                14,
            ),
            (
                vec![LONGER_IN_BYTES, "{\"a\":1}", "prose"],
                "not_cheaper",
                1,
                LONGER_IN_BYTES.len(),
            ),
        ] {
            let blocks: Vec<Value> = texts.iter().map(|text| text_block(text)).collect();
            let (got, record) = blocks_after(&blocks, Price::Bytes);
            assert_eq!(got, None, "{texts:?}");
            assert_eq!(record.outcome, outcome, "{texts:?}");
            assert_eq!(record.texts, Some(texts.len()), "{texts:?}");
            assert_eq!(record.outcome_texts, Some(count), "{texts:?}");
            assert_eq!(record.bytes_before, Some(before), "{texts:?}");
        }
    }

    /// The exact tokenizer is loaded once for all blocks, and a failure to load it is not
    /// tried again and never falls back to the byte rule.
    #[test]
    fn the_tokenizer_is_loaded_once_for_all_blocks() {
        let blocks = [text_block(TABLE), text_block("prose"), text_block(TABLE)];
        let (price, calls) = priced(9, 10);
        let (got, record) = blocks_after(&blocks, price);
        assert!(got.is_some());
        assert_eq!(calls.get(), 1);
        assert_eq!(
            (record.real_tokens_before, record.real_tokens_after),
            (Some(20), Some(18))
        );

        let calls = Rc::new(Cell::new(0));
        let seen = Rc::clone(&calls);
        let price = Price::Tokens(Box::new(move || {
            seen.set(seen.get() + 1);
            None
        }));
        let (got, record) = blocks_after(&blocks, price);
        assert_eq!(got, None);
        assert_eq!(calls.get(), 1);
        assert_eq!(
            (record.outcome, record.texts, record.outcome_texts),
            ("no_tokenizer", Some(3), Some(2))
        );
    }

    /// The event's allowance is the engine's own limit for one text.
    #[test]
    fn the_budget_is_the_engine_limit() {
        let over = vec![b' '; MAX_JUDGED_BYTES + 1];
        let refused = Compressor::new(Config::default()).compress(&over);
        assert!(
            matches!(refused, Err(CompressError::InputTooLarge { limit, .. }) if limit == MAX_JUDGED_BYTES)
        );
        let mut budget = Budget::new();
        assert!(!budget.take(MAX_JUDGED_BYTES + 1));
        assert!(budget.take(MAX_JUDGED_BYTES), "a refusal spends nothing");
        assert!(!budget.take(1));
    }

    /// A text that does not fit in what is left is `rejected` with its size; a smaller
    /// one after it is still judged.
    #[test]
    fn a_text_over_the_remaining_budget_is_left_alone() {
        let compressor = Compressor::new(Config::default());
        let mut budget = Budget::new();
        assert!(budget.take(MAX_JUDGED_BYTES - TABLE.len()));
        let mut pricer = Pricer::new(Price::Bytes);
        let longer = format!("{TABLE} ");
        let (record, rendering) = judge(&compressor, &longer, &mut budget, &mut pricer);
        assert_eq!(rendering, None);
        assert_eq!(record, Record::text("rejected", longer.len()));
        let (record, rendering) = judge(&compressor, TABLE, &mut budget, &mut pricer);
        assert_eq!(record.outcome, "replaced");
        assert!(rendering.is_some());
        assert_eq!(record.encoder, Some(Winner::One(EncoderId::E5_GRID)));
    }

    #[test]
    fn the_profile_reaches_the_engine() {
        // `Conservative` has no table encoder; a compact array leaves minify nothing
        // to remove, so the same input that `Balanced` replaces stands.
        assert!(
            respond(
                event(Value::string(TABLE)).as_bytes(),
                Profile::Conservative,
                Price::Bytes,
            )
            .is_none()
        );
    }

    #[test]
    fn a_passthrough_rendering_is_never_printed() {
        // Valid JSON the engine accepts but no encoder shrinks: a short scalar.
        let response = "\"a short string\"";
        let artifact = Compressor::new(Config::default())
            .compress(response.as_bytes())
            .unwrap();
        assert_eq!(artifact.stats.encoder, tokfold_core::EncoderId::PASSTHROUGH);
        assert_eq!(artifact.rendering, response);
        assert!(
            respond(
                event(Value::string(response)).as_bytes(),
                Profile::Balanced,
                Price::Bytes
            )
            .is_none()
        );
    }

    #[test]
    fn a_rejected_string_is_left_alone() {
        assert!(
            respond(
                event(Value::string("plain text, not JSON")).as_bytes(),
                Profile::Balanced,
                Price::Bytes,
            )
            .is_none()
        );
        assert!(
            respond(
                event(Value::string("")).as_bytes(),
                Profile::Balanced,
                Price::Bytes
            )
            .is_none()
        );
    }

    #[test]
    fn a_result_that_is_not_a_string_is_left_alone() {
        // A built-in tool's result is an object whose shape Claude Code checks; even
        // when its text would compress, the hook does not touch it.
        let bash = Object::new()
            .set("stdout", Value::string(TABLE))
            .set("stderr", Value::string(""))
            .set("interrupted", Value::Bool(false))
            .set("isImage", Value::Bool(false))
            .build();
        assert!(respond(event(bash).as_bytes(), Profile::Balanced, Price::Bytes).is_none());
        assert!(
            respond(
                event(Value::Null).as_bytes(),
                Profile::Balanced,
                Price::Bytes
            )
            .is_none()
        );
    }

    #[test]
    fn bad_stdin_and_other_events_produce_nothing() {
        for stdin in [
            &b""[..],
            b"not json",
            b"[]",
            b"{}",
            b"\xff\xfe",
            br#"{"tool_name":"x"}"#,
        ] {
            assert!(
                respond(stdin, Profile::Balanced, Price::Bytes).is_none(),
                "{stdin:?}"
            );
        }
        let pre = event(Value::string(TABLE)).replace(EVENT, "PreToolUse");
        assert!(respond(pre.as_bytes(), Profile::Balanced, Price::Bytes).is_none());
    }

    #[test]
    fn an_event_without_a_name_is_still_answered() {
        let bare = Object::new()
            .set("tool_response", Value::string(TABLE))
            .build()
            .to_string();
        assert!(respond(bare.as_bytes(), Profile::Balanced, Price::Bytes).is_some());
    }

    /// Four JSON Lines records whose rendering is *longer* in bytes (44 against 40)
    /// although the engine's heuristic still picks it.
    const LONGER_IN_BYTES: &str = "{\"x_y\":8}\n{\"x_y\":3}\n{\"x_y\":3}\n{\"x_y\":9}\n";

    /// A stand-in tokenizer: every rendering (it opens with the sentinel) costs
    /// `rendering`, every other text costs `original`.
    struct Fake {
        rendering: usize,
        original: usize,
    }

    impl TokenEstimator for Fake {
        fn estimate(&self, text: &str) -> usize {
            if text.starts_with("#tkfd1 ") {
                self.rendering
            } else {
                self.original
            }
        }
        fn tokenizer_id(&self) -> u16 {
            u16::MAX
        }
    }

    /// A `Price::Tokens` whose loader records that it ran and returns `Fake`.
    fn priced(rendering: usize, original: usize) -> (Price, Rc<Cell<u32>>) {
        let calls = Rc::new(Cell::new(0));
        let seen = Rc::clone(&calls);
        let price = Price::Tokens(Box::new(move || {
            seen.set(seen.get() + 1);
            Some(Box::new(Fake {
                rendering,
                original,
            }) as Box<dyn TokenEstimator>)
        }));
        (price, calls)
    }

    #[test]
    fn a_token_price_replaces_only_on_strictly_fewer_tokens() {
        let stdin = event(Value::string(TABLE));
        let by_bytes = respond(stdin.as_bytes(), Profile::Balanced, Price::Bytes).unwrap();

        let (cheaper, calls) = priced(9, 10);
        let line = respond(stdin.as_bytes(), Profile::Balanced, cheaper).unwrap();
        assert_eq!(line, by_bytes, "the same reply, priced another way");
        assert_eq!(calls.get(), 1);

        for (rendering, original) in [(10, 10), (11, 10)] {
            let (price, calls) = priced(rendering, original);
            assert!(
                respond(stdin.as_bytes(), Profile::Balanced, price).is_none(),
                "{rendering} against {original} tokens"
            );
            assert_eq!(calls.get(), 1);
        }
    }

    /// The token rule replaces the byte rule rather than adding to it: a rendering
    /// longer in bytes but cheaper in tokens is forwarded, and the byte rule refuses it.
    /// `Fake` stands in for the tokenizer because both exact ones price this rendering
    /// dearer (24 -> 25).
    #[test]
    fn a_token_price_does_not_also_compare_bytes() {
        let stdin = event(Value::string(LONGER_IN_BYTES));
        assert!(respond(stdin.as_bytes(), Profile::Balanced, Price::Bytes).is_none());
        let (price, _) = priced(1, 2);
        let rendering =
            updated_output(&respond(stdin.as_bytes(), Profile::Balanced, price).unwrap());
        assert!(rendering.len() > LONGER_IN_BYTES.len(), "{rendering:?}");
    }

    #[test]
    fn a_tokenizer_that_cannot_load_leaves_the_result_alone() {
        let price = Price::Tokens(Box::new(|| None));
        assert!(
            respond(
                event(Value::string(TABLE)).as_bytes(),
                Profile::Balanced,
                price
            )
            .is_none()
        );
    }

    /// The tokenizer is loaded only once there is a rendering to price: every other
    /// reason to leave a result alone returns before the loader runs.
    #[test]
    fn the_tokenizer_is_not_loaded_without_a_rendering_to_price() {
        let other_event = event(Value::string(TABLE)).replace(EVENT, "PreToolUse");
        let cases = [
            event(Value::string("\"a short string\"")),
            event(Value::string("plain text, not JSON")),
            event(Value::string("")),
            event(Value::Null),
            other_event,
            "not json".to_owned(),
        ];
        for stdin in cases {
            let (price, calls) = priced(1, 2);
            assert!(
                respond(stdin.as_bytes(), Profile::Balanced, price).is_none(),
                "{stdin}"
            );
            assert_eq!(calls.get(), 0, "{stdin}");
        }
    }

    #[test]
    fn the_settings_snippet_is_json_with_the_documented_matcher() {
        let settings = json::parse(&settings_snippet("tokfold hook", DEFAULT_MATCHER))
            .expect("the snippet is JSON");
        let entry = &settings
            .get("hooks")
            .and_then(|h| h.get(EVENT))
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .expect("a PostToolUse entry");
        assert_eq!(
            entry.get("matcher").and_then(Value::as_str),
            Some("mcp__.*")
        );
        let hook = &entry
            .get("hooks")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .unwrap();
        assert_eq!(hook.get("type").and_then(Value::as_str), Some("command"));
        assert_eq!(
            hook.get("command").and_then(Value::as_str),
            Some("tokfold hook")
        );
    }

    /// Whatever `--matcher` holds reaches the snippet as the same string: a quote, a
    /// backslash and a newline are escaped, not spliced into the JSON.
    #[test]
    fn the_matcher_is_written_as_a_json_string() {
        for matcher in [DEFAULT_MATCHER, "mcp__github__.*", "a\"b\\c\nd", ""] {
            let settings = json::parse(&settings_snippet("tokfold hook", matcher))
                .expect("the snippet is JSON");
            let written = settings
                .get("hooks")
                .and_then(|h| h.get(EVENT))
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(|e| e.get("matcher"))
                .and_then(Value::as_str);
            assert_eq!(written, Some(matcher));
        }
    }

    /// The byte price is strict too: a rendering exactly as long as the result is not
    /// cheaper, even when it saves estimated tokens. Four trailing spaces make these
    /// records 44 bytes, the length of their rendering (29 estimated tokens to 24).
    #[test]
    fn a_byte_price_replaces_only_on_strictly_fewer_bytes() {
        let tie = &format!("{LONGER_IN_BYTES}    ");
        let rendering = Compressor::new(Config::default())
            .compress(tie.as_bytes())
            .unwrap()
            .rendering;
        assert!(rendering.starts_with("#tkfd1 jsonl\n"), "{rendering}");
        assert_eq!(rendering.len(), tie.len(), "{rendering:?}");
        let (reply, record) = decide(
            event(Value::string(tie)).as_bytes(),
            Profile::Balanced,
            Price::Bytes,
        );
        assert_eq!(reply, None);
        assert_eq!(record.outcome, "not_cheaper");
        assert_eq!(record.est_tokens_before, Some(29));
        assert_eq!(record.est_tokens_after, Some(24));
        // One byte more in the result and the same rendering is a win.
        let longer = format!("{tie} ");
        assert!(
            respond(
                event(Value::string(&longer)).as_bytes(),
                Profile::Balanced,
                Price::Bytes,
            )
            .is_some()
        );
    }

    /// The record of a run, from the event built by [`event`].
    fn record(response: Value, price: Price) -> Record {
        decide(event(response).as_bytes(), Profile::Balanced, price).1
    }

    /// One fixture per outcome code [`Record`] lists, with every number pinned — all but
    /// `panicked`, which needs a panic, and `write_failed` and `would_replace`, which
    /// [`decide`] never returns: [`deliver`] sets them, and
    /// `delivering_a_reply_settles_the_outcome` pins both.
    #[test]
    fn each_outcome_is_recorded_with_the_numbers_the_run_measured() {
        let tool = Some("mcp__demo__query".to_owned());
        let measured = |outcome, encoder, bytes: (usize, usize), est: (usize, usize)| Record {
            tool: tool.clone(),
            outcome,
            encoder,
            bytes_before: Some(bytes.0),
            bytes_after: Some(bytes.1),
            est_tokens_before: Some(est.0),
            est_tokens_after: Some(est.1),
            real_tokens_before: None,
            real_tokens_after: None,
            texts: Some(1),
            outcome_texts: Some(1),
        };
        let grid = Some(Winner::One(EncoderId::E5_GRID));
        let jsonl = Some(Winner::One(EncoderId::E4_JSONL));

        assert_eq!(
            record(Value::string(TABLE), Price::Bytes),
            measured("replaced", grid, (153, 81), (56, 40))
        );
        assert_eq!(
            record(Value::string(LONGER_IN_BYTES), Price::Bytes),
            measured("not_cheaper", jsonl, (40, 44), (28, 24))
        );
        assert_eq!(
            record(Value::string("{\"a\":1}"), Price::Bytes),
            measured("passthrough", None, (7, 7), (5, 5))
        );
        let mut rejected = Record::text("rejected", 8);
        rejected.tool.clone_from(&tool);
        assert_eq!(record(Value::string("not json"), Price::Bytes), rejected);

        let (cheaper, _) = priced(9, 10);
        let mut exact = measured("replaced", grid, (153, 81), (56, 40));
        exact.real_tokens_before = Some(10);
        exact.real_tokens_after = Some(9);
        assert_eq!(record(Value::string(TABLE), cheaper), exact);
        let (tie, _) = priced(10, 10);
        exact.outcome = "not_cheaper";
        exact.real_tokens_after = Some(10);
        assert_eq!(record(Value::string(TABLE), tie), exact);
        let unloaded = measured("no_tokenizer", grid, (153, 81), (56, 40));
        assert_eq!(
            record(Value::string(TABLE), Price::Tokens(Box::new(|| None))),
            unloaded
        );

        for response in [Value::string(""), Object::new().build(), Value::Int(1)] {
            assert_eq!(
                record(response, Price::Bytes),
                Record::only(tool.clone(), "not_a_string")
            );
        }
        let other = event(Value::string(TABLE)).replace(EVENT, "PreToolUse");
        assert_eq!(
            decide(other.as_bytes(), Profile::Balanced, Price::Bytes).1,
            Record::only(tool.clone(), "other_event")
        );
        for stdin in [&b"\xff"[..], b"not json", b""] {
            assert_eq!(
                decide(stdin, Profile::Balanced, Price::Bytes).1,
                Record::only(None, "unreadable")
            );
        }
    }

    /// Only the outcome depends on what became of the reply. A dry run never calls the
    /// writer, so it cannot be `write_failed`, and a decision without a reply is recorded
    /// as [`decide`] left it, dry run or not, with the writer not called either.
    #[test]
    fn delivering_a_reply_settles_the_outcome() {
        let decided =
            |response: Value, price| decide(event(response).as_bytes(), Profile::Balanced, price);
        for (dry_run, write_works, outcome) in [
            (false, true, "replaced"),
            (false, false, "write_failed"),
            (true, true, "would_replace"),
            (true, false, "would_replace"),
        ] {
            // Two winners and a refusal, priced by tokens, so that every number is set.
            let blocks = vec![text_block(TABLE), text_block("prose"), text_block(TABLE)];
            let (reply, record) = decided(Value::Array(blocks), priced(9, 10).0);
            let line = reply.clone().expect("two tables are replaced");
            let mut wanted = record.clone();
            wanted.outcome = outcome;
            let mut written = None;
            let settled = deliver(reply, record, dry_run, |bytes| {
                written = Some(bytes.to_vec());
                write_works
            });
            assert_eq!(settled, wanted, "{outcome}");
            assert_eq!(settled.real_tokens_after, Some(18), "{outcome}");
            assert_eq!(written, (!dry_run).then(|| line.into_bytes()), "{outcome}");
        }

        for response in [
            Value::string(LONGER_IN_BYTES),
            Value::string("{\"a\":1}"),
            Value::string("not json"),
            Value::Null,
        ] {
            for dry_run in [false, true] {
                let (reply, record) = decided(response.clone(), Price::Bytes);
                assert_eq!(reply, None);
                let settled = deliver(reply, record.clone(), dry_run, |_| {
                    panic!("there is no reply to write")
                });
                assert_eq!(settled, record);
            }
        }
    }

    /// The log line: every key present, in order, `null` where nothing was measured.
    #[test]
    fn a_record_is_one_line_of_json_with_every_key() {
        assert_eq!(
            record(Value::string(TABLE), Price::Bytes).to_line(),
            "{\"tool\":\"mcp__demo__query\",\"outcome\":\"replaced\",\"encoder\":\"grid\",\
             \"bytesBefore\":153,\"bytesAfter\":81,\"estTokensBefore\":56,\
             \"estTokensAfter\":40,\"realTokensBefore\":null,\"realTokensAfter\":null,\
             \"texts\":1,\"outcomeTexts\":1}\n"
        );
        assert_eq!(
            Record::only(None, "unreadable").to_line(),
            "{\"tool\":null,\"outcome\":\"unreadable\",\"encoder\":null,\
             \"bytesBefore\":null,\"bytesAfter\":null,\"estTokensBefore\":null,\
             \"estTokensAfter\":null,\"realTokensBefore\":null,\"realTokensAfter\":null,\
             \"texts\":null,\"outcomeTexts\":null}\n"
        );
    }
}
