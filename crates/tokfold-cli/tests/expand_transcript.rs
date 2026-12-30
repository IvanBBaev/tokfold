//! `tokfold expand --rendering --tool-use-id` through the built binary, on synthetic
//! transcripts: the rendering `tokfold hook` printed is found by its `tool_use_id` and
//! decoded as `expand --rendering` decodes the same text, and every case it cannot settle
//! is refused with nothing on standard output.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tokfold_mcp::json::{self, Object, Value};

/// A homogeneous array the `grid` encoder wins on.
const TABLE: &str = r#"[{"id":0,"name":"item0","active":true},{"id":1,"name":"item1","active":true},{"id":2,"name":"item2","active":true},{"id":3,"name":"item3","active":true}]"#;

/// Another one, so that two renderings differ.
const OTHER: &str =
    r#"[{"k":"a","v":10},{"k":"b","v":20},{"k":"c","v":30},{"k":"d","v":40},{"k":"e","v":50}]"#;

/// The id of the call the tests look for.
const ID: &str = "toolu_01Q36";

/// Run `tokfold` with `args` over `stdin`.
fn tokfold(args: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokfold");
    // A run refused before it reads may have gone already.
    let _ = child.stdin.take().expect("child stdin").write_all(stdin);
    child.wait_with_output().expect("wait for tokfold")
}

/// `expand --rendering --tool-use-id ID` and `extra`, with `transcript` on standard input.
fn expand(transcript: &str, extra: &[&str]) -> Output {
    let mut args = vec!["expand", "--rendering", "--tool-use-id", ID];
    args.extend_from_slice(extra);
    tokfold(&args, transcript.as_bytes())
}

/// What `expand --rendering` prints for `rendering` given alone.
fn expand_alone(rendering: &str) -> Vec<u8> {
    let out = tokfold(&["expand", "--rendering"], rendering.as_bytes());
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    out.stdout
}

/// The rendering `tokfold hook` replaces `response` with, as the value it printed.
fn hook_reply(response: Value) -> Value {
    let event = Object::new()
        .set("hook_event_name", Value::string("PostToolUse"))
        .set("tool_name", Value::string("mcp__demo__query"))
        .set("tool_response", response)
        .build()
        .to_string();
    let out = tokfold(&["hook"], event.as_bytes());
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let reply = json::parse(std::str::from_utf8(&out.stdout).unwrap().trim_ascii_end())
        .expect("the hook replied with JSON");
    reply
        .get("hookSpecificOutput")
        .and_then(|h| h.get("updatedToolOutput"))
        .cloned()
        .expect("the hook replaced the result")
}

/// The rendering of `json` that `tokfold hook` prints for it as a string result.
fn rendering(json: &str) -> String {
    hook_reply(Value::string(json))
        .as_str()
        .expect("a string result is replaced by a string")
        .to_owned()
}

fn text_block(text: &str) -> Value {
    Object::new()
        .set("type", Value::string("text"))
        .set("text", Value::string(text))
        .build()
}

fn image_block() -> Value {
    let source = Object::new()
        .set("type", Value::string("base64"))
        .set("media_type", Value::string("image/png"))
        .set("data", Value::string("iVBORw0KGgo="))
        .build();
    Object::new()
        .set("type", Value::string("image"))
        .set("source", source)
        .build()
}

/// The assistant record that made the call `id`.
fn call(id: &str) -> String {
    let tool_use = Object::new()
        .set("type", Value::string("tool_use"))
        .set("id", Value::string(id))
        .set("name", Value::string("mcp__demo__query"))
        .build();
    let message = Object::new()
        .set("role", Value::string("assistant"))
        .set("content", Value::Array(vec![tool_use]))
        .build();
    Object::new()
        .set("type", Value::string("assistant"))
        .set("message", message)
        .build()
        .to_string()
}

