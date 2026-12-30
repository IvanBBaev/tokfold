//! `tokfold verify <ORIGINAL> <RENDERING>`: whether a rendering gives its original back.
//!
//! RENDERING is decoded as `expand --rendering` decodes it, through
//! [`Compressor::decode`] under the same limits, and the JSON it describes is
//! compared with ORIGINAL by [`value_tree_eq`], ORIGINAL first. The rule, and the term
//! "equal as value trees", are defined once, in the module docs of
//! [`tokfold_core::value_tree`]. The exit code says which of three answers it is:
//!
//! * **`0`, equal.**
//! * **`4`, different**: both files were read, ORIGINAL is JSON, RENDERING decodes, and
//!   what it decodes to is not ORIGINAL. `cmp` and `diff` say this with `1`, and `1` is
//!   taken: the npm launcher exits `1` when tokfold never ran (`npm/tokfold/README.md`,
//!   "Exit codes"), so through it a `1` would tell a broken installation from a broken
//!   rendering by nothing. `2` is clap's usage error and the CLI's bad input, `3` an
//!   undecodable archive or rendering, and `128 + N` a signal death through the
//!   launcher; `4` is the lowest code no layer gives.
//! * **`2` or `3`, no answer.** `2` is the CLI's code for bad input: a file that cannot be
//!   read, an ORIGINAL that is neither one JSON text nor JSON Lines, a standard output that
//!   is one of the two files, a usage error, and also an answer that could not be written
//!   (a reader that has gone is not that: the exit is then the answer's). `3` is the code
//!   `expand --rendering` gives a RENDERING that does not decode, and it means the same
//!   here. RENDERING is decoded first, so when both files are wrong the exit is `3`.
//!
//! # JSON Lines
//!
//! The engine accepts a JSON Lines input and renders it as the array of its records
//! (`crates/tokfold-core/FORMAT.md`, "`jsonl`"), and
//! [`tokfold_core::decode`](fn@tokfold_core::decode) returns that array, while
//! [`value_tree_eq`] refuses a JSON Lines text as trailing data. So when
//! ORIGINAL is refused as one JSON text it is read again under the rule of the core's
//! `ndjson` module, the same rule FORMAT.md states: split at every line feed, skip a line
//! that holds only spaces, tabs and carriage returns, require one JSON text on every
//! other line and at least two such lines. If it is JSON Lines, the array of its records
//! (`[`, each line verbatim, joined by `,`, then `]`) is what is compared. If it is not,
//! the refusal of the whole text is reported, as the engine reports it.
//!
//! FORMAT.md also tells which kind of input a rendering describes, and that is compared
//! too, so that an array and a JSON Lines text with the same records are not taken for
//! each other. A `jsonl` rendering is of a JSON Lines input. A passthrough rendering "is
//! the input, unchanged", so it is of JSON Lines when its text is JSON Lines. Every other
//! tag is of one JSON document. [`describes_records`] tells the passthrough case by the
//! decoded JSON. For one document it is the passthrough text itself, which ends the
//! rendering (the 0.0.1 frame `raw` puts its frame line in front of it). For JSON Lines
//! it is the records array, which never ends the rendering. The array ends in `]`; a
//! passthrough text that ends in a blank line ends in a line feed, a space, a tab or a
//! carriage return; and one that ends in its last record `L` ends in `\nL`, there being a
//! record before it, while the array's last `len(L) + 1` bytes are `L]`, whose first byte
//! is not a line feed.
//!
//! The core is not changed for any of this: the records rule is repeated here, in
//! [`records_array`], and pinned against the engine by the tests in `tests/verify.rs`
//! that verify renderings `compress` wrote for JSON Lines.
//!
//! # Files and streams
//!
//! Both files are read whole by [`crate::read_source`], the reader of `compress`, `expand`
//! and `stats`: a symlink is followed, a directory is refused, and standard input is read
//! only when a path names it (`/dev/stdin`), a pipe included, so `tokfold compress -i
//! a.json | tokfold verify a.json /dev/stdin` works. When the two paths are one file by
//! [`crate::input_identity`] — the same path twice, a link, or `/dev/stdin` and the file
//! redirected to it — the file is read once and its bytes used for both, because a second
//! read of a pipe finds nothing left, and nor does a second open of `/dev/stdin` over a
//! regular file on macOS, which shares the first one's offset (measured 2026-12-30). Off
//! Unix that identity is `None` and each path is read on its own. That a file is
//! compared with itself is no reason to refuse: a passthrough rendering of one document is
//! that document, and nothing here writes a file that could be destroyed.
//!
//! What is written is one line on standard output, and on Unix a standard output that is
//! either file is refused before either is read, by the comparison `compress` and `report`
//! make ([`crate::stdout_is_the_input`]); with `>` the shell has emptied the file by then.
//! The line names the two paths as typed, through `Path::display` as every other
//! subcommand prints a path, and says only which answer it is: no content of either file
//! is printed. Errors go to standard error, and a decoding error prints what `expand
//! --rendering` prints for it.
//!
//! # Limits
//!
//! The decode runs under the default limits, 16 MiB and 512 levels, or those
//! `--max-input-bytes` and `--max-depth` give, as `expand --rendering`'s does; a
//! rendering written under a raised limit needs at least that limit here. The limits
//! reach RENDERING alone. The comparison has no limit of its own and is linear, and the
//! read has none either, as for every subcommand that reads with [`crate::read_source`].
//!
//! This checks that a rendering gives back the values of an original. It is not a
//! security control: it says nothing of who wrote the rendering or of what a model makes
//! of it.

