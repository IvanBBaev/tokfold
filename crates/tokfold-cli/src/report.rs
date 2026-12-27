//! `tokfold report <LOG>`: what the lines `tokfold hook --log` appended add up to.
//!
//! The log is one JSON object per hook run ([`crate::hook::Record`]): the tool's name, an
//! outcome code, and byte and token counts. This module counts the lines per outcome, per
//! tool and per MCP server, and sums what the [`REPLACED`] lines saved.
//!
//! What is summed:
//!
//! * **A saving is `before - after` of the [`REPLACED`] lines.** For a result of several
//!   texts the hook logs sums over the texts that got the line's outcome, so a text left
//!   alone is in neither side. A saving can be negative: under `hook --tokenizer cl100k` or
//!   `o200k` a rendering with fewer tokens can have more bytes.
//! * **Each measure is summed over the lines that carry both of its numbers**, and the
//!   report says how many those are. A line from a run under the default `--tokenizer
//!   heuristic` has `null` for the exact token counts. The log does not name the tokenizer
//!   behind an exact count, so a log written under both `cl100k` and `o200k` mixes them.
//!   A known key whose value is not a non-negative integer reads as not measured.
//! * **[`WOULD_REPLACE`] is a dry run's outcome.** It carries the numbers a real run would
//!   have logged, but the model was shown the original, so those lines are summed apart
//!   and are in no saving of the [`REPLACED`] lines.
//! * **A newer log is counted, not refused.** An outcome code and a key this build does not
//!   know are each counted under their own name; the values under such a key are not read.
//! * **A line that is not a JSON object with a string `outcome` is counted as skipped.**
//! * **A server** is the text between `mcp__` and the next `__`, or all of the rest, as
//!   [`bench::server_of`] reads it.
//!
//! `replaced` in the log means that the hook's reply was written without an error, not that
//! Claude Code used it, so the saving is what the replies offered.
//!
//! The log is opened the way `bench` opens a transcript: a path that is not a regular file
//! is refused before the open, the opened file is checked again, and it is read to the
//! length it had then, so a hook appending meanwhile does not extend the run. A FIFO
//! swapped in between the check and the open blocks it, the window `bench` documents.
//! Nothing is written but the report, and not into the log: a standard output that is the
//! file `LOG` names is refused before the log is read, with the comparison `compress` makes
//! (Unix only, like that one). Names in the log are untrusted text: the tables print
//! them through [`bench::label`], and `--json` as JSON strings.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::fs;
use std::io::{self, BufRead, BufReader, Read as _};
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result, ensure};
use tokfold_mcp::json::{self, Object, Value};

use crate::ReportArgs;
use crate::bench::{self, int, label, percent, server_label};

/// The contract for `report`, appended to its `--help`.
pub const HELP: &str = "Reads LOG, the file tokfold hook --log PATH appends to, and nothing else: \
     standard input only when LOG names it, as /dev/stdin does; no network, no file written. \
     LOG must be a regular file and is read to the length it had when it was opened. On Unix a \
     LOG that is also the file standard output is redirected to is refused before it is read; \
     with > the shell has emptied that file by then. The report prints the names in the log \
     (tools, their servers, outcome codes and keys this build does not know) and numbers.\n\n\
     Saved is before minus after, summed over the replaced lines that carry both numbers; it \
     can be negative. replaced means the hook wrote its reply without an error. would_replace \
     lines, which a dry run logs, are summed under their own heading and never added to that \
     saving. The log does not name the tokenizer behind the real token counts, so a log written \
     under both cl100k and o200k mixes the two.\n\n\
     A line that is not a JSON object with a string outcome is counted and skipped. An outcome \
     code or a key this build does not know is counted under its own name.\n\n\
     Exit codes: 0 report printed, for an empty log too; 2 a LOG that is missing, not a regular \
     file, not readable or the file standard output is redirected to, or a report that \
     cannot be written.";

/// The outcome of a run whose reply replaced at least one text.
const REPLACED: &str = "replaced";
/// The outcome a dry run logs where a real one logs [`REPLACED`].
const WOULD_REPLACE: &str = "would_replace";

