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
//! before the event is read. A replacement is printed only when all of these hold:
//!
//! * standard input is UTF-8 and parses as one JSON object;
//! * `hook_event_name`, when present, is `PostToolUse` — any other event would be
//!   handed a `hookSpecificOutput` it does not define;
//! * `tool_response` holds **one non-empty text**: it is a string, or an array whose
//!   only element is a `{"type":"text","text":…}` block. Those are the two forms an MCP
//!   tool's result arrives in (measured in real sessions of Claude Code 2.1.355,
//!   2026-12-23): the content blocks as the server sent them, or, when the server
//!   returned `structuredContent`, that value's JSON text as a string. The replacement
//!   keeps the form: a string for a string, the same one block with its `text` changed
//!   for an array. An array of several blocks, or of one that is not text, is left
//!   alone. A built-in tool's result arrives as an object with a tool-specific shape —
//!   Bash's is `{stdout, stderr, interrupted, isImage}` — and Claude Code ignores a
//!   replacement that does not match that shape, so an object is left alone;
//! * the engine accepts the string and an encoder other than passthrough wins. A
//!   passthrough rendering is the string itself, so printing it would change nothing
//!   and cost a replacement;
//! * the rendering is cheaper than the string it replaces, by the measure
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
    Tokens(Box<dyn FnOnce() -> Option<Box<dyn TokenEstimator>>>),
}

/// What one hook run did: the line `--log` appends.
///
/// `outcome` is one of `replaced` (the reply was written), `write_failed` (a
/// replacement was decided and writing the reply returned an error — a reader that had
/// gone, a standard output not open for writing — so Claude Code got no reply, or a
/// truncated one; [`run`] sets it, [`decide`] never does), `not_cheaper` (an encoder
/// won, the rendering was not cheaper by the `--tokenizer` measure), `passthrough` (no
/// encoder won), `rejected` (the engine refused the string), `no_tokenizer` (an exact
/// tokenizer was needed and could not be loaded), `not_a_string` (`tool_response` is
/// missing, empty, or neither a string nor one text block — every built-in tool, and an
/// MCP result of several blocks), `other_event`, `unreadable`
/// (standard input is not UTF-8 JSON, or could not be read) and `panicked`. The numbers
/// are present only where the run measured them: the bytes and the engine's estimates
/// once the engine accepted the string, the exact counts only where an exact tokenizer
/// priced a rendering.
///
/// `replaced` says that the write returned no error, not that the model saw the
/// rendering: what Claude Code does with a reply is not visible from here. And only a
/// write that *returns* an error is `write_failed`. On Unix the reply goes through a
/// duplicate of descriptor 1, which reports a read-only standard output; elsewhere it
/// goes through `io::stdout()`, and a failure that handle reports as a success is
/// logged `replaced`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Record {
    tool: Option<String>,
    outcome: &'static str,
    encoder: Option<EncoderId>,
    bytes_before: Option<usize>,
    bytes_after: Option<usize>,
    est_tokens_before: Option<usize>,
    est_tokens_after: Option<usize>,
    real_tokens_before: Option<usize>,
    real_tokens_after: Option<usize>,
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
                    Value::string(tokfold_mcp::tools::encoder_name(e))
                }),
            )
            .set("bytesBefore", count(self.bytes_before))
            .set("bytesAfter", count(self.bytes_after))
            .set("estTokensBefore", count(self.est_tokens_before))
            .set("estTokensAfter", count(self.est_tokens_after))
            .set("realTokensBefore", count(self.real_tokens_before))
            .set("realTokensAfter", count(self.real_tokens_after))
            .build();
        format!("{object}\n")
    }
}

/// The one text a `tool_response` holds: the string itself, or the `text` of an array's
/// only element when that is a text block. `None` for every other shape.
fn result_text(response: &Value) -> Option<&str> {
    match response {
        Value::Str(text) => Some(text),
        Value::Array(blocks) => match blocks.as_slice() {
            [block] if block.get("type").and_then(Value::as_str) == Some("text") => {
                block.get("text").and_then(Value::as_str)
            }
            _ => None,
        },
        _ => None,
    }
}

