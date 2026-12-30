//! `expand --rendering --tool-use-id ID`: find the result of one tool call in a Claude Code
//! transcript and hand its rendering to the decoder.
//!
//! `tokfold hook` replaces a tool's result with its rendering and keeps no archive, so
//! the transcript of the session is where that rendering is left. This module finds it
//! there; [`crate::expand_rendering`] then decodes it exactly as it decodes the same text
//! handed to `expand --rendering` directly.
//!
//! # What is read
//!
//! The transcript is JSON Lines, read a line at a time from `--input` or standard input,
//! a regular file up to the length it had when it was opened (a live session can still be
//! appending to it). Memory holds one line and its parse at a time, plus the first copy
//! of the result found. `--max-input-bytes` and `--max-depth` do not bound any of that:
//! they are the limits the rendering is decoded under, as without `--tool-use-id`.
//!
//! A **result** is what `tokfold bench` counts as one: a `tool_result` block in the
//! `message.content` of a record whose `type` is `user`, here the one whose `tool_use_id`
//! is `ID`. That block is what Claude Code sent the model, so it holds the rendering when
//! the hook replaced the result. Every other place is left alone: the record's
//! `toolUseResult` (for the MCP results of local transcripts surveyed on 2026-12-30, a
//! copy of the same texts; none of them had been replaced by a hook, so what Claude Code
//! writes there after a replacement was not seen), a copy of the block in another kind
//! of record (an `api-request-blob`), and the `tool_use` block that made the call. A
//! record with a truthy `isSidechain` is read like any other; a subagent's results are
//! in its own file.
//!
//! # When it refuses
//!
//! It refuses rather than guess, with exit `2` and nothing on standard output:
//!
//! * no result has that id;
//! * the id is in more than one result, and their `content` values differ (copies that
//!   are equal, as when Claude Code writes one result twice, are one result);
//! * a line that does not parse as a JSON object holds the id's bytes, since it may be a
//!   copy of the result that cannot be compared. A line that does not parse and does not
//!   hold the id as typed is skipped: that trusts the writer to spell the id without
//!   escapes, as `JSON.stringify` spells any string without `"`, `\` or a control
//!   character;
//! * the result holds no rendering: no text of it opens with the `#tkfd1` sentinel or
//!   the frame of version 0.0.1, the opening `bench` asks of a text before it decodes it
//!   as a rendering. A text with anything before that opening is not taken for one, since
//!   the hook writes a rendering as the whole text, and neither is a text without it that
//!   `decode` would return as plain JSON;
//! * its `content` is an array with more than one text that opens as a rendering, and
//!   `--block` does not choose one; or `--block` names a block that is not such a text.
//!
//! A text that opens as a rendering and does not decode exits `3`, as it does through
//! `expand --rendering`.

use std::fs;
use std::io::{BufRead as _, BufReader, Read};
use std::path::Path;

use anyhow::{Context as _, Result, bail, ensure};
use tokfold_mcp::json::{self, Value};

use crate::bench::{RENDERING_OPENS, result_id};

/// The rendering found for one `tool_use_id`, and how a diagnostic names it.
#[derive(Debug)]
pub struct Found {
    /// The text to decode, as the transcript holds it.
    pub rendering: String,
    /// The result and the block it came from, for the decoder's message.
    pub label: String,
}

/// The first copy of the result met, and the line it was on.
struct Copy {
    line: u64,
    content: Option<Value>,
}

/// Read the transcript at `input`, or on standard input, and return the rendering in the
/// result of the call `id`, at position `block` of its content when that is given.
///
/// # Errors
///
/// An I/O failure, and every refusal the module docs list.
pub fn rendering(input: Option<&Path>, id: &str, block: Option<usize>) -> Result<Found> {
    let source = crate::source_label(input);
    let (mut reader, reading) = open(input)?;
    let mut line = Vec::new();
    let mut number = 0_u64;
    let mut skipped = 0_u64;
    let mut first: Option<Copy> = None;
    loop {
        line.clear();
        if reader
            .read_until(b'\n', &mut line)
            .with_context(|| reading.clone())?
            == 0
        {
            break;
        }
        number += 1;
        let record = match parse(&line) {
            Ok(Some(record)) => record,
            Ok(None) => continue,
            Err(reason) => {
                ensure!(
                    !holds(&line, id),
                    "line {number} of {source} holds the tool_use_id {id:?} but {reason}, so \
                     whether it is a copy of that result cannot be told"
                );
                skipped += 1;
                continue;
            }
        };
        for found in results(&record, id) {
            match &first {
                None => {
                    first = Some(Copy {
                        line: number,
                        content: found.cloned(),
                    });
                }
                Some(copy) => ensure!(
                    copy.content.as_ref() == found,
                    "{source} holds two results with tool_use_id {id:?} that differ, {}",
                    if copy.line == number {
                        format!("both on line {number}")
                    } else {
                        format!("on lines {} and {number}", copy.line)
                    }
                ),
            }
        }
    }
    let Some(copy) = first else {
        bail!(
            "{source} holds no tool result with tool_use_id {id:?}{}",
            match skipped {
                0 => String::new(),
                1 => " (1 line did not parse; it does not hold the id)".to_owned(),
                n => format!(" ({n} lines did not parse; none holds the id)"),
            }
        );
    };
    let result = format!("the result {id:?} on line {} of {source}", copy.line);
    pick(copy.content.as_ref(), block, &result)
}