/// The outcome codes this build knows.
const OUTCOMES: [&str; 11] = [
    REPLACED,
    WOULD_REPLACE,
    "write_failed",
    "not_cheaper",
    "passthrough",
    "rejected",
    "no_tokenizer",
    "not_a_string",
    "other_event",
    "unreadable",
    "panicked",
];

/// The keys this build knows, in the order the hook writes them.
const KEYS: [&str; 11] = [
    "tool",
    "outcome",
    "encoder",
    "bytesBefore",
    "bytesAfter",
    "estTokensBefore",
    "estTokensAfter",
    "realTokensBefore",
    "realTokensAfter",
    "texts",
    "outcomeTexts",
];

/// Print the report on `args.log`.
pub fn run(args: &ReportArgs) -> Result<ExitCode> {
    let path = &args.log;
    // Before the read. After `>` the log is empty already, so the message says what was
    // compared and nothing about the bytes.
    ensure!(
        !crate::stdout_is_the_input(Some(path)),
        "LOG {} is the file standard output is redirected to; \
         output may not be written into the log it is read from",
        path.display()
    );
    let reading = || format!("reading {}", path.display());
    let meta = fs::metadata(path).with_context(reading)?;
    ensure!(meta.is_file(), "{} is not a regular file", path.display());
    let tally = read_log(path).with_context(reading)?;
    let mut out = String::new();
    if args.json {
        writeln!(out, "{}", tally.to_json())?;
    } else {
        tally.write_text(&mut out)?;
    }
    crate::write_stdout(out.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}

/// Tally the log at `path`, read to the length it had when it was opened.
fn read_log(path: &Path) -> io::Result<Tally> {
    let file = fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let mut reader = BufReader::new(file.take(meta.len()));
    let mut tally = Tally::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(tally);
        }
        tally.line(&line);
    }
}

/// One measure summed over the lines that carry both of its numbers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Pair {
    lines: u64,
    before: u64,
    after: u64,
}

impl Pair {
    fn take(&mut self, before: Option<u64>, after: Option<u64>) {
        if let (Some(before), Some(after)) = (before, after) {
            self.add(Self {
                lines: 1,
                before,
                after,
            });
        }
    }

    fn add(&mut self, other: Self) {
        self.lines = self.lines.saturating_add(other.lines);
        self.before = self.before.saturating_add(other.before);
        self.after = self.after.saturating_add(other.after);
    }

    /// `before - after`, negative when the renderings are the larger side.
    fn saved(self) -> i64 {
        let size = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
        if self.before >= self.after {
            size(self.before - self.after)
        } else {
            -size(self.after - self.before)
        }
    }

    /// The saving as a table cell, `-` when no line carries the measure.
    fn saved_cell(self) -> String {
        if self.lines == 0 {
            "-".to_owned()
        } else {
            self.saved().to_string()
        }
    }

    #[allow(clippy::cast_precision_loss)]
    fn share(self) -> Option<f64> {
        (self.before > 0).then(|| self.saved() as f64 / self.before as f64)
    }

    fn to_json(self) -> Value {
        Object::new()
            .set("lines", int(self.lines))
            .set("before", int(self.before))
            .set("after", int(self.after))
            .set("saved", Value::Int(self.saved()))
            .build()
    }
}

/// What the lines of one outcome saved, in each measure.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Saving {
    lines: u64,
    bytes: Pair,
    est_tokens: Pair,
    real_tokens: Pair,
}

impl Saving {
    fn of(record: &Value) -> Self {
        let mut saving = Self {
            lines: 1,
            ..Self::default()
        };
        let count = |key| count_of(record, key);
        saving.bytes.take(count("bytesBefore"), count("bytesAfter"));
        saving
            .est_tokens
            .take(count("estTokensBefore"), count("estTokensAfter"));
        saving
            .real_tokens
            .take(count("realTokensBefore"), count("realTokensAfter"));
        saving
    }

    fn add(&mut self, other: Self) {
        self.lines = self.lines.saturating_add(other.lines);
        self.bytes.add(other.bytes);
        self.est_tokens.add(other.est_tokens);
        self.real_tokens.add(other.real_tokens);
    }