use std::path::Path;
use std::process::ExitCode;

use anyhow::{Result, ensure};
use tokfold_core::{Compressor, Config, Decoded, EncoderId, ValueTreeError, value_tree_eq};

use crate::{LimitArgs, VerifyArgs};

/// The contract for `verify`, appended to its `--help`.
pub const HELP: &str = "Reads the files ORIGINAL and RENDERING whole, and nothing else: standard \
     input only when one of them names it, as /dev/stdin does, a pipe included; no network, no \
     file written. On Unix two paths to one file, such as /dev/stdin and the file redirected \
     to it, are read once. On Unix an ORIGINAL or RENDERING that is also the file standard output is \
     redirected to is refused before either is read; with > the shell has emptied that file by \
     then.\n\n\
     RENDERING is decoded as expand --rendering decodes it, within --max-input-bytes and \
     --max-depth (16 MiB and 512 levels by default), and the JSON it describes is compared with ORIGINAL as a value tree, the \
     rule of tokfold_core::value_tree_eq: the shape, the order of array elements and of object \
     members, duplicate keys, the spelling of every number and the characters of every string \
     count; whitespace between tokens and escape style do not. An input compress rejects is \
     forwarded unchanged, and that text is not a rendering of it: unless the input is itself \
     a rendering, it does not decode.\n\n\
     A JSON Lines ORIGINAL (not one JSON text; one JSON value on every line that is not blank, \
     and at least two of them) is compared as the array of its records, which is what a \
     rendering of it decodes to; blank lines and the line layout are not compared. A rendering \
     of JSON Lines (a jsonl rendering, or JSON Lines passed through) is different from every \
     ORIGINAL that is one JSON document, and a rendering of one document from every JSON Lines \
     ORIGINAL, even where the arrays agree.\n\n\
     It prints one line on standard output: equal or different, and the two paths as typed, \
     nothing of either file. It checks that the rendering gives back the original's values; \
     it is not a security control and says nothing of who wrote the rendering.\n\n\
     Exit codes: 0 equal; 4 different; 2 a file that cannot be read, an ORIGINAL that is \
     neither one JSON text nor JSON Lines, a standard output that is one of the two files, a \
     usage error, or a line that cannot be written; 3 a RENDERING that does not decode. \
     RENDERING is decoded first, so when both files are wrong the exit is 3. 2 and 3 give \
     no answer.";

/// Both files were read and compared, and they differ.
const EXIT_DIFFERENT: u8 = 4;

/// What kind of input a text is, or a rendering describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// One JSON text.
    Document,
    /// JSON Lines, compared as the array of its records.
    Records,
}

/// The answer of a comparison that could be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// What the rendering decodes to equals the original, which is of this kind.
    Equal(Kind),
    /// Both are of this kind, and they differ.
    Different(Kind),
    /// The rendering describes the other kind of input than the original, which is of
    /// this one.
    KindDiffers(Kind),
}

/// Why no comparison could be made, once the rendering has decoded.
#[derive(Debug)]
enum Refusal {
    /// The original is neither one JSON text nor JSON Lines: the refusal of the whole text.
    Original(ValueTreeError),
    /// The decoded JSON is not one JSON text, which
    /// [`tokfold_core::decode`](fn@tokfold_core::decode) promises never happens.
    Decoded(ValueTreeError),
}

