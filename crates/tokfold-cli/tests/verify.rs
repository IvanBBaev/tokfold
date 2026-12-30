//! End-to-end tests of `tokfold verify`, on renderings the binary wrote and on renderings
//! written by hand.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// The exit code of two files that differ.
const DIFFERENT: i32 = 4;

/// A path in the test directory holding `bytes`.
fn file(name: &str, bytes: &[u8]) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("verify_{name}"));
    fs::write(&path, bytes).expect("write a test file");
    path
}

/// Run `tokfold` with `args`, and `stdin` as its standard input.
fn tokfold(args: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokfold");
    let mut pipe = child.stdin.take().expect("a piped standard input");
    // A command that does not read its standard input may have gone already.
    let _ = pipe.write_all(stdin);
    drop(pipe);
    child.wait_with_output().expect("collect the output")
}

fn text_of(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 path")
}

/// `verify original rendering`, with nothing on standard input.
fn verify(original: &Path, rendering: &Path) -> Output {
    tokfold(&["verify", text_of(original), text_of(rendering)], b"")
}

/// The whole of a run that exits `code` with `stdout` and nothing on standard error.
fn assert_answer(out: &Output, code: i32, stdout: &str) {
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), stdout, "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
}

/// The whole of a run that could not compare: `code`, nothing on standard output, and
/// `stderr`.
fn assert_refused(out: &Output, code: i32, stderr: &str) {
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stderr), stderr, "{out:?}");
}

fn equal_line(original: &Path, rendering: &Path) -> String {
    format!(
        "equal: {} decodes to JSON equal to {} as a value tree\n",
        rendering.display(),
        original.display()
    )
}

fn equal_records_line(original: &Path, rendering: &Path) -> String {
    format!(
        "equal: {} decodes to JSON equal to the records of the JSON Lines {} as a value tree\n",
        rendering.display(),
        original.display()
    )
}

fn different_line(original: &Path, rendering: &Path) -> String {
    format!(
        "different: {} decodes to JSON that differs from {} as a value tree\n",
        rendering.display(),
        original.display()
    )
}

/// A table that `balanced` renders as a grid.
const TABLE: &str = r#"{
  "items": [
    {"id": 1, "owner": "platform", "state": "open", "score": 1.50},
    {"id": 2, "owner": "platform", "state": "closed", "score": 1e2},
    {"id": 3, "owner": "storage", "state": "open", "score": -0},
    {"id": 4, "owner": "storage", "state": "closed", "score": 7}
  ],
  "note": "caf\u00e9 \/ \ud834\udd1e",
  "dup": 1,
  "dup": 2
}"#;

/// The `refs` example of FORMAT.md, which `aggressive` renders with a legend.
const REFS: &str = r#"[
  {"n": 0, "by": "9f2c41d07ab8e6135c0d4be2917fa368", "for": "9f2c41d07ab8e6135c0d4be2917fa368"},
  {"n": 1, "by": "03be7d15c9f6482ab07e51d3c86a2f94", "for": "9f2c41d07ab8e6135c0d4be2917fa368"},
  {"n": 2, "by": "9f2c41d07ab8e6135c0d4be2917fa368", "for": "03be7d15c9f6482ab07e51d3c86a2f94"},
  {"n": 3, "by": "03be7d15c9f6482ab07e51d3c86a2f94", "for": "03be7d15c9f6482ab07e51d3c86a2f94"},
  {"n": 4, "by": "9f2c41d07ab8e6135c0d4be2917fa368", "for": "9f2c41d07ab8e6135c0d4be2917fa368"}
]"#;

/// JSON Lines with blank lines and carriage returns, which `balanced` renders as `jsonl`
/// and `conservative` passes through.
const LINES: &str = "{\"id\":1,\"v\":\"x\"}\r\n\n{\"id\":2,\"v\":\"y\"}\r\n  \n\
                     {\"id\":3,\"v\":\"z\"}\n{\"id\":4,\"v\":\"w\"}\n{\"id\":5,\"v\":\"q\"}\n";

/// The rendering `compress --profile profile` writes for `input`.
fn rendering_of(input: &Path, profile: &str) -> Vec<u8> {
    let out = tokfold(
        &["compress", "--profile", profile, "-i", text_of(input)],
        b"",
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "the input is accepted: {out:?}");
    out.stdout
}