/// `response` with the text [`result_text`] found in it replaced by `rendering`: the
/// same shape Claude Code sent, any other field of the block kept.
fn with_text(response: &Value, rendering: String) -> Value {
    let Some([Value::Object(fields)]) = response.as_array() else {
        return Value::Str(rendering);
    };
    let mut block = Object::new();
    for (key, value) in fields.iter().filter(|(key, _)| key != "text") {
        block = block.set(key, value.clone());
    }
    Value::Array(vec![block.set("text", Value::Str(rendering)).build()])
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
    let Some((response, original)) = event
        .get("tool_response")
        .and_then(|response| Some((response, result_text(response)?)))
        .filter(|(_, text)| !text.is_empty())
    else {
        return (None, Record::only(tool, "not_a_string"));
    };
    let compressor = Compressor::new(Config::builder().profile(profile).build());
    let Ok(artifact) = compressor.compress(original.as_bytes()) else {
        let mut record = Record::only(tool, "rejected");
        record.bytes_before = Some(original.len());
        return (None, record);
    };
    let stats = &artifact.stats;
    let mut record = Record {
        tool,
        outcome: "passthrough",
        encoder: None,
        bytes_before: Some(stats.bytes_before),
        bytes_after: Some(stats.bytes_after),
        est_tokens_before: Some(stats.est_tokens_before),
        est_tokens_after: Some(stats.est_tokens_after),
        real_tokens_before: None,
        real_tokens_after: None,
    };
    if stats.encoder == EncoderId::PASSTHROUGH {
        return (None, record);
    }
    record.encoder = Some(stats.encoder);
    let cheaper = match price {
        Price::Bytes => artifact.rendering.len() < original.len(),
        Price::Tokens(load) => {
            let Some(counter) = load() else {
                record.outcome = "no_tokenizer";
                return (None, record);
            };
            let before = counter.estimate(original);
            let after = counter.estimate(&artifact.rendering);
            record.real_tokens_before = Some(before);
            record.real_tokens_after = Some(after);
            after < before
        }
    };
    if !cheaper {
        record.outcome = "not_cheaper";
        return (None, record);
    }
    record.outcome = "replaced";
    let output = Object::new()
        .set(
            "hookSpecificOutput",
            Object::new()
                .set("hookEventName", Value::string(EVENT))
                .set("updatedToolOutput", with_text(response, artifact.rendering))
                .build(),
        )
        .build();
    (Some(format!("{output}\n")), record)
}