    fn to_json(self) -> Value {
        Object::new()
            .set("lines", int(self.lines))
            .set("bytes", self.bytes.to_json())
            .set("estTokens", self.est_tokens.to_json())
            .set("realTokens", self.real_tokens.to_json())
            .build()
    }
}

/// The lines of one outcome.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Outcome {
    lines: u64,
    /// The sum of `outcomeTexts`.
    texts: u64,
}

/// The lines of one tool, of one server, or of the whole log.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Row {
    lines: u64,
    outcomes: BTreeMap<String, Outcome>,
    replaced: Saving,
    would_replace: Saving,
}

impl Row {
    fn add(&mut self, other: &Self) {
        self.lines = self.lines.saturating_add(other.lines);
        for (name, outcome) in &other.outcomes {
            let mine = self.outcomes.entry(name.clone()).or_default();
            mine.lines = mine.lines.saturating_add(outcome.lines);
            mine.texts = mine.texts.saturating_add(outcome.texts);
        }
        self.replaced.add(other.replaced);
        self.would_replace.add(other.would_replace);
    }

    /// The outcomes, most lines first, ties by name.
    fn outcomes(&self) -> Vec<(&str, Outcome)> {
        by_lines(
            self.outcomes.iter().map(|(name, o)| (name.as_str(), *o)),
            |o| o.lines,
        )
    }

    /// This row's fields, after any already in `object`.
    fn fields(&self, object: Object) -> Object {
        let outcomes = self
            .outcomes()
            .into_iter()
            .map(|(name, outcome)| {
                Object::new()
                    .set("outcome", Value::string(name))
                    .set("known", Value::Bool(OUTCOMES.contains(&name)))
                    .set("lines", int(outcome.lines))
                    .set("outcomeTexts", int(outcome.texts))
                    .build()
            })
            .collect();
        object
            .set("lines", int(self.lines))
            .set("outcomes", Value::Array(outcomes))
            .set("replaced", self.replaced.to_json())
            .set("wouldReplace", self.would_replace.to_json())
    }
}

/// One server's tools, and their rows summed.
#[derive(Debug, Default)]
struct Server {
    tools: u64,
    row: Row,
}

/// What a log holds.
#[derive(Debug, Default)]
struct Tally {
    /// Lines that are not a JSON object with a string `outcome`.
    skipped: u64,
    /// Keys not in [`KEYS`], with the number of lines that carry each.
    unknown_keys: BTreeMap<String, u64>,
    /// `None` is a line that names no tool.
    tools: BTreeMap<Option<String>, Row>,
}

impl Tally {
    fn line(&mut self, line: &[u8]) {
        let record = std::str::from_utf8(line)
            .ok()
            .and_then(|text| json::parse(text).ok());
        let outcome = record
            .as_ref()
            .and_then(|record| record.get("outcome"))
            .and_then(Value::as_str);
        let (Some(record), Some(outcome)) = (&record, outcome) else {
            self.skipped += 1;
            return;
        };
        for (key, _) in record.as_object().unwrap_or_default() {
            if !KEYS.contains(&key.as_str()) {
                *self.unknown_keys.entry(key.clone()).or_default() += 1;
            }
        }
        let mut row = Row {
            lines: 1,
            ..Row::default()
        };
        row.outcomes.insert(
            outcome.to_owned(),
            Outcome {
                lines: 1,
                texts: count_of(record, "outcomeTexts").unwrap_or(0),
            },
        );
        match outcome {
            REPLACED => row.replaced = Saving::of(record),
            WOULD_REPLACE => row.would_replace = Saving::of(record),
            _ => {}
        }
        let tool = record.get("tool").and_then(Value::as_str);
        self.tools
            .entry(tool.map(str::to_owned))
            .or_default()
            .add(&row);
    }

    fn total(&self) -> Row {
        let mut total = Row::default();
        for row in self.tools.values() {
            total.add(row);
        }
        total
    }

    /// The tools, most lines first, ties by name.
    fn tools(&self) -> Vec<(Option<&str>, &Row)> {
        by_lines(
            self.tools.iter().map(|(tool, row)| (tool.as_deref(), row)),
            |row| row.lines,
        )
    }

