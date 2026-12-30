//! `tokfold bench --since` and `--project`: which records the report counts.
//!
//! Both are tests of one record, made on every record the walk reads, main chain and
//! sidechain alike. A record that passes every test given is *admitted*; one that fails a
//! test is *left out*, and is counted under the first test it fails, `--since` before
//! `--project`.
//!
//! * **`--since WHEN`** admits a record whose `timestamp` is a string in the grammar below
//!   and names a moment at or after `WHEN`. A record without one, or with one that is not
//!   a string in that grammar, is left out as *without a timestamp*: a filter cannot place
//!   a record it cannot date. The file's modification time is not read: one file holds
//!   records of many days, and copying a file changes it.
//! * **`--project DIR`** admits a record whose `cwd` is the string `DIR` or starts with it
//!   followed by `/` or `\`. Separators at the end of `DIR` are not part of the comparison.
//!   It is a comparison of text, case included, against the directory the transcript
//!   records; nothing is resolved on this machine, which need not be the one the
//!   transcripts were written on. A record without a string `cwd` is left out as *without
//!   a cwd*. `DIR` must be absolute (it starts with `/` or `\`, or with a drive letter, a
//!   colon and a separator), because Claude Code records an absolute `cwd`, and a relative
//!   `DIR` could match none.
//!
//! # What a left-out record still does
//!
//! The filters decide what is counted, not how a transcript is read. A left-out record is
//! parsed like any other, and its structure still applies: a `tool_use` in it names its
//! call, so a result admitted later still has its tool; a compaction boundary in it still
//! ends the life of every result before it, and is not counted as a compaction; a result
//! in it still makes a later copy of its `tool_use_id` a repeat; the request it carries is
//! still the request before a later result. What it does not do is count: its results are
//! not measured, its request's usage is not in the bill and is not a later request of any
//! result, and it is not among the records.
//!
//! So a result the filtered report counts is one the unfiltered report counts too, with
//! the same tool, the same tokens before and the same class. Its cost is another matter:
//! it is counted over the admitted requests after it, which can be fewer, and a copy in
//! another file can be charged the cache write that a left-out request made. A result
//! recorded before `--since` and carried by requests after it is not counted, while those
//! requests are in the bill: at the edge of the window, a share is the share of the results
//! inside it.
//!
//! # What is left out, said
//!
//! The report counts the records left out, by reason, and of what they held: the results
//! that would have been measured (main chain and sidechain apart, after the repeat rule)
//! and the requests whose every record was left out, which are not in the bill.
//!
//! # The grammar of a moment
//!
//! `YYYY-MM-DD`, which is that day's midnight in UTC, or an RFC 3339 date and time:
//! `YYYY-MM-DDTHH:MM:SS`, an optional fraction of a second, and `Z` or an offset `+HH:MM`
//! or `-HH:MM` (`T` and `Z` in either case). A date and time without `Z` or an offset is
//! refused: this build carries no time zone database and assumes none. A fraction is read
//! to the nanosecond, digits after the ninth ignored. A leap second, `:60`, reads as the
//! first second of the next minute. The year, in UTC, is from `0000` to `9999`. Record
//! timestamps are read by the same grammar; Claude Code writes them as
//! `2026-12-01T09:30:00.123Z`.

use std::collections::HashSet;
use std::fmt::{self, Write as _};

use tokfold_mcp::json::{Object, Value};

use super::int;

/// A moment in UTC, to the nanosecond.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Moment {
    /// Seconds since 1970-01-01T00:00:00Z.
    seconds: i64,
    nanos: u32,
}

const SECONDS_PER_DAY: i64 = 86_400;

/// The days from 1970-01-01 to the given day of the proleptic Gregorian calendar.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The year, month and day `days` after 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Reads ASCII digits off the front of a byte string.
struct Cursor<'a> {
    rest: &'a [u8],
}

impl Cursor<'_> {
    /// Exactly `n` digits as a number, or `None`.
    fn digits(&mut self, n: usize) -> Option<i64> {
        let (head, rest) = self.rest.split_at_checked(n)?;
        if !head.iter().all(u8::is_ascii_digit) {
            return None;
        }
        self.rest = rest;
        Some(
            head.iter()
                .fold(0, |sum, digit| sum * 10 + i64::from(digit - b'0')),
        )
    }

    /// The next byte, when it is one of `bytes`.
    fn one_of(&mut self, bytes: &[u8]) -> Option<u8> {
        let (&first, rest) = self.rest.split_first()?;
        if !bytes.contains(&first) {
            return None;
        }
        self.rest = rest;
        Some(first)
    }

    /// The digits of a fraction of a second as nanoseconds, after its dot.
    fn fraction(&mut self) -> Option<u32> {
        let count = self.rest.iter().take_while(|b| b.is_ascii_digit()).count();
        let (head, rest) = self.rest.split_at_checked(count)?;
        if head.is_empty() {
            return None;
        }
        self.rest = rest;
        let mut nanos = 0;
        for place in 0..9 {
            let digit = head.get(place).map_or(0, |digit| u32::from(digit - b'0'));
            nanos = nanos * 10 + digit;
        }
        Some(nanos)
    }
}

