//! The sidechain results of `tokfold bench`: the tool results of subagents, judged by the
//! rule of the main chain and reported apart from it.
//!
//! Claude Code runs the hooks of its settings inside subagents too, so an installed hook is
//! handed the results of their MCP tools. In a transcript those results sit in records with
//! a truthy `isSidechain`. In the layout seen on 2026-12-27 a subagent has a file of its
//! own, `<session>/subagents/agent-<id>.jsonl` beside the session's `<session>.jsonl`, in
//! which every record is a sidechain one; the parent's file holds the subagent's report, as
//! the result of the call that launched it, under that call's own `tool_use_id`. Nothing
//! here depends on the file's name or place: the flag of the record decides.
//!
//! * **What is a result, its tokens and the replacement rule** are the main chain's, and so
//!   is what is done with a text that is a rendering already.
//! * **Its tool** is named by a sidechain `tool_use` of the same file or, failing that, by a
//!   main-chain one. The main chain does not look at sidechain names.
//! * **A repeated result counts once per file**, a compaction between the copies or not.
//!   The main chain measures a copy after a compaction again because later requests pay for
//!   it again; nothing is priced here, and the hook is given a result once. A result
//!   whose `tool_use_id` the main chain of the same file holds as well, before it or after
//!   it, is the main chain's and is not counted here. Both are counted as repeated. A result
//!   without a `tool_use_id` is never a repeat.
//! * **A copy in another file** counts again, as it does on the main chain. The report says
//!   how many of the counted results have a `tool_use_id` that another file holds too, on
//!   either chain, which is what such copies would show as.
//! * **Not priced.** The requests of a sidechain stay out of the bill, so there is nothing
//!   to divide a cost by: these results are reported in tokens, with no share.
//! * **Filters.** `--since` and `--project` test a sidechain record as they test a
//!   main-chain one ([`super::select`]). A left-out record is not among the records, and a
//!   result in it is not measured; it still names its calls and still makes a later copy of
//!   its id a repeat. A result left out is counted apart, after the repeat rule, so that a
//!   copy the main chain of its file holds is not counted as left out.

