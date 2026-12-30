//! `--max-input-bytes`, `--max-depth` and `--min-saving-bps` through the built binary:
//! what each flag changes, that a value at the default changes nothing, that what
//! `compress` writes under a raised limit reads back, and the values that are refused.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tokfold_mcp::json::{self, Value};

/// The engine's default input limit, 16 MiB.
const DEFAULT_MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;

/// The engine's default depth limit.
const DEFAULT_MAX_DEPTH: usize = 512;

/// A homogeneous array the `grid` encoder wins on.
const TABLE: &str = r#"[{"id":0,"name":"item0","active":true},{"id":1,"name":"item1","active":true},{"id":2,"name":"item2","active":true},{"id":3,"name":"item3","active":true}]"#;

/// An empty directory for one test, under the directory cargo gives integration tests.
fn scratch_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("limits")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create the scratch directory");
    dir
}

/// Run `tokfold` with `args` over `stdin`. A run that refuses its arguments exits
/// before it reads, so a failed write is not an error here.
fn tokfold(args: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokfold");
    let mut input = child.stdin.take().expect("child stdin");
    let _ = input.write_all(stdin);
    drop(input);
    child.wait_with_output().expect("wait for tokfold")
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).expect("UTF-8 stdout")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// `levels` nested arrays around `1`, with a space after every bracket, so that
/// minification has something to remove.
fn nested(levels: usize) -> String {
    format!("{}1{}", "[ ".repeat(levels), " ]".repeat(levels))
}

/// What minification makes of [`nested`].
fn nested_minified(levels: usize) -> String {
    format!("{}1{}", "[".repeat(levels), "]".repeat(levels))
}

/// The value of `key` in the one-line JSON object `line`.
fn json_number(line: &str, key: &str) -> u64 {
    let value = json::parse(line.trim_end()).expect("one line of JSON");
    let Some(Value::Int(number)) = value.get(key) else {
        panic!("no integer at {key}: {line}");
    };
    u64::try_from(*number).expect("a count")
}

/// A flag given at the default value changes no byte of any output, so a run without
/// the flags is the run the defaults describe. `--min-saving-bps 0` is the margin the
/// heuristic declares, so it is the same pass too.
#[test]
fn a_flag_at_its_default_changes_nothing() {
    let bytes = DEFAULT_MAX_INPUT_BYTES.to_string();
    let depth = DEFAULT_MAX_DEPTH.to_string();
    let defaults = [
        "--max-input-bytes",
        &bytes,
        "--max-depth",
        &depth,
        "--min-saving-bps",
        "0",
    ];
    let too_deep = nested(DEFAULT_MAX_DEPTH + 1);
    let inputs: [&[u8]; 5] = [
        TABLE.as_bytes(),
        b"{ \"a\" : 1 , \"b\" : [ 1, 2, 3 ] }",
        b"{\"k\":1}\n{\"k\":2}\n{\"k\":3}\n",
        b"not json",
        too_deep.as_bytes(),
    ];
    for input in inputs {
        for (command, extra) in [
            ("compress", &[][..]),
            ("compress", &["--profile", "aggressive"][..]),
            ("stats", &["--explain"][..]),
            ("stats", &["--json", "--explain"][..]),
        ] {
            let plain = tokfold(&[&[command][..], extra].concat(), input);
            let flagged = tokfold(&[&[command][..], extra, &defaults].concat(), input);
            assert_eq!(plain.status.code(), flagged.status.code(), "{command}");
            assert_eq!(plain.stdout, flagged.stdout, "{command} {extra:?}");
            assert_eq!(stderr(&plain), stderr(&flagged), "{command} {extra:?}");
        }
    }
    let rendering = tokfold(&["compress"], TABLE.as_bytes()).stdout;
    let plain = tokfold(&["expand", "--rendering"], &rendering);
    let flagged = tokfold(
        &[&["expand", "--rendering"][..], &defaults[..4]].concat(),
        &rendering,
    );
    assert_eq!(plain.status.code(), Some(0), "{plain:?}");
    assert_eq!(plain.stdout, flagged.stdout);
    assert_eq!(plain.stderr, flagged.stderr);
}

