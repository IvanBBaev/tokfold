//! `tokfold bench --payloads` — the same measurement on a directory of saved tool
//! results, for a workload that has no Claude Code transcript.
//!
//! # What it reads
//!
//! The walk is the transcript mode's (see [`super`]): entries are classified without
//! following a link, links and special files are skipped and counted, and a file is read
//! up to the length it had when it was opened. Inside a directory it takes the regular
//! files whose name ends in `.json`, in that case and with nothing after it; a file with
//! another name is not opened and not counted. A regular file named as `PATH` is read
//! whatever its name, `/dev/stdin` with a file redirected to it included; standard input is
//! read in no other case. On Unix a standard output redirected into one of the files the
//! walk took is refused before any is read. Unlike a transcript, which is read a line at a
//! time, a payload is held in memory whole.
//!
//! # What a result is
//!
//! * **One file is one result with one text**: the file's bytes, a byte order mark and a
//!   trailing newline included. Nothing is minified first, and nothing is dropped for
//!   holding the same bytes as another file, so ten copies of one payload are ten results.
//! * **An empty file is not a result.** The transcript mode leaves an empty text out, and
//!   so does this one; the empty files are counted apart.
//! * **A file the engine refuses is a result left unchanged**, in the class the transcript
//!   mode gives that refusal. A file that is not UTF-8 is refused for another reason,
//!   `refusedOther`; its tokens before are those of its text with `U+FFFD` in place of
//!   what does not decode, since a tokenizer counts text.
//! * **A file that is a rendering already** is recognised as in a transcript: it is a result
//!   left as found, and its tokens before are given as a reconstruction, apart. The opening
//!   is looked for at the first byte, so a file with a byte order mark before it is refused
//!   as not JSON.
//! * **A file that cannot be read** is counted as unreadable and is not a result.
//!
//! Each result is judged by the rule the transcript mode uses, with the hook's allowance
//! of text to itself.
//!
//! # What it prints
//!
//! The profile table and the distribution table, over one set: all the results. A file
//! records no tool, no server and no request, so there is no tool or server table, no
//! bill, no share of one, and no hook-matched column: the report does not say which of
//! these results the hook would be handed.
//!
//! `--json` leaves out each key of the transcript report that has no meaning here, rather
//! than setting it to `null`. A key it keeps has the name, the place and the meaning it
//! has there. Two keys are its own: `mode`, which is `payloads`, and `emptyFiles`.
//!
//! No file name is printed. As in the transcript mode, an error about `PATH` itself
//! prints `PATH` as it was typed.

use std::ffi::OsStr;
use std::fmt::{self, Write as _};
use std::io::{self, Read as _};
use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use tokfold_core::{Compressor, TokenEstimator};
use tokfold_mcp::json::{Object, Value};

use super::distribution::{self, Distribution, Side};
use super::{
    Later, PROFILES, PerProfile, RULE, Row, already_replaced_note, collect, int, measure,
    open_regular, profile_cells, profile_fields, profile_name, row_json, to_u64, tokenizer_line,
};
use crate::hook::Budget;
use crate::{BenchArgs, ProfileArg};

/// The label of the one set of results.
const ALL_PAYLOADS: &str = "all payloads";

/// What one result is, as both report forms state it.
const RESULT: &str = "one file that is not empty, its bytes counted as found (not minified \
                      first); files with equal bytes are separate results";

/// No request carried a payload, so none of its tokens has a cost.
const NO_REQUEST: Later = Later {
    requests: 0,
    writes: false,
};

/// Whether the walk takes the file at `path`: its name ends in `.json`.
fn is_payload(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name: &OsStr| name.as_encoded_bytes().ends_with(b".json"))
}

/// The payloads measured so far.
struct Payloads<'a> {
    compressors: &'a PerProfile<Compressor>,
    named: ProfileArg,
    counter: &'a dyn TokenEstimator,
    empty: u64,
    row: Row,
    spread: Distribution,
}

impl<'a> Payloads<'a> {
    fn new(
        compressors: &'a PerProfile<Compressor>,
        named: ProfileArg,
        counter: &'a dyn TokenEstimator,
    ) -> Self {
        Self {
            compressors,
            named,
            counter,
            empty: 0,
            row: Row::default(),
            spread: Distribution::default(),
        }
    }

    /// Take the bytes of one file.
    fn file(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            self.empty += 1;
            return;
        }
        let (before, outcomes) = measure(self.compressors, self.counter, bytes, &mut Budget::new());
        self.row.add(before, &outcomes, NO_REQUEST, self.named);
        self.spread.add(before, &outcomes);
    }
}