/// A record of type `kind` whose message holds the result of `id` with `content`, and
/// `fields` beside the message.
fn record(kind: &str, id: &str, content: Value, fields: &[(&str, Value)]) -> String {
    let result = Object::new()
        .set("type", Value::string("tool_result"))
        .set("tool_use_id", Value::string(id))
        .set("content", content)
        .build();
    let message = Object::new()
        .set("role", Value::string("user"))
        .set("content", Value::Array(vec![result]))
        .build();
    let mut record = Object::new()
        .set("type", Value::string(kind))
        .set("message", message);
    for (key, value) in fields {
        record = record.set(key, value.clone());
    }
    record.build().to_string()
}

/// The `user` record of the result of `id` with `content`.
fn result(id: &str, content: Value) -> String {
    record("user", id, content, &[])
}

/// A transcript of `lines`, each ended by a newline.
fn transcript(lines: &[String]) -> String {
    lines.iter().fold(String::new(), |mut all, line| {
        all.push_str(line);
        all.push('\n');
        all
    })
}

/// Exit `0`, `stdout` on standard output and nothing on standard error.
fn assert_printed(out: &Output, stdout: &[u8]) {
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(out.stdout, stdout, "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
}

/// Exit `code`, nothing on standard output, and `stderr` on standard error.
fn assert_refused(out: &Output, code: i32, stderr: &str) {
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stderr), stderr, "{out:?}");
}

/// A file in this test file's own directory under the one cargo gives integration tests.
fn scratch_file(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("expand_transcript");
    fs::create_dir_all(&dir).expect("create the scratch directory");
    let path = dir.join(name);
    fs::write(&path, bytes).expect("write a scratch file");
    path
}

/// The end-to-end case: the real hook replaces a result, its reply is placed in a
/// transcript line as Claude Code records it, and the command prints exactly what
/// `expand --rendering` prints for that rendering, which equals the result as a value
/// tree. Read from standard input and from `--input` alike.
#[test]
fn the_hooks_rendering_is_found_by_its_id_and_decoded_as_expand_rendering_decodes_it() {
    let replaced = hook_reply(Value::string(TABLE));
    let text = replaced.as_str().unwrap().to_owned();
    assert!(text.starts_with("#tkfd1 "), "{text}");
    let lines = transcript(&[call(ID), result(ID, replaced)]);
    let alone = expand_alone(&text);
    assert!(tokfold_core::value_tree_eq(&alone, TABLE.as_bytes()).unwrap());

    assert_printed(&expand(&lines, &[]), &alone);
    let path = scratch_file("end_to_end.jsonl", lines.as_bytes());
    let out = tokfold(
        &[
            "expand",
            "--rendering",
            "--tool-use-id",
            ID,
            "--input",
            path.to_str().unwrap(),
        ],
        b"",
    );
    assert_printed(&out, &alone);
}

/// A result of blocks: the hook replaces the text block that wins and leaves the others,
/// an image among them; the one rendering among them is found without `--block`.
#[test]
fn the_one_rendering_among_a_results_blocks_is_found_without_block() {
    let blocks = Value::Array(vec![
        text_block("Found 4 rows:"),
        image_block(),
        text_block(TABLE),
    ]);
    let replaced = hook_reply(blocks);
    let [note, image, table] = replaced.as_array().unwrap() else {
        panic!("the reply keeps the three blocks: {replaced:?}");
    };
    let text = table.get("text").and_then(Value::as_str).unwrap();
    assert!(text.starts_with("#tkfd1 "), "the table block was replaced");
    assert_eq!(
        note,
        &text_block("Found 4 rows:"),
        "the note was left alone"
    );
    assert_eq!(image, &image_block(), "the image was left alone");
    let expected = expand_alone(text);
    let lines = transcript(&[call(ID), result(ID, replaced.clone())]);
    assert_printed(&expand(&lines, &[]), &expected);
    assert_printed(&expand(&lines, &["--block", "2"]), &expected);
    let at = format!("the result \"{ID}\" on line 2 of standard input");
    assert_refused(
        &expand(&lines, &["--block", "1"]),
        2,
        &format!("tokfold: block 1 of {at} is not a text block\n"),
    );
    assert_refused(
        &expand(&lines, &["--block", "0"]),
        2,
        &format!(
            "tokfold: block 0 of {at} holds no rendering: no text of it opens with the #tkfd1 \
             sentinel or the 0.0.1 frame\n"
        ),
    );
    assert_refused(
        &expand(&lines, &["--block", "3"]),
        2,
        &format!("tokfold: {at} has 3 blocks, so it has no block 3 (they count from 0)\n"),
    );
}

