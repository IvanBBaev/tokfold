//! The distribution table of `tokfold bench`: how a set of judged results spreads, which
//! the sums beside it cannot show. One large saving can carry a whole sum while most
//! results are left as they are.
//!
//! A [`Distribution`] is fed one judged result at a time and knows nothing of where the
//! results came from. What one result is depends on that source, so the caller states it
//! when it prints the table.

use std::fmt::{self, Write as _};

use tokfold_mcp::json::{Object, Value};

use super::{
    Outcome, PROFILES, PerProfile, fraction, int, opt_float, percent, profile_name, to_u64,
};
use crate::ProfileArg;

/// The tokens before from which a result is a large one, in the tokens of the tokenizer
/// the report counts with.
pub(super) const LARGE_TOKENS: u64 = 1_000;

/// Which median the report prints, as both report forms state it.
const MEDIAN: &str = "tokens after / tokens before of each result, every result weighing the \
                      same; of an even number of results, the mean of the middle two";

/// What the report calls unchanged, as both report forms state it.
const UNCHANGED: &str = "no text of the result is replaced";

/// One judged result: its tokens before, and its tokens after under each profile that
/// replaces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Judged {
    before: u64,
    after: PerProfile<Option<u64>>,
}

/// Judged results, kept one by one because a median needs them all.
#[derive(Debug, Default)]
pub(super) struct Distribution {
    results: Vec<Judged>,
}

/// One set of results in the table: a group of columns in the text, a key in the JSON.
#[derive(Debug, Clone, Copy)]
pub(super) struct Side<'a> {
    pub(super) key: &'static str,
    pub(super) label: &'static str,
    pub(super) results: &'a Distribution,
}

/// What a [`Distribution`] says of one profile, over all its results or the large ones.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Spread {
    pub(super) results: u64,
    /// `None` without a result.
    pub(super) median: Option<f64>,
    pub(super) unchanged: u64,
}

impl Spread {
    fn unchanged_share(&self) -> Option<f64> {
        fraction(self.unchanged, self.results)
    }

    fn json(&self) -> Value {
        Object::new()
            .set("results", int(self.results))
            .set("medianRatio", opt_float(self.median))
            .set("unchanged", int(self.unchanged))
            .set("unchangedShare", opt_float(self.unchanged_share()))
            .build()
    }

    fn cells(&self) -> String {
        let median = self
            .median
            .map_or_else(|| "n/a".to_owned(), |median| format!("{median:.4}"));
        format!(
            "{:>8}  {median:>7}  {:>9}",
            self.results,
            percent(self.unchanged_share())
        )
    }
}

impl Distribution {
    /// Add one result: its tokens before, and what each profile makes of it.
    pub(super) fn add(&mut self, before: u64, outcomes: &PerProfile<Outcome>) {
        self.results.push(Judged {
            before,
            after: PerProfile::build(|profile| outcomes.get(profile).replacement()),
        });
    }

    /// The spread under `profile` of the results of `at_least` tokens before or more.
    pub(super) fn spread(&self, profile: ProfileArg, at_least: u64) -> Spread {
        let mut unchanged = 0;
        let mut ratios: Vec<f64> = self
            .results
            .iter()
            .filter(|result| result.before >= at_least)
            .map(|result| {
                result.after.get(profile).map_or_else(
                    || {
                        unchanged += 1;
                        1.0
                    },
                    // A result with no tokens before counts as `1`, as a row does.
                    |after| fraction(after, result.before).unwrap_or(1.0),
                )
            })
            .collect();
        Spread {
            results: to_u64(ratios.len()),
            median: median(&mut ratios),
            unchanged,
        }
    }

    fn json(&self, profile: ProfileArg) -> Value {
        Object::new()
            .set("allSizes", self.spread(profile, 0).json())
            .set("large", self.spread(profile, LARGE_TOKENS).json())
            .build()
    }
}

