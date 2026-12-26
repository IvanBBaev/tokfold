//! End-to-end tests of `tokfold report`, on logs the binary wrote and on logs written by
//! hand.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tokfold_mcp::json::{self, Object, Value};

/// A path in the test directory, with nothing at it.
fn fresh(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("report_{name}"));
    let _ = fs::remove_file(&path);
    path
}

/// Run `tokfold` with `args`, and `stdin` as its standard input.
fn tokfold(args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokfold");
    let mut pipe = child.stdin.take().expect("a piped standard input");
    // A command that does not read its standard input may have gone already.
    let _ = pipe.write_all(stdin.as_bytes());
    drop(pipe);
    child.wait_with_output().expect("collect the output")
}

fn text_of(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 path")
}

/// The standard output of a run that must succeed without a word on standard error.
fn printed(out: Output) -> String {
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    String::from_utf8(out.stdout).expect("UTF-8")
}

fn report_json(log: &Path) -> Value {
    let line = printed(tokfold(&["report", "--json", text_of(log)], ""));
    assert_eq!(line.lines().count(), 1, "{line}");
    json::parse(line.trim_end()).expect("the report is JSON")
}

/// The number at `path` in `value`.
fn number(value: &Value, path: &[&str]) -> i64 {
    path.iter()
        .try_fold(value, |value, key| value.get(key))
        .and_then(Value::as_i64)
        .unwrap_or_else(|| panic!("no integer at {path:?} in {value}"))
}

/// A `PostToolUse` event whose result is `response`.
fn event(tool: &str, response: &str) -> String {
    Object::new()
        .set("hook_event_name", Value::string("PostToolUse"))
        .set("tool_name", Value::string(tool))
        .set("tool_response", Value::string(response))
        .build()
        .to_string()
}

/// The saving of a log the hook wrote is what its replies took off the results, measured
/// here from the replies and not from the log.
#[test]
fn a_log_the_hook_wrote_adds_up_to_what_its_replies_saved() {
    let log = fresh("hook.jsonl");
    let rows = |n: usize| {
        let rows: Vec<String> = (0..n)
            .map(|i| format!("{{\"id\": {i}, \"name\": \"item {i}\", \"state\": \"open\"}}"))
            .collect();
        format!("[{}]", rows.join(", "))
    };
    let (mut before, mut after) = (0, 0);
    for (tool, response) in [
        ("mcp__shop__list", rows(8)),
        ("mcp__shop__find", rows(20)),
        ("mcp__shop__list", "plain words, not JSON".to_owned()),
        ("mcp__wiki__page", "[1,2]".to_owned()),
    ] {
        let args = ["hook", "--log", text_of(&log)];
        let reply = printed(tokfold(&args, &event(tool, &response)));
        if !reply.is_empty() {
            let reply = json::parse(reply.trim_end()).expect("a reply is JSON");
            let rendering = reply
                .get("hookSpecificOutput")
                .and_then(|output| output.get("updatedToolOutput"))
                .and_then(Value::as_str)
                .expect("a rendering");
            before += i64::try_from(response.len()).expect("fits");
            after += i64::try_from(rendering.len()).expect("fits");
        }
    }
    assert!(before > after && after > 0, "both arrays must be replaced");

    let logged = fs::read(&log).expect("the hook wrote the log");
    let report = report_json(&log);
    assert_eq!(number(&report, &["lines"]), 4);
    assert_eq!(number(&report, &["skippedLines"]), 0);
    assert_eq!(report.get("unknownKeys"), Some(&Value::Array(Vec::new())));
    assert_eq!(number(&report, &["replaced", "lines"]), 2);
    assert_eq!(number(&report, &["replaced", "bytes", "before"]), before);
    assert_eq!(number(&report, &["replaced", "bytes", "after"]), after);
    assert_eq!(
        number(&report, &["replaced", "bytes", "saved"]),
        before - after
    );
    assert_eq!(number(&report, &["replaced", "estTokens", "lines"]), 2);
    assert_eq!(number(&report, &["replaced", "realTokens", "lines"]), 0);
    assert_eq!(number(&report, &["wouldReplace", "lines"]), 0);
    for outcome in report
        .get("outcomes")
        .and_then(Value::as_array)
        .expect("outcomes")
    {
        assert_eq!(outcome.get("known"), Some(&Value::Bool(true)), "{outcome}");
    }
    let servers: Vec<_> = report
        .get("servers")
        .and_then(Value::as_array)
        .expect("servers")
        .iter()
        .map(|s| {
            (
                s.get("server").and_then(Value::as_str),
                number(s, &["tools"]),
                number(s, &["lines"]),
                number(s, &["replaced", "bytes", "saved"]),
            )
        })
        .collect();
    assert_eq!(
        servers,
        [
            (Some("shop"), 2, 3, before - after),
            (Some("wiki"), 1, 1, 0)
        ]
    );
    assert_eq!(fs::read(&log).expect("still there"), logged, "read only");
}