/// A lowered input limit is the engine's limit: `compress` passes a longer input
/// through, `stats` refuses it, and an input of exactly the limit is compressed.
#[test]
fn a_lowered_input_limit_refuses_what_the_default_accepts() {
    let input = b"{ \"a\" : 1 , \"b\" : [ 1, 2, 3 ] }";
    let len = input.len().to_string();
    let under = (input.len() - 1).to_string();

    let at = tokfold(&["compress", "--max-input-bytes", &len], input);
    assert_eq!(at.status.code(), Some(0), "{at:?}");
    assert!(stdout(&at).starts_with("#tkfd1 min\n"), "{at:?}");

    let over = tokfold(&["compress", "--max-input-bytes", &under], input);
    assert_eq!(over.status.code(), Some(0), "{over:?}");
    assert_eq!(over.stdout, input, "a refused input passes through");
    assert_eq!(
        stderr(&over),
        format!(
            "tokfold: passing input through uncompressed: input {len} bytes exceeds limit {under}\n"
        )
    );

    let stats = tokfold(&["stats", "--max-input-bytes", &under], input);
    assert_eq!(stats.status.code(), Some(2), "{stats:?}");
    assert_eq!(stdout(&stats), "");
    assert_eq!(
        stderr(&stats),
        format!("tokfold: cannot compute stats: input {len} bytes exceeds limit {under}\n")
    );
}

/// The decoder follows `--max-input-bytes` too: a rendering whose JSON is longer than
/// the limit plus 2 is refused, and one of exactly that length decodes.
#[test]
fn expand_rendering_holds_the_decoded_json_to_the_input_limit() {
    let input = b"{ \"a\" : 1 , \"b\" : [ 1, 2, 3 ] }";
    let rendering = tokfold(&["compress"], input).stdout;
    assert!(rendering.starts_with(b"#tkfd1 min\n"));
    let decoded = r#"{"a":1,"b":[1,2,3]}"#;
    let fits = (decoded.len() - 2).to_string();
    let short = (decoded.len() - 3).to_string();

    let ok = tokfold(
        &["expand", "--rendering", "--max-input-bytes", &fits],
        &rendering,
    );
    assert_eq!(ok.status.code(), Some(0), "{ok:?}");
    assert_eq!(stdout(&ok), decoded);

    let refused = tokfold(
        &["expand", "--rendering", "--max-input-bytes", &short],
        &rendering,
    );
    assert_eq!(refused.status.code(), Some(3), "{refused:?}");
    assert_eq!(stdout(&refused), "");
    assert_eq!(
        stderr(&refused),
        format!(
            "tokfold: cannot decode standard input as a rendering: decoded output exceeds limit {} bytes\n",
            decoded.len() - 1
        )
    );
}

/// Past 16 MiB: the default passes the input through, a raised limit compresses it,
/// the archive expands with no flag, and the rendering decodes only with the raised
/// limit, because its JSON is longer than the default allows.
#[test]
fn an_input_past_16_mib_compresses_under_a_raised_limit_and_reads_back() {
    let dir = scratch_dir("past_16_mib");
    // An array of 64-byte strings with a space after each comma: minification takes
    // one byte in 68, so the minified JSON is still past the default limit plus 2.
    let item = format!("\"{}\"", "x".repeat(64));
    let count = DEFAULT_MAX_INPUT_BYTES / (item.len() + 2) + 4096;
    let minified = format!("[{}]", vec![item.as_str(); count].join(","));
    let input = format!("[{}]", vec![item.as_str(); count].join(", "));
    assert!(minified.len() > DEFAULT_MAX_INPUT_BYTES + 2);
    let limit = input.len().to_string();
    let archive = dir.join("big.tkfd");
    let archive = archive.to_str().unwrap();

    let default = tokfold(&["compress"], input.as_bytes());
    assert_eq!(default.status.code(), Some(0));
    assert_eq!(default.stdout.len(), input.len(), "passed through");
    assert!(
        stderr(&default).ends_with(&format!(
            "input {} bytes exceeds limit {DEFAULT_MAX_INPUT_BYTES}\n",
            input.len()
        )),
        "{}",
        stderr(&default)
    );

    let raised = tokfold(
        &[
            "compress",
            "--max-input-bytes",
            &limit,
            "--archive",
            archive,
        ],
        input.as_bytes(),
    );
    assert_eq!(raised.status.code(), Some(0), "{}", stderr(&raised));
    assert_eq!(stderr(&raised), "");
    let rendering = raised.stdout;
    assert!(rendering.starts_with(b"#tkfd1 min\n"));

    let expanded = tokfold(&["expand", "-i", archive], b"");
    assert_eq!(expanded.status.code(), Some(0), "{}", stderr(&expanded));
    assert!(
        expanded.stdout == input.as_bytes(),
        "the archive gives the bytes back"
    );

    let short = tokfold(&["expand", "--rendering"], &rendering);
    assert_eq!(short.status.code(), Some(3));
    assert_eq!(
        stderr(&short),
        format!(
            "tokfold: cannot decode standard input as a rendering: decoded output exceeds limit {} bytes\n",
            DEFAULT_MAX_INPUT_BYTES + 2
        )
    );
    let decoded = tokfold(
        &["expand", "--rendering", "--max-input-bytes", &limit],
        &rendering,
    );
    assert_eq!(decoded.status.code(), Some(0), "{}", stderr(&decoded));
    assert!(
        decoded.stdout == minified.as_bytes(),
        "the rendering decodes"
    );
}

