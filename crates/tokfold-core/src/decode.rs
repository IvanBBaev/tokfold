//! Reading a rendering back into JSON.
//!
//! A [rendering](crate::Artifact::rendering) is what the model reads; the
//! [archive](crate::Artifact::archive) is what restores the input byte for byte. This
//! module is the other direction for the rendering: [`decode`] takes a rendering's
//! text and rebuilds the JSON it describes, without the archive. It is for a caller
//! that kept only what the model saw — a transcript, a log line, a tool result — and
//! needs the data back as JSON.
//!
//! # What it returns
//!
//! The JSON the rendering describes, **semantically equal to the input, not
//! necessarily equal to its bytes**. Every value lexeme is copied verbatim from the
//! rendering, so numbers keep the input's spelling (`1.0` stays `1.0`) and objects
//! their key order and duplicate keys, whichever encoder wrote it. Strings keep the
//! input's escapes under every encoder but one: minification canonicalizes string
//! escapes before the decoder sees them, so a `min` rendering writes, and gives back,
//! `"\u0041\/"` as `"A/"`. It leaves two kinds of string as written: one that
//! [`never_compress`](crate::never_compress) protects, and one holding a lone surrogate
//! escape. What is lost besides is the input's insignificant whitespace,
//! because every encoder but passthrough writes minified JSON. A passthrough rendering
//! of one document is the input itself and comes back byte for byte. For each tag:
//!
//! | rendering | [`Decoded::encoder`] | [`Decoded::json`] |
//! |---|---|---|
//! | no sentinel (passthrough) | [`EncoderId::PASSTHROUGH`] | the text itself when it is one JSON document; the records array when it is JSON Lines |
//! | `#tkfd1 min` | [`EncoderId::E1_MINIFY`] | the body as it stands, which is the minified input with its string escapes canonicalized, and a newline added after the rendering's end if one was |
//! | `#tkfd1 tbl` | [`EncoderId::E2_TABULAR`] | the minified input |
//! | `#tkfd1 jsonl` | [`EncoderId::E4_JSONL`] | the minified records array |
//! | `#tkfd1 grid` | [`EncoderId::E5_GRID`] | the minified input |
//! | `#tkfd1 refs` | [`EncoderId::E3_REFS`] | the minified input, every reference replaced by its legend entry and every escaped value unescaped |
//!
//! A JSON Lines input is a sequence of documents, not one, so what comes back for it
//! is the array of its records — `[`, each record, joined by `,`, then `]` — the same
//! array the record encoder rendered. Blank lines and the line structure are not in
//! a rendering, so they are not in what [`decode`] returns either; only the archive
//! has them.
//!
//! The frame renderings written before the `#tkfd1 <tag>` sentinel, which open with
//! `⟦tkfd:v1:<tag>⟧` (`raw`, `min`, `tbl` or `jsonl`), decode the same way: their
//! bodies are the same grammar, and `raw` is the passthrough rendering behind a frame.
//!
//! # What it promises
//!
//! * **Every rendering [`Compressor::compress`](crate::Compressor::compress) writes
//!   decodes** to JSON semantically equal to its input (for JSON Lines, to the records
//!   array), under the same [`Config`](crate::Config) limits. It still does when the
//!   newline a rendering ends in was trimmed, or when one was added after its end. One
//!   trimmed text is refused: a `grid` or `refs` rendering whose last cell is a number,
//!   because it looks the same as one that lost digits too.
//! * **Every other text is an error or valid JSON within the limits.** The decoder
//!   never panics, and what it returns always parses under the configured depth — one
//!   level more for a records array, the level the array itself adds (an array from a
//!   `jsonl` rendering or from JSON Lines passed through; a `jsonl` body edited into
//!   an object gets no extra level) — and
//!   is never longer than the configured input limit plus 2 bytes. It checks each
//!   grammar's structure and validates the rebuilt JSON, but it does not promise to
//!   reject every text the encoders would not have written: a body edited into
//!   another valid body decodes to whatever that body describes.
//! * **Bounded work.** Decoding is linear in the rendering plus the output, and the
//!   output is refused as soon as it would pass the limit, so a row count or a
//!   constant column that would expand without bound is
//!   [`OutputTooLarge`](DecodeError::OutputTooLarge), not an allocation; a
//!   passthrough body longer than the limit is
//!   [`PassthroughTooLarge`](DecodeError::PassthroughTooLarge) before it is parsed.
//!   Nothing is preallocated from a count the text states.
//!
//! The archive is still the only byte-exact path back: see
//! [`Compressor::decompress`](crate::Compressor::decompress).