/// Why a text is not a moment, as the `--since` error states it.
const SHAPE: &str = "expected YYYY-MM-DD (midnight UTC) or an RFC 3339 date and time with Z or an \
                     offset, such as 2026-12-01T09:30:00Z or 2026-12-01T09:30:00+02:00";

impl Moment {
    /// Read `text` by the grammar of the module docs.
    fn parse(text: &str) -> Result<Self, String> {
        let mut at = Cursor {
            rest: text.as_bytes(),
        };
        let bad = || format!("{text:?} is not a moment: {SHAPE}");
        let year = at.digits(4).ok_or_else(bad)?;
        at.one_of(b"-").ok_or_else(bad)?;
        let month = at.digits(2).ok_or_else(bad)?;
        at.one_of(b"-").ok_or_else(bad)?;
        let day = at.digits(2).ok_or_else(bad)?;
        if !(1..=12).contains(&month) || !(1..=days_in_month(year, month)).contains(&day) {
            return Err(format!("{text:?} names no day of the calendar"));
        }
        let days = days_from_civil(year, month, day);
        if at.rest.is_empty() {
            return Ok(Self {
                seconds: days * SECONDS_PER_DAY,
                nanos: 0,
            });
        }
        at.one_of(b"Tt").ok_or_else(bad)?;
        let hour = at.digits(2).ok_or_else(bad)?;
        at.one_of(b":").ok_or_else(bad)?;
        let minute = at.digits(2).ok_or_else(bad)?;
        at.one_of(b":").ok_or_else(bad)?;
        let second = at.digits(2).ok_or_else(bad)?;
        let nanos = if at.one_of(b".").is_some() {
            at.fraction().ok_or_else(bad)?
        } else {
            0
        };
        if hour > 23 || minute > 59 || second > 60 {
            return Err(format!("{text:?} names no time of the day"));
        }
        let offset = match at.one_of(b"Zz+-") {
            Some(b'Z' | b'z') => 0,
            Some(sign) => {
                let hours = at.digits(2).ok_or_else(bad)?;
                at.one_of(b":").ok_or_else(bad)?;
                let minutes = at.digits(2).ok_or_else(bad)?;
                if hours > 23 || minutes > 59 {
                    return Err(format!("{text:?} has an offset out of range"));
                }
                let offset = hours * 3600 + minutes * 60;
                if sign == b'-' { -offset } else { offset }
            }
            None if at.rest.is_empty() => {
                return Err(format!(
                    "{text:?} has no Z and no offset; no time zone is assumed: {SHAPE}"
                ));
            }
            None => return Err(bad()),
        };
        if !at.rest.is_empty() {
            return Err(bad());
        }
        let seconds = days * SECONDS_PER_DAY + hour * 3600 + minute * 60 + second - offset;
        let first = days_from_civil(0, 1, 1) * SECONDS_PER_DAY;
        let end = days_from_civil(10_000, 1, 1) * SECONDS_PER_DAY;
        if !(first..end).contains(&seconds) {
            return Err(format!(
                "{text:?} falls outside the years 0000 to 9999 in UTC"
            ));
        }
        Ok(Self { seconds, nanos })
    }
}

/// RFC 3339 in UTC, `Z` at the end, a fraction only when there is one, without the zeros
/// that end it.
impl fmt::Display for Moment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let days = self.seconds.div_euclid(SECONDS_PER_DAY);
        let time = self.seconds.rem_euclid(SECONDS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        write!(
            f,
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}",
            time / 3600,
            time % 3600 / 60,
            time % 60
        )?;
        if self.nanos > 0 {
            let fraction = format!("{:09}", self.nanos);
            write!(f, ".{}", fraction.trim_end_matches('0'))?;
        }
        f.write_str("Z")
    }
}

/// The parser of `--since`.
pub fn since_arg(text: &str) -> Result<Moment, String> {
    Moment::parse(text)
}