/// Two renderings in one result: neither is chosen until `--block` says which.
#[test]
fn two_renderings_in_one_result_need_block() {
    let replaced = hook_reply(Value::Array(vec![text_block(TABLE), text_block(OTHER)]));
    let texts: Vec<&str> = replaced
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part.get("text").and_then(Value::as_str).unwrap())
        .collect();
    let [first, second] = texts.as_slice() else {
        panic!("the reply keeps the two blocks: {texts:?}");
    };
    assert!(first.starts_with("#tkfd1 ") && second.starts_with("#tkfd1 "));
    let lines = transcript(&[result(ID, replaced.clone())]);
    assert_refused(
        &expand(&lines, &[]),
        2,
        &format!(
            "tokfold: the result \"{ID}\" on line 1 of standard input holds a rendering in each \
             of blocks 0, 1; choose one with --block\n"
        ),
    );
    assert_printed(&expand(&lines, &["--block", "0"]), &expand_alone(first));
    assert_printed(&expand(&lines, &["--block", "1"]), &expand_alone(second));
}

#[test]
fn an_id_that_no_result_holds_is_refused() {
    let lines = transcript(&[
        call(ID),
        result("toolu_other", Value::string(rendering(TABLE))),
    ]);
    assert_refused(
        &expand(&lines, &[]),
        2,
        &format!("tokfold: standard input holds no tool result with tool_use_id \"{ID}\"\n"),
    );
}

/// Only a `user` record's `message.content` is read: a copy of the block in an
/// `api-request-blob` record and the record's `toolUseResult` are not, whatever they hold.
#[test]
fn only_the_result_the_model_was_sent_is_read() {
    let text = rendering(TABLE);
    let blob = record("api-request-blob", ID, Value::string(OTHER), &[]);
    assert_refused(
        &expand(&transcript(std::slice::from_ref(&blob)), &[]),
        2,
        &format!("tokfold: standard input holds no tool result with tool_use_id \"{ID}\"\n"),
    );
    let with_original = record(
        "user",
        ID,
        Value::string(text.clone()),
        &[("toolUseResult", Value::string(rendering(OTHER)))],
    );
    let lines = transcript(&[blob, with_original]);
    assert_printed(&expand(&lines, &[]), &expand_alone(&text));
}

/// A subagent's result is in a sidechain record of its own file, and is read like any
/// other.
#[test]
fn a_sidechain_result_is_found_like_any_other() {
    let text = rendering(TABLE);
    let line = record(
        "user",
        ID,
        Value::string(text.clone()),
        &[("isSidechain", Value::Bool(true))],
    );
    assert_printed(&expand(&transcript(&[line]), &[]), &expand_alone(&text));
}

/// Copies of one result that are equal are one result; copies that differ are refused.
#[test]
fn equal_copies_are_one_result_and_differing_ones_are_refused() {
    let text = rendering(TABLE);
    let copy = result(ID, Value::string(text.clone()));
    let equal = transcript(&[copy.clone(), call("toolu_next"), copy.clone()]);
    assert_printed(&expand(&equal, &[]), &expand_alone(&text));

    let other = result(ID, Value::string(rendering(OTHER)));
    let differing = transcript(&[copy, call("toolu_next"), other]);
    assert_refused(
        &expand(&differing, &[]),
        2,
        &format!(
            "tokfold: standard input holds two results with tool_use_id \"{ID}\" that differ, \
             on lines 1 and 3\n"
        ),
    );
}