use std::collections::BTreeMap;

use crate::compressor::{DEFAULT_MAX_DEPTH, DEFAULT_MAX_INPUT_BYTES, EncoderId};
use crate::encoder::{
    REFS_EXPLANATION, REFS_LEGEND_OPEN, SENTINEL_OPEN, is_reference_shaped, reference_index,
};
use crate::error::{CompressError, DecodeError};
use crate::ndjson;
use crate::tape::{self, NodeKind};

/// The opening of the frame line renderings carried before the `#tkfd1 <tag>`
/// sentinel: `⟦tkfd:v1:`, then the tag, then `⟧` and a newline.
const LEGACY_OPEN: &str = "\u{27E6}tkfd:v1:";
/// The close of the legacy frame line, before its newline.
const LEGACY_CLOSE: char = '\u{27E7}';
/// How many characters of an unknown tag [`DecodeError::UnknownTag`] keeps.
const TAG_KEEP_CHARS: usize = 40;
/// How many bytes of a bad reference [`DecodeError::BadReference`] keeps.
const LEXEME_KEEP_BYTES: usize = 32;
/// How much longer than its input a JSON Lines records array can be: its brackets.
const RECORDS_ARRAY_GROWTH: usize = 2;

/// A decoded rendering: the encoder that wrote it and the JSON it describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    encoder: EncoderId,
    json: String,
}

impl Decoded {
    /// The encoder whose rendering this was, read from its sentinel line
    /// ([`EncoderId::PASSTHROUGH`] when there is none).
    pub const fn encoder(&self) -> EncoderId {
        self.encoder
    }

    /// The decoded JSON. See the [module docs](self) for what it equals.
    pub fn json(&self) -> &str {
        &self.json
    }

    /// The decoded JSON, by value.
    pub fn into_json(self) -> String {
        self.json
    }
}

/// Decode a rendering under the default limits (16 MiB of input, 512 levels of
/// nesting). [`Compressor::decode`](crate::Compressor::decode) applies a
/// [`Config`](crate::Config)'s limits instead.
///
/// # Errors
///
/// A [`DecodeError`] saying why `rendering` is not a rendering this build reads back:
/// see the [module docs](self) for what is checked.
pub fn decode(rendering: &[u8]) -> Result<Decoded, DecodeError> {
    decode_with(rendering, DEFAULT_MAX_INPUT_BYTES, DEFAULT_MAX_DEPTH)
}

/// [`decode`] under an input limit and a depth limit, as configured.
pub(crate) fn decode_with(
    rendering: &[u8],
    max_input_bytes: usize,
    max_depth: usize,
) -> Result<Decoded, DecodeError> {
    let text = core::str::from_utf8(rendering).map_err(|e| DecodeError::NotUtf8 {
        byte_offset: e.valid_up_to(),
    })?;
    let limits = Limits {
        output: max_input_bytes.saturating_add(RECORDS_ARRAY_GROWTH),
        depth: max_depth,
    };
    if let Some(rest) = text.strip_prefix(SENTINEL_OPEN) {
        let Some(end) = rest.find('\n') else {
            return Err(malformed(text.len(), "the sentinel line has no newline"));
        };
        let tag = rest.get(..end).unwrap_or_default();
        let at = SENTINEL_OPEN.len() + end + 1;
        let body = text.get(at..).unwrap_or_default();
        return match tag {
            "min" => minified(body, limits),
            "tbl" => blocks(
                body,
                at,
                EncoderId::E2_TABULAR,
                limits,
                &mut Table::default(),
            ),
            "jsonl" => blocks(body, at, EncoderId::E4_JSONL, limits, &mut Table::default()),
            "grid" => blocks(body, at, EncoderId::E5_GRID, limits, &mut Grid::default()),
            "refs" => refs(body, at, limits),
            other => Err(unknown_tag(other)),
        };
    }
    if let Some(rest) = text.strip_prefix(LEGACY_OPEN) {
        let line = rest.split('\n').next().unwrap_or_default();
        let (Some(tag), true) = (line.strip_suffix(LEGACY_CLOSE), rest.len() > line.len()) else {
            return Err(malformed(0, "the legacy frame line is not closed"));
        };
        let at = LEGACY_OPEN.len() + line.len() + 1;
        let body = text.get(at..).unwrap_or_default();
        return match tag {
            // The frame line is a sentinel, so a body that is neither JSON nor JSON
            // Lines breaks the frame's grammar rather than being "not a rendering".
            "raw" => passthrough(body, at, limits).map_err(|e| match e {
                DecodeError::NotARendering { byte_offset, .. } => malformed(
                    byte_offset,
                    "a legacy raw frame's body is neither JSON nor JSON Lines",
                ),
                other => other,
            }),
            "min" => minified(body, limits),
            "tbl" => blocks(
                body,
                at,
                EncoderId::E2_TABULAR,
                limits,
                &mut Table::default(),
            ),
            "jsonl" => blocks(body, at, EncoderId::E4_JSONL, limits, &mut Table::default()),
            other => Err(unknown_tag(other)),
        };
    }
    passthrough(text, 0, limits)
}