/// The whole text report on a small log: a real run, a dry run, a line of another build
/// and a broken one.
#[test]
fn the_text_report_is_aligned_and_keeps_a_dry_run_apart() {
    let log = fresh("text.jsonl");
    fs::write(
        &log,
        concat!(
            r#"{"tool":"mcp__a__x","outcome":"replaced","bytesBefore":100,"bytesAfter":60,"estTokensBefore":30,"estTokensAfter":20,"outcomeTexts":1}"#,
            "\n",
            r#"{"tool":"mcp__a__x","outcome":"would_replace","bytesBefore":50,"bytesAfter":40,"estTokensBefore":9,"estTokensAfter":8,"outcomeTexts":1}"#,
            "\n",
            r#"{"tool":"Read","outcome":"skipped_v9","reason":"x"}"#,
            "\nbroken\n",
        ),
    )
    .expect("write the log");
    let text = printed(tokfold(&["report", text_of(&log)], ""));
    assert_eq!(
        text,
        "\
log: 3 lines counted, 1 skipped (not a JSON object with a string outcome)

lines by outcome (texts = the texts that got the line's outcome):
outcome        lines  texts
replaced           1      1
skipped_v9         1      0  unknown to this build
would_replace      1      1

keys unknown to this build, by lines that carry them:
key     lines
reason      1

replaced lines (lines = those that carry both numbers; saved = before - after):
measure      lines  before  after  saved   share
bytes            1     100     60     40  40.00%
est tokens       1      30     20     10  33.33%
real tokens      0       0      0      -     n/a

replaced by tool (lines = of every outcome; - = no replaced line has the numbers):
tool       lines  replaced  bytes saved  est tokens saved  real tokens saved
mcp__a__x      2         1           40                10                  -
Read           1         0            -                 -                  -

replaced by server (the name between mcp__ and the next __ or the end):
server  tools  lines  replaced  bytes saved  est tokens saved  real tokens saved
a           1      2         1           40                10                  -

would_replace lines, from a dry run (nothing was replaced, and nothing below is in the sums above):
measure      lines  before  after  saved   share
bytes            1      50     40     10  20.00%
est tokens       1       9      8      1  11.11%
real tokens      0       0      0      -     n/a

would_replace by tool (lines = of every outcome; - = no would_replace line has the numbers):
tool       lines  would_replace  bytes saved  est tokens saved  real tokens saved
mcp__a__x      2              1           10                 1                  -
Read           1              0            -                 -                  -

would_replace by server (the name between mcp__ and the next __ or the end):
server  tools  lines  would_replace  bytes saved  est tokens saved  real tokens saved
a           1      2              1           10                 1                  -
"
    );
}

#[test]
fn an_empty_log_is_a_report_of_nothing() {
    let log = fresh("empty.jsonl");
    fs::write(&log, "").expect("write the log");
    let text = printed(tokfold(&["report", text_of(&log)], ""));
    assert!(
        text.starts_with("log: 0 lines counted, 0 skipped"),
        "{text}"
    );
    assert_eq!(
        number(&report_json(&log), &["replaced", "bytes", "saved"]),
        0
    );
}

/// A usage error or a path that is no log exits `2`, names the path, and prints nothing.
#[test]
fn a_path_that_is_no_regular_file_is_refused() {
    let missing = fresh("missing.jsonl");
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR"));
    for (path, why) in [
        (missing.as_path(), "reading "),
        (directory, "not a regular file"),
    ] {
        let out = tokfold(&["report", text_of(path)], "");
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(why) && stderr.contains(text_of(path)),
            "{stderr}"
        );
    }
    assert_eq!(tokfold(&["report"], "").status.code(), Some(2));
}

/// A FIFO with no writer would block an open for reading, so it is refused before one.
#[cfg(unix)]
#[test]
fn a_fifo_is_refused_without_being_opened() {
    use std::time::{Duration, Instant};

    let fifo = fresh("fifo");
    let made = Command::new("mkfifo").arg(&fifo).status().expect("mkfifo");
    assert!(made.success());
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(["report", text_of(&fifo)])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokfold");
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().expect("poll").is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("report blocked on a FIFO");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let out = child.wait_with_output().expect("collect the output");
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("not a regular file"),
        "{out:?}"
    );
}

/// The same event through a dry run and a real one: the two pairs of sums are equal, and
/// the saving of the real run does not contain the dry one.
#[test]
fn a_dry_run_is_summed_apart_from_the_real_one() {
    let log = fresh("dry_run.jsonl");
    let rows: Vec<String> = (0..12)
        .map(|i| format!("{{\"id\": {i}, \"name\": \"item {i}\"}}"))
        .collect();
    let input = event("mcp__shop__list", &format!("[{}]", rows.join(", ")));
    let dry = ["hook", "--dry-run", "--log", text_of(&log)];
    assert_eq!(printed(tokfold(&dry, &input)), "");
    let report = report_json(&log);
    assert_eq!(number(&report, &["replaced", "lines"]), 0);
    assert_eq!(number(&report, &["wouldReplace", "lines"]), 1);

    let real = ["hook", "--log", text_of(&log)];
    assert_ne!(printed(tokfold(&real, &input)), "");
    let report = report_json(&log);
    assert_eq!(number(&report, &["skippedLines"]), 0);
    assert_eq!(number(&report, &["replaced", "lines"]), 1);
    assert!(number(&report, &["replaced", "bytes", "saved"]) > 0);
    assert_eq!(report.get("replaced"), report.get("wouldReplace"));
}