/// Compare `args.original` with what `args.rendering` decodes to, print the answer, and
/// exit with its code.
pub fn run(args: &VerifyArgs) -> Result<ExitCode> {
    let (original_path, rendering_path) = (args.original.as_path(), args.rendering.as_path());
    for (name, path) in [("ORIGINAL", original_path), ("RENDERING", rendering_path)] {
        ensure!(
            !crate::stdout_is_the_input(Some(path)),
            "{name} {} is the file standard output is redirected to; \
             output may not be written into a file it reads",
            path.display()
        );
    }
    let original = crate::read_source(Some(original_path))?;
    let rendering = if is_one_file(original_path, rendering_path) {
        original.clone()
    } else {
        crate::read_source(Some(rendering_path))?
    };

    let limits = LimitArgs {
        max_input_bytes: args.max_input_bytes,
        max_depth: args.max_depth,
    };
    let compressor = Compressor::new(limits.apply(Config::builder()).build());
    let decoded = match compressor.decode(&rendering) {
        Ok(decoded) => decoded,
        Err(err) => {
            crate::warn(format_args!(
                "tokfold: cannot decode RENDERING {} as a rendering: {err}",
                rendering_path.display()
            ));
            return Ok(ExitCode::from(crate::EXIT_CORRUPT));
        }
    };
    let described = if describes_records(&rendering, &decoded) {
        Kind::Records
    } else {
        Kind::Document
    };

    let (o, r) = (original_path.display(), rendering_path.display());
    match compare(&original, described, decoded.json()) {
        Ok(verdict) => {
            let line = match verdict {
                Verdict::Equal(Kind::Document) => {
                    format!("equal: {r} decodes to JSON equal to {o} as a value tree\n")
                }
                Verdict::Equal(Kind::Records) => format!(
                    "equal: {r} decodes to JSON equal to the records of the JSON Lines {o} \
                     as a value tree\n"
                ),
                Verdict::Different(Kind::Document) => {
                    format!(
                        "different: {r} decodes to JSON that differs from {o} as a value tree\n"
                    )
                }
                Verdict::Different(Kind::Records) => format!(
                    "different: {r} decodes to JSON that differs from the records of the \
                     JSON Lines {o} as a value tree\n"
                ),
                Verdict::KindDiffers(Kind::Document) => {
                    format!("different: {r} describes JSON Lines and {o} is one JSON document\n")
                }
                Verdict::KindDiffers(Kind::Records) => {
                    format!("different: {r} describes one JSON document and {o} is JSON Lines\n")
                }
            };
            crate::write_stdout(line.as_bytes())?;
            Ok(if matches!(verdict, Verdict::Equal(_)) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(EXIT_DIFFERENT)
            })
        }
        Err(Refusal::Original(err)) => {
            crate::warn(format_args!(
                "tokfold: cannot verify: ORIGINAL {o} is neither one JSON text nor JSON Lines: {}",
                reason(&err)
            ));
            Ok(ExitCode::from(crate::EXIT_BAD_INPUT))
        }
        Err(Refusal::Decoded(err)) => {
            crate::warn(format_args!(
                "tokfold: cannot verify: the JSON RENDERING {r} decodes to is not one JSON \
                 text: {}",
                reason(&err)
            ));
            Ok(ExitCode::from(crate::EXIT_CORRUPT))
        }
    }
}

/// Whether two paths are one file, as the input read reaches each: then it is read once.
fn is_one_file(a: &Path, b: &Path) -> bool {
    crate::input_identity(a).is_some_and(|a| crate::input_identity(b) == Some(a))
}

/// Whether `rendering`, which decoded to `decoded`, describes a JSON Lines input.
///
/// A `jsonl` rendering does, and so does a passthrough of JSON Lines, whose decoded JSON
/// is the records array and never a suffix of the rendering (the module docs say why).
/// A passthrough of one document decodes to its own text, which ends the rendering.
fn describes_records(rendering: &[u8], decoded: &Decoded) -> bool {
    let encoder = decoded.encoder();
    encoder == EncoderId::E4_JSONL
        || (encoder == EncoderId::PASSTHROUGH && !rendering.ends_with(decoded.json().as_bytes()))
}

/// Compare `original` with `decoded`, the JSON a rendering of the `described` kind of input
/// decodes to.
fn compare(original: &[u8], described: Kind, decoded: &str) -> Result<Verdict, Refusal> {
    match value_tree_eq(original, decoded.as_bytes()) {
        Ok(_) if described == Kind::Records => Ok(Verdict::KindDiffers(Kind::Document)),
        Ok(equal) => Ok(verdict(equal, Kind::Document)),
        Err(err) if err.side() == tokfold_core::value_tree::Side::First => {
            let Some(records) = records_array(original) else {
                return Err(Refusal::Original(err));
            };
            if described == Kind::Document {
                return Ok(Verdict::KindDiffers(Kind::Records));
            }
            match value_tree_eq(&records, decoded.as_bytes()) {
                Ok(equal) => Ok(verdict(equal, Kind::Records)),
                Err(err) => Err(Refusal::Decoded(err)),
            }
        }
        Err(err) => Err(Refusal::Decoded(err)),
    }
}