    /// The tools of each server summed, most lines first, ties by name.
    fn servers(&self) -> Vec<(&str, Server)> {
        let mut servers: BTreeMap<&str, Server> = BTreeMap::new();
        for (tool, row) in &self.tools {
            if let Some(name) = tool.as_deref().and_then(bench::server_of) {
                let server = servers.entry(name).or_default();
                server.tools += 1;
                server.row.add(row);
            }
        }
        by_lines(servers, |server| server.row.lines)
    }

    fn to_json(&self) -> Value {
        let keys = by_lines(&self.unknown_keys, |lines| **lines)
            .into_iter()
            .map(|(key, lines)| {
                Object::new()
                    .set("key", Value::string(key.as_str()))
                    .set("lines", int(*lines))
                    .build()
            })
            .collect();
        let tools = self
            .tools()
            .into_iter()
            .map(|(tool, row)| {
                let name = tool.map_or(Value::Null, Value::string);
                row.fields(Object::new().set("tool", name)).build()
            })
            .collect();
        let servers = self
            .servers()
            .into_iter()
            .map(|(name, server)| {
                let object = Object::new()
                    .set("server", Value::string(name))
                    .set("tools", int(server.tools));
                server.row.fields(object).build()
            })
            .collect();
        self.total()
            .fields(Object::new().set("skippedLines", int(self.skipped)))
            .set("unknownKeys", Value::Array(keys))
            .set("tools", Value::Array(tools))
            .set("servers", Value::Array(servers))
            .build()
    }

    fn write_text(&self, out: &mut String) -> fmt::Result {
        let total = self.total();
        writeln!(
            out,
            "log: {} lines counted, {} skipped (not a JSON object with a string outcome)",
            total.lines, self.skipped
        )?;
        writeln!(out)?;
        writeln!(
            out,
            "lines by outcome (texts = the texts that got the line's outcome):"
        )?;
        let mut table = Table::new(&["outcome", "lines", "texts"]);
        for (name, outcome) in total.outcomes() {
            let known = OUTCOMES.contains(&name);
            table.row(
                label(name),
                [outcome.lines.to_string(), outcome.texts.to_string()],
                if known { "" } else { "unknown to this build" },
            );
        }
        table.write(out)?;
        if !self.unknown_keys.is_empty() {
            writeln!(out)?;
            writeln!(out, "keys unknown to this build, by lines that carry them:")?;
            let mut table = Table::new(&["key", "lines"]);
            for (key, lines) in by_lines(&self.unknown_keys, |lines| **lines) {
                table.row(label(key), [lines.to_string()], "");
            }
            table.write(out)?;
        }
        writeln!(out)?;
        writeln!(
            out,
            "replaced lines (lines = those that carry both numbers; saved = before - after):"
        )?;
        self.write_saving(out, REPLACED, |row| row.replaced, &total)?;
        if total.would_replace.lines > 0 {
            writeln!(out)?;
            writeln!(
                out,
                "would_replace lines, from a dry run (nothing was replaced, and nothing below is \
                 in the sums above):"
            )?;
            self.write_saving(out, WOULD_REPLACE, |row| row.would_replace, &total)?;
        }
        Ok(())
    }