/// Deeper than 512: the default refuses, a raised `--max-depth` compresses, and the
/// rendering decodes only under a depth limit at least as large. A lowered one refuses
/// what the default accepts, on both sides.
#[test]
fn a_raised_depth_compresses_and_the_rendering_needs_it_back() {
    let deep = DEFAULT_MAX_DEPTH + 88;
    let input = nested(deep);
    let levels = deep.to_string();

    let default = tokfold(&["compress"], input.as_bytes());
    assert_eq!(default.stdout, input.as_bytes(), "passed through");
    assert_eq!(
        stderr(&default),
        format!(
            "tokfold: passing input through uncompressed: nesting depth {} exceeds limit {DEFAULT_MAX_DEPTH}\n",
            DEFAULT_MAX_DEPTH + 1
        )
    );

    let raised = tokfold(&["compress", "--max-depth", &levels], input.as_bytes());
    assert_eq!(raised.status.code(), Some(0));
    assert_eq!(stderr(&raised), "");
    let rendering = raised.stdout;
    assert!(
        rendering == format!("#tkfd1 min\n{}", nested_minified(deep)).as_bytes(),
        "a minified rendering"
    );

    let refused = tokfold(&["expand", "--rendering"], &rendering);
    assert_eq!(refused.status.code(), Some(3));
    assert_eq!(
        stderr(&refused),
        format!(
            "tokfold: cannot decode standard input as a rendering: decoded nesting depth {} exceeds limit {DEFAULT_MAX_DEPTH}\n",
            DEFAULT_MAX_DEPTH + 1
        )
    );
    let decoded = tokfold(
        &["expand", "--rendering", "--max-depth", &levels],
        &rendering,
    );
    assert_eq!(decoded.status.code(), Some(0), "{}", stderr(&decoded));
    assert_eq!(stdout(&decoded), nested_minified(deep));

    let lowered = tokfold(&["compress", "--max-depth", "2"], nested(3).as_bytes());
    assert_eq!(
        stderr(&lowered),
        "tokfold: passing input through uncompressed: nesting depth 3 exceeds limit 2\n"
    );
    let rendering = tokfold(&["compress"], nested(3).as_bytes()).stdout;
    let lowered = tokfold(&["expand", "--rendering", "--max-depth", "2"], &rendering);
    assert_eq!(lowered.status.code(), Some(3));
    assert_eq!(
        stderr(&lowered),
        "tokfold: cannot decode standard input as a rendering: decoded nesting depth 3 exceeds limit 2\n"
    );
}

/// The highest depth limit does not move nesting onto the call stack: 200 000 levels
/// are compressed, measured and decoded with no overflow, which on the main thread's
/// stack a recursive descent of this binary's frame sizes would not survive.
#[test]
fn the_highest_depth_limit_does_not_overflow_the_stack() {
    let deep = 200_000;
    let input = nested(deep);
    let top = u32::MAX.to_string();

    let raised = tokfold(&["compress", "--max-depth", &top], input.as_bytes());
    assert_eq!(raised.status.code(), Some(0), "{}", stderr(&raised));
    let rendering = raised.stdout;
    assert!(rendering.starts_with(b"#tkfd1 min\n"));

    let stats = tokfold(
        &[
            "stats",
            "--explain",
            "--profile",
            "aggressive",
            "--max-depth",
            &top,
        ],
        input.as_bytes(),
    );
    assert_eq!(stats.status.code(), Some(0), "{}", stderr(&stats));

    let decoded = tokfold(&["expand", "--rendering", "--max-depth", &top], &rendering);
    assert_eq!(decoded.status.code(), Some(0), "{}", stderr(&decoded));
    assert!(
        decoded.stdout == nested_minified(deep).as_bytes(),
        "the rendering decodes"
    );
}