use std::collections::{HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::rc::Rc;

use tokfold_core::{Compressor, TokenEstimator};
use tokfold_mcp::json::{Object, Value};

use super::distribution::{self, Distribution, Side};
use super::select::Selection;
use super::{
    ALL_TOOLS, HOOK_MATCHED, Later, Outcome, PROFILES, PerProfile, Row, UNKNOWN_TOOL,
    already_replaced_note, hook_matches, int, is_boundary, is_failed, judge_texts, profile_cells,
    profile_fields, profile_name, result_id, result_texts, row_json, to_u64, tool_use,
};
use crate::ProfileArg;

/// What one result of these rows is, as both report forms state it.
const RESULT: &str = "one tool_result block with text in a sidechain record, counted as the \
                      transcript holds it (not minified first); an id counts once per file, and \
                      not when the main chain of that file holds it too, a copy in another file \
                      counts again, and equal texts under different ids are separate results";

/// No request is counted against a sidechain result; see the module docs.
const NOT_PRICED: Later = Later {
    requests: 0,
    writes: false,
};

/// A result waiting for the end of its file, which tells whether the main chain holds it
/// too.
#[derive(Debug)]
struct Waiting {
    id: Option<String>,
    /// Its tokens before and what each profile makes of it; `None` for a result of a
    /// record the filters left out, which is not judged.
    judged: Option<(u64, PerProfile<Outcome>)>,
    /// Whether its tool is one the hook matches, and whether the call failed.
    matched: bool,
    failed: bool,
}

/// The files that hold a `tool_use_id`, as far as the report needs to know them.
#[derive(Debug, Clone, Copy)]
struct Held {
    /// The number of the last file seen to hold it.
    file: u64,
    /// Whether an earlier one did too.
    several: bool,
}

/// Every sidechain result measured so far, plus the state of the file being read.
#[derive(Debug, Default)]
pub(super) struct Sidechain {
    /// Records with a truthy `isSidechain`, results or not.
    pub(super) records: u64,
    repeated: u64,
    /// Failed results of hook-matched tools, which the hook is not given.
    failed_mcp: u64,
    total: Row,
    /// The results the hook reaches: a hook-matched tool's successful ones.
    hooked: Row,
    spread: Distribution,
    hooked_spread: Distribution,
    /// Every result id read, on either chain.
    ids: HashMap<String, Held>,
    /// The ids of the results in `total`, once per result.
    counted: Vec<String>,
    /// The number of the file being read.
    file: u64,
    // Per-file state, reset by `end_file`.
    names: HashMap<String, Rc<str>>,
    seen: HashSet<String>,
    main_seen: HashSet<String>,
    waiting: Vec<Waiting>,
}

impl Sidechain {
    /// Take one sidechain record, which the filters admitted or left out. `main_names` are
    /// the tool names the main chain of the file has given so far.
    pub(super) fn record(
        &mut self,
        record: &Value,
        admitted: bool,
        main_names: &HashMap<String, Rc<str>>,
        compressors: &PerProfile<Compressor>,
        counter: &dyn TokenEstimator,
        select: &mut Selection,
    ) {
        if admitted {
            self.records += 1;
        }
        if is_boundary(record) {
            return;
        }
        let Some(content) = record
            .get("message")
            .and_then(|message| message.get("content"))
            .and_then(Value::as_array)
        else {
            return;
        };
        let from_user = record.get("type").and_then(Value::as_str) == Some("user");
        for block in content {
            match block.get("type").and_then(Value::as_str) {
                Some("tool_use") => {
                    if let Some((id, name)) = tool_use(block) {
                        self.names.insert(id.to_owned(), Rc::from(name));
                    }
                }
                Some("tool_result") if from_user => {
                    self.result(block, admitted, main_names, compressors, counter, select);
                }
                _ => {}
            }
        }
    }

    fn result(
        &mut self,
        block: &Value,
        admitted: bool,
        main_names: &HashMap<String, Rc<str>>,
        compressors: &PerProfile<Compressor>,
        counter: &dyn TokenEstimator,
        select: &mut Selection,
    ) {
        let texts = result_texts(block);
        if texts.is_empty() {
            return;
        }
        let id = result_id(block);
        if let Some(id) = id {
            self.hold(id);
            if !self.seen.insert(id.to_owned()) {
                if admitted {
                    self.repeated += 1;
                }
                return;
            }
        }
        let tool = id
            .and_then(|id| self.names.get(id).or_else(|| main_names.get(id)))
            .map_or(UNKNOWN_TOOL, |name| name);
        let matched = hook_matches(tool);
        let judged = if admitted {
            let Some(judged) = judge_texts(compressors, counter, &texts) else {
                return;
            };
            Some(judged)
        } else if id.is_none() {
            // Nothing at the end of the file can make it the main chain's.
            select.left_out_result(true);
            return;
        } else {
            None
        };
        self.waiting.push(Waiting {
            id: id.map(str::to_owned),
            judged,
            matched,
            failed: is_failed(block),
        });
    }

    /// Note the id of a main-chain result of the file being read.
    pub(super) fn main_result(&mut self, id: &str) {
        self.hold(id);
        self.main_seen.insert(id.to_owned());
    }

    /// Note that the file being read holds a result with this id.
    fn hold(&mut self, id: &str) {
        let file = self.file;
        if let Some(held) = self.ids.get_mut(id) {
            if held.file != file {
                *held = Held {
                    file,
                    several: true,
                };
            }
        } else {
            self.ids.insert(
                id.to_owned(),
                Held {
                    file,
                    several: false,
                },
            );
        }
    }

    /// The end of a file: count what waits, and forget the file's state. A result left
    /// out by the filters is counted in `select`, unless the main chain holds it.
    pub(super) fn end_file(&mut self, named: ProfileArg, select: &mut Selection) {
        for waiting in self.waiting.drain(..) {
            let Waiting {
                id,
                judged,
                matched,
                failed,
            } = waiting;
            let main = id.as_ref().is_some_and(|id| self.main_seen.contains(id));
            let Some((before, outcomes)) = judged else {
                if !main {
                    select.left_out_result(true);
                }
                continue;
            };
            if main {
                self.repeated += 1;
                continue;
            }
            if let Some(id) = id {
                self.counted.push(id);
            }
            self.total.add(before, &outcomes, NOT_PRICED, named);
            self.spread.add(before, &outcomes);
            if matched && failed {
                self.failed_mcp += 1;
            } else if matched {
                self.hooked.add(before, &outcomes, NOT_PRICED, named);
                self.hooked_spread.add(before, &outcomes);
            }
        }
        self.names.clear();
        self.seen.clear();
        self.main_seen.clear();
        self.file += 1;
    }

    /// How many of the counted results have an id that more than one file holds.
    fn in_several_files(&self) -> u64 {
        let several = |id: &&String| self.ids.get(*id).is_some_and(|held| held.several);
        to_u64(self.counted.iter().filter(several).count())
    }

    fn spreads(&self) -> [Side<'_>; 2] {
        [
            Side {
                key: "total",
                label: "sidechain, all tools",
                results: &self.spread,
            },
            Side {
                key: "hookMatched",
                label: "sidechain, mcp__.*",
                results: &self.hooked_spread,
            },
        ]
    }

    /// The `sidechain` object of the JSON report.
    pub(super) fn json(&self, tokenizer: &str, named: ProfileArg) -> Value {
        let profiles = PROFILES
            .iter()
            .map(|&profile| {
                Object::new()
                    .set("profile", Value::string(profile_name(profile)))
                    .set("total", profile_fields(&self.total, profile).build())
                    .set("hookMatched", profile_fields(&self.hooked, profile).build())
                    .build()
            })
            .collect();
        Object::new()
            .set("records", int(self.records))
            .set("repeatedResults", int(self.repeated))
            .set("failedMcpResults", int(self.failed_mcp))
            .set("resultsWithIdInSeveralFiles", int(self.in_several_files()))
            .set("priced", Value::Bool(false))
            .set("total", row_json(Object::new(), &self.total, named))
            .set("hookMatched", row_json(Object::new(), &self.hooked, named))
            .set("profiles", Value::Array(profiles))
            .set(
                "distribution",
                distribution::json(tokenizer, RESULT, &self.spreads()),
            )
            .build()
    }

    /// The last section of the text report.
    pub(super) fn text(&self, out: &mut String, tokenizer: &str) -> fmt::Result {
        if self.total.results == 0 {
            return writeln!(
                out,
                "sidechain (subagent) results: none counted in {} sidechain records, {} repeated",
                self.records, self.repeated
            );
        }
        writeln!(
            out,
            "sidechain (subagent) results, in no table above, counted with {tokenizer}, by the \
             same hook rule; measured in tokens and not priced (the bill above is the main \
             chain's):"
        )?;
        writeln!(
            out,
            "read:      {} sidechain records, {} repeated results skipped, {} failed mcp__ results \
             (in no hook matcher row), {} counted results with an id that several files hold",
            self.records,
            self.repeated,
            self.failed_mcp,
            self.in_several_files()
        )?;
        let w = HOOK_MATCHED.len().max(ALL_TOOLS.len());
        let p = PROFILES
            .iter()
            .map(|&profile| profile_name(profile).len())
            .max()
            .unwrap_or(0);
        writeln!(
            out,
            "{:<w$}  {:<p$}  {:>8}  {:>13}  {:>8}  {:>13}  {:>7}",
            "sidechain", "profile", "results", "tokens before", "replaced", "tokens after", "ratio"
        )?;
        for (name, row) in [(ALL_TOOLS, &self.total), (HOOK_MATCHED, &self.hooked)] {
            for profile in PROFILES {
                writeln!(
                    out,
                    "{name:<w$}  {:<p$}  {:>8}  {:>13}  {}",
                    profile_name(profile),
                    row.results,
                    row.before.total,
                    profile_cells(row, profile)
                )?;
            }
        }
        for (name, row) in [(ALL_TOOLS, &self.total), (HOOK_MATCHED, &self.hooked)] {
            let note = already_replaced_note(&row.classes, "  ");
            if !note.is_empty() {
                write!(out, "sidechain, {name}:\n{note}")?;
            }
        }
        writeln!(out)?;
        distribution::text(out, tokenizer, RESULT, &self.spreads())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::super::{Tally, sum};
    use super::{PerProfile, Sidechain};
    use crate::ProfileArg;
    use tokfold_core::{Compressor, HeuristicEstimator, TokenEstimator};
    use tokfold_mcp::json::Value;

    /// A JSON array the grid encoder wins on under `balanced` and `aggressive`, with a
    /// rendering shorter in bytes; `conservative` passes it through.
    const TABLE: &str = r#"[{"id":0,"name":"item0","active":true},{"id":1,"name":"item1","active":true},{"id":2,"name":"item2","active":true},{"id":3,"name":"item3","active":true}]"#;
    const PLAIN: &str = "plain text, not JSON";
    const BOUNDARY: &str = r#"{"type":"system","subtype":"compact_boundary"}"#;

    /// The same record on a sidechain.
    fn side(record: &str) -> String {
        record.replacen('{', r#"{"isSidechain":true,"#, 1)
    }

    fn call(request: &str, id: &str, name: &str) -> String {
        format!(
            r#"{{"type":"assistant","requestId":"{request}","message":{{"usage":{{"input_tokens":10,"output_tokens":2}},"content":[{{"type":"tool_use","id":"{id}","name":"{name}","input":{{}}}}]}}}}"#
        )
    }

    fn result(id: &str, text: &str) -> String {
        let text = Value::string(text).to_string();
        format!(
            r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"{id}","content":{text}}}]}}}}"#
        )
    }

    fn failed(id: &str, text: &str) -> String {
        result(id, text).replacen(
            r#""type":"tool_result""#,
            r#""type":"tool_result","is_error":true"#,
            1,
        )
    }

    /// Read each of `files` as one transcript and hand the tally to `check`.
    fn read(files: &[&[String]], check: impl FnOnce(&Tally<'_>)) {
        let compressors = PerProfile::build(|profile| Compressor::new(crate::config_for(profile)));
        let mut tally = Tally::new(&compressors, ProfileArg::Balanced, &HeuristicEstimator);
        for lines in files {
            for line in *lines {
                tally.line(line.as_bytes());
            }
            tally.end_file();
        }
        check(&tally);
    }

    /// Results in all, results the hook reaches, repeated ones.
    fn counts(sidechain: &Sidechain) -> (u64, u64, u64) {
        (
            sidechain.total.results,
            sidechain.hooked.results,
            sidechain.repeated,
        )
    }

    #[test]
    fn a_sidechain_result_is_judged_by_the_same_rule_and_only_in_its_own_rows() {
        let est = |text: &str| u64::try_from(HeuristicEstimator.estimate(text)).unwrap();
        let file = [
            side(&call("s1", "a", "mcp__srv__list")),
            side(&result("a", TABLE)),
            side(&call("s2", "b", "Bash")),
            side(&result("b", PLAIN)),
            side(&call("s3", "c", "mcp__srv__get")),
            side(&failed("c", TABLE)),
        ];
        // The same calls on the main chain: the rule has one answer for both.
        let main: Vec<String> = file
            .iter()
            .map(|line| line.replacen(r#""isSidechain":true,"#, "", 1))
            .collect();
        read(&[&file], |tally| {
            let sidechain = &tally.sidechain;
            assert_eq!(sidechain.records, 6);
            assert_eq!(counts(sidechain), (3, 1, 0));
            assert_eq!(sidechain.failed_mcp, 1);
            assert_eq!(sidechain.total.before.total, 2 * est(TABLE) + est(PLAIN));
            assert_eq!(sidechain.hooked.before.total, est(TABLE));
            assert_eq!(sidechain.hooked.profiles.conservative.replaced, 0);
            assert_eq!(sidechain.hooked.profiles.balanced.replaced, 1);
            assert_eq!(sidechain.total.profiles.balanced.replaced, 2);

            // Nothing of it is on the main chain or in the bill.
            assert_eq!((tally.records, tally.repeated, tally.failed_mcp), (0, 0, 0));
            assert!(tally.tools.is_empty() && tally.usage.is_empty());

            read(&[&main], |tally| {
                let (total, hooked) = (sum(&tally.tools), sum(&tally.hooked));
                for (main, side) in [(&total, &sidechain.total), (&hooked, &sidechain.hooked)] {
                    assert_eq!(main.results, side.results);
                    assert_eq!(main.before.total, side.before.total);
                    assert_eq!(main.classes, side.classes);
                    for profile in super::PROFILES {
                        let (main, side) = (main.profiles.get(profile), side.profiles.get(profile));
                        assert_eq!(main.replaced, side.replaced);
                        assert_eq!(main.after.total, side.after.total);
                    }
                }
                assert_eq!(counts(&tally.sidechain), (0, 0, 0));
            });
        });
    }

    #[test]
    fn a_repeat_counts_once_per_file_even_across_a_compaction() {
        let anonymous = side(&result("", PLAIN));
        let file = [
            side(&call("s1", "a", "Bash")),
            side(&result("a", PLAIN)),
            side(&result("a", PLAIN)),
            side(BOUNDARY),
            side(&result("a", PLAIN)),
            anonymous.clone(),
            anonymous,
        ];
        read(&[&file], |tally| {
            assert_eq!(counts(&tally.sidechain), (3, 0, 2));
            assert_eq!(tally.sidechain.records, 7);
            assert_eq!(
                tally.compactions, 0,
                "a sidechain boundary is not the main chain's"
            );
        });
    }

    /// The main chain of the file holds the id: one result, and it is the main chain's,
    /// whichever record comes first.
    #[test]
    fn a_result_the_main_chain_holds_too_is_not_a_sidechain_one() {
        let main = [call("r1", "a", "mcp__srv__list"), result("a", TABLE)];
        let copy = side(&result("a", TABLE));
        let before = [copy.clone(), main[0].clone(), main[1].clone()];
        let after = [main[0].clone(), main[1].clone(), copy];
        for file in [before, after] {
            read(&[&file], |tally| {
                assert_eq!(counts(&tally.sidechain), (0, 0, 1));
                assert_eq!(tally.tools["mcp__srv__list"].results, 1);
                assert_eq!(tally.repeated, 0, "the main chain read it once");
            });
        }
    }

    #[test]
    fn a_copy_in_another_file_counts_again_and_is_reported() {
        let first = [
            side(&call("s1", "a", "Bash")),
            side(&result("a", PLAIN)),
            side(&result("a", PLAIN)),
            side(&result("b", PLAIN)),
            side(&result("c", PLAIN)),
        ];
        let second = [side(&result("a", PLAIN)), result("b", PLAIN)];
        read(&[&first], |tally| {
            assert_eq!(
                tally.sidechain.in_several_files(),
                0,
                "a repeat is one file"
            );
        });
        read(&[&first, &second], |tally| {
            // `a` twice, `b` and `c`; the main-chain `b` is not here but makes the
            // sidechain `b` one of several.
            assert_eq!(counts(&tally.sidechain), (4, 0, 1));
            assert_eq!(tally.sidechain.in_several_files(), 3);
        });
    }

    /// A sidechain result may be named by a main-chain call, never the other way round,
    /// which would change a main-chain row; and no name outlives its file.
    #[test]
    fn names_reach_the_sidechain_and_not_the_main_chain() {
        let first = [
            call("r1", "a", "mcp__srv__list"),
            side(&result("a", TABLE)),
            side(&call("s1", "b", "mcp__srv__list")),
            result("b", TABLE),
        ];
        let second = [side(&result("a", TABLE)), side(&result("b", TABLE))];
        read(&[&first], |tally| {
            assert_eq!(counts(&tally.sidechain), (1, 1, 0));
            assert_eq!(tally.tools[super::UNKNOWN_TOOL].results, 1);
            assert_eq!(tally.tools.len(), 1);
        });
        read(&[&first, &second], |tally| {
            assert_eq!(counts(&tally.sidechain), (3, 1, 0));
        });
    }
}