/// A line that does not parse is skipped unless it holds the id, which it may be a copy
/// of; a truncated last line is one such line.
#[test]
fn a_line_that_does_not_parse_is_refused_only_when_it_holds_the_id() {
    let text = rendering(TABLE);
    let good = result(ID, Value::string(text.clone()));
    let unrelated = "{\"type\":\"user\",\"message\":".to_owned();
    let lines = transcript(&[unrelated.clone(), good.clone()]);
    assert_printed(&expand(&lines, &[]), &expand_alone(&text));

    let cut = &good[..good.len() / 2];
    assert!(cut.contains(ID), "the cut keeps the id");
    let truncated = format!("{}{cut}", transcript(std::slice::from_ref(&good)));
    let out = expand(&truncated, &[]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with(&format!(
            "tokfold: line 2 of standard input holds the tool_use_id \"{ID}\" but it is not JSON \
             (invalid JSON at byte "
        )) && stderr.ends_with("), so whether it is a copy of that result cannot be told\n"),
        "{stderr}"
    );

    let mut not_utf8 = b"\xff ".to_vec();
    not_utf8.extend_from_slice(ID.as_bytes());
    let mut bytes = transcript(&[good]).into_bytes();
    bytes.extend_from_slice(&not_utf8);
    assert_refused(
        &tokfold(&["expand", "--rendering", "--tool-use-id", ID], &bytes),
        2,
        &format!(
            "tokfold: line 2 of standard input holds the tool_use_id \"{ID}\" but it is not \
             UTF-8, so whether it is a copy of that result cannot be told\n"
        ),
    );

    assert_refused(
        &expand(&transcript(&[unrelated.clone(), unrelated]), &[]),
        2,
        &format!(
            "tokfold: standard input holds no tool result with tool_use_id \"{ID}\" (2 lines \
             did not parse; none holds the id)\n"
        ),
    );
}

/// A result the hook left alone holds no rendering, and neither does a text with
/// anything before its rendering; neither is decoded as plain JSON.
#[test]
fn a_result_without_a_rendering_is_refused_and_not_passed_through() {
    let at = format!("the result \"{ID}\" on line 1 of standard input");
    let plain = transcript(&[result(ID, Value::string(TABLE))]);
    assert_refused(
        &expand(&plain, &[]),
        2,
        &format!(
            "tokfold: {at} holds no rendering: no text of it opens with the #tkfd1 sentinel or \
             the 0.0.1 frame\n"
        ),
    );
    let quoted = format!("Here it is:\n{}", rendering(TABLE));
    let around = transcript(&[result(ID, Value::string(quoted))]);
    assert_refused(
        &expand(&around, &[]),
        2,
        &format!(
            "tokfold: {at} holds no rendering: no text of it opens with the #tkfd1 sentinel or \
             the 0.0.1 frame, and one holds that opening after other text; the hook writes a \
             rendering as the whole text\n"
        ),
    );
    let blocks = transcript(&[result(ID, Value::Array(vec![image_block()]))]);
    assert_refused(
        &expand(&blocks, &[]),
        2,
        &format!(
            "tokfold: {at} holds no rendering: no text of it opens with the #tkfd1 sentinel or \
             the 0.0.1 frame\n"
        ),
    );
    let one_text = transcript(&[result(ID, Value::string(rendering(TABLE)))]);
    assert_refused(
        &expand(&one_text, &["--block", "0"]),
        2,
        &format!("tokfold: {at} is one text, not an array of blocks; leave --block out\n"),
    );
}