/// The two limits a decode runs under.
#[derive(Clone, Copy)]
struct Limits {
    /// The most bytes the decoded JSON may hold.
    output: usize,
    /// The configured depth; a records array is allowed one more level.
    depth: usize,
}

fn malformed(byte_offset: usize, reason: &'static str) -> DecodeError {
    DecodeError::Malformed {
        byte_offset,
        reason,
    }
}

fn unknown_tag(tag: &str) -> DecodeError {
    DecodeError::UnknownTag {
        tag: tag.chars().take(TAG_KEEP_CHARS).collect(),
    }
}

/// A parse failure of the rebuilt text, in decode terms.
fn rebuilt_error(error: CompressError) -> DecodeError {
    match error {
        CompressError::InvalidJson { byte_offset, msg } => {
            DecodeError::InvalidJson { byte_offset, msg }
        }
        CompressError::DepthExceeded { depth, limit } => {
            DecodeError::DepthExceeded { depth, limit }
        }
        CompressError::InputTooLarge { limit, .. } => DecodeError::OutputTooLarge { limit },
        CompressError::NotUtf8 { byte_offset } => DecodeError::InvalidJson {
            byte_offset,
            msg: "not UTF-8".to_owned(),
        },
    }
}

/// Validate the rebuilt JSON and wrap it.
fn finish(json: String, encoder: EncoderId, depth: usize) -> Result<Decoded, DecodeError> {
    tape::parse(&json, depth).map_err(rebuilt_error)?;
    Ok(Decoded { encoder, json })
}

/// The depth a rendering's rebuilt JSON is checked at: one more for the records array.
/// Only an array gets the extra level — an array within the configured depth plus one
/// is exactly an array of records each within the configured depth — so a `jsonl`
/// body edited into an object is held to the configured depth like any other.
fn depth_for(encoder: EncoderId, json: &str, limits: Limits) -> usize {
    if encoder.0 == EncoderId::E4_JSONL.0 && json.starts_with('[') {
        limits.depth.saturating_add(1)
    } else {
        limits.depth
    }
}

/// A passthrough body — no sentinel, or behind a legacy `raw` frame — is the input
/// itself, one JSON document or JSON Lines. A body longer than the limit is refused
/// on its length, unparsed (see [`DecodeError::PassthroughTooLarge`]).
fn passthrough(text: &str, at: usize, limits: Limits) -> Result<Decoded, DecodeError> {
    if text.len() > limits.output {
        return Err(DecodeError::PassthroughTooLarge {
            len: text.len(),
            limit: limits.output,
        });
    }
    match tape::parse(text, limits.depth) {
        Ok(_) => Ok(Decoded {
            encoder: EncoderId::PASSTHROUGH,
            json: text.to_owned(),
        }),
        Err(CompressError::InvalidJson { byte_offset, msg }) => {
            match ndjson::records(text, limits.depth) {
                Some(records) if records.array.len() > limits.output => {
                    Err(DecodeError::OutputTooLarge {
                        limit: limits.output,
                    })
                }
                Some(records) => Ok(Decoded {
                    encoder: EncoderId::PASSTHROUGH,
                    json: records.array,
                }),
                None => Err(DecodeError::NotARendering {
                    byte_offset: at.saturating_add(byte_offset),
                    msg,
                }),
            }
        }
        Err(other) => Err(rebuilt_error(other)),
    }
}

/// `min`: the body is the minified input.
fn minified(body: &str, limits: Limits) -> Result<Decoded, DecodeError> {
    if body.len() > limits.output {
        return Err(DecodeError::OutputTooLarge {
            limit: limits.output,
        });
    }
    finish(body.to_owned(), EncoderId::E1_MINIFY, limits.depth)
}