/// The parser of `--project`: an absolute directory, as text.
pub fn project_arg(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let rooted = matches!(bytes.first(), Some(b'/' | b'\\'));
    let drive = matches!(
        bytes,
        [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic()
    );
    if rooted || drive {
        Ok(text.to_owned())
    } else {
        Err(format!(
            "{text:?} is not absolute; a transcript records an absolute cwd, which it is \
             compared with as text"
        ))
    }
}

/// Why a record was left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    BeforeSince,
    WithoutTimestamp,
    OtherProject,
    WithoutCwd,
}

/// The filters of one run, and what they left out.
#[derive(Debug, Default)]
pub(super) struct Selection {
    since: Option<Moment>,
    /// `--project` as given, and the same without the separators that end it.
    project: Option<(String, String)>,
    before_since: u64,
    without_timestamp: u64,
    other_project: u64,
    without_cwd: u64,
    /// Results left out, after the repeat rule: main chain, sidechain.
    main_results: u64,
    side_results: u64,
    /// The ids of the requests met in a left-out record.
    requests: HashSet<String>,
}

impl Selection {
    pub(super) fn new(since: Option<Moment>, project: Option<&str>) -> Self {
        Self {
            since,
            project: project
                .map(|dir| (dir.to_owned(), dir.trim_end_matches(['/', '\\']).to_owned())),
            ..Self::default()
        }
    }

    /// Whether a filter was given; without one every record is admitted and the report
    /// says nothing of filters.
    pub(super) fn is_active(&self) -> bool {
        self.since.is_some() || self.project.is_some()
    }

    fn reason(&self, record: &Value) -> Option<Reason> {
        if let Some(since) = self.since {
            let at = record
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(|text| Moment::parse(text).ok());
            match at {
                None => return Some(Reason::WithoutTimestamp),
                Some(at) if at < since => return Some(Reason::BeforeSince),
                Some(_) => {}
            }
        }
        if let Some((_, dir)) = &self.project {
            let Some(cwd) = record.get("cwd").and_then(Value::as_str) else {
                return Some(Reason::WithoutCwd);
            };
            let inside = cwd.strip_prefix(dir.as_str()).is_some_and(|rest| {
                rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\')
            });
            if !inside {
                return Some(Reason::OtherProject);
            }
        }
        None
    }

    /// Whether `record` is admitted; a left-out one is counted by its reason.
    pub(super) fn admits(&mut self, record: &Value) -> bool {
        let Some(reason) = self.reason(record) else {
            return true;
        };
        let count = match reason {
            Reason::BeforeSince => &mut self.before_since,
            Reason::WithoutTimestamp => &mut self.without_timestamp,
            Reason::OtherProject => &mut self.other_project,
            Reason::WithoutCwd => &mut self.without_cwd,
        };
        *count += 1;
        false
    }

    /// A result of a left-out record that the report would have measured.
    pub(super) fn left_out_result(&mut self, sidechain: bool) {
        if sidechain {
            self.side_results += 1;
        } else {
            self.main_results += 1;
        }
    }

    /// A request met in a left-out record.
    pub(super) fn left_out_request(&mut self, id: &str) {
        if !self.requests.contains(id) {
            self.requests.insert(id.to_owned());
        }
    }

    fn records(&self) -> u64 {
        self.before_since + self.without_timestamp + self.other_project + self.without_cwd
    }

    /// The requests left out of the bill: met in a left-out record and in no admitted one.
    fn requests_left_out(&self, billed: impl Fn(&str) -> bool) -> u64 {
        super::to_u64(self.requests.iter().filter(|id| !billed(id)).count())
    }

    /// The `filter` object of the JSON report.
    pub(super) fn json(&self, billed: impl Fn(&str) -> bool) -> Value {
        Object::new()
            .set(
                "since",
                self.since
                    .map_or(Value::Null, |since| Value::string(since.to_string())),
            )
            .set(
                "project",
                self.project
                    .as_ref()
                    .map_or(Value::Null, |(dir, _)| Value::string(dir.as_str())),
            )
            .set("recordsLeftOut", int(self.records()))
            .set("beforeSince", int(self.before_since))
            .set("withoutTimestamp", int(self.without_timestamp))
            .set("otherProject", int(self.other_project))
            .set("withoutCwd", int(self.without_cwd))
            .set("resultsLeftOut", int(self.main_results))
            .set("sidechainResultsLeftOut", int(self.side_results))
            .set("requestsLeftOut", int(self.requests_left_out(billed)))
            .build()
    }