/// The verdict on two texts of `kind` that are `equal` or not.
const fn verdict(equal: bool, kind: Kind) -> Verdict {
    if equal {
        Verdict::Equal(kind)
    } else {
        Verdict::Different(kind)
    }
}

/// The array of the records of `text` when it is JSON Lines under the rule of the core's
/// `ndjson` module, or `None` when it is not.
///
/// Only called on a text [`value_tree_eq`] has refused as one JSON text, as the core
/// tries the rule only on an input its whole-input parse refused. No depth limit is
/// applied to a record: a rendering of one nested past the decoder's limit does not
/// decode, so it never reaches this.
fn records_array(text: &[u8]) -> Option<Vec<u8>> {
    if !text.contains(&b'\n') {
        return None;
    }
    let mut array = Vec::with_capacity(text.len().saturating_add(2));
    array.push(b'[');
    let mut count = 0usize;
    for line in text.split(|&b| b == b'\n') {
        if line.iter().all(|&b| matches!(b, b' ' | b'\t' | b'\r')) {
            continue;
        }
        value_tree_eq(line, line).ok()?;
        if count > 0 {
            array.push(b',');
        }
        array.extend_from_slice(line);
        count = count.saturating_add(1);
    }
    if count < 2 {
        return None;
    }
    array.push(b']');
    Some(array)
}

/// What is wrong with a text, without the side [`ValueTreeError`]'s own message names.
fn reason(err: &ValueTreeError) -> String {
    match err {
        ValueTreeError::NotUtf8 { byte_offset, .. } => {
            format!("not valid UTF-8 at byte {byte_offset}")
        }
        ValueTreeError::InvalidJson {
            byte_offset,
            reason,
            ..
        } => format!("not valid JSON at byte {byte_offset}: {reason}"),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn records_are_the_non_blank_lines_in_an_array() {
        let text = b"{\"a\":1}\r\n\n  \t\r\n[2, 3]\n\"x\"\n";
        assert_eq!(
            records_array(text).as_deref(),
            Some(&b"[{\"a\":1}\r,[2, 3],\"x\"]"[..])
        );
    }

    #[test]
    fn a_text_is_json_lines_only_with_two_records_each_one_json_text() {
        assert_eq!(records_array(b"1"), None, "one line");
        assert_eq!(records_array(b"1\n\n \n"), None, "one record");
        assert_eq!(records_array(b"1,2\n3"), None, "two values on one line");
        assert_eq!(records_array(b"1\n{"), None, "a broken record");
        assert_eq!(records_array(b"1\n\xff"), None, "not UTF-8");
        assert_eq!(
            records_array(b"\xef\xbb\xbf1\n2"),
            None,
            "a byte-order mark"
        );
        assert_eq!(records_array(b"1\n2").as_deref(), Some(&b"[1,2]"[..]));
    }

    #[test]
    fn the_kind_a_rendering_describes_is_compared_before_the_values() {
        assert_eq!(
            compare(b"[1,2]", Kind::Records, "[1,2]").unwrap(),
            Verdict::KindDiffers(Kind::Document)
        );
        assert_eq!(
            compare(b"1\n2", Kind::Document, "[1,2]").unwrap(),
            Verdict::KindDiffers(Kind::Records)
        );
        assert_eq!(
            compare(b"1\n2", Kind::Records, "[1,2]").unwrap(),
            Verdict::Equal(Kind::Records)
        );
        assert_eq!(
            compare(b"1\n3", Kind::Records, "[1,2]").unwrap(),
            Verdict::Different(Kind::Records)
        );
        assert_eq!(
            compare(b" [1, 2] ", Kind::Document, "[1,2]").unwrap(),
            Verdict::Equal(Kind::Document)
        );
        assert_eq!(
            compare(b"[1.0,2]", Kind::Document, "[1,2]").unwrap(),
            Verdict::Different(Kind::Document)
        );
    }

    #[test]
    fn an_original_that_is_neither_kind_is_refused_by_its_whole_text() {
        let Err(Refusal::Original(err)) = compare(b"1\n{", Kind::Records, "[1]") else {
            panic!("the original is not JSON");
        };
        assert_eq!(
            reason(&err),
            "not valid JSON at byte 2: trailing data after the JSON value"
        );
        let Err(Refusal::Original(err)) = compare(b"\xff", Kind::Document, "1") else {
            panic!("the original is not UTF-8");
        };
        assert_eq!(reason(&err), "not valid UTF-8 at byte 0");
    }

    #[test]
    fn decoded_json_that_is_not_one_text_is_its_own_refusal() {
        assert!(matches!(
            compare(b"1", Kind::Document, "1 2"),
            Err(Refusal::Decoded(_))
        ));
        assert!(matches!(
            compare(b"1\n2", Kind::Records, "[1,"),
            Err(Refusal::Decoded(_))
        ));
    }
}