/// The decoded text under construction: refused as soon as it would pass the limit,
/// and, for a `refs` body, with every value reference resolved on the way in.
struct Out<'a> {
    buf: String,
    limit: usize,
    /// The `refs` legend's entries, verbatim lexemes; `None` outside a `refs` body.
    legend: Option<Vec<&'a str>>,
}

impl<'a> Out<'a> {
    const fn new(limit: usize, legend: Option<Vec<&'a str>>) -> Self {
        Self {
            buf: String::new(),
            limit,
            legend,
        }
    }

    /// Append `text` unchanged.
    fn raw(&mut self, text: &str) -> Result<(), DecodeError> {
        if self.buf.len().saturating_add(text.len()) > self.limit {
            return Err(DecodeError::OutputTooLarge { limit: self.limit });
        }
        self.buf.push_str(text);
        Ok(())
    }

    /// Append a fragment of minified JSON copied from the body: unchanged, except in
    /// a `refs` body, where a value `"$N"` becomes legend entry `N` and an escaped
    /// value (`"$$N"`, two or more `$`) loses one `$`. A string followed by `:` is a
    /// key, and keys are never substituted.
    fn json(&mut self, fragment: &str) -> Result<(), DecodeError> {
        let Some(legend) = self.legend.take() else {
            return self.raw(fragment);
        };
        let result = self.substituted(fragment, &legend);
        self.legend = Some(legend);
        result
    }

    fn substituted(&mut self, fragment: &str, legend: &[&str]) -> Result<(), DecodeError> {
        let bytes = fragment.as_bytes();
        let mut copied = 0usize;
        let mut i = 0usize;
        while let Some(&byte) = bytes.get(i) {
            if byte != b'"' {
                i += 1;
                continue;
            }
            let start = i;
            let end = string_end(bytes, start);
            i = end;
            if bytes.get(end) == Some(&b':') {
                continue;
            }
            let Some(lexeme) = fragment.get(start..end) else {
                continue;
            };
            if !is_reference_shaped(lexeme) {
                continue;
            }
            self.raw(fragment.get(copied..start).unwrap_or_default())?;
            if lexeme.as_bytes().get(2) == Some(&b'$') {
                self.raw("\"")?;
                self.raw(lexeme.get(2..).unwrap_or_default())?;
            } else {
                let entry = reference_index(lexeme).and_then(|n| legend.get(n));
                let Some(entry) = entry else {
                    return Err(DecodeError::BadReference {
                        lexeme: lexeme.get(..LEXEME_KEEP_BYTES).unwrap_or(lexeme).to_owned(),
                        entries: legend.len(),
                    });
                };
                self.raw(entry)?;
            }
            copied = end;
        }
        self.raw(fragment.get(copied..).unwrap_or_default())
    }
}

/// One past the closing quote of the string opening at `start`, or the length when
/// it is not closed. A backslash takes the byte after it, so `\"` does not close.
fn string_end(bytes: &[u8], start: usize) -> usize {
    closed_string_end(bytes, start).unwrap_or(bytes.len())
}

/// One past the closing quote of the string opening at `start`, or `None` when it is
/// not closed.
fn closed_string_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start.saturating_add(1);
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'"' => return Some(i + 1),
            b'\\' => i = i.saturating_add(2),
            _ => i += 1,
        }
    }
    None
}

/// Commas at the top level of `text` — outside strings, brackets and braces — split
/// it; each piece comes with its byte offset into `text`.
struct TopLevel<'a> {
    text: &'a str,
    at: usize,
    done: bool,
}

impl<'a> TopLevel<'a> {
    const fn new(text: &'a str) -> Self {
        Self {
            text,
            at: 0,
            done: false,
        }
    }
}

impl<'a> Iterator for TopLevel<'a> {
    type Item = (usize, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let bytes = self.text.as_bytes();
        let start = self.at;
        let mut depth = 0usize;
        let mut i = start;
        while let Some(&byte) = bytes.get(i) {
            match byte {
                b'"' => {
                    i = string_end(bytes, i);
                    continue;
                }
                b'[' | b'{' => depth = depth.saturating_add(1),
                b']' | b'}' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => {
                    self.at = i + 1;
                    return Some((start, self.text.get(start..i).unwrap_or_default()));
                }
                _ => {}
            }
            i += 1;
        }
        self.done = true;
        Some((start, self.text.get(start..).unwrap_or_default()))
    }
}