/// The reader of the transcript, and the context of its read errors.
fn open(input: Option<&Path>) -> Result<(BufReader<Box<dyn Read>>, String)> {
    let Some(path) = input else {
        let stdin = crate::stdin_reader()?;
        return Ok((BufReader::new(stdin), "reading standard input".to_owned()));
    };
    ensure!(
        !path.is_dir(),
        "input path {} is a directory, not a file",
        path.display()
    );
    let reading = format!("reading input file {}", path.display());
    let file = fs::File::open(path).with_context(|| reading.clone())?;
    let meta = file.metadata().with_context(|| reading.clone())?;
    // A regular file is read to the length it has now; a pipe or a FIFO to its end, as
    // `--input` reads them without `--tool-use-id`.
    let reader: Box<dyn Read> = if meta.is_file() {
        Box::new(file.take(meta.len()))
    } else {
        Box::new(file)
    };
    Ok((BufReader::new(reader), reading))
}

/// One line as a record: `Ok(None)` for a blank line, and the reason it is not a JSON
/// object otherwise.
fn parse(line: &[u8]) -> Result<Option<Value>, String> {
    let text = std::str::from_utf8(line).map_err(|_| "it is not UTF-8".to_owned())?;
    let text = text.trim_ascii();
    if text.is_empty() {
        return Ok(None);
    }
    let record = json::parse(text).map_err(|err| format!("it is not JSON ({err})"))?;
    if record.as_object().is_none() {
        return Err("it is not a JSON object".to_owned());
    }
    Ok(Some(record))
}

/// Whether `line` holds the bytes of `id`.
fn holds(line: &[u8], id: &str) -> bool {
    contains(line, id.as_bytes())
}

/// Whether `needle` occurs in `haystack`. An empty needle occurs everywhere.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty()
        || haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

/// The `content` of each result in `record` whose `tool_use_id` is `id`; see the module
/// docs for what a result is.
fn results<'r>(record: &'r Value, id: &str) -> Vec<Option<&'r Value>> {
    if record.get("type").and_then(Value::as_str) != Some("user") {
        return Vec::new();
    }
    let Some(content) = record
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    content
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
        .filter(|block| result_id(block) == Some(id))
        .map(|block| block.get("content"))
        .collect()
}

/// Whether `text` opens as a rendering: the opening `bench` asks for before it decodes one.
fn opens_as_rendering(text: &str) -> bool {
    RENDERING_OPENS
        .iter()
        .any(|open| text.as_bytes().starts_with(open))
}

/// The text of a `"type": "text"` block.
fn text_of(part: &Value) -> Option<&str> {
    if part.get("type").and_then(Value::as_str) != Some("text") {
        return None;
    }
    part.get("text").and_then(Value::as_str)
}

/// The rendering in a result's `content`, chosen as the module docs say.
fn pick(content: Option<&Value>, block: Option<usize>, result: &str) -> Result<Found> {
    let found = |rendering: &str, label: String| Found {
        rendering: rendering.to_owned(),
        label,
    };
    let parts = match content {
        Some(Value::Str(text)) => {
            ensure!(
                block.is_none(),
                "{result} is one text, not an array of blocks; leave --block out"
            );
            ensure!(
                opens_as_rendering(text),
                "{}",
                no_rendering(result, [text.as_str()])
            );
            return Ok(found(text, result.to_owned()));
        }
        Some(Value::Array(parts)) => parts,
        _ => bail!("{result} holds no text"),
    };
    if let Some(index) = block {
        let Some(part) = parts.get(index) else {
            bail!(
                "{result} has {} blocks, so it has no block {index} (they count from 0)",
                parts.len()
            );
        };
        let label = format!("block {index} of {result}");
        let Some(text) = text_of(part) else {
            bail!("{label} is not a text block");
        };
        ensure!(opens_as_rendering(text), "{}", no_rendering(&label, [text]));
        return Ok(found(text, label));
    }
    let renderings: Vec<(usize, &str)> = parts
        .iter()
        .enumerate()
        .filter_map(|(index, part)| text_of(part).map(|text| (index, text)))
        .filter(|&(_, text)| opens_as_rendering(text))
        .collect();
    match renderings.as_slice() {
        [] => bail!("{}", no_rendering(result, parts.iter().filter_map(text_of))),
        [(index, text)] => Ok(found(text, format!("block {index} of {result}"))),
        several => {
            let indices: Vec<String> = several.iter().map(|(i, _)| i.to_string()).collect();
            bail!(
                "{result} holds a rendering in each of blocks {}; choose one with --block",
                indices.join(", ")
            )
        }
    }
}

/// The refusal of a result, or a block of one, with no rendering among `texts`.
fn no_rendering<'t>(what: &str, texts: impl IntoIterator<Item = &'t str>) -> String {
    let inside = texts.into_iter().any(|text| {
        RENDERING_OPENS
            .iter()
            .any(|open| contains(text.as_bytes(), open))
    });
    format!(
        "{what} holds no rendering: no text of it opens with the #tkfd1 sentinel or the \
         0.0.1 frame{}",
        if inside {
            ", and one holds that opening after other text; the hook writes a rendering as \
             the whole text"
        } else {
            ""
        }
    )
}

#[cfg(test)]
mod tests {
    use super::{holds, opens_as_rendering};

    #[test]
    fn an_id_is_found_anywhere_in_a_line_and_only_whole() {
        assert!(holds(b"{\"tool_use_id\":\"toolu_1\"", "toolu_1"));
        assert!(!holds(b"{\"tool_use_id\":\"toolu_", "toolu_1"));
        assert!(!holds(b"", "toolu_1"));
    }

    #[test]
    fn both_openings_and_nothing_else_open_a_rendering() {
        assert!(opens_as_rendering("#tkfd1 grid\n"));
        assert!(opens_as_rendering("\u{27E6}tkfd:v1:grid\u{27E7}"));
        assert!(!opens_as_rendering(" #tkfd1 grid\n"));
        assert!(!opens_as_rendering("#tkfd1"));
        assert!(!opens_as_rendering("{\"a\":1}"));
    }
}
