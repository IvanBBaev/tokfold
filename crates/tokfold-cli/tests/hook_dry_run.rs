//! `tokfold hook --dry-run` through the built binary: it decides and logs as the hook
//! does without the flag, and writes no reply.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tokfold_mcp::json::{self, Object, Value};

/// A homogeneous array the `grid` encoder wins on.
const TABLE: &str = r#"[{"id":0,"name":"item0","active":true},{"id":1,"name":"item1","active":true},{"id":2,"name":"item2","active":true},{"id":3,"name":"item3","active":true}]"#;

/// An empty directory for one test, under the directory cargo gives integration tests.
fn scratch_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("hook_dry_run")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create the scratch directory");
    dir
}

/// The event Claude Code sends after a call of `mcp__demo__query`.
fn event(name: &str, response: Value) -> String {
    Object::new()
        .set("hook_event_name", Value::string(name))
        .set("tool_name", Value::string("mcp__demo__query"))
        .set("tool_response", response)
        .build()
        .to_string()
}

/// Run `tokfold hook` with `args` over `stdin`. A run that refuses its arguments may
/// exit before the event is written, so a failed write is not an error here.
fn hook(args: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .arg("hook")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokfold");
    let _ = child.stdin.take().expect("child stdin").write_all(stdin);
    child.wait_with_output().expect("wait for tokfold")
}

/// Exit `0` and nothing on either stream.
fn assert_silent(out: &Output, case: &str) {
    assert_eq!(out.status.code(), Some(0), "{case}: {out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "", "{case}");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{case}");
}

/// The one event a run without the flag replaces: the dry run prints nothing, exits `0`
/// and appends the same line but for the outcome.
#[test]
fn a_dry_run_logs_the_replacement_it_does_not_print() {
    let dir = scratch_dir("would_replace");
    let (real_log, dry_log) = (dir.join("real.jsonl"), dir.join("dry.jsonl"));
    let block = |text: &str| {
        Object::new()
            .set("type", Value::string("text"))
            .set("text", Value::string(text))
            .build()
    };
    let as_blocks = Value::Array(vec![block("Found 4 rows:"), block(TABLE)]);
    for response in [Value::string(TABLE), as_blocks] {
        let _ = fs::remove_file(&real_log);
        let _ = fs::remove_file(&dry_log);
        let stdin = event("PostToolUse", response);
        let real = hook(&["--log", real_log.to_str().unwrap()], stdin.as_bytes());
        assert_eq!(real.status.code(), Some(0), "{real:?}");
        assert!(
            String::from_utf8_lossy(&real.stdout).contains("updatedToolOutput"),
            "without the flag this event is replaced: {real:?}"
        );
        let dry = hook(
            &["--dry-run", "--log", dry_log.to_str().unwrap()],
            stdin.as_bytes(),
        );
        assert_silent(&dry, &stdin);

        let real_line = fs::read_to_string(&real_log).expect("the real run's log");
        let dry_line = fs::read_to_string(&dry_log).expect("the dry run's log");
        assert_eq!(dry_line.matches('\n').count(), 1, "{dry_line}");
        assert!(
            dry_line.contains(
                r#""outcome":"would_replace","encoder":"grid","bytesBefore":153,"bytesAfter":81,"#
            ),
            "{dry_line}"
        );
        assert_eq!(
            dry_line,
            real_line.replace(r#""outcome":"replaced""#, r#""outcome":"would_replace""#)
        );
    }
}

/// A run that replaces nothing logs the same line with the flag as without it.
#[test]
fn every_other_outcome_is_logged_as_without_the_flag() {
    let dir = scratch_dir("others");
    // Shorter in tokens by the engine's estimate, longer in bytes.
    let longer = "{\"x_y\":8}\n{\"x_y\":3}\n{\"x_y\":3}\n{\"x_y\":9}\n";
    let post = |text: &str| event("PostToolUse", Value::string(text));
    for (outcome, stdin) in [
        ("not_cheaper", post(longer)),
        ("passthrough", post("{\"a\":1}")),
        ("rejected", post("plain text")),
        ("not_a_string", event("PostToolUse", Value::Null)),
        ("other_event", event("PreToolUse", Value::string(TABLE))),
        ("unreadable", "not json".to_owned()),
    ] {
        let line = |name: &str, flags: &[&str]| {
            let log = dir.join(format!("{outcome}-{name}.jsonl"));
            let mut args = flags.to_vec();
            args.extend(["--log", log.to_str().unwrap()]);
            assert_silent(&hook(&args, stdin.as_bytes()), outcome);
            fs::read_to_string(&log).expect("the log")
        };
        let dry = line("dry", &["--dry-run"]);
        assert!(
            dry.contains(&format!("\"outcome\":\"{outcome}\"")),
            "{outcome}: {dry}"
        );
        assert_eq!(dry, line("real", &[]), "{outcome}");
    }
}

/// The log's silence is kept: a dry run whose log cannot be written says nothing, exits
/// `0` and still prints no reply.
#[test]
fn a_dry_run_whose_log_cannot_be_written_is_silent() {
    let dir = scratch_dir("unwritable");
    let missing = dir.join("missing").join("log.jsonl");
    let stdin = event("PostToolUse", Value::string(TABLE));
    for log in [&dir, &missing] {
        let out = hook(
            &["--dry-run", "--log", log.to_str().unwrap()],
            stdin.as_bytes(),
        );
        assert_silent(&out, &log.display().to_string());
    }
    assert!(!missing.exists());
}

/// Without `--log` a dry run would observe nothing: a usage error that names the missing
/// flag, for a hook run and for the setup step alike.
#[test]
fn a_dry_run_without_a_log_is_a_usage_error() {
    for args in [&["--dry-run"][..], &["--print-config", "--dry-run"]] {
        let out = hook(args, b"{}");
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "", "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("--log <PATH>"),
            "{args:?}: {out:?}"
        );
    }
}

/// The installed command is the one without the flag, with `--dry-run` in it.
#[test]
fn print_config_carries_the_dry_run_into_the_command() {
    let dir = scratch_dir("print_config");
    let log = dir.join("log.jsonl");
    let command = |flags: &[&str]| {
        let mut args = vec!["--print-config", "--profile", "aggressive"];
        args.extend(flags);
        args.extend(["--log", log.to_str().unwrap()]);
        let out = hook(&args, b"");
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let text = String::from_utf8(out.stdout).expect("utf-8");
        let settings = json::parse(text.trim_end()).expect("the fragment is JSON");
        let first = |value: &Value, key: &str| {
            value
                .get(key)
                .and_then(Value::as_array)
                .and_then(|entries| entries.first())
                .cloned()
                .expect(key)
        };
        let entry = first(settings.get("hooks").expect("hooks"), "PostToolUse");
        first(&entry, "hooks")
            .get("command")
            .and_then(Value::as_str)
            .expect("command")
            .to_owned()
    };
    let (plain, dry) = (command(&[]), command(&["--dry-run"]));
    assert!(
        plain.starts_with("tokfold hook --profile aggressive --log "),
        "{plain}"
    );
    assert_eq!(dry, plain.replace(" --log ", " --dry-run --log "));
    assert!(!log.exists(), "the setup step writes no log");
}