/// How one block grammar reads its header and its rows.
trait Rows<'a> {
    /// Read the column list, `[…]` with its brackets, at rendering offset `at`.
    fn header(&mut self, list: &'a str, at: usize) -> Result<(), DecodeError>;
    /// Write one row, the line at rendering offset `at`, as a JSON object.
    fn row(&mut self, row: &'a str, at: usize, out: &mut Out<'a>) -> Result<(), DecodeError>;
}

/// The block grammar E2, E4 and E5 share: a line of JSON text, then any number of
/// (header, rows, line of JSON text), at least one; each block becomes the array it
/// replaced.
fn blocks<'a, R: Rows<'a>>(
    body: &'a str,
    at: usize,
    encoder: EncoderId,
    limits: Limits,
    rows: &mut R,
) -> Result<Decoded, DecodeError> {
    let mut out = Out::new(limits.output, None);
    write_blocks(body, at, &mut out, rows)?;
    let depth = depth_for(encoder, &out.buf, limits);
    finish(out.buf, encoder, depth)
}

fn write_blocks<'a, R: Rows<'a>>(
    body: &'a str,
    at: usize,
    out: &mut Out<'a>,
    rows: &mut R,
) -> Result<(), DecodeError> {
    let end = at.saturating_add(body.len());
    let mut lines = body.split('\n');
    let mut next_at = at;
    let mut take = |lines: &mut core::str::Split<'a, char>| {
        lines.next().map(|line| {
            let line_at = next_at;
            next_at = next_at.saturating_add(line.len()).saturating_add(1);
            (line_at, line)
        })
    };
    let (text_at, text) = take(&mut lines).unwrap_or((at, ""));
    json_text(text, text_at, out)?;
    let mut count_blocks = 0usize;
    while let Some((header_at, header)) = take(&mut lines) {
        // One newline more than the encoder wrote, as `echo` adds, leaves an empty line
        // where the next header would be. It is JSON whitespace after the document.
        if header.is_empty() && header_at == end && count_blocks > 0 {
            break;
        }
        let (count, list, list_at) = block_header(header, header_at)?;
        rows.header(list, list_at)?;
        out.raw("[")?;
        let mut n = 0usize;
        let mut ending = header;
        while n < count {
            // The empty segment `split` yields after a final newline is the end of the
            // input, not a row: a block cut short there has fewer rows, whichever way
            // its last row ended.
            let Some((row_at, row)) =
                take(&mut lines).filter(|&(at, row)| !(row.is_empty() && at == end))
            else {
                return Err(malformed(end, "a block has fewer rows than its count"));
            };
            if n > 0 {
                out.raw(",")?;
            }
            rows.row(row, row_at, out)?;
            ending = row;
            n += 1;
        }
        out.raw("]")?;
        // The JSON after the last block is empty when the block is the whole document,
        // so the rendering ends in a newline, and a caller that trims the text (a shell's
        // `$(…)` does) loses it. The missing line reads as the empty one. A document that
        // still needed its closing brackets is refused when the rebuilt JSON is parsed.
        // A grid row has no closing bracket, so one that ends in a digit may have been cut
        // inside its last number, and reading it would return a wrong value.
        let (text_at, text) = match take(&mut lines) {
            Some(line) => line,
            None if ending.ends_with(|c: char| c.is_ascii_digit()) => {
                return Err(malformed(
                    end,
                    "the text ends in a number that may have been cut short",
                ));
            }
            None => (end, ""),
        };
        json_text(text, text_at, out)?;
        count_blocks += 1;
    }
    if count_blocks == 0 {
        return Err(malformed(at, "the body holds no block"));
    }
    Ok(())
}

/// A line of the JSON around the blocks. It must not look like a block line, or a
/// miscounted row would be read as text.
fn json_text<'a>(text: &'a str, at: usize, out: &mut Out<'a>) -> Result<(), DecodeError> {
    if text.starts_with(['#', '+', '*']) {
        return Err(malformed(at, "a block line where JSON text belongs"));
    }
    out.json(text)
}