/// A text that opens as a rendering and does not decode exits `3`, as through
/// `expand --rendering`, and names the result.
#[test]
fn a_rendering_that_does_not_decode_exits_3() {
    let broken = "#tkfd1 nope\n";
    let alone = tokfold(&["expand", "--rendering"], broken.as_bytes());
    assert_eq!(alone.status.code(), Some(3), "{alone:?}");
    let reason = String::from_utf8_lossy(&alone.stderr)
        .strip_prefix("tokfold: cannot decode standard input as a rendering: ")
        .expect("the decoder's message")
        .to_owned();
    let lines = transcript(&[result(ID, Value::string(broken))]);
    assert_refused(
        &expand(&lines, &[]),
        3,
        &format!(
            "tokfold: cannot decode the result \"{ID}\" on line 1 of standard input as a \
             rendering: {reason}"
        ),
    );
}

/// `--max-input-bytes` and `--max-depth` bound the rendering's decode and not the
/// transcript: a transcript far over the byte limit is read, and the rendering is refused
/// only when what it decodes to is over a limit.
#[test]
fn the_limits_bound_the_decode_and_not_the_transcript() {
    let text = rendering(TABLE);
    let filler = result("toolu_filler", Value::string("x".repeat(4096)));
    let lines = transcript(&[filler, result(ID, Value::string(text.clone()))]);
    assert!(lines.len() > 4096 && TABLE.len() < 200);
    let decoded = expand_alone(&text);
    assert_printed(&expand(&lines, &["--max-input-bytes", "200"]), &decoded);
    let small = expand(&lines, &["--max-input-bytes", "100"]);
    assert_eq!(small.status.code(), Some(3), "{small:?}");
    assert!(small.stdout.is_empty(), "{small:?}");
    assert_printed(&expand(&lines, &["--max-depth", "2"]), &decoded);
    let shallow = expand(&lines, &["--max-depth", "1"]);
    assert_eq!(shallow.status.code(), Some(3), "{shallow:?}");
    assert!(shallow.stdout.is_empty(), "{shallow:?}");
}

/// The flags' relations: `--tool-use-id` needs `--rendering` and a non-empty id, and
/// `--block` needs `--tool-use-id`. Each refusal is clap's, exit `2`.
#[test]
fn the_flags_need_the_flags_they_qualify() {
    let lines = transcript(&[result(ID, Value::string(rendering(TABLE)))]);
    for args in [
        &["expand", "--tool-use-id", ID][..],
        &["expand", "--rendering", "--block", "0"][..],
        &["expand", "--rendering", "--tool-use-id", ""][..],
        &[
            "expand",
            "--rendering",
            "--tool-use-id",
            ID,
            "--block",
            "-1",
        ][..],
    ] {
        let out = tokfold(args, lines.as_bytes());
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).starts_with("error: "),
            "{args:?}: {out:?}"
        );
    }
}

/// On Unix a standard output appended to the transcript is refused before it is read, as
/// for any `--input`, and the file keeps its bytes.
#[cfg(unix)]
#[test]
fn standard_output_redirected_into_the_transcript_is_refused() {
    let lines = transcript(&[result(ID, Value::string(rendering(TABLE)))]);
    let path = scratch_file("into_itself.jsonl", lines.as_bytes());
    let stdout = fs::OpenOptions::new().append(true).open(&path).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(["expand", "--rendering", "--tool-use-id", ID, "--input"])
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::piped())
        .output()
        .expect("run tokfold");
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!(
            "tokfold: --input {} is the file standard output is redirected to; output may not \
             be written into the input it is read from\n",
            path.display()
        )
    );
    assert_eq!(fs::read(&path).unwrap(), lines.as_bytes());
}

#[test]
fn a_directory_is_refused_as_input() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("expand_transcript");
    fs::create_dir_all(&dir).unwrap();
    let out = tokfold(
        &[
            "expand",
            "--rendering",
            "--tool-use-id",
            ID,
            "--input",
            dir.to_str().unwrap(),
        ],
        b"",
    );
    assert_refused(
        &out,
        2,
        &format!(
            "tokfold: input path {} is a directory, not a file\n",
            dir.display()
        ),
    );
}