/// Every rendering `compress` writes verifies against its input, under every encoder:
/// what the module calls a correct rendering is never reported as broken.
#[test]
fn every_rendering_compress_writes_is_equal_to_its_input() {
    let cases = [
        ("table.json", TABLE, "conservative", "#tkfd1 min\n"),
        ("table.json", TABLE, "balanced", "#tkfd1 grid\n"),
        ("refs.json", REFS, "aggressive", "#tkfd1 refs\n"),
        ("lines.jsonl", LINES, "balanced", "#tkfd1 jsonl\n"),
        ("lines.jsonl", LINES, "conservative", "{"),
        ("one.json", "[1, 2]", "balanced", "["),
    ];
    for (name, input, profile, opening) in cases {
        let original = file(name, input.as_bytes());
        let bytes = rendering_of(&original, profile);
        assert!(
            bytes.starts_with(opening.as_bytes()),
            "{name} under {profile}: {}",
            String::from_utf8_lossy(&bytes)
        );
        let rendering = file(&format!("{name}.{profile}.rendering"), &bytes);
        let expected = if input == LINES {
            equal_records_line(&original, &rendering)
        } else {
            equal_line(&original, &rendering)
        };
        assert_answer(&verify(&original, &rendering), 0, &expected);
    }
}

/// The two limits reach the decode of `RENDERING`, each at its exact boundary, and never
/// `ORIGINAL`; and a rendering written under a raised depth needs that depth back here.
#[test]
fn the_limit_flags_hold_the_rendering_and_not_the_original() {
    let with = |original: &Path, rendering: &Path, flag: &str, value: &str| {
        tokfold(
            &["verify", flag, value, text_of(original), text_of(rendering)],
            b"",
        )
    };

    // The original is longer than the limit. The seven bytes the rendering decodes to
    // are the limit and the two bytes a records array's brackets may add.
    let original = file("limit.json", b"[ 1 ,    2 , 3 ]\n");
    let rendering = file("limit.rendering", b"#tkfd1 min\n[1,2,3]");
    let equal = equal_line(&original, &rendering);
    let out = with(&original, &rendering, "--max-input-bytes", "5");
    assert_answer(&out, 0, &equal);
    let out = with(&original, &rendering, "--max-input-bytes", "4");
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");

    let levels = 600;
    let deep = format!("{}1{}", "[ ".repeat(levels), " ]".repeat(levels));
    let original = file("deep.json", deep.as_bytes());
    let out = tokfold(
        &["compress", "--max-depth", "600", "-i", text_of(&original)],
        b"",
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stdout.starts_with(b"#tkfd1 "), "{out:?}");
    let rendering = file("deep.rendering", &out.stdout);
    let equal = equal_line(&original, &rendering);
    let out = with(&original, &rendering, "--max-depth", "600");
    assert_answer(&out, 0, &equal);
    for out in [
        with(&original, &rendering, "--max-depth", "599"),
        verify(&original, &rendering),
    ] {
        assert_eq!(out.status.code(), Some(3), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
    }
}

/// A rendering written by hand in each grammar the decoder reads, the frame of 0.0.1
/// included, against the original it describes.
#[test]
fn hand_written_renderings_of_every_grammar_are_equal() {
    let original = file(
        "hand.json",
        br#"{"rows":[{"id":1,"ok":true},{"id":2,"ok":false},{"id":3}]}"#,
    );
    let lines = file("hand.jsonl", b"1\n2\n");
    for (name, rendering, of) in [
        (
            "tbl",
            &b"#tkfd1 tbl\n{\"rows\":\n#3[\"id\",\"ok\"]\n+[1,true]\n+[2,false]\n*{\"id\":3}\n}\n"[..],
            &original,
        ),
        (
            "min-legacy",
            "\u{27E6}tkfd:v1:min\u{27E7}\n{\"rows\":[{\"id\":1,\"ok\":true},{\"id\":2,\"ok\":false},{\"id\":3}]}"
                .as_bytes(),
            &original,
        ),
        ("raw-legacy-lines", "\u{27E6}tkfd:v1:raw\u{27E7}\n1\n\n2".as_bytes(), &lines),
    ] {
        let rendering = file(&format!("hand.{name}"), rendering);
        let expected = if of == &lines {
            equal_records_line(of, &rendering)
        } else {
            equal_line(of, &rendering)
        };
        assert_answer(&verify(of, &rendering), 0, &expected);
    }
}

/// A difference the value-tree rule counts exits `4`, also one that `==` on numbers or a
/// last-key-wins object would miss.
#[test]
fn a_changed_value_is_different() {
    let original = file("changed.json", TABLE.as_bytes());
    let rendering = file("changed.rendering", &rendering_of(&original, "balanced"));
    for (name, edit) in [
        ("number", TABLE.replace("1.50", "1.5")),
        ("exponent", TABLE.replace("1e2", "100")),
        ("zero", TABLE.replace("-0", "0")),
        ("duplicate", TABLE.replace("\"dup\": 1,\n", "")),
        (
            "order",
            TABLE.replace("\"dup\": 1,\n  \"dup\": 2", "\"dup\": 2,\n  \"dup\": 1"),
        ),
        ("string", TABLE.replace("caf", "cof")),
        ("row", TABLE.replace("\"id\": 4", "\"id\": 5")),
    ] {
        assert_ne!(edit, TABLE, "{name}: the edit applies");
        let edited = file(&format!("changed.{name}.json"), edit.as_bytes());
        assert_answer(
            &verify(&edited, &rendering),
            DIFFERENT,
            &different_line(&edited, &rendering),
        );
    }
    // Whitespace and escape style are not a difference.
    let respelled = file(
        "changed.respelled.json",
        TABLE
            .replace("caf\\u00e9", "café")
            .replace("\\/", "/")
            .replace('\n', " ")
            .as_bytes(),
    );
    assert_answer(
        &verify(&respelled, &rendering),
        0,
        &equal_line(&respelled, &rendering),
    );

    let lines = file("changed.lines.jsonl", LINES.as_bytes());
    let rendering = file("changed.lines.rendering", &rendering_of(&lines, "balanced"));
    let edited = file(
        "changed.lines.edited.jsonl",
        LINES.replace("\"q\"", "\"Q\"").as_bytes(),
    );
    assert_answer(
        &verify(&edited, &rendering),
        DIFFERENT,
        &format!(
            "different: {} decodes to JSON that differs from the records of the JSON Lines {} \
             as a value tree\n",
            rendering.display(),
            edited.display()
        ),
    );
}

/// An array and a JSON Lines text with the same records are different inputs, and a
/// rendering of one is not taken for the other, whichever encoder wrote it.
#[test]
fn an_array_and_json_lines_with_the_same_records_are_different() {
    let lines = file("kind.jsonl", LINES.as_bytes());
    let records: Vec<&str> = LINES
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let array = file("kind.json", format!("[{}]", records.join(",")).as_bytes());
    let of_lines = |r: &Path, o: &Path| {
        format!(
            "different: {} describes JSON Lines and {} is one JSON document\n",
            r.display(),
            o.display()
        )
    };
    let of_document = |r: &Path, o: &Path| {
        format!(
            "different: {} describes one JSON document and {} is JSON Lines\n",
            r.display(),
            o.display()
        )
    };
    for profile in ["balanced", "conservative"] {
        let rendering = file(
            &format!("kind.lines.{profile}"),
            &rendering_of(&lines, profile),
        );
        assert_answer(
            &verify(&array, &rendering),
            DIFFERENT,
            &of_lines(&rendering, &array),
        );
        let rendering = file(
            &format!("kind.array.{profile}"),
            &rendering_of(&array, profile),
        );
        assert_answer(
            &verify(&lines, &rendering),
            DIFFERENT,
            &of_document(&rendering, &lines),
        );
    }
    // The array passed through as it is, and the 0.0.1 frames of both kinds.
    assert_answer(
        &verify(&lines, &array),
        DIFFERENT,
        &of_document(&array, &lines),
    );
    let framed = file(
        "kind.raw-lines",
        "\u{27E6}tkfd:v1:raw\u{27E7}\n1\n2\n".as_bytes(),
    );
    let one = file("kind.one.json", b"[1,2]");
    assert_answer(&verify(&one, &framed), DIFFERENT, &of_lines(&framed, &one));
    let framed = file(
        "kind.raw-array",
        "\u{27E6}tkfd:v1:raw\u{27E7}\n[1,2]".as_bytes(),
    );
    let two = file("kind.two.jsonl", b"1\n2");
    assert_answer(
        &verify(&two, &framed),
        DIFFERENT,
        &of_document(&framed, &two),
    );
    assert_answer(&verify(&one, &framed), 0, &equal_line(&one, &framed));
}

/// "Could not compare" is `2` for the original and the files, `3` for a rendering that
/// does not decode, and the rendering is judged first. Nothing reaches standard output,
/// and no content of either file reaches standard error.
#[test]
fn what_cannot_be_compared_exits_2_or_3() {
    let original = file("refuse.json", b"[1,2]");
    let rendering = file("refuse.rendering", b"[1,2]");
    let not_json = file("refuse.text", b"secret words\nmore secret words\n");
    let missing = Path::new(env!("CARGO_TARGET_TMPDIR")).join("verify_refuse.missing");
    let _ = fs::remove_file(&missing);

    assert_refused(
        &verify(&not_json, &rendering),
        2,
        &format!(
            "tokfold: cannot verify: ORIGINAL {} is neither one JSON text nor JSON Lines: not \
             valid JSON at byte 0: expected a JSON value\n",
            not_json.display()
        ),
    );
    let undecodable = verify(&original, &not_json);
    assert_eq!(undecodable.status.code(), Some(3), "{undecodable:?}");
    assert!(undecodable.stdout.is_empty(), "{undecodable:?}");
    let stderr = String::from_utf8_lossy(&undecodable.stderr);
    assert!(
        stderr.starts_with(&format!(
            "tokfold: cannot decode RENDERING {} as a rendering: ",
            not_json.display()
        )),
        "{stderr}"
    );
    assert!(!stderr.contains("secret"), "{stderr}");
    let both = verify(&not_json, &not_json);
    assert_eq!(both.status.code(), Some(3), "the rendering first: {both:?}");

    // What compress forwards for an input it rejects is not a rendering.
    let forwarded = tokfold(&["compress", "-i", text_of(&not_json)], b"");
    assert_eq!(forwarded.status.code(), Some(0), "{forwarded:?}");
    let forwarded = file("refuse.forwarded", &forwarded.stdout);
    assert_eq!(verify(&not_json, &forwarded).status.code(), Some(3));

    for out in [
        verify(&missing, &rendering),
        verify(&original, &missing),
        verify(Path::new(env!("CARGO_TARGET_TMPDIR")), &rendering),
    ] {
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
    }
    let usage = tokfold(&["verify", text_of(&original)], b"");
    assert_eq!(usage.status.code(), Some(2), "{usage:?}");
}

/// The rendering arrives on a pipe, and a file named twice is read once: a second read
/// of a pipe would find it empty, and a passthrough rendering of one document is that
/// document. Windows has no `/dev/stdin`.
#[cfg(unix)]
#[test]
fn standard_input_is_read_when_named_and_once_when_named_twice() {
    let original = file("stdin.json", TABLE.as_bytes());
    let rendering = rendering_of(&original, "balanced");
    let stdin = Path::new("/dev/stdin");
    assert_answer(
        &tokfold(&["verify", text_of(&original), "/dev/stdin"], &rendering),
        0,
        &equal_line(&original, stdin),
    );
    assert_answer(
        &tokfold(&["verify", "/dev/stdin", "/dev/stdin"], TABLE.as_bytes()),
        0,
        &equal_line(stdin, stdin),
    );
}

/// One regular file named twice equals itself, on every platform.
#[test]
fn a_file_named_twice_equals_itself() {
    let original = file("twice.json", TABLE.as_bytes());
    assert_answer(
        &verify(&original, &original),
        0,
        &equal_line(&original, &original),
    );
}

#[test]
fn the_help_states_its_input_and_its_exit_codes() {
    let help = tokfold(&["verify", "--help"], b"");
    assert_eq!(help.status.code(), Some(0), "{help:?}");
    let help = String::from_utf8_lossy(&help.stdout);
    let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
    for promise in [
        "standard input only when one of them names it",
        "Exit codes: 0 equal; 4 different;",
        "it is not a security control",
    ] {
        assert!(help.contains(promise), "{promise}: {help}");
    }
}

/// `verify a r >> a` would append its line to a file it reads.
#[cfg(unix)]
#[test]
fn standard_output_redirected_into_either_file_is_refused() {
    let original = file("own_output.json", b"[1,2]");
    let rendering = file("own_output.rendering", b"#tkfd1 min\n[1,2]");
    let run = |stdout: fs::File| {
        Command::new(env!("CARGO_BIN_EXE_tokfold"))
            .args(["verify", text_of(&original), text_of(&rendering)])
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(Stdio::piped())
            .output()
            .expect("run tokfold")
    };
    let append = |path: &Path| {
        fs::OpenOptions::new()
            .append(true)
            .open(path)
            .expect("open for appending")
    };
    for (name, path, bytes) in [
        ("ORIGINAL", &original, &b"[1,2]"[..]),
        ("RENDERING", &rendering, &b"#tkfd1 min\n[1,2]"[..]),
    ] {
        assert_refused(
            &run(append(path)),
            2,
            &format!(
                "tokfold: {name} {} is the file standard output is redirected to; output may \
                 not be written into a file it reads\n",
                path.display()
            ),
        );
        assert_eq!(fs::read(path).expect("read"), bytes, "{name} is unchanged");
    }
    let other = file("own_output.txt", b"");
    let out = run(fs::File::create(&other).expect("create"));
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        fs::read_to_string(&other).expect("read"),
        equal_line(&original, &rendering)
    );
}