/// `#<N>[…]`: the row count, and the column list with its brackets and its offset.
fn block_header(line: &str, at: usize) -> Result<(usize, &str, usize), DecodeError> {
    let Some(rest) = line.strip_prefix('#') else {
        return Err(malformed(at, "a block header does not open with #"));
    };
    let open = rest.find('[').unwrap_or(rest.len());
    let digits = rest.get(..open).unwrap_or_default();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(malformed(at, "a block header has no row count"));
    }
    if digits.len() > 1 && digits.starts_with('0') {
        return Err(malformed(at, "a block row count has a leading zero"));
    }
    let Ok(count) = digits.parse::<usize>() else {
        return Err(malformed(at, "a block row count does not fit in usize"));
    };
    let list = rest.get(open..).unwrap_or_default();
    if !list.ends_with(']') {
        return Err(malformed(at, "a block header does not close with ]"));
    }
    if list.len() <= 2 {
        return Err(malformed(at, "a block header has no columns"));
    }
    Ok((count, list, at + 1 + open))
}

/// E2's and E4's rows: the header is a JSON array of key lexemes; a plain row
/// `+[…]` holds one value per key, a deviating row `*{…}` is the object itself.
#[derive(Default)]
struct Table<'a> {
    keys: Vec<&'a str>,
}

impl<'a> Rows<'a> for Table<'a> {
    fn header(&mut self, list: &'a str, at: usize) -> Result<(), DecodeError> {
        const NOT_KEYS: &str = "a table header is not a JSON array of strings";
        let tape = tape::parse(list, 1).map_err(|_| malformed(at, NOT_KEYS))?;
        self.keys.clear();
        for node in tape.nodes().get(1..).unwrap_or_default() {
            match node.kind {
                NodeKind::String => {
                    let span = node.span.start as usize..node.span.end as usize;
                    self.keys.push(list.get(span).unwrap_or_default());
                }
                NodeKind::ArrayEnd if node.depth == 0 => {}
                _ => return Err(malformed(at, NOT_KEYS)),
            }
        }
        if self.keys.is_empty() {
            return Err(malformed(at, "a block header has no columns"));
        }
        Ok(())
    }

    fn row(&mut self, row: &'a str, at: usize, out: &mut Out<'a>) -> Result<(), DecodeError> {
        if let Some(object) = row.strip_prefix('*') {
            return deviating(object, at, out);
        }
        let Some(cells) = row
            .strip_prefix("+[")
            .and_then(|rest| rest.strip_suffix(']'))
        else {
            return Err(malformed(at, "a table row is neither +[…] nor *{…}"));
        };
        let mut cells = TopLevel::new(cells);
        out.raw("{")?;
        for (n, key) in self.keys.iter().enumerate() {
            let Some((cell_at, cell)) = cells.next() else {
                return Err(malformed(at, "a plain row has fewer cells than its header"));
            };
            if cell.is_empty() {
                return Err(malformed(at + 2 + cell_at, "a row cell is empty"));
            }
            if n > 0 {
                out.raw(",")?;
            }
            out.raw(key)?;
            out.raw(":")?;
            out.json(cell)?;
        }
        if cells.next().is_some() {
            return Err(malformed(at, "a plain row has more cells than its header"));
        }
        out.raw("}")
    }
}

/// `*{…}`: a deviating row is the element itself.
fn deviating<'a>(object: &'a str, at: usize, out: &mut Out<'a>) -> Result<(), DecodeError> {
    if !object.starts_with('{') || !object.ends_with('}') {
        return Err(malformed(at, "a deviating row is not an object"));
    }
    out.json(object)
}

/// The root of a grid's column tree.
const ROOT: usize = 0;

/// One node of a grid's column tree: a key, and either a leaf column or the keys
/// flattened under it.
struct Column<'a> {
    /// The key lexeme, quotes included (empty at the root).
    key: &'a str,
    parent: usize,
    children: Vec<usize>,
    leaf: bool,
    /// The row this node was last marked present in; a node is written only when
    /// it is marked in the current row.
    mark: u64,
    /// A leaf's cell in the row that last marked it.
    cell: &'a str,
}

impl<'a> Column<'a> {
    const fn new(key: &'a str, parent: usize, leaf: bool) -> Self {
        Self {
            key,
            parent,
            children: Vec::new(),
            leaf,
            mark: 0,
            cell: "",
        }
    }
}

