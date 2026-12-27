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
    let made = Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|status| status.success());
    if !made {
        return; // no `mkfifo` on this box; nothing to assert about
    }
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

/// Run `report` on `log` with `stdout` as its standard output and nothing on its input.
#[cfg(unix)]
fn report_into(log: &str, stdin: Stdio, stdout: fs::File) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(["report", log])
        .stdin(stdin)
        .stdout(stdout)
        .stderr(Stdio::piped())
        .output()
        .expect("run tokfold")
}

/// The whole refusal of a log that standard output is redirected to: it names the path as
/// typed and promises nothing about the log's bytes, which `>` has already taken.
#[cfg(unix)]
fn assert_refused_as_its_own_output(out: &Output, log: &str) {
    assert_eq!(out.status.code(), Some(2), "{log}: {out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!(
            "tokfold: LOG {log} is the file standard output is redirected to; \
             output may not be written into the log it is read from\n"
        )
    );
}

#[cfg(unix)]
const LINE: &[u8] = b"{\"tool\":\"mcp__a__b\",\"outcome\":\"not_cheaper\"}\n";

/// `report x >> x` once appended the report to the log. The log is recognised by file
/// identity, so a symlink, a hard link and a descriptor spelling are the same file.
#[cfg(unix)]
#[test]
fn standard_output_redirected_into_the_log_is_refused() {
    let log = fresh("own_output.jsonl");
    let symlink = fresh("own_output_symlink.jsonl");
    let hard = fresh("own_output_hard.jsonl");
    fs::write(&log, LINE).expect("write the log");
    std::os::unix::fs::symlink(&log, &symlink).expect("symlink");
    fs::hard_link(&log, &hard).expect("hard link");
    let append = |path: &Path| {
        fs::OpenOptions::new()
            .append(true)
            .open(path)
            .expect("open for appending")
    };

    for (named, redirected) in [
        (&log, &log),
        (&symlink, &log),
        (&log, &symlink),
        (&hard, &log),
        (&log, &hard),
    ] {
        let out = report_into(text_of(named), Stdio::null(), append(redirected));
        assert_refused_as_its_own_output(&out, text_of(named));
        assert_eq!(fs::read(&log).expect("read the log"), LINE);
    }

    let stdin = fs::File::open(&log).expect("open the log");
    let out = report_into("/dev/stdin", stdin.into(), append(&log));
    assert_refused_as_its_own_output(&out, "/dev/stdin");

    let both = fs::OpenOptions::new()
        .read(true)
        .append(true)
        .open(&log)
        .expect("open for reading and appending");
    let out = report_into("/dev/stdout", Stdio::null(), both);
    assert_refused_as_its_own_output(&out, "/dev/stdout");

    // Over a write-only descriptor macOS cannot open this spelling to read it, so which
    // step refuses depends on the platform. The log is left alone either way.
    let out = report_into("/dev/stdout", Stdio::null(), append(&log));
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(fs::read(&log).expect("read the log"), LINE);
}

/// `report x > x`: the log is empty before tokfold starts, and is refused all the same,
/// not reported as an empty log.
#[cfg(unix)]
#[test]
fn a_log_emptied_by_its_own_redirect_is_refused() {
    let log = fresh("own_output_truncated.jsonl");
    fs::write(&log, LINE).expect("write the log");
    let truncated = fs::File::create(&log).expect("truncate the log");
    let out = report_into(text_of(&log), Stdio::null(), truncated);
    assert_refused_as_its_own_output(&out, text_of(&log));
    assert_eq!(fs::read_to_string(&log).expect("read the log"), "");
}

/// Another file, a device and the pipe [`tokfold`] reads the report from are not the log.
#[cfg(unix)]
#[test]
fn a_standard_output_that_is_not_the_log_is_written() {
    let log = fresh("other_output.jsonl");
    let other = fresh("other_output_report.txt");
    fs::write(&log, LINE).expect("write the log");
    let expected = printed(tokfold(&["report", text_of(&log)], ""));

    let file = fs::File::create(&other).expect("create the report");
    printed(report_into(text_of(&log), Stdio::null(), file));
    assert_eq!(fs::read_to_string(&other).expect("read"), expected);

    let null = fs::OpenOptions::new()
        .write(true)
        .open("/dev/null")
        .expect("open /dev/null");
    printed(report_into(text_of(&log), Stdio::null(), null));
    assert_eq!(fs::read(&log).expect("read the log"), LINE);
}

/// Standard input is read when `LOG` names it, and only then; the help says so.
#[cfg(unix)]
#[test]
fn standard_input_is_read_only_when_log_names_it() {
    let log = fresh("stdin.jsonl");
    fs::write(&log, LINE).expect("write the log");
    let named = printed(tokfold(&["report", text_of(&log)], "not a log line\n"));
    assert!(
        named.starts_with("log: 1 lines counted, 0 skipped"),
        "{named}"
    );

    let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(["report", "/dev/stdin"])
        .stdin(fs::File::open(&log).expect("open the log"))
        .output()
        .expect("run tokfold");
    assert_eq!(printed(out), named);

    let help = printed(tokfold(&["report", "--help"], ""));
    let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        help.contains("standard input only when LOG names it"),
        "{help}"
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