    /// The `filter:` line of the text report's header.
    pub(super) fn text(&self, out: &mut String, billed: impl Fn(&str) -> bool) -> fmt::Result {
        let mut tests = Vec::new();
        let mut reasons = Vec::new();
        if let Some(since) = self.since {
            tests.push(format!(
                "a timestamp at or after {since} (UTC; records' own timestamps)"
            ));
            reasons.push(format!("{} before --since", self.before_since));
            reasons.push(format!("{} without a timestamp", self.without_timestamp));
        }
        if let Some((dir, _)) = &self.project {
            tests.push(format!(
                "a cwd of {} or below it (compared as text)",
                dir.escape_debug()
            ));
            reasons.push(format!("{} in another project", self.other_project));
            reasons.push(format!("{} without a cwd", self.without_cwd));
        }
        writeln!(
            out,
            "filter:    records with {}; left out: {} records ({}), {} main-chain and {} \
             sidechain results, {} requests (not in the bill)",
            tests.join(" and "),
            self.records(),
            reasons.join(", "),
            self.main_results,
            self.side_results,
            self.requests_left_out(billed)
        )
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::{Moment, Selection, days_from_civil, project_arg, since_arg};
    use tokfold_mcp::json;

    fn moment(text: &str) -> String {
        since_arg(text).unwrap().to_string()
    }

    #[test]
    fn the_calendar_arithmetic_round_trips_over_the_whole_range() {
        let first = days_from_civil(0, 1, 1);
        let end = days_from_civil(10_000, 1, 1);
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(
            end - first,
            10_000 * 365 + 2425,
            "leap days in 10 000 years"
        );
        let mut days = first;
        for year in 0..10_000 {
            for month in 1..=12 {
                for day in 1..=super::days_in_month(year, month) {
                    assert_eq!(days_from_civil(year, month, day), days);
                    assert_eq!(super::civil_from_days(days), (year, month, day));
                    days += 1;
                }
            }
        }
        assert_eq!(days, end);
    }

    #[test]
    fn a_moment_reads_in_utc_and_prints_normalised() {
        assert_eq!(moment("2026-12-01"), "2026-12-01T00:00:00Z");
        assert_eq!(moment("2026-12-01T09:30:00Z"), "2026-12-01T09:30:00Z");
        assert_eq!(moment("2026-12-01t09:30:00z"), "2026-12-01T09:30:00Z");
        assert_eq!(moment("2026-12-01T01:30:00+02:00"), "2026-11-30T23:30:00Z");
        assert_eq!(moment("2026-12-31T23:30:00-01:00"), "2027-01-01T00:30:00Z");
        assert_eq!(moment("2026-12-01T09:30:00-00:00"), "2026-12-01T09:30:00Z");
        assert_eq!(
            moment("2026-12-01T09:30:00.120Z"),
            "2026-12-01T09:30:00.12Z"
        );
        assert_eq!(
            moment("2026-12-01T09:30:00.1234567891Z"),
            "2026-12-01T09:30:00.123456789Z"
        );
        assert_eq!(moment("2024-02-29"), "2024-02-29T00:00:00Z");
        assert_eq!(moment("2026-06-30T23:59:60Z"), "2026-07-01T00:00:00Z");
        assert_eq!(moment("0000-01-01"), "0000-01-01T00:00:00Z");
        assert_eq!(moment("9999-12-31T23:59:59Z"), "9999-12-31T23:59:59Z");
        assert!(since_arg("2026-12-01T00:00:00.5Z").unwrap() > since_arg("2026-12-01").unwrap());
    }

    #[test]
    fn a_moment_that_is_not_one_is_refused_with_its_reason() {
        let refused = |text: &str, says: &str| {
            let err = since_arg(text).unwrap_err();
            assert!(err.contains(says), "{text:?}: {err}");
        };
        refused("2026-12-01T09:30:00", "no Z and no offset");
        refused("2026-12-01T09:30", "is not a moment");
        refused("2026-12-01 09:30:00Z", "is not a moment");
        refused("2026-12-1", "is not a moment");
        refused("26-12-01", "is not a moment");
        refused("2026-12-01Z", "is not a moment");
        refused("2026-12-01T09:30:00.Z", "is not a moment");
        refused("2026-12-01T09:30:00Z ", "is not a moment");
        refused("2026-12-01T09:30:00+0200", "is not a moment");
        refused("", "is not a moment");
        refused("yesterday", "is not a moment");
        refused("2026-13-01", "no day of the calendar");
        refused("2026-02-29", "no day of the calendar");
        refused("2100-02-29", "no day of the calendar");
        refused("2026-04-31", "no day of the calendar");
        refused("2026-12-00", "no day of the calendar");
        refused("2026-12-01T24:00:00Z", "no time of the day");
        refused("2026-12-01T09:60:00Z", "no time of the day");
        refused("2026-12-01T09:30:61Z", "no time of the day");
        refused("2026-12-01T09:30:00+24:00", "offset out of range");
        refused("2026-12-01T09:30:00+02:60", "offset out of range");
        refused("0000-01-01T00:30:00+01:00", "outside the years");
        refused("9999-12-31T23:30:00-01:00", "outside the years");
        refused("２０２６-12-01", "is not a moment");
    }

    #[test]
    fn a_project_must_be_absolute() {
        for dir in ["/work/app", "\\work", "C:\\work", "c:/work", "/"] {
            assert_eq!(project_arg(dir).unwrap(), dir);
        }
        for dir in ["work/app", ".", "", "C:work", "~/app", "1:/x"] {
            assert!(
                project_arg(dir).unwrap_err().contains("not absolute"),
                "{dir:?}"
            );
        }
    }

    fn admitted(selection: &mut Selection, record: &str) -> bool {
        selection.admits(&json::parse(record).unwrap())
    }

    #[test]
    fn a_record_is_admitted_by_its_own_timestamp_and_cwd() {
        let since = Some(since_arg("2026-12-01T00:00:00Z").unwrap());
        let mut selection = Selection::new(since, Some("/work/app/"));
        let cases = [
            (
                r#"{"timestamp":"2026-12-01T00:00:00Z","cwd":"/work/app"}"#,
                true,
            ),
            (
                r#"{"timestamp":"2026-12-01T00:00:00.000Z","cwd":"/work/app/sub"}"#,
                true,
            ),
            (
                r#"{"timestamp":"2026-12-01T01:00:00+01:00","cwd":"/work/app\\sub"}"#,
                true,
            ),
            (
                r#"{"timestamp":"2026-11-30T23:59:59.999Z","cwd":"/work/app"}"#,
                false,
            ),
            (
                r#"{"timestamp":"2026-12-01T00:59:59+01:00","cwd":"/work/app"}"#,
                false,
            ),
            (r#"{"cwd":"/work/app"}"#, false),
            (r#"{"timestamp":1764547200,"cwd":"/work/app"}"#, false),
            (
                r#"{"timestamp":"2026-12-01T09:00:00","cwd":"/work/app"}"#,
                false,
            ),
            (
                r#"{"timestamp":"2026-12-02T00:00:00Z","cwd":"/work/apple"}"#,
                false,
            ),
            (
                r#"{"timestamp":"2026-12-02T00:00:00Z","cwd":"/work/App"}"#,
                false,
            ),
            (
                r#"{"timestamp":"2026-12-02T00:00:00Z","cwd":"/work"}"#,
                false,
            ),
            (r#"{"timestamp":"2026-12-02T00:00:00Z"}"#, false),
            (r#"{"timestamp":"2026-11-02T00:00:00Z"}"#, false),
        ];
        for (record, admit) in cases {
            assert_eq!(admitted(&mut selection, record), admit, "{record}");
        }
        // Each left-out record once, under the first test it fails.
        assert_eq!(
            (
                selection.before_since,
                selection.without_timestamp,
                selection.other_project,
                selection.without_cwd
            ),
            (3, 3, 3, 1)
        );
        assert_eq!(selection.records(), 10);
    }

    #[test]
    fn without_a_filter_every_record_is_admitted() {
        let mut selection = Selection::new(None, None);
        assert!(!selection.is_active());
        for record in [r"{}", r#"{"timestamp":"junk","cwd":7}"#] {
            assert!(admitted(&mut selection, record));
        }
        assert_eq!(selection.records(), 0);
        let mut root = Selection::new(None, Some("/"));
        assert!(admitted(&mut root, r#"{"cwd":"/any/where"}"#));
        assert!(!admitted(&mut root, r#"{"cwd":"C:\\x"}"#));
    }

    #[test]
    fn a_moment_compares_to_the_nanosecond() {
        let a = Moment::parse("2026-12-01T00:00:00.000000001Z").unwrap();
        let b = Moment::parse("2026-12-01T00:00:00Z").unwrap();
        assert!(a > b);
        assert_eq!(Moment::parse("2026-12-01T00:00:00.0000000001Z").unwrap(), b);
    }
}