/// E5's rows: a header of paths, each a leaf column of a key tree. Building the tree
/// once makes each row cost its own length plus its output; a reader that nested
/// every row's cells by searching the members it had so far would cost the square of
/// the header width per row.
#[derive(Default)]
struct Grid<'a> {
    columns: Vec<Column<'a>>,
    children: BTreeMap<(usize, &'a str), usize>,
    /// The leaves a plain row's cells fill, in header order.
    varying: Vec<usize>,
    /// The constant columns present in every plain row, with their cells.
    constant: Vec<(usize, &'a str)>,
    generation: u64,
    stack: Vec<(usize, usize, bool)>,
}

impl<'a> Grid<'a> {
    /// Add one header column — `path` or `path=cell` — to the tree.
    fn column(&mut self, text: &'a str, at: usize) -> Result<(), DecodeError> {
        let bytes = text.as_bytes();
        let mut segments: Vec<&'a str> = Vec::new();
        let mut i = 0usize;
        let constant = loop {
            let start = i;
            if bytes.get(i) == Some(&b'"') {
                let Some(end) = closed_string_end(bytes, i) else {
                    return Err(malformed(at + start, "a column key is not a closed string"));
                };
                i = end;
            } else {
                while bytes.get(i).is_some_and(|&b| is_bare_byte(b)) {
                    i += 1;
                }
                if !bytes.get(start).is_some_and(|&b| is_bare_start(b)) {
                    return Err(malformed(
                        at + start,
                        "a column path has an empty or bad segment",
                    ));
                }
            }
            segments.push(segment_key(text.get(start..i).unwrap_or_default()));
            match bytes.get(i) {
                Some(b'.') => i += 1,
                Some(b'=') => {
                    let cell = text.get(i + 1..).unwrap_or_default();
                    if cell.is_empty() {
                        return Err(malformed(at + i, "a constant column has no cell"));
                    }
                    break Some(cell);
                }
                None => break None,
                Some(_) => {
                    return Err(malformed(at + i, "a column path holds an unexpected byte"));
                }
            }
        };
        // A column absent from every plain row contributes nothing to any row.
        if constant == Some("~") {
            return Ok(());
        }
        let last = segments.len().saturating_sub(1);
        let mut node = ROOT;
        for (depth, segment) in segments.into_iter().enumerate() {
            let leaf = depth == last;
            if let Some(&child) = self.children.get(&(node, segment)) {
                let column = self.columns.get(child);
                if leaf || column.is_none_or(|c| c.leaf) {
                    return Err(malformed(at, "a column path collides with another"));
                }
                let latest = self.columns.get(node).and_then(|c| c.children.last());
                if latest != Some(&child) {
                    return Err(malformed(
                        at,
                        "a flattened key's columns are not contiguous",
                    ));
                }
                node = child;
                continue;
            }
            let child = self.columns.len();
            self.columns.push(Column::new(segment, node, leaf));
            if let Some(parent) = self.columns.get_mut(node) {
                parent.children.push(child);
            }
            self.children.insert((node, segment), child);
            node = child;
        }
        match constant {
            Some(cell) => self.constant.push((node, cell)),
            None => self.varying.push(node),
        }
        Ok(())
    }

    /// Mark `leaf` and its ancestors present in the current row.
    fn mark(&mut self, leaf: usize, cell: &'a str) {
        if let Some(column) = self.columns.get_mut(leaf) {
            column.cell = cell;
        }
        let mut node = leaf;
        while let Some(column) = self.columns.get_mut(node) {
            if column.mark == self.generation {
                break;
            }
            column.mark = self.generation;
            if node == ROOT {
                break;
            }
            node = column.parent;
        }
    }

    /// Write the marked part of the tree as one object, without recursion.
    fn emit(&mut self, out: &mut Out<'a>) -> Result<(), DecodeError> {
        self.stack.clear();
        self.stack.push((ROOT, 0, false));
        out.raw("{")?;
        while let Some(&(node, next, wrote)) = self.stack.last() {
            let child = self
                .columns
                .get(node)
                .and_then(|c| c.children.get(next))
                .copied();
            let Some(child) = child else {
                out.raw("}")?;
                self.stack.pop();
                continue;
            };
            let Some(column) = self.columns.get(child) else {
                break;
            };
            let present = column.mark == self.generation;
            if let Some(top) = self.stack.last_mut() {
                top.1 += 1;
                top.2 = wrote || present;
            }
            if !present {
                continue;
            }
            if wrote {
                out.raw(",")?;
            }
            if column.key.starts_with('"') {
                out.raw(column.key)?;
            } else {
                out.raw("\"")?;
                out.raw(column.key)?;
                out.raw("\"")?;
            }
            out.raw(":")?;
            if column.leaf {
                out.json(column.cell)?;
            } else {
                out.raw("{")?;
                self.stack.push((child, 0, false));
            }
        }
        Ok(())
    }
}

/// Whether `byte` may continue a bare path segment.
const fn is_bare_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

/// Whether `byte` may open a bare path segment.
const fn is_bare_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

/// The tree key of a path segment. A bare segment stands for the key lexeme with
/// quotes around it, so a quoted lexeme whose content could have been written bare
/// is the same key and is stored without its quotes; [`Grid::emit`] puts them back.
fn segment_key(segment: &str) -> &str {
    let inner = segment
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'));
    match inner {
        Some(inner)
            if inner.bytes().next().is_some_and(is_bare_start)
                && inner.bytes().all(is_bare_byte) =>
        {
            inner
        }
        _ => segment,
    }
}

impl<'a> Rows<'a> for Grid<'a> {
    fn header(&mut self, list: &'a str, at: usize) -> Result<(), DecodeError> {
        self.columns.clear();
        self.children.clear();
        self.varying.clear();
        self.constant.clear();
        self.columns.push(Column::new("", ROOT, false));
        let inner = list
            .get(1..list.len().saturating_sub(1))
            .unwrap_or_default();
        for (column_at, column) in TopLevel::new(inner) {
            self.column(column, at + 1 + column_at)?;
        }
        Ok(())
    }

    fn row(&mut self, row: &'a str, at: usize, out: &mut Out<'a>) -> Result<(), DecodeError> {
        if let Some(object) = row.strip_prefix('*') {
            return deviating(object, at, out);
        }
        let Some(rest) = row.strip_prefix('+') else {
            return Err(malformed(at, "a grid row is neither +… nor *{…}"));
        };
        self.generation += 1;
        let mut cells = TopLevel::new(rest);
        if rest.is_empty() {
            cells.done = true;
        }
        for n in 0..self.varying.len() {
            let Some((cell_at, cell)) = cells.next() else {
                return Err(malformed(at, "a plain row has fewer cells than its header"));
            };
            if cell.is_empty() {
                return Err(malformed(at + 1 + cell_at, "a row cell is empty"));
            }
            if cell != "~" {
                let leaf = self.varying.get(n).copied().unwrap_or(ROOT);
                self.mark(leaf, cell);
            }
        }
        if cells.next().is_some() {
            return Err(malformed(at, "a plain row has more cells than its header"));
        }
        for n in 0..self.constant.len() {
            if let Some(&(leaf, cell)) = self.constant.get(n) {
                self.mark(leaf, cell);
            }
        }
        self.emit(out)
    }
}