/// What was measured, and what the walk met.
struct Report<'a> {
    payloads: Payloads<'a>,
    files: u64,
    skipped: u64,
    unreadable: u64,
}

/// The bytes of a file the walk found.
fn read(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_regular(path)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Walk the path, measure every payload, print the report. The failures that exit `2` are
/// the transcript mode's, with `.json` files looked for instead.
pub(super) fn run(
    args: &BenchArgs,
    compressors: &PerProfile<Compressor>,
    counter: &dyn TokenEstimator,
) -> Result<ExitCode> {
    let mut walk = collect(&args.path, is_payload)?;
    walk.ensure_files(&args.path, ".json payload")?;
    walk.ensure_none_is_the_output(&args.path)?;
    let mut payloads = Payloads::new(compressors, args.profile, counter);
    for path in &walk.files {
        match read(path) {
            Ok(bytes) => payloads.file(&bytes),
            Err(_) => walk.unreadable += 1,
        }
    }
    let report = Report {
        payloads,
        files: to_u64(walk.files.len()),
        skipped: walk.skipped,
        unreadable: walk.unreadable,
    };
    let out = if args.json {
        report.json()
    } else {
        report.text()?
    };
    crate::write_stdout(out.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}

impl Report<'_> {
    fn tokenizer(&self) -> &'static str {
        crate::tokenizer_name(self.payloads.counter.tokenizer_id())
    }

    fn spreads(&self) -> [Side<'_>; 1] {
        [Side {
            key: "total",
            label: ALL_PAYLOADS,
            results: &self.payloads.spread,
        }]
    }

    /// One line of JSON.
    fn json(&self) -> String {
        let Payloads {
            named, empty, row, ..
        } = &self.payloads;
        let profiles = PROFILES
            .iter()
            .map(|&profile| {
                Object::new()
                    .set("profile", Value::string(profile_name(profile)))
                    .set("total", profile_fields(row, profile).build())
                    .build()
            })
            .collect();
        let value = Object::new()
            .set("mode", Value::string("payloads"))
            .set("tokenizer", Value::string(self.tokenizer()))
            .set(
                "tokenizerId",
                Value::Int(i64::from(self.payloads.counter.tokenizer_id())),
            )
            .set("profile", Value::string(profile_name(*named)))
            .set("files", int(self.files))
            .set("skippedEntries", int(self.skipped))
            .set("unreadable", int(self.unreadable))
            .set("emptyFiles", int(*empty))
            .set("total", row_json(Object::new(), row, *named))
            .set("profiles", Value::Array(profiles))
            .set(
                "distribution",
                distribution::json(self.tokenizer(), RESULT, &self.spreads()),
            )
            .build();
        format!("{value}\n")
    }

    /// The aligned text.
    fn text(&self) -> Result<String> {
        let mut out = String::new();
        self.text_header(&mut out)?;
        writeln!(out)?;
        self.text_profiles(&mut out)?;
        writeln!(out)?;
        distribution::text(&mut out, self.tokenizer(), RESULT, &self.spreads())?;
        Ok(out)
    }

    /// What was measured, how, and what was read.
    fn text_header(&self, out: &mut String) -> fmt::Result {
        let row = &self.payloads.row;
        writeln!(
            out,
            "tokfold bench --payloads: saved tool results, one per file"
        )?;
        writeln!(
            out,
            "{}",
            tokenizer_line(self.payloads.counter.tokenizer_id())
        )?;
        writeln!(out, "replaced:  {RULE}")?;
        writeln!(
            out,
            "left out:  the bill, the tools, the servers and the hook matcher; a file records \
             no request and no tool name"
        )?;
        writeln!(
            out,
            "read:      {} files, {} empty (no result), {} entries skipped (links, special \
             files), {} unreadable",
            self.files, self.payloads.empty, self.skipped, self.unreadable
        )?;
        writeln!(
            out,
            "results:   {}, {} tokens before",
            row.results, row.before.total
        )?;
        let classes = &row.classes;
        writeln!(
            out,
            "refused:   {} by the engine under profile {}, so unchanged: {} not JSON, {} over \
             the size limit, {} nested too deep, {} for another reason (not UTF-8)",
            classes.refused().results,
            profile_name(self.payloads.named),
            classes.not_json.results,
            classes.too_large.results,
            classes.too_deep.results,
            classes.refused_other.results
        )?;
        out.push_str(&already_replaced_note(classes, ""));
        Ok(())
    }

    /// The three profiles, one row each.
    fn text_profiles(&self, out: &mut String) -> fmt::Result {
        let w = PROFILES
            .iter()
            .map(|&profile| profile_name(profile).len())
            .max()
            .unwrap_or(0);
        writeln!(
            out,
            "the three profiles, counted with {}, by the same hook rule:",
            self.tokenizer()
        )?;
        writeln!(out, "{:<w$}  {ALL_PAYLOADS}", "")?;
        writeln!(
            out,
            "{:<w$}  {:>8}  {:>13}  {:>7}",
            "profile", "replaced", "tokens after", "ratio"
        )?;
        for profile in PROFILES {
            writeln!(
                out,
                "{:<w$}  {}",
                profile_name(profile),
                profile_cells(&self.payloads.row, profile)
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::path::Path;

    use tokfold_core::{Compressor, HeuristicEstimator, TokenEstimator as _};

    use super::{Payloads, is_payload};
    use crate::ProfileArg;
    use crate::bench::PerProfile;
    use crate::hook::MAX_JUDGED_BYTES;

    #[test]
    fn a_payload_is_a_name_that_ends_in_json() {
        for name in ["a.json", "a.b.json", ".json", "dir.d/a.json"] {
            assert!(is_payload(Path::new(name)), "{name}");
        }
        for name in ["a.jsonl", "a.JSON", "ajson", "a.json.bak", "a.json/b"] {
            assert!(!is_payload(Path::new(name)), "{name}");
        }
    }

    /// Every file but an empty one is a result; the refused ones keep their tokens before
    /// and fall in the class of their refusal.
    #[test]
    fn refused_files_are_results_and_an_empty_one_is_not() {
        let compressors = PerProfile::build(|profile| Compressor::new(crate::config_for(profile)));
        let mut payloads = Payloads::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        payloads.file(b"");
        payloads.file(b"\n");
        payloads.file(b"not json");
        payloads.file(b"{\"a\":\"\xff\"}");
        payloads.file(&vec![b' '; MAX_JUDGED_BYTES + 1]);
        let row = &payloads.row;
        assert_eq!((payloads.empty, row.results), (1, 4));
        let classes = &row.classes;
        assert_eq!(
            [
                classes.not_json.results,
                classes.refused_other.results,
                classes.too_large.results,
                classes.too_deep.results,
            ],
            [2, 1, 1, 0]
        );
        assert_eq!(
            classes.refused_other.before,
            u64::try_from(HeuristicEstimator.estimate("{\"a\":\"\u{fffd}\"}")).unwrap()
        );
        for profile in super::PROFILES {
            let at = row.profiles.get(profile);
            assert_eq!((at.replaced, at.after.total), (0, row.before.total));
            assert_eq!(payloads.spread.spread(profile, 0).unchanged, 4);
        }
    }

    /// A saved rendering, as `tokfold compress > file.json` leaves it, is recognised, with a
    /// newline after it or not; one behind a byte order mark is not.
    #[test]
    fn a_saved_rendering_is_already_replaced() {
        let compressors = PerProfile::build(|profile| Compressor::new(crate::config_for(profile)));
        let mut payloads = Payloads::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        let json = r#"{"a":1,"b":[1,2,3,4]}"#;
        let rendering = format!("#tkfd1 min\n{json}");
        payloads.file(rendering.as_bytes());
        payloads.file(format!("{rendering}\n").as_bytes());
        payloads.file(format!("\u{feff}{rendering}").as_bytes());
        let row = &payloads.row;
        let est = |text: &str| u64::try_from(HeuristicEstimator.estimate(text)).unwrap();
        let already = row.classes.already_replaced;
        assert_eq!((already.results, row.classes.not_json.results), (2, 1));
        assert_eq!(
            already.before,
            est(&rendering) + est(&format!("{rendering}\n"))
        );
        assert_eq!(already.rendering, 2 * est(json));
        for profile in super::PROFILES {
            let at = row.profiles.get(profile);
            assert_eq!((at.replaced, at.after.total), (0, row.before.total));
            assert_eq!(payloads.spread.spread(profile, 0).unchanged, 3);
        }
    }

    /// The allowance is per file: a file of the whole allowance leaves the next one its own.
    #[test]
    fn every_file_has_the_whole_allowance() {
        let compressors = PerProfile::build(|profile| Compressor::new(crate::config_for(profile)));
        let mut payloads = Payloads::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        payloads.file(&vec![b' '; MAX_JUDGED_BYTES]);
        payloads.file(b"[1]");
        assert_eq!(payloads.row.classes.too_large.results, 0);
        assert_eq!(payloads.row.classes.passthrough.results, 1);
    }
}