/// The median of `values`, which it sorts: the middle one of an odd number, the mean of
/// the middle two of an even number, `None` of none.
fn median(values: &mut [f64]) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let upper = *values.get(values.len() / 2)?;
    if values.len() % 2 == 1 {
        return Some(upper);
    }
    let lower = *values.get(values.len() / 2 - 1)?;
    Some(f64::midpoint(lower, upper))
}

/// The table as a JSON object. `result` says what one result of these sets is.
pub(super) fn json(tokenizer: &str, result: &str, sides: &[Side<'_>]) -> Value {
    let profiles = PROFILES
        .iter()
        .map(|&profile| {
            let row = Object::new().set("profile", Value::string(profile_name(profile)));
            sides
                .iter()
                .fold(row, |row, side| {
                    row.set(side.key, side.results.json(profile))
                })
                .build()
        })
        .collect();
    Object::new()
        .set("tokenizer", Value::string(tokenizer))
        .set("largeFromTokens", int(LARGE_TOKENS))
        .set(
            "definitions",
            Object::new()
                .set("result", Value::string(result))
                .set("medianRatio", Value::string(MEDIAN))
                .set("unchanged", Value::string(UNCHANGED))
                .build(),
        )
        .set("profiles", Value::Array(profiles))
        .build()
}

/// The table as aligned text. `result` says what one result of these sets is.
pub(super) fn text(
    out: &mut String,
    tokenizer: &str,
    result: &str,
    sides: &[Side<'_>],
) -> fmt::Result {
    // results, median, unchanged: 8 + 2 + 7 + 2 + 9.
    const GROUP: usize = 28;
    let floors = [
        ("any size".to_owned(), 0),
        (
            format!("{LARGE_TOKENS} {tokenizer} tokens or more"),
            LARGE_TOKENS,
        ),
    ];
    let w = floors
        .iter()
        .map(|(label, _)| label.len())
        .max()
        .unwrap_or(0);
    let p = PROFILES
        .iter()
        .map(|&profile| profile_name(profile).len())
        .max()
        .unwrap_or(0);
    writeln!(
        out,
        "distribution over results, counted with {tokenizer}, by the same hook rule (size = \
         tokens before):"
    )?;
    writeln!(out, "result:    {result}")?;
    writeln!(out, "median:    {MEDIAN}")?;
    writeln!(out, "unchanged: {UNCHANGED}")?;
    let line = |out: &mut String, size: &str, profile: &str, cells: &[String]| {
        let row = format!("{size:<w$}  {profile:<p$}  {}", cells.join("  "));
        writeln!(out, "{}", row.trim_end())
    };
    let labels: Vec<String> = sides
        .iter()
        .map(|side| format!("{:<GROUP$}", side.label))
        .collect();
    line(out, "", "", &labels)?;
    let columns = format!("{:>8}  {:>7}  {:>9}", "results", "median", "unchanged");
    line(out, "size", "profile", &vec![columns; sides.len()])?;
    for (label, at_least) in &floors {
        for profile in PROFILES {
            let cells: Vec<String> = sides
                .iter()
                .map(|side| side.results.spread(profile, *at_least).cells())
                .collect();
            line(out, label, &profile_name(profile), &cells)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::{Distribution, LARGE_TOKENS, Side, Spread, json, median, text};
    use crate::ProfileArg;
    use crate::bench::{Outcome, PerProfile, Refusal, Winner};

    fn close(got: Option<f64>, want: f64) {
        let got = got.unwrap();
        assert!((got - want).abs() < 1e-12, "{got} != {want}");
    }

    /// A result `balanced` and `aggressive` replace by the tokens given, if any.
    fn outcomes(balanced: Option<u64>, aggressive: Option<u64>) -> PerProfile<Outcome> {
        let of = |after: Option<u64>| {
            after.map_or(Outcome::Passthrough, |rendering| Outcome::Replaced {
                encoder: Winner::One(5),
                rendering,
            })
        };
        PerProfile {
            conservative: Outcome::Refused(Refusal::NotJson),
            balanced: of(balanced),
            aggressive: of(aggressive),
        }
    }

    /// Of an even number the median is the mean of the middle two, neither the lower nor
    /// the upper one, whatever order the values arrive in.
    #[test]
    fn the_median_of_an_even_count_is_the_mean_of_the_middle_two() {
        close(median(&mut [0.9, 0.2, 0.6, 0.4]), 0.5);
        close(median(&mut [1.0, 0.5]), 0.75);
        close(median(&mut [0.9, 0.2, 0.6]), 0.6);
        close(median(&mut [0.3]), 0.3);
        assert_eq!(median(&mut []), None);
    }

    /// Each result weighs the same in the median, however many tokens it holds, and the
    /// large ones start at exactly the threshold.
    #[test]
    fn a_spread_weighs_results_alike_and_starts_the_large_ones_at_the_threshold() {
        let mut all = Distribution::default();
        all.add(10, &outcomes(None, None));
        all.add(LARGE_TOKENS - 1, &outcomes(None, None));
        all.add(LARGE_TOKENS, &outcomes(Some(500), Some(250)));
        all.add(100_000, &outcomes(None, Some(75_000)));

        let balanced = all.spread(ProfileArg::Balanced, 0);
        assert_eq!((balanced.results, balanced.unchanged), (4, 3));
        close(balanced.median, 1.0);
        let large = all.spread(ProfileArg::Balanced, LARGE_TOKENS);
        assert_eq!((large.results, large.unchanged), (2, 1));
        close(large.median, 0.75);

        let aggressive = all.spread(ProfileArg::Aggressive, 0);
        assert_eq!((aggressive.results, aggressive.unchanged), (4, 2));
        close(aggressive.median, 0.875);
        close(all.spread(ProfileArg::Aggressive, LARGE_TOKENS).median, 0.5);
        assert_eq!(all.spread(ProfileArg::Conservative, 0).unchanged, 4);
    }

    /// Unchanged is the hook's rule, not a comparison of token counts: under an exact
    /// tokenizer a rendering shorter in bytes can hold as many tokens as the result, or
    /// more. A won rendering that is not shorter in bytes is not a replacement.
    #[test]
    fn a_replacement_of_as_many_tokens_is_not_unchanged() {
        let mut all = Distribution::default();
        all.add(8, &outcomes(Some(8), Some(10)));
        let not_shorter = Outcome::NotShorter {
            encoder: Winner::One(4),
            rendering: 4,
        };
        all.add(8, &PerProfile::build(|_| not_shorter));
        let balanced = all.spread(ProfileArg::Balanced, 0);
        assert_eq!((balanced.results, balanced.unchanged), (2, 1));
        close(balanced.median, 1.0);
        close(all.spread(ProfileArg::Aggressive, 0).median, 1.125);
    }

    /// Without a result there is no median and no share, rather than a division by zero.
    #[test]
    fn an_empty_set_has_no_median() {
        let (mut all, none) = (Distribution::default(), Distribution::default());
        assert_eq!(
            none.spread(ProfileArg::Balanced, 0),
            Spread {
                results: 0,
                median: None,
                unchanged: 0
            }
        );
        all.add(4, &outcomes(Some(3), None));
        let side = |key, results| Side {
            key,
            label: "a set",
            results,
        };
        let sides = [side("some", &all), side("none", &none)];
        let mut out = String::new();
        text(&mut out, "o200k", "one test value", &sides).unwrap();
        assert!(out.contains("\nresult:    one test value\n"), "{out}");
        for row in [
            "any size                   balanced             1   0.7500      0.00%         0      n/a        n/a\n",
            "1000 o200k tokens or more  balanced             0      n/a        n/a         0      n/a        n/a\n",
        ] {
            assert!(out.contains(row), "{row:?} missing: {out}");
        }
        let json = json("o200k", "one test value", &sides).to_string();
        assert!(
            json.contains(
                r#""large":{"results":0,"medianRatio":null,"unchanged":0,"unchangedShare":null}"#
            ),
            "{json}"
        );
        assert!(json.contains(r#""profile":"balanced","some":{"#), "{json}");
        assert!(json.contains(r#","none":{"allSizes":{"#), "{json}");
    }
}