    /// The saving `pick` takes from a row, for the whole log, per tool and per server.
    /// `outcome` names it in the tables' headings.
    fn write_saving(
        &self,
        out: &mut String,
        outcome: &str,
        pick: fn(&Row) -> Saving,
        total: &Row,
    ) -> fmt::Result {
        let all = pick(total);
        let mut table = Table::new(&["measure", "lines", "before", "after", "saved", "share"]);
        for (name, pair) in [
            ("bytes", all.bytes),
            ("est tokens", all.est_tokens),
            ("real tokens", all.real_tokens),
        ] {
            table.row(
                name.to_owned(),
                [
                    pair.lines.to_string(),
                    pair.before.to_string(),
                    pair.after.to_string(),
                    pair.saved_cell(),
                    percent(pair.share()),
                ],
                "",
            );
        }
        table.write(out)?;
        writeln!(out)?;
        writeln!(
            out,
            "{outcome} by tool (lines = of every outcome; - = no {outcome} line has the numbers):"
        )?;
        let saved = |row: &Row| {
            let saving = pick(row);
            [
                row.lines.to_string(),
                saving.lines.to_string(),
                saving.bytes.saved_cell(),
                saving.est_tokens.saved_cell(),
                saving.real_tokens.saved_cell(),
            ]
        };
        let columns = [
            "lines",
            outcome,
            "bytes saved",
            "est tokens saved",
            "real tokens saved",
        ];
        let mut table = Table::new(&[&["tool"], &columns[..]].concat());
        for (tool, row) in self.tools() {
            let name = tool.map_or_else(|| bench::UNKNOWN_TOOL.to_owned(), label);
            table.row(name, saved(row), "");
        }
        table.write(out)?;
        writeln!(out)?;
        writeln!(
            out,
            "{outcome} by server (the name between mcp__ and the next __ or the end):"
        )?;
        let mut table = Table::new(&[&["server", "tools"], &columns[..]].concat());
        for (name, server) in self.servers() {
            let cells = std::iter::once(server.tools.to_string()).chain(saved(&server.row));
            table.row(server_label(name), cells, "");
        }
        table.write(out)
    }
}

/// `key` of `record` as a count, `None` unless it is a non-negative integer.
fn count_of(record: &Value, key: &str) -> Option<u64> {
    record
        .get(key)
        .and_then(Value::as_i64)
        .and_then(|n| u64::try_from(n).ok())
}

/// `rows` ordered by `lines`, most first, ties by name.
fn by_lines<N: Ord, T>(
    rows: impl IntoIterator<Item = (N, T)>,
    lines: impl Fn(&T) -> u64,
) -> Vec<(N, T)> {
    let mut rows: Vec<(N, T)> = rows.into_iter().collect();
    rows.sort_by(|(a, x), (b, y)| lines(y).cmp(&lines(x)).then_with(|| a.cmp(b)));
    rows
}

/// Aligned text: the first column to the left, the others to the right, then a note.
struct Table {
    rows: Vec<(Vec<String>, &'static str)>,
}

impl Table {
    fn new(header: &[&str]) -> Self {
        Self {
            rows: vec![(header.iter().map(|&cell| cell.to_owned()).collect(), "")],
        }
    }

    fn row(&mut self, name: String, cells: impl IntoIterator<Item = String>, note: &'static str) {
        let row = std::iter::once(name).chain(cells).collect();
        self.rows.push((row, note));
    }