/// `refs`: the explanation line, the legend line, then an E5 body or one line of
/// minified JSON, with references resolved against the legend.
fn refs(body: &str, at: usize, limits: Limits) -> Result<Decoded, DecodeError> {
    let Some(rest) = body.strip_prefix(REFS_EXPLANATION) else {
        return Err(malformed(
            at,
            "the refs explanation line is missing or altered",
        ));
    };
    let legend_at = at + REFS_EXPLANATION.len();
    let line = rest.split('\n').next().unwrap_or_default();
    if rest.len() == line.len() {
        return Err(malformed(legend_at, "the refs legend line has no newline"));
    }
    // `$=` then a JSON array of the entries.
    let prefix = REFS_LEGEND_OPEN.len() - 1;
    let not_legend = || {
        malformed(
            legend_at,
            "the refs legend is not $= and a JSON array of strings",
        )
    };
    let list = line
        .strip_prefix(REFS_LEGEND_OPEN.get(..prefix).unwrap_or_default())
        .filter(|list| list.starts_with('['))
        .ok_or_else(not_legend)?;
    let tape = tape::parse(list, 1).map_err(|_| not_legend())?;
    let mut legend = Vec::new();
    for node in tape.nodes().get(1..).unwrap_or_default() {
        match node.kind {
            NodeKind::String => {
                let span = node.span.start as usize..node.span.end as usize;
                legend.push(list.get(span).unwrap_or_default());
            }
            NodeKind::ArrayEnd if node.depth == 0 => {}
            _ => return Err(not_legend()),
        }
    }
    let data_at = legend_at + line.len() + 1;
    let data = rest.get(line.len() + 1..).unwrap_or_default();
    let mut out = Out::new(limits.output, Some(legend));
    // A grid has a newline before its first block, so a body whose only newline ends it
    // is minified JSON with one newline added after it, as `echo` adds.
    let document = data.strip_suffix('\n').unwrap_or(data);
    if document.contains('\n') {
        write_blocks(data, data_at, &mut out, &mut Grid::default())?;
    } else {
        out.json(document)?;
    }
    finish(out.buf, EncoderId::E3_REFS, limits.depth)
}