/// `--min-saving-bps` is the gate's margin, exact at its boundary: a saving of exactly
/// the margin is kept and one basis point more refuses it, `stats` reports the margin
/// it applied, and 10 000 refuses every rendering.
#[test]
fn the_margin_is_exact_at_its_boundary() {
    let input = TABLE.as_bytes();
    let plain = tokfold(&["stats", "--json"], input);
    let line = stdout(&plain);
    let before = json_number(&line, "estTokensBefore");
    let after = json_number(&line, "estTokensAfter");
    assert!(after < before, "{line}");
    // The largest margin the saving clears: saved * 10 000 >= before * bps.
    let kept = ((before - after) * 10_000 / before).to_string();
    let refused = (((before - after) * 10_000 / before) + 1).to_string();
    let rendering = tokfold(&["compress"], input).stdout;
    assert!(rendering.starts_with(b"#tkfd1 grid\n"));

    let at = tokfold(&["compress", "--min-saving-bps", &kept], input);
    assert_eq!(
        at.stdout, rendering,
        "a saving of exactly the margin is kept"
    );
    let over = tokfold(&["compress", "--min-saving-bps", &refused], input);
    assert_eq!(over.status.code(), Some(0));
    assert_eq!(
        over.stdout, input,
        "under the margin the input passes through"
    );
    assert_eq!(stderr(&over), "");

    let explained = tokfold(&["stats", "--explain", "--min-saving-bps", &refused], input);
    let report = stdout(&explained);
    assert!(
        report.contains(&format!("min saving:         {refused} bps\n")),
        "{report}"
    );
    assert!(
        report.contains("encoder:            passthrough"),
        "{report}"
    );
    assert!(report.contains(": under the margin, est"), "{report}");
    let json = tokfold(&["stats", "--json", "--min-saving-bps", &refused], input);
    assert_eq!(
        json_number(&stdout(&json), "minSavingBps"),
        refused.parse::<u64>().unwrap()
    );

    let all = tokfold(&["compress", "--min-saving-bps", "10000"], input);
    assert_eq!(
        all.stdout, input,
        "a 100% margin passes every input through"
    );
}

/// Every value outside a flag's range is a usage error before anything is read,
/// with the range in the message, and so is a limit given to `expand` without
/// `--rendering` or a flag given to a subcommand that does not take it.
#[test]
fn values_out_of_range_are_refused_with_the_range() {
    let cases: &[(&[&str], &str)] = &[
        (
            &["compress", "--max-input-bytes", "0"],
            "error: invalid value '0' for '--max-input-bytes <BYTES>': 0 is not in 1..=4294967295\n",
        ),
        (
            &["stats", "--max-input-bytes", "4294967296"],
            "error: invalid value '4294967296' for '--max-input-bytes <BYTES>': 4294967296 is not in 1..=4294967295\n",
        ),
        (
            &["compress", "--max-depth", "0"],
            "error: invalid value '0' for '--max-depth <LEVELS>': 0 is not in 1..=4294967295\n",
        ),
        (
            &["stats", "--max-depth", "-1"],
            "error: invalid value '-1' for '--max-depth <LEVELS>': -1 is not in 1..=4294967295\n",
        ),
        (
            &["expand", "--rendering", "--max-depth", "4294967296"],
            "error: invalid value '4294967296' for '--max-depth <LEVELS>': 4294967296 is not in 1..=4294967295\n",
        ),
        (
            &["compress", "--min-saving-bps", "10001"],
            "error: invalid value '10001' for '--min-saving-bps <BPS>': 10001 is not in 0..=10000\n",
        ),
        (
            &["stats", "--min-saving-bps", "-1"],
            "error: invalid value '-1' for '--min-saving-bps <BPS>': -1 is not in 0..=10000\n",
        ),
        (
            &["compress", "--max-input-bytes", "16MiB"],
            "error: invalid value '16MiB' for '--max-input-bytes <BYTES>': invalid digit found in string\n",
        ),
        (
            &["expand", "--max-input-bytes", "100"],
            "error: the following required arguments were not provided:\n  --rendering\n",
        ),
        (
            &["expand", "--max-depth", "100"],
            "error: the following required arguments were not provided:\n  --rendering\n",
        ),
        (
            &["expand", "--rendering", "--min-saving-bps", "1"],
            "error: unexpected argument '--min-saving-bps' found\n",
        ),
        (
            &["verify", "a", "b", "--max-depth", "0"],
            "error: invalid value '0' for '--max-depth <LEVELS>': 0 is not in 1..=4294967295\n",
        ),
        (
            &["verify", "a", "b", "--min-saving-bps", "1"],
            "error: unexpected argument '--min-saving-bps' found\n",
        ),
        (
            &["hook", "--max-depth", "100"],
            "error: unexpected argument '--max-depth' found\n",
        ),
        (
            &["bench", ".", "--max-input-bytes", "100"],
            "error: unexpected argument '--max-input-bytes' found\n",
        ),
    ];
    for (args, first_line) in cases {
        let out = tokfold(args, TABLE.as_bytes());
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert_eq!(stdout(&out), "", "{args:?}");
        let text = stderr(&out);
        assert!(text.starts_with(first_line), "{args:?}: {text}");
    }
}