    /// Print the rows, or `none` when there is nothing under the header.
    fn write(&self, out: &mut String) -> fmt::Result {
        if self.rows.len() < 2 {
            return writeln!(out, "none");
        }
        let mut widths: Vec<usize> = Vec::new();
        for (row, _) in &self.rows {
            widths.resize(widths.len().max(row.len()), 0);
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = (*width).max(cell.chars().count());
            }
        }
        for (row, note) in &self.rows {
            let mut text = String::new();
            for (at, (cell, &width)) in row.iter().zip(&widths).enumerate() {
                if at == 0 {
                    write!(text, "{cell:<width$}")?;
                } else {
                    write!(text, "  {cell:>width$}")?;
                }
            }
            if !note.is_empty() {
                write!(text, "  {note}")?;
            }
            writeln!(out, "{}", text.trim_end())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn tally(log: &str) -> Tally {
        let mut tally = Tally::default();
        for line in log.split_inclusive('\n') {
            tally.line(line.as_bytes());
        }
        tally
    }

    fn text(tally: &Tally) -> String {
        let mut out = String::new();
        tally.write_text(&mut out).expect("a String takes it");
        out
    }

    /// The words of each line, so that a test pins cells and not column widths.
    fn words(text: &str) -> Vec<String> {
        text.lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect()
    }

    fn pair(lines: u64, before: u64, after: u64) -> Pair {
        Pair {
            lines,
            before,
            after,
        }
    }

    const REAL: &str = r#"{"tool":"mcp__a__x","outcome":"replaced","encoder":"grid","bytesBefore":100,"bytesAfter":60,"estTokensBefore":30,"estTokensAfter":20,"realTokensBefore":null,"realTokensAfter":null,"texts":3,"outcomeTexts":2}"#;
    const EXACT: &str = r#"{"tool":"mcp__a__y","outcome":"replaced","encoder":"grid","bytesBefore":10,"bytesAfter":12,"estTokensBefore":5,"estTokensAfter":4,"realTokensBefore":9,"realTokensAfter":7,"texts":1,"outcomeTexts":1}"#;
    const DRY: &str = r#"{"tool":"mcp__a__x","outcome":"would_replace","encoder":"grid","bytesBefore":1000,"bytesAfter":1,"estTokensBefore":300,"estTokensAfter":1,"realTokensBefore":null,"realTokensAfter":null,"texts":1,"outcomeTexts":1}"#;
    const LOST: &str = r#"{"tool":"mcp__b","outcome":"not_cheaper","encoder":"minify","bytesBefore":7,"bytesAfter":9,"estTokensBefore":3,"estTokensAfter":2,"realTokensBefore":null,"realTokensAfter":null,"texts":1,"outcomeTexts":1}"#;

    #[test]
    fn a_saving_sums_the_replaced_lines_and_each_measure_only_where_it_was_taken() {
        let tally = tally(&format!("{REAL}\n{EXACT}\n{LOST}\n"));
        let total = tally.total();
        assert_eq!(total.lines, 3);
        assert_eq!(
            total.replaced,
            Saving {
                lines: 2,
                bytes: pair(2, 110, 72),
                est_tokens: pair(2, 35, 24),
                real_tokens: pair(1, 9, 7),
            }
        );
        assert_eq!(total.outcomes.get("replaced").map(|o| o.texts), Some(3));
        let lines = words(&text(&tally));
        for want in [
            "bytes 2 110 72 38 34.55%",
            "est tokens 2 35 24 11 31.43%",
            "real tokens 1 9 7 2 22.22%",
            "mcp__a__x 1 1 40 10 -",
            "mcp__a__y 1 1 -2 1 2",
            "mcp__b 1 0 - - -",
            "a 2 2 2 38 11 2",
            "b 1 1 0 - - -",
        ] {
            assert!(lines.iter().any(|line| line == want), "{want}: {lines:#?}");
        }
    }

    #[test]
    fn a_dry_run_is_summed_under_its_own_heading() {
        let real = tally(&format!("{REAL}\n"));
        let both = tally(&format!("{REAL}\n{DRY}\n"));
        assert_eq!(both.total().replaced, real.total().replaced);
        assert_eq!(both.total().would_replace.bytes, pair(1, 1000, 1));

        assert!(!text(&real).contains("would_replace"));
        let text = text(&both);
        let (above, below) = text
            .split_once("would_replace lines, from a dry run")
            .expect("its own heading");
        assert!(words(above).contains(&"bytes 1 100 60 40 40.00%".to_owned()));
        assert!(words(below).contains(&"bytes 1 1000 1 999 99.90%".to_owned()));
        assert!(words(below).contains(&"mcp__a__x 2 1 999 299 -".to_owned()));
    }

    #[test]
    fn an_unknown_outcome_and_an_unknown_key_are_counted_under_their_own_names() {
        let tally = tally(concat!(
            r#"{"tool":"t","outcome":"teleported","bytesBefore":9,"bytesAfter":1,"when":5}"#,
            "\n",
            r#"{"tool":"t","outcome":"replaced","bytesBefore":9,"bytesAfter":1,"when":{"a":1}}"#,
            "\n",
        ));
        assert_eq!(tally.skipped, 0);
        assert_eq!(tally.unknown_keys.get("when"), Some(&2));
        assert_eq!(tally.total().replaced.bytes, pair(1, 9, 1));
        let lines = words(&text(&tally));
        assert!(lines.contains(&"teleported 1 0 unknown to this build".to_owned()));
        assert!(lines.contains(&"replaced 1 0".to_owned()), "{lines:#?}");
        assert!(lines.contains(&"when 2".to_owned()), "{lines:#?}");
        let json = tally.to_json();
        let known: Vec<_> = json
            .get("outcomes")
            .and_then(Value::as_array)
            .expect("outcomes")
            .iter()
            .map(|o| (o.get("outcome").and_then(Value::as_str), o.get("known")))
            .collect();
        assert_eq!(
            known,
            [
                (Some("replaced"), Some(&Value::Bool(true))),
                (Some("teleported"), Some(&Value::Bool(false)))
            ]
        );
    }

    #[test]
    fn a_line_that_is_no_record_is_skipped_and_counted() {
        let mut tally = tally(&format!(
            "not json\n\n[1]\n{{\"tool\":\"t\"}}\n{{\"outcome\":7}}\n{REAL}\n{}",
            &REAL[..40]
        ));
        tally.line(b"{\"outcome\":\"replaced\",\"tool\":\"\xff\"}\n");
        assert_eq!((tally.skipped, tally.total().lines), (7, 1));
    }

    #[test]
    fn a_value_that_is_no_count_reads_as_not_measured() {
        for bad in ["-1", "1.5", "\"9\"", "null", "[9]"] {
            let line = format!(r#"{{"outcome":"replaced","bytesBefore":{bad},"bytesAfter":1}}"#);
            let total = tally(&line).total();
            assert_eq!(total.replaced.lines, 1, "{bad}");
            assert_eq!(total.replaced.bytes, Pair::default(), "{bad}");
        }
    }

    #[test]
    fn sums_saturate_instead_of_wrapping() {
        let max = i64::MAX;
        let line = format!("{{\"outcome\":\"replaced\",\"bytesBefore\":0,\"bytesAfter\":{max}}}\n");
        let bytes = tally(&line.repeat(3)).total().replaced.bytes;
        assert_eq!(bytes, pair(3, 0, u64::MAX));
        assert_eq!(bytes.saved(), -i64::MAX);
    }

    #[test]
    fn a_name_is_escaped_and_cut_in_the_tables_and_whole_in_json() {
        let long = "x".repeat(70_000);
        let line = Object::new()
            .set("tool", Value::string(format!("mcp__\u{1b}[2J__{long}")))
            .set("outcome", Value::string("a\nb"))
            .set("k\u{7}", Value::Null)
            .build();
        let tally = tally(&format!("{line}\n"));
        let text = text(&tally);
        assert!(
            text.chars().all(|c| c == '\n' || !c.is_control()),
            "{text:?}"
        );
        for want in ["mcp__\\u{1b}[2J__xx", "a\\nb", "k\\u{7}", "\\u{1b}[2J "] {
            assert!(text.contains(want), "{want}: {text}");
        }
        assert!(text.lines().all(|line| line.chars().count() < 250));
        let json = tally.to_json().to_string();
        assert!(json.contains(&long) && !json.contains('\n'));
    }

    #[test]
    fn a_line_without_a_tool_name_has_a_row_and_no_server() {
        let tally = tally("{\"tool\":null,\"outcome\":\"unreadable\"}\n");
        assert!(words(&text(&tally)).contains(&"(unknown) 1 0 - - -".to_owned()));
        let json = tally.to_json();
        let tools = json.get("tools").and_then(Value::as_array).expect("tools");
        assert_eq!(
            tools.first().and_then(|t| t.get("tool")),
            Some(&Value::Null)
        );
        assert_eq!(json.get("servers"), Some(&Value::Array(Vec::new())));
    }

    #[test]
    fn rows_come_most_lines_first_and_ties_by_name() {
        let line = |tool: &str| format!("{{\"tool\":\"{tool}\",\"outcome\":\"rejected\"}}\n");
        let tally = tally(&[line("c"), line("b"), line("a"), line("c")].concat());
        let names: Vec<_> = tally.tools().into_iter().map(|(tool, _)| tool).collect();
        assert_eq!(names, [Some("c"), Some("a"), Some("b")]);
    }

    /// The known keys are the ones the hook writes, so a line of this build's own hook
    /// reports none as unknown.
    #[test]
    fn the_hook_writes_the_keys_this_report_knows() {
        let line = crate::hook::Record::default().to_line();
        let record = json::parse(line.trim_end()).expect("a log line is JSON");
        let keys: Vec<&str> = record
            .as_object()
            .expect("an object")
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(keys, KEYS);
    }
}