/// Run the hook: read standard input, apply [`decide`], print what it returns.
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
/// it decided — and a log that cannot be written is skipped without a word.
pub fn run(profile: Profile, price: Price, log: Option<&Path>) {
    let mut stdin = Vec::new();
    if io::stdin().lock().read_to_end(&mut stdin).is_err() {
        if let Some(path) = log {
            append_log(path, &Record::only(None, "unreadable"));
        }
        return;
    }
    let decided = panic::catch_unwind(AssertUnwindSafe(|| decide(&stdin, profile, price)));
    let record = match decided {
        Ok((reply, mut record)) => {
            let written = reply.is_none_or(|line| crate::try_write_stdout(line.as_bytes()).is_ok());
            if !written {
                record.outcome = "write_failed";
            }
            record
        }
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

    use super::{DEFAULT_MATCHER, EVENT, Price, Record, decide, settings_snippet};
    use std::cell::Cell;
    use std::rc::Rc;
    use tokfold_core::{Compressor, Config, Profile, TokenEstimator};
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

    /// Several blocks, a block that is not text, and a text block without text are left
    /// alone; one text block is judged on its text like a string.
    #[test]
    fn other_block_arrays_are_left_alone() {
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
            (
                vec![block("text", TABLE), block("text", TABLE)],
                "not_a_string",
            ),
            (vec![block("text", "plain text, not JSON")], "rejected"),
            (vec![block("text", "{\"a\":1}")], "passthrough"),
        ] {
            let stdin = event(Value::Array(blocks));
            let (line, record) = decide(stdin.as_bytes(), Profile::Balanced, Price::Bytes);
            assert_eq!(line, None, "{stdin}");
            assert_eq!(record.outcome, outcome, "{stdin}");
        }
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

    /// Three JSON Lines records whose rendering is *longer* in bytes (47 against 42)
    /// although the engine's heuristic still picks it.
    const LONGER_IN_BYTES: &str = "{\"a\":1,\"b\":2}\n{\"a\":3,\"b\":4}\n{\"a\":5,\"b\":6}\n";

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
    /// `Fake` stands in for the tokenizer because neither exact one is known to price
    /// a byte-longer rendering cheaper (`cl100k` and `o200k` both count this one 27 -> 29).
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
    /// cheaper, even when it saves estimated tokens. Five trailing spaces make these
    /// records 47 bytes, the length of their rendering (40 estimated tokens to 35).
    #[test]
    fn a_byte_price_replaces_only_on_strictly_fewer_bytes() {
        let tie = &format!("{LONGER_IN_BYTES}     ");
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
        assert_eq!(record.est_tokens_before, Some(40));
        assert_eq!(record.est_tokens_after, Some(35));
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
    /// `panicked`, which needs a panic, and `write_failed`, which [`decide`] never
    /// returns: `run` sets it, and `tests/cli.rs` reaches it through the binary.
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
        };
        let grid = Some(tokfold_core::EncoderId::E5_GRID);
        let jsonl = Some(tokfold_core::EncoderId::E4_JSONL);

        assert_eq!(
            record(Value::string(TABLE), Price::Bytes),
            measured("replaced", grid, (153, 81), (105, 48))
        );
        assert_eq!(
            record(Value::string(LONGER_IN_BYTES), Price::Bytes),
            measured("not_cheaper", jsonl, (42, 47), (39, 35))
        );
        assert_eq!(
            record(Value::string("{\"a\":1}"), Price::Bytes),
            measured("passthrough", None, (7, 7), (7, 7))
        );
        let mut rejected = Record::only(tool.clone(), "rejected");
        rejected.bytes_before = Some(8);
        assert_eq!(record(Value::string("not json"), Price::Bytes), rejected);

        let (cheaper, _) = priced(9, 10);
        let mut exact = measured("replaced", grid, (153, 81), (105, 48));
        exact.real_tokens_before = Some(10);
        exact.real_tokens_after = Some(9);
        assert_eq!(record(Value::string(TABLE), cheaper), exact);
        let (tie, _) = priced(10, 10);
        exact.outcome = "not_cheaper";
        exact.real_tokens_after = Some(10);
        assert_eq!(record(Value::string(TABLE), tie), exact);
        let unloaded = measured("no_tokenizer", grid, (153, 81), (105, 48));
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

    /// The log line: every key present, in order, `null` where nothing was measured.
    #[test]
    fn a_record_is_one_line_of_json_with_every_key() {
        assert_eq!(
            record(Value::string(TABLE), Price::Bytes).to_line(),
            "{\"tool\":\"mcp__demo__query\",\"outcome\":\"replaced\",\"encoder\":\"grid\",\
             \"bytesBefore\":153,\"bytesAfter\":81,\"estTokensBefore\":105,\
             \"estTokensAfter\":48,\"realTokensBefore\":null,\"realTokensAfter\":null}\n"
        );
        assert_eq!(
            Record::only(None, "unreadable").to_line(),
            "{\"tool\":null,\"outcome\":\"unreadable\",\"encoder\":null,\
             \"bytesBefore\":null,\"bytesAfter\":null,\"estTokensBefore\":null,\
             \"estTokensAfter\":null,\"realTokensBefore\":null,\"realTokensAfter\":null}\n"
        );
    }
}
