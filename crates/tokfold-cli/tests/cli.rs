//! End-to-end tests for the `tokfold` binary, driving the real process over its
//! stdin/stdout/stderr contract and asserting the normative exit codes.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

/// A homogeneous JSON array whose repeated keys make it a clear token win for the
/// grid encoder (E5, which also hoists the constant `active` column) — and, being
/// valid JSON, a clean recovery-archive round trip.
const COMPRESSIBLE_JSON: &[u8] = br#"[{"id":0,"name":"item0","active":true},{"id":1,"name":"item1","active":true},{"id":2,"name":"item2","active":true},{"id":3,"name":"item3","active":true}]"#;

/// Two 32-hex ids that trade columns from row to row: each repeats six times but no
/// column is constant, so E5 has nothing to hoist and only the value dictionary (E3,
/// `aggressive` only) can fold them. Measured on this input: `balanced` renders
/// `e5-grid` at an estimated 236 tokens, `aggressive` renders `e3-refs` at 136
/// (both pinned in `only_aggressive_folds_repeated_values`).
const REFS_JSON: &[u8] = br#"[{"id":1,"caller":"8a5055c9c61122780043563ef53438e3","group":"5137153cc611227c000bbd1bd8cd2005"},{"id":2,"caller":"5137153cc611227c000bbd1bd8cd2005","group":"8a5055c9c61122780043563ef53438e3"},{"id":3,"caller":"8a5055c9c61122780043563ef53438e3","group":"5137153cc611227c000bbd1bd8cd2005"},{"id":4,"caller":"5137153cc611227c000bbd1bd8cd2005","group":"8a5055c9c61122780043563ef53438e3"},{"id":5,"caller":"8a5055c9c61122780043563ef53438e3","group":"5137153cc611227c000bbd1bd8cd2005"},{"id":6,"caller":"5137153cc611227c000bbd1bd8cd2005","group":"8a5055c9c61122780043563ef53438e3"}]"#;

/// Pretty-printed, heterogeneous JSON: the objects differ in shape, so neither table
/// encoder has anything to hoist and the minifier's whitespace stripping wins on every
/// profile. This is the only input in this file whose rendering is `e1-minify`.
const WHITESPACE_JSON: &[u8] = br#"{
    "service"     : "gateway",
    "version"     : "1.4.2",
    "healthy"     : true,
    "replicas"    : 3,
    "endpoints"   : [
        "https://example.invalid/a",
        "https://example.invalid/b"
    ],
    "limits"      : {
        "cpu"     : "500m",
        "memory"  : "512Mi",
        "timeout" : 30
    },
    "labels"      : {
        "tier"    : "edge",
        "owner"   : "platform"
    }
}"#;

/// A rendering opens with `#tkfd1 ` whenever an encoder other than passthrough wins
/// (a passthrough rendering is the input itself, with no sentinel).
const SENTINEL_PREFIX: &[u8] = b"#tkfd1 ";

/// Run the built `tokfold` binary with `args`, feeding `stdin_bytes` on standard
/// input, and capture its output and exit status.
///
/// A `BrokenPipe` on that write is not a failure of the test: a command refused on
/// its arguments (`stats --tokenizer cl100k` in a build without `tiktoken`) exits
/// without reading standard input, and when it exits before the write lands, the
/// write fails. That race failed the 1.85 default-features leg of CI once, on
/// `a21a26a`. What the child did is still in the returned `Output`, and every caller
/// asserts on that; any other write error still panics.
fn run_tokfold(args: &[&str], stdin_bytes: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokfold");
    let written = child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(stdin_bytes);
    if let Err(error) = written {
        assert_eq!(
            error.kind(),
            std::io::ErrorKind::BrokenPipe,
            "write child stdin: {error}"
        );
    }
    child.wait_with_output().expect("wait for tokfold")
}

/// Run the built `tokfold` binary with `args` and no standard input at all.
///
/// Every test that feeds the binary through `--input` wants this rather than
/// `run_tokfold`: the child never reads stdin, so a piped-and-written stdin races the
/// child's exit and can fail the *parent's* write with `BrokenPipe`, which
/// `run_tokfold` then has to tolerate. Handing the child `/dev/null` removes the race
/// without hiding anything the test cares about.
fn run_tokfold_without_stdin(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run tokfold")
}

/// Wait for `child` for at most ten seconds, killing it if it outlives that, and
/// report whether it exited on its own.
///
/// A test for "this must not hang" that hangs when it regresses reports nothing, so
/// the waits in *those* tests go through here and the timeout becomes an assertion of
/// its own rather than a stalled run.
///
/// That is a claim about those waits and no others. Most children in this file are
/// waited on with a plain `.output()` or `.wait()`, both of which block until the
/// child exits -- including `run_tokfold`'s own `.output()`, so even the common path
/// is unguarded. Measured on 2026-10-03 over this file: `grep -c '\.output()'` is 16
/// and `grep -cE '\.wait\(\)|\.wait_with_output\(\)'` is 8, against a single
/// `try_wait` -- now in [`finished_within`] -- and four callers of this helper. Those 24 waits
/// assume the binary terminates, which is not what their tests are about; if one
/// regresses, the run stalls until the harness' own bound instead of failing here.
/// Route a new wait through this helper when termination *is* the test's subject.
fn finished_within_ten_seconds(child: &mut Child) -> bool {
    finished_within(child, Duration::from_secs(10))
}

/// Wait for `child` for at most `limit`, killing it if it outlives that, and report
/// whether it exited on its own — [`finished_within_ten_seconds`] with the bound named.
fn finished_within(child: &mut Child, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if child.try_wait().expect("poll the child").is_some() {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    let _ = child.kill();
    false
}

/// The root every fixture in this file lives under, named for this process.
///
/// `CARGO_TARGET_TMPDIR` is baked in at compile time and is `<target-dir>/tmp` for
/// every profile, so the debug and release test binaries are handed the same path.
/// Measured on 2026-10-10: cargo serializes neither leg of the gate — the only lock
/// either command reports waiting on is the package cache — so
/// `cargo test --workspace --all-features` run beside the same command with
/// `--release` left both legs red, because every test below that wipes its fixture
/// directory at the start wiped the other instance's; which tests go down is a race,
/// and in that run it was nine in the debug leg and two in the release leg. Keying the root on the process id makes the suite re-entrant: a
/// second instance — the other leg, or a filtered run beside a full one — builds its
/// fixtures elsewhere. Nothing sweeps the roots; `cargo clean`, or removing
/// `target/tmp`, does.
fn fixture_root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(std::process::id().to_string());
        fs::create_dir_all(&root).expect("create this process's fixture root");
        root
    })
}

/// A per-test archive path under this process's fixture root.
fn archive_path(name: &str) -> PathBuf {
    fixture_root().join(name)
}

/// A fresh, empty per-test directory under this process's fixture root.
///
/// Tests in this file run in parallel and the root outlives the run, so anything that
/// asserts on the *absence* of a file needs its own directory wiped at the start —
/// otherwise a leftover from an earlier run that held the same process id decides the
/// result.
fn scratch_dir(name: &str) -> PathBuf {
    let dir = fixture_root().join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create the scratch directory");
    dir
}

/// Spell a path for the command line.
fn path_str(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

/// Run the binary with `dir` as its working directory and no standard input.
///
/// The only way to hand the binary a genuinely *relative* path: every other helper
/// inherits the test runner's working directory, so a test that spells `./data.json`
/// without this is silently testing an absolute path under a different name.
fn run_tokfold_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run tokfold")
}

/// Leave a genuine recovery archive at `archive` by running a successful compress,
/// and assert it really is one before any test builds on it. Every caller is
/// `cfg(unix)`, which the compiler says by calling this dead off Unix, so the gate
/// here follows the callers rather than leading them.
#[cfg(unix)]
fn seed_real_archive(input: &Path, archive: &Path) {
    fs::write(input, COMPRESSIBLE_JSON).expect("write the compressible input");
    let out = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(input),
        "--archive",
        path_str(archive),
    ]);
    assert!(
        out.status.success(),
        "test precondition: seeding a real archive failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read(archive).expect("read the seeded archive").get(..4),
        Some(&b"TKFD"[..]),
        "test precondition: the seeded file must carry the archive magic"
    );
}

#[test]
fn compress_expand_round_trip_via_stdin_stdout() {
    let archive = archive_path("round_trip.tkfd");
    let archive_str = archive.to_str().expect("utf-8 archive path");

    // compress: original on stdin, recovery archive to a file, rendering to stdout.
    let compressed = run_tokfold(&["compress", "--archive", archive_str], COMPRESSIBLE_JSON);
    assert!(
        compressed.status.success(),
        "compress failed: {}",
        String::from_utf8_lossy(&compressed.stderr)
    );
    assert!(
        compressed.stdout.starts_with(SENTINEL_PREFIX),
        "rendering did not open with the tkfd sentinel"
    );

    // expand: archive on stdin, reconstructed original on stdout.
    let archive_bytes = fs::read(&archive).expect("read archive file");
    let expanded = run_tokfold(&["expand"], &archive_bytes);
    assert!(
        expanded.status.success(),
        "expand failed: {}",
        String::from_utf8_lossy(&expanded.stderr)
    );
    assert_eq!(
        expanded.stdout, COMPRESSIBLE_JSON,
        "round trip did not reproduce the original bytes"
    );
}

#[test]
fn expand_of_corrupted_archive_exits_3_and_emits_nothing() {
    let archive = archive_path("corrupted.tkfd");
    let archive_str = archive.to_str().expect("utf-8 archive path");

    let compressed = run_tokfold(&["compress", "--archive", archive_str], COMPRESSIBLE_JSON);
    assert!(compressed.status.success());

    // Flip the final payload byte so the reconstruction fails its checksum.
    let mut archive_bytes = fs::read(&archive).expect("read archive file");
    let last = archive_bytes.last_mut().expect("archive is non-empty");
    *last ^= 0x01;

    let expanded = run_tokfold(&["expand"], &archive_bytes);
    assert_eq!(
        expanded.status.code(),
        Some(3),
        "corrupt archive must exit 3, stderr: {}",
        String::from_utf8_lossy(&expanded.stderr)
    );
    assert!(
        expanded.stdout.is_empty(),
        "a corrupt expand must never emit best-effort bytes"
    );
}

/// The offsets the README section "Reading `archive corrupted at byte N`" quotes,
/// read back from the line `expand` prints. The library tests pin the same offsets on
/// `Header::decode`; this one pins the sentence a user actually sees, which the exit
/// code alone never did -- the `Corrupt` message could be reworded, or the offset
/// dropped from it, with every other test in the workspace still green.
#[test]
fn expand_names_the_corrupt_offsets_the_readme_quotes() {
    let archive = archive_path("corrupt-offsets.tkfd");
    let archive_str = archive.to_str().expect("utf-8 archive path");
    let compressed = run_tokfold(&["compress", "--archive", archive_str], br#"{"k":"hello"}"#);
    assert!(compressed.status.success());
    let good = fs::read(&archive).expect("read archive file");
    // The length of a 13-byte original is one ULEB128 byte, at offset 10.
    assert_eq!(good[10], 13, "the fixture's length field moved");

    let spliced_length = |length_field: &[u8]| {
        let mut bytes = good[..10].to_vec();
        bytes.extend_from_slice(length_field);
        bytes.extend_from_slice(&good[11..]);
        bytes
    };
    let mut version_zero = good.clone();
    version_zero[4] = 0;
    let tenth = |last: u8| {
        let mut field = vec![0x80u8; 9];
        field.push(last);
        spliced_length(&field)
    };
    let with_byte = |offset: usize, value: u8| {
        let mut bytes = good.clone();
        bytes[offset] = value;
        bytes
    };

    let cases: [(&str, Vec<u8>, usize); 11] = [
        ("cut to 20 bytes", good[..20].to_vec(), 11),
        ("cut to 43 bytes", good[..43].to_vec(), 10),
        ("version 0", version_zero, 4),
        ("encoder id 9", with_byte(5, 9), 5),
        ("tokenizer id 9", with_byte(6, 9), 6),
        ("named flag bit 0", with_byte(8, good[8] | 1), 8),
        // 13 spelled in two bytes: the second byte is the overlong one.
        ("overlong length", spliced_length(&[0x8D, 0x00]), 11),
        ("nine 0x80 and a 0x82", tenth(0x82), 19),
        ("nine 0x80 and a 0x81", tenth(0x81), 20),
        // The archive the README's byte-20 paragraph is written about. Byte 20 is
        // present here -- it is the first checksum byte of a 65-byte file -- so the
        // offset is the width the length field reached, not a byte that is missing.
        ("ten 0x80", tenth(0x80), 20),
        ("ten 0xFF", spliced_length(&[0xFF; 10]), 19),
    ];
    for (name, bytes, offset) in cases {
        let expanded = run_tokfold(&["expand"], &bytes);
        let stderr = String::from_utf8_lossy(&expanded.stderr);
        assert_eq!(expanded.status.code(), Some(3), "{name}: {stderr}");
        assert!(expanded.stdout.is_empty(), "{name}");
        assert!(
            stderr
                .trim_end()
                .ends_with(&format!(": archive corrupted at byte {offset}")),
            "{name}: wanted byte {offset}, got {stderr}"
        );
    }
}
/// The truncation table in `docs/threat-model.md` is written about an archive
/// whose `original_len` takes two ULEB128 bytes, which puts the checksum at 12-43
/// and the payload at 44. This pins the relation that table's prose states: the
/// offset `expand` names equals the cut at every byte that opens a short field --
/// the checksum's first byte, 12, among them -- and at 11, where a varint missing
/// its continuation byte is reported at the missing byte rather than at the
/// field's start; it lags the cut by one byte at the second byte of each
/// multi-byte field, the 32-byte checksum's included, at 13.
#[test]
fn expand_offsets_equal_the_cut_only_where_a_field_opens() {
    let archive = archive_path("cut-bands.tkfd");
    let archive_str = archive.to_str().expect("utf-8 archive path");
    let items: Vec<String> = (0..40)
        .map(|id| format!(r#"{{"id":{id},"name":"user-{id:03}","role":"viewer","active":true}}"#))
        .collect();
    let original = format!(r#"{{"items":[{}]}}"#, items.join(","));
    let compressed = run_tokfold(&["compress", "--archive", archive_str], original.as_bytes());
    assert!(compressed.status.success());
    let good = fs::read(&archive).expect("read archive file");
    // 128 <= original_len < 16384 spells the length in two bytes at 10-11: the first
    // carries the continuation bit, the second does not.
    assert_eq!(
        good[10] & 0x80,
        0x80,
        "the length field is not two bytes wide"
    );
    assert_eq!(good[11] & 0x80, 0, "the length field is not two bytes wide");
    assert_eq!(
        good.len(),
        44 + original.len(),
        "the payload is not verbatim"
    );

    let offset_of_cut = |cut: usize| -> usize {
        let expanded = run_tokfold(&["expand"], &good[..cut]);
        let stderr = String::from_utf8_lossy(&expanded.stderr);
        assert_eq!(expanded.status.code(), Some(3), "cut to {cut}: {stderr}");
        let (_, offset) = stderr
            .trim_end()
            .rsplit_once("archive corrupted at byte ")
            .unwrap_or_else(|| panic!("cut to {cut} named no offset: {stderr}"));
        offset
            .parse()
            .unwrap_or_else(|_| panic!("cut to {cut} named {offset}, not a byte offset"))
    };

    let equals_the_cut: Vec<usize> = (4..=13).filter(|&cut| offset_of_cut(cut) == cut).collect();
    assert_eq!(equals_the_cut, [4, 5, 6, 8, 10, 11, 12]);
    let lags_by_one: Vec<usize> = (4..=13)
        .filter(|&cut| offset_of_cut(cut) + 1 == cut)
        .collect();
    assert_eq!(lags_by_one, [7, 9, 13]);
    // Inside the checksum the same rule widens the lag to its full width.
    assert_eq!(offset_of_cut(43), 12);
    // A short payload is reported at the length field it disagrees with, which is
    // not the field that came up short.
    assert_eq!(offset_of_cut(44), 10);
    assert_eq!(offset_of_cut(good.len() - 1), 10);
    // Below the magic there is no offset to name at all, and an empty archive is
    // refused as empty rather than for its magic.
    let empty = run_tokfold(&["expand"], b"");
    let stderr = String::from_utf8_lossy(&empty.stderr);
    assert_eq!(empty.status.code(), Some(3), "empty: {stderr}");
    assert!(stderr.contains("the archive is empty"), "empty: {stderr}");
    assert!(
        !stderr.contains("archive corrupted at byte"),
        "empty: {stderr}"
    );
    for cut in 1..4 {
        let expanded = run_tokfold(&["expand"], &good[..cut]);
        let stderr = String::from_utf8_lossy(&expanded.stderr);
        assert_eq!(expanded.status.code(), Some(3), "cut to {cut}: {stderr}");
        assert!(stderr.contains("bad magic"), "cut to {cut}: {stderr}");
        assert!(
            !stderr.contains("archive corrupted at byte"),
            "cut to {cut}: {stderr}"
        );
    }
}

/// `run_decompress` in `tokfold-mcp` refuses an archive whose payload is not UTF-8 as
/// `not_utf8`, and the comment that justifies the refusal says `tokfold expand` restores
/// the same archive at exit `0`. That is a claim about *this* binary, written where this
/// binary's tests cannot see it: a UTF-8 check added to `cmd_expand` would make the
/// refusal look like a tokfold-wide limit, falsify the comment, and fail nothing. The
/// claim is pinned here instead.
#[test]
fn expand_restores_an_archive_whose_bytes_are_not_utf8() {
    use tokfold_core::format::{Flags, Header, sha256};

    // Neither front end can produce this archive. `compress` meets the bytes before an
    // archive exists and passes them through uncompressed, so the fixture is built the
    // way any other producer of the format would build it -- through the production
    // header writer, not a hand-rolled layout. In v0.0.1 the compressor writes only
    // `encoder_id = 0`, and a passthrough payload is the original bytes verbatim.
    let payload: [u8; 4] = [0xFF, 0xFE, 0x80, 0x00];
    assert!(
        String::from_utf8(payload.to_vec()).is_err(),
        "the fixture must not be valid UTF-8, or it pins the wrong thing"
    );
    let refused = run_tokfold(&["compress"], &payload);
    let refused_stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(0), "{refused_stderr}");
    assert!(
        refused_stderr.contains("input is not valid UTF-8"),
        "`compress` must refuse to encode these bytes: {refused_stderr}"
    );

    let mut archive = Vec::new();
    let original_len = u64::try_from(payload.len()).expect("four bytes fit a u64");
    Header::new(0, 0, Flags::default(), original_len, sha256(&payload)).encode_into(&mut archive);
    archive.extend_from_slice(&payload);

    let expanded = run_tokfold(&["expand"], &archive);
    let stderr = String::from_utf8_lossy(&expanded.stderr);
    assert_eq!(expanded.status.code(), Some(0), "{stderr}");
    assert_eq!(expanded.stdout, payload, "{stderr}");
    assert!(
        stderr.is_empty(),
        "an intact archive must not be commented on: {stderr}"
    );
}

/// `WHITESPACE_JSON` with its insignificant whitespace removed, by hand: what a
/// rendering of it decodes to.
const WHITESPACE_JSON_MINIFIED: &[u8] = br#"{"service":"gateway","version":"1.4.2","healthy":true,"replicas":3,"endpoints":["https://example.invalid/a","https://example.invalid/b"],"limits":{"cpu":"500m","memory":"512Mi","timeout":30},"labels":{"tier":"edge","owner":"platform"}}"#;

/// What `compress` prints for an input it accepts, `expand --rendering` reads back
/// (for one it rejects, see the test after the two ceilings): under every profile, for
/// every input in this file that reaches a distinct encoder, with no newline added: a
/// sentinel rendering to the input minified, a passthrough rendering to the input as
/// written, and for JSON Lines to the array of its records. The encoder
/// list pins that the inputs really reach the five that write a sentinel and
/// passthrough, so a profile change that sent them all to one encoder fails here
/// instead of narrowing what this test covers.
#[test]
fn expand_rendering_reads_back_what_compress_printed() {
    // Spaced like a pretty logger, so the record encoder has whitespace to strip and
    // wins under `balanced` and `aggressive`; `conservative` passes it through.
    let jsonl: Vec<u8> = (0..6)
        .flat_map(|n| format!("{{\"level\": \"info\", \"n\": {n}}}\n").into_bytes())
        .collect();
    // Passthrough keeps each record's text as written; every other encoder minifies.
    let records = |separator: &str| -> Vec<u8> {
        let records: Vec<String> = (0..6)
            .map(|n| format!("{{\"level\":{separator}\"info\",{separator}\"n\":{separator}{n}}}"))
            .collect();
        format!("[{}]", records.join(",")).into_bytes()
    };
    let (minified, spaced) = (records(""), records(" "));
    // (input, what a sentinel rendering decodes to, what passthrough decodes to)
    let cases: [(&[u8], &[u8], &[u8]); 5] = [
        (COMPRESSIBLE_JSON, COMPRESSIBLE_JSON, COMPRESSIBLE_JSON),
        (REFS_JSON, REFS_JSON, REFS_JSON),
        (WHITESPACE_JSON, WHITESPACE_JSON_MINIFIED, WHITESPACE_JSON),
        (&jsonl, &minified, &spaced),
        (b"{}", b"{}", b"{}"),
    ];
    let mut tags: Vec<String> = Vec::new();
    for profile in ["conservative", "balanced", "aggressive"] {
        for (input, minified, passthrough) in cases {
            let compressed = run_tokfold(&["compress", "--profile", profile], input);
            assert!(compressed.status.success(), "compress --profile {profile}");
            let tag = if compressed.stdout.starts_with(SENTINEL_PREFIX) {
                let line = compressed.stdout.split(|&b| b == b'\n').next().unwrap();
                String::from_utf8_lossy(&line[SENTINEL_PREFIX.len()..]).into_owned()
            } else {
                "passthrough".to_owned()
            };
            if !tags.contains(&tag) {
                tags.push(tag.clone());
            }
            let expected = if tag == "passthrough" {
                passthrough
            } else {
                minified
            };

            let decoded = run_tokfold(&["expand", "--rendering"], &compressed.stdout);
            let stderr = String::from_utf8_lossy(&decoded.stderr);
            assert_eq!(decoded.status.code(), Some(0), "{profile} {tag}: {stderr}");
            assert!(stderr.is_empty(), "{profile} {tag}: {stderr}");
            assert_eq!(
                String::from_utf8_lossy(&decoded.stdout),
                String::from_utf8_lossy(expected),
                "{profile} {tag}"
            );
        }
    }
    tags.sort();
    assert_eq!(tags, ["grid", "jsonl", "min", "passthrough", "refs"]);
}

/// The other two ways a text reaches `expand --rendering`: from a file, whose path the
/// refusal names, and as an archive, which is not a rendering. Each refusal exits `3`,
/// emits nothing, and prints the line the CLI README quotes.
#[test]
fn expand_rendering_refuses_what_it_cannot_decode() {
    let refused = run_tokfold(&["expand", "--rendering"], b"#tkfd1 nope\n");
    assert_eq!(refused.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&refused.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&refused.stderr),
        "tokfold: cannot decode standard input as a rendering: unknown rendering tag \"nope\"\n"
    );

    // The passthrough `compress` falls back to for a text that is not JSON is the text
    // itself, and that is no rendering of anything.
    let not_json = run_tokfold(&["expand", "--rendering"], b"this is not json at all");
    assert_eq!(not_json.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&not_json.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&not_json.stderr),
        "tokfold: cannot decode standard input as a rendering: not a tokfold rendering: no \
         sentinel line, and not JSON or JSON Lines (invalid JSON at byte 0: expected a JSON \
         value)\n"
    );

    let empty = run_tokfold(&["expand", "--rendering"], b"");
    assert_eq!(empty.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&empty.stdout), "");

    let dir = scratch_dir("expand-rendering-refuses");
    let archive = dir.join("a.tkfd");
    let compressed = run_tokfold(
        &["compress", "--archive", path_str(&archive)],
        COMPRESSIBLE_JSON,
    );
    assert!(compressed.status.success());
    let rendering = dir.join("a.txt");
    fs::write(&rendering, &compressed.stdout).unwrap();

    let from_file =
        run_tokfold_without_stdin(&["expand", "--rendering", "-i", path_str(&rendering)]);
    assert_eq!(from_file.status.code(), Some(0));
    assert_eq!(from_file.stdout, COMPRESSIBLE_JSON);

    let from_archive =
        run_tokfold_without_stdin(&["expand", "--rendering", "-i", path_str(&archive)]);
    assert_eq!(from_archive.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&from_archive.stdout), "");
    let stderr = String::from_utf8_lossy(&from_archive.stderr);
    assert!(
        stderr.starts_with(&format!(
            "tokfold: cannot decode {} as a rendering: ",
            archive.display()
        )),
        "{stderr}"
    );
}

/// The two ceilings the CLI README gives `expand --rendering`, at the binary and at
/// their boundaries: 16 777 218 bytes (the input ceiling plus a records array's
/// brackets) on the JSON a sentinel rendering rebuilds and on a passthrough text as
/// read, nesting up to 512, and 513 for a records array whose records are each 512
/// deep. Each refusal exits `3`, emits nothing and prints the number it checked. Also
/// the `--input` help, which names what it reads either way.
#[test]
fn expand_rendering_applies_both_ceilings_at_their_boundaries() {
    // A JSON string of `n` bytes is a passthrough rendering that decodes to itself.
    let string_of = |n: usize| format!("\"{}\"", "a".repeat(n - 2)).into_bytes();
    let at = string_of(16_777_218);
    let fits = run_tokfold(&["expand", "--rendering"], &at);
    assert_eq!(fits.status.code(), Some(0));
    assert_eq!(fits.stdout, at);
    // A passthrough text is refused on its own length, before it is parsed.
    let over = run_tokfold(&["expand", "--rendering"], &string_of(16_777_219));
    assert_eq!(over.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&over.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&over.stderr),
        "tokfold: cannot decode standard input as a rendering: passthrough body is 16777219 \
         bytes, over the 16777218-byte limit\n"
    );
    // A sentinel rendering is held to the same number on the JSON it rebuilds.
    let minified = |n: usize| [b"#tkfd1 min\n".as_slice(), &string_of(n)].concat();
    let fits = run_tokfold(&["expand", "--rendering"], &minified(16_777_218));
    assert_eq!(fits.status.code(), Some(0));
    assert_eq!(fits.stdout, at);
    let over = run_tokfold(&["expand", "--rendering"], &minified(16_777_219));
    assert_eq!(over.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&over.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&over.stderr),
        "tokfold: cannot decode standard input as a rendering: decoded output exceeds limit \
         16777218 bytes\n"
    );

    let nested = |d: usize| format!("{}{}", "[".repeat(d), "]".repeat(d));
    let deepest = nested(512);
    let fits = run_tokfold(&["expand", "--rendering"], deepest.as_bytes());
    assert_eq!(fits.status.code(), Some(0));
    assert_eq!(fits.stdout, deepest.as_bytes());
    let records = format!("{deepest}\n{deepest}\n");
    let fits = run_tokfold(&["expand", "--rendering"], records.as_bytes());
    assert_eq!(fits.status.code(), Some(0));
    assert_eq!(fits.stdout, format!("[{deepest},{deepest}]").as_bytes());
    for too_deep in [nested(513), format!("{0}\n{0}\n", nested(513))] {
        let over = run_tokfold(&["expand", "--rendering"], too_deep.as_bytes());
        assert_eq!(over.status.code(), Some(3));
        assert_eq!(String::from_utf8_lossy(&over.stdout), "");
        assert_eq!(
            String::from_utf8_lossy(&over.stderr),
            "tokfold: cannot decode standard input as a rendering: decoded nesting depth 513 \
             exceeds limit 512\n"
        );
    }

    let help = flatten(&run_tokfold_without_stdin(&["expand", "--help"]).stdout);
    assert!(
        help.contains(
            "Read the archive (with --rendering, the rendering) from this file instead of \
             standard input"
        ),
        "{help}"
    );
}

/// What `compress` prints for an input it rejects is that input unchanged, and
/// `expand --rendering` refuses it as the CLI README says: text that is not JSON or
/// JSON Lines, bytes that are not UTF-8, and nesting deeper than 512 each exit `3`
/// with nothing on stdout and the check that failed on stderr.
#[test]
fn expand_rendering_refuses_what_compress_printed_for_an_input_it_rejected() {
    let deep = format!("{}{}", "[".repeat(513), "]".repeat(513));
    for (input, reason) in [
        (
            b"hello world".to_vec(),
            "not a tokfold rendering: no sentinel line, and not JSON or JSON Lines (invalid \
             JSON at byte 0: expected a JSON value)",
        ),
        (
            b"{\"a\":\"\xFF\"}".to_vec(),
            "rendering is not valid UTF-8 at byte 6",
        ),
        (
            deep.into_bytes(),
            "decoded nesting depth 513 exceeds limit 512",
        ),
    ] {
        let compressed = run_tokfold(&["compress"], &input);
        assert_eq!(compressed.status.code(), Some(0), "{reason}");
        assert_eq!(compressed.stdout, input, "{reason}");
        let refused = run_tokfold(&["expand", "--rendering"], &compressed.stdout);
        assert_eq!(refused.status.code(), Some(3), "{reason}");
        assert!(refused.stdout.is_empty(), "{reason}");
        assert_eq!(
            String::from_utf8_lossy(&refused.stderr),
            format!("tokfold: cannot decode standard input as a rendering: {reason}\n")
        );
    }
}

#[test]
fn compress_passes_invalid_json_through_and_succeeds() {
    let input = b"this is not json at all";
    let out = run_tokfold(&["compress"], input);
    assert!(
        out.status.success(),
        "compress must not gate on a compression failure"
    );
    assert_eq!(
        out.stdout, input,
        "the original bytes must pass through unmodified"
    );
    assert!(
        !out.stderr.is_empty(),
        "a passthrough should be explained on stderr"
    );
}

#[test]
fn a_rejected_input_is_explained_with_the_numbers_that_rejected_it() {
    // The CLI README says 512 levels are accepted and 513 are not; the line a user
    // reads has to carry both numbers, or it cannot say which limit tripped or how far
    // past it the input went.
    let deep = "[".repeat(600);
    let out = run_tokfold(&["compress"], deep.as_bytes());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(out.stdout, deep.as_bytes());
    assert!(
        stderr.contains(
            "tokfold: passing input through uncompressed: nesting depth 513 exceeds limit 512"
        ),
        "{stderr}"
    );

    let out = run_tokfold(&["compress"], b"[1,]");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(
            "tokfold: passing input through uncompressed: invalid JSON at byte 3: expected a JSON value"
        ),
        "{stderr}"
    );
}

#[test]
fn stats_reports_the_expected_fields() {
    let out = run_tokfold(&["stats"], COMPRESSIBLE_JSON);
    assert!(out.status.success());
    let report = String::from_utf8(out.stdout).expect("stats report is utf-8");
    for label in [
        "bytes before:",
        "bytes after:",
        "byte ratio:",
        "est tokens before:",
        "est tokens after:",
        "token ratio:",
        "encoder:",
        "tokenizer:",
    ] {
        assert!(report.contains(label), "stats report missing {label:?}");
    }
}

#[test]
fn stats_rejects_invalid_json_with_exit_2() {
    let out = run_tokfold(&["stats"], b"not json");
    assert_eq!(
        out.status.code(),
        Some(2),
        "invalid input to stats is exit 2"
    );
    assert!(
        out.stdout.is_empty(),
        "stats must not emit a report on error"
    );
    // `compress` and `stats` render the same engine error behind different prefixes.
    // Only `compress`'s was held by a test, so the documented pair rested on one half.
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("tokfold: cannot compute stats: "),
        "stats must name its own step: {stderr}"
    );
}

#[test]
fn mcp_prints_the_experimental_notice_and_exits_zero_on_empty_input() {
    let out = run_tokfold(&["mcp"], b"");
    // The subcommand used to exit 69 unconditionally as an unimplemented stub. Now
    // that it serves, empty stdin is an immediate end-of-session, not a failure — the
    // number changed on purpose and the old expectation would have hidden that.
    assert_eq!(
        out.status.code(),
        Some(0),
        "an empty stream is a clean session, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stdout.is_empty(),
        "no request means no reply; stdout carries protocol only"
    );
    // `crates/tokfold-mcp/README.md` promises that stderr "carries the one-line
    // EXPERIMENTAL notice and nothing else". A `contains` cannot falsify the second
    // half: this assertion matched two words of the message, so a second diagnostic —
    // a deprecation note, a duplicated warning, a log line from a dependency — would
    // have passed it while the promise became false. Compare the whole stream with the
    // constant the server crate exports, plus the single newline the CLI appends. That
    // pins "nothing else" but not "one line": the comparison is against the same
    // constant, so a newline inside the constant satisfies it too, and that half is
    // held by `notice_is_one_unbroken_line` in `tokfold-mcp`.
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!("{}\n", tokfold_mcp::EXPERIMENTAL_NOTICE),
        "the notice is all that mcp may write to stderr"
    );
}

#[test]
fn mcp_answers_a_tools_list_request_on_stdout() {
    let out = run_tokfold(
        &["mcp"],
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n",
    );
    assert_eq!(out.status.code(), Some(0), "a served session exits clean");

    let stdout = String::from_utf8(out.stdout).expect("the transport emits UTF-8");
    // One line per message is the transport's whole framing contract; a stray newline
    // inside a reply would desynchronise every client that reads line by line.
    assert_eq!(
        stdout.lines().count(),
        1,
        "one request, one line of reply: {stdout}"
    );
    assert!(
        stdout.contains("tokfold_compress")
            && stdout.contains("tokfold_decompress")
            && stdout.contains("tokfold_estimate"),
        "the catalogue must list all three tools: {stdout}"
    );
    // The notice belongs on stderr precisely so it cannot land here and corrupt the
    // first exchange.
    assert!(
        !stdout.contains("EXPERIMENTAL"),
        "the notice must not reach stdout: {stdout}"
    );
}

#[test]
fn stdout_reader_closing_the_pipe_early_is_a_clean_exit() {
    use std::io::Read as _;
    use std::thread;

    // A payload far larger than any OS pipe buffer that is NOT valid JSON, so `compress`
    // passes it through unchanged: the child's stdout is then guaranteed to exceed the
    // pipe buffer, so it cannot finish writing once the reader goes away.
    let big = vec![b'x'; 4 * 1024 * 1024];

    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .arg("compress")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn tokfold");

    // Feed stdin from a separate thread so closing stdout can happen concurrently;
    // driving both pipes from this thread would deadlock once the unread stdout fills.
    let mut stdin = child.stdin.take().expect("child stdin");
    let writer = thread::spawn(move || stdin.write_all(&big));

    // Read one byte to be sure the child has started writing, then drop stdout to close
    // the read end. The child's next write then sees BrokenPipe, which must still exit 0.
    let mut stdout = child.stdout.take().expect("child stdout");
    let mut first = [0_u8; 1];
    let _ = stdout.read(&mut first);
    drop(stdout);

    let status = child.wait().expect("wait for tokfold");
    // The child may abandon the stdin read once its output pipe breaks, so the writer's
    // own result is expected to be `Ok` or a `BrokenPipe` error — either is acceptable.
    let _ = writer.join().expect("join stdin writer");
    assert!(
        status.success(),
        "a downstream closing the pipe early must exit 0, got {status:?}"
    );
}

/// Run `stats` over `input` with an explicit `--profile` and return the report.
fn stats_report(profile: &str, input: &[u8]) -> String {
    let out = run_tokfold(&["stats", "--profile", profile], input);
    assert!(
        out.status.success(),
        "stats --profile {profile} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("stats report is utf-8")
}

/// Three documents quoted an `encoder:` row with a single space before its value. The
/// report prints no such row: every label is padded to a fixed column, so the value
/// begins at column 21. Nothing could catch that -- `stats_reports_the_expected_fields`
/// asks only whether each label appears, which stays true at any spacing -- so this
/// pins the column for every row, and the whole row in the spelling the docs quote.
#[test]
fn every_stats_row_begins_its_value_at_column_21() {
    const VALUE_COLUMN: usize = 20;
    let report = stats_report("conservative", COMPRESSIBLE_JSON);
    assert_eq!(report.lines().count(), 8, "the stats report lost a row");
    for line in report.lines() {
        assert!(
            line.len() > VALUE_COLUMN,
            "a row shorter than the label column: {line:?}"
        );
        let (label, value) = line.split_at(VALUE_COLUMN);
        assert!(
            label.trim_end().ends_with(':'),
            "the label column must hold the whole label: {line:?}"
        );
        assert!(
            label.ends_with(' ') && !value.starts_with(' '),
            "the label is padded and the value opens the next column: {line:?}"
        );
    }

    // The row the CLI README and two CHANGELOG entries quote, verbatim. The first
    // assertion catches a space lost from this quotation itself.
    let quoted = "encoder:            passthrough (id 0)";
    assert_eq!(
        quoted.find("passthrough"),
        Some(VALUE_COLUMN),
        "this quotation lost a space"
    );
    assert!(
        report.lines().any(|line| line == quoted),
        "the quoted row is not what the report prints: {report}"
    );
}

/// The `--profile` flag has to reach the engine, and the report has to name the
/// encoder that actually ran. Both were untested: every existing assertion only
/// checked that the label `encoder:` appeared, which stays true no matter which
/// encoder won or what it is called.
///
/// The same already-minified array is a clear table win (E5's grid, which also hoists
/// its constant `active` column) but nothing a minifier can improve, so the two
/// profiles land on visibly different encoders — which is exactly what makes the flag
/// observable.
#[test]
fn the_profile_flag_selects_the_encoder_the_report_names() {
    let conservative = stats_report("conservative", COMPRESSIBLE_JSON);
    assert!(
        conservative.contains("passthrough (id 0)"),
        "conservative may not use a table encoder: {conservative}"
    );

    let balanced = stats_report("balanced", COMPRESSIBLE_JSON);
    assert!(
        balanced.contains("e5-grid (id 5)"),
        "balanced must let the table encoders compete: {balanced}"
    );

    // `aggressive` adds only the value dictionary, which declines an input without
    // repeated long values, so on this input the two reports are identical. Where
    // they differ is pinned in `only_aggressive_folds_repeated_values`.
    let aggressive = stats_report("aggressive", COMPRESSIBLE_JSON);
    assert_eq!(
        aggressive, balanced,
        "the value dictionary must decline an input with no repeated long values"
    );
}

/// The one profile difference an output can show: on [`REFS_JSON`] `balanced` stays
/// on the grid and `aggressive` switches to the value dictionary, whose rendering
/// opens with its sentinel, its explanation and its legend -- and whose archive still
/// gives back the original bytes.
#[test]
fn only_aggressive_folds_repeated_values() {
    let balanced = stats_report("balanced", REFS_JSON);
    assert!(
        balanced.contains("encoder:            e5-grid (id 5)"),
        "balanced must not reach the value dictionary: {balanced}"
    );
    assert!(
        balanced.contains("est tokens after:   236\n"),
        "the grid estimate on REFS_JSON moved: {balanced}"
    );
    let aggressive = stats_report("aggressive", REFS_JSON);
    assert!(
        aggressive.contains("encoder:            e3-refs (id 3)"),
        "aggressive must fold the repeated ids: {aggressive}"
    );
    assert!(
        aggressive.contains("est tokens after:   136\n"),
        "the refs estimate on REFS_JSON moved: {aggressive}"
    );

    let archive = archive_path("refs_round_trip.tkfd");
    let archive_str = archive.to_str().expect("utf-8 archive path");
    let compressed = run_tokfold(
        &[
            "compress",
            "--profile",
            "aggressive",
            "--archive",
            archive_str,
        ],
        REFS_JSON,
    );
    assert!(
        compressed.status.success(),
        "compress failed: {}",
        String::from_utf8_lossy(&compressed.stderr)
    );
    let rendering = String::from_utf8(compressed.stdout).expect("rendering is utf-8");
    assert!(
        rendering.starts_with(
            "#tkfd1 refs\n#refs a value \"$N\" is a reference: replace it with entry N (from 0) of $= before reading the data\n$=[\"8a5055c9c61122780043563ef53438e3\",\"5137153cc611227c000bbd1bd8cd2005\"]\n"
        ),
        "the refs rendering lost its sentinel, explanation or legend: {rendering}"
    );
    assert!(
        rendering.contains("+1,\"$0\",\"$1\"\n"),
        "the first row must reference the legend: {rendering}"
    );

    let archive_bytes = fs::read(&archive).expect("read archive file");
    let expanded = run_tokfold(&["expand"], &archive_bytes);
    assert!(
        expanded.status.success(),
        "expand failed: {}",
        String::from_utf8_lossy(&expanded.stderr)
    );
    assert_eq!(
        expanded.stdout, REFS_JSON,
        "round trip did not reproduce the original bytes"
    );
}

/// The minifier's own name and id must reach the report. Without an input the
/// minifier wins on, `e1-minify` is a string no test ever observes.
#[test]
fn stats_names_the_minifier_when_it_wins() {
    let report = stats_report("conservative", WHITESPACE_JSON);
    assert!(
        report.contains("e1-minify (id 1)"),
        "the minifier must win on whitespace-heavy JSON: {report}"
    );
}

/// The tokenizer line carries the id recorded in every archive, so its name/id pairing
/// is a wire contract. The CLI has no flag that selects the estimator -- `--tokenizer`
/// only counts beside it -- so the heuristic default is the only pairing this row
/// can print end to end; the rest are pinned by the unit tests in `src/main.rs`.
#[test]
fn stats_names_the_default_tokenizer() {
    let report = stats_report("balanced", COMPRESSIBLE_JSON);
    assert!(
        report.contains("heuristic (id 0)"),
        "the default estimator is the heuristic one, id 0: {report}"
    );
}

/// `--tokenizer heuristic` is the default spelled out: it adds no rows, because the
/// report's own token rows are already the heuristic estimate.
#[test]
fn stats_tokenizer_heuristic_prints_the_plain_report() {
    for profile in ["conservative", "balanced"] {
        let out = run_tokfold(
            &["stats", "--profile", profile, "--tokenizer", "heuristic"],
            COMPRESSIBLE_JSON,
        );
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).expect("utf-8"),
            stats_report(profile, COMPRESSIBLE_JSON),
            "{profile}"
        );
    }
}

/// A build without the `tiktoken` feature -- the npm binaries among them -- has no
/// exact tokenizer. Asking for one must be refused, not answered with the heuristic
/// under another name: exit 2, nothing on stdout, and the refusal names the flag
/// value and the missing feature. It comes before the input is read, so an input
/// that does not exist is refused for the tokenizer, not reported as unreadable.
#[cfg(not(feature = "tiktoken"))]
#[test]
fn stats_refuses_an_exact_tokenizer_this_build_lacks() {
    for name in ["cl100k", "o200k"] {
        let refusal = format!(
            "tokfold: --tokenizer {name} needs a tokfold built with the `tiktoken` \
             feature; this build has only the heuristic estimate\n"
        );
        let piped = run_tokfold(&["stats", "--tokenizer", name], COMPRESSIBLE_JSON);
        let missing = run_tokfold_without_stdin(&[
            "stats",
            "--input",
            "/nonexistent/tokfold-q1-input.json",
            "--tokenizer",
            name,
        ]);
        for out in [piped, missing] {
            assert_eq!(out.status.code(), Some(2), "{name}: {out:?}");
            assert!(out.stdout.is_empty(), "{name}: stdout must stay empty");
            assert_eq!(String::from_utf8_lossy(&out.stderr), refusal);
        }
    }
}

/// With the `tiktoken` feature, `--tokenizer cl100k|o200k` appends four rows and
/// changes nothing above them: the first eight rows are the plain report byte for
/// byte, so the gate's estimate, the encoder it chose and therefore the archive are
/// untouched. `real tokens before` counts the input, `real tokens after` counts what
/// `compress` prints for the same profile -- checked against the core estimator, not
/// only against the pinned literals -- and on the passthrough path the rendering is
/// the input itself, so `after` equals `before` because it counts the same text.
/// Every row keeps column 21.
#[cfg(feature = "tiktoken")]
#[test]
fn stats_appends_exact_counts_without_changing_the_report() {
    use tokfold_core::{Cl100kEstimator, O200kEstimator, TokenEstimator};

    /// (spelling, counter, profile, before, after, ratio, tokenizer row)
    type Case<'a> = (
        &'a str,
        &'a dyn TokenEstimator,
        &'a str,
        usize,
        usize,
        &'a str,
        &'a str,
    );

    let cl100k = Cl100kEstimator::new().expect("cl100k loads");
    let o200k = O200kEstimator::new().expect("o200k loads");
    let input = std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8");
    let cases: [Case<'_>; 4] = [
        (
            "cl100k",
            &cl100k,
            "balanced",
            54,
            38,
            "0.7037",
            "cl100k-base (id 2)",
        ),
        (
            "cl100k",
            &cl100k,
            "conservative",
            54,
            54,
            "1.0000",
            "cl100k-base (id 2)",
        ),
        (
            "o200k",
            &o200k,
            "balanced",
            54,
            38,
            "0.7037",
            "o200k-base (id 3)",
        ),
        (
            "o200k",
            &o200k,
            "conservative",
            54,
            54,
            "1.0000",
            "o200k-base (id 3)",
        ),
    ];
    for (name, counter, profile, before, after, ratio, tokenizer) in cases {
        let out = run_tokfold(
            &["stats", "--profile", profile, "--tokenizer", name],
            COMPRESSIBLE_JSON,
        );
        assert!(out.status.success(), "{name} {profile}: {out:?}");
        let report = String::from_utf8(out.stdout).expect("utf-8");
        let plain = stats_report(profile, COMPRESSIBLE_JSON);
        let (head, tail) = report.split_at(plain.len());
        assert_eq!(
            head, plain,
            "{name} {profile}: the eight plain rows changed"
        );
        assert_eq!(
            tail,
            format!(
                "real tokens before: {before}\nreal tokens after:  {after}\n\
                 real token ratio:   {ratio}\nreal tokenizer:     {tokenizer}\n"
            ),
            "{name} {profile}"
        );
        assert_eq!(report.lines().count(), 12);

        assert_eq!(counter.estimate(input), before, "{name}: input count");
        let compressed = run_tokfold(&["compress", "--profile", profile], COMPRESSIBLE_JSON);
        assert!(compressed.status.success(), "{compressed:?}");
        let rendering = String::from_utf8(compressed.stdout).expect("utf-8");
        if plain.contains("passthrough (id 0)") {
            assert_eq!(
                rendering, input,
                "{name} {profile}: passthrough is the input"
            );
        }
        assert_eq!(
            counter.estimate(&rendering),
            after,
            "{name} {profile}: rendering"
        );
        for line in report.lines() {
            let (label, value) = line.split_at(20);
            assert!(
                label.trim_end().ends_with(':') && label.ends_with(' ') && !value.starts_with(' '),
                "{line:?}"
            );
        }
    }
}

/// The exact rows report; they do not vote. On this array the heuristic prices the
/// grid rendering as a win (35 -> 31 estimated tokens) while `cl100k` counts it as a
/// loss (30 -> 31), and the encoder stays the one the heuristic chose -- the gate's
/// estimator is unchanged, which is what makes a ratio above `1.0000` possible.
#[cfg(feature = "tiktoken")]
#[test]
fn stats_reports_an_exact_loss_the_heuristic_priced_as_a_win() {
    let input = SHORTER_BUT_DEARER.as_bytes();
    let out = run_tokfold(
        &["stats", "--profile", "balanced", "--tokenizer", "cl100k"],
        input,
    );
    assert!(out.status.success(), "{out:?}");
    let report = String::from_utf8(out.stdout).expect("utf-8");
    let fields = stats_fields(&report);
    let value = |label: &str| {
        fields
            .iter()
            .find(|(l, _)| l == label)
            .map_or_else(|| panic!("no {label} row: {report}"), |(_, v)| v.as_str())
    };
    assert_eq!(value("token ratio"), "0.8857");
    assert_eq!(value("encoder"), "e5-grid (id 5)");
    assert_eq!(value("real tokens before"), "30");
    assert_eq!(value("real tokens after"), "31");
    assert_eq!(value("real token ratio"), "1.0333");
}

/// `stats --json --tokenizer cl100k` is the MCP object followed by the four exact
/// counts, under the keys the help names, and the same numbers the text rows print for
/// the same pass (the exact-loss array above: 30 -> 31). Without an exact tokenizer the
/// line is the MCP object alone, pinned by the test below.
#[cfg(feature = "tiktoken")]
#[test]
fn stats_json_appends_the_exact_counts_after_the_mcp_object() {
    let input = SHORTER_BUT_DEARER.as_bytes();
    let out = run_tokfold(
        &[
            "stats",
            "--json",
            "--profile",
            "balanced",
            "--tokenizer",
            "cl100k",
        ],
        input,
    );
    assert!(out.status.success(), "{out:?}");
    let line = String::from_utf8(out.stdout).expect("utf-8");
    let plain = run_tokfold(&["stats", "--json", "--profile", "balanced"], input);
    assert!(plain.status.success(), "{plain:?}");
    let plain = String::from_utf8(plain.stdout).expect("utf-8");
    let object = plain.strip_suffix("}\n").expect("one object, one newline");
    assert_eq!(
        line,
        format!(
            "{object},\"realTokensBefore\":30,\"realTokensAfter\":31,\
             \"realTokenRatio\":1.0333333333333334,\"realTokenizerId\":2}}\n"
        )
    );
}

/// `stats --json` prints the MCP tools' `stats` object as one line. Every value is
/// pinned, for both the encoder that wins and the passthrough path, so a field that
/// moved, changed its name or lost its precision fails here. The numbers are the same
/// measurements the text report prints for the same input and profile (pinned against
/// it below), not a second computation.
#[test]
fn stats_json_prints_the_mcp_stats_object_as_one_line() {
    let run = |profile: &str| -> String {
        let out = run_tokfold(
            &["stats", "--json", "--profile", profile],
            COMPRESSIBLE_JSON,
        );
        assert!(
            out.status.success(),
            "stats --json --profile {profile} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("stats --json is utf-8")
    };

    assert_eq!(
        run("balanced"),
        "{\"bytesBefore\":153,\"bytesAfter\":81,\"estTokensBefore\":56,\
         \"estTokensAfter\":40,\"byteRatio\":0.5294117647058824,\
         \"tokenRatio\":0.7142857142857143,\"encoder\":\"grid\",\"encoderId\":5,\
         \"tokenizerId\":0,\"minSavingBps\":0,\"fidelity\":\"lossless\"}\n"
    );
    assert_eq!(
        run("conservative"),
        "{\"bytesBefore\":153,\"bytesAfter\":153,\"estTokensBefore\":56,\
         \"estTokensAfter\":56,\"byteRatio\":1.0,\"tokenRatio\":1.0,\
         \"encoder\":\"passthrough\",\"encoderId\":0,\"tokenizerId\":0,\
         \"minSavingBps\":0,\"fidelity\":\"lossless\"}\n"
    );

    // The same pass, in the text report: the counts agree with the JSON above.
    let text = stats_report("balanced", COMPRESSIBLE_JSON);
    for row in [
        "bytes before:       153",
        "bytes after:        81",
        "est tokens before:  56",
        "est tokens after:   40",
        "encoder:            e5-grid (id 5)",
    ] {
        assert!(
            text.lines().any(|line| line == row),
            "{row:?} not in {text}"
        );
    }
}

/// A rejected input is still a hard error under `--json`: exit `2`, the same stderr
/// line as the text report, and nothing on stdout -- not an object with an error in it.
#[test]
fn stats_json_rejects_invalid_json_with_exit_2_and_no_output() {
    let out = run_tokfold(&["stats", "--json"], b"not json");
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty(), "no report on error");
    assert!(
        String::from_utf8_lossy(&out.stderr).starts_with("tokfold: cannot compute stats: "),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Split a `stats` report into its `label -> value` pairs, in the order printed.
fn stats_fields(report: &str) -> Vec<(String, String)> {
    report
        .lines()
        .map(|line| {
            let (label, value) = line
                .split_once(':')
                .unwrap_or_else(|| panic!("every stats line is `label: value`, got {line:?}"));
            (label.trim().to_string(), value.trim().to_string())
        })
        .collect()
}

/// Every assertion this file made about `stats` looked at the two *name* lines. All six
/// numeric lines — both byte counts, both token counts, both ratios — were pinned by
/// nothing: mutation testing put a scrambled `format_stats` past the whole suite, so
/// the report could have printed the wrong field on every line, swapped `before` with
/// `after`, or dropped the ratios' precision without a single test noticing.
///
/// Each number is checked against something outside the report: `bytes before` against
/// the input, `bytes after` against what `compress` actually emits for the same input
/// and profile, and each ratio against the two counts printed above it.
#[test]
fn the_stats_numbers_are_the_measurements_they_claim_to_be() {
    let report = stats_report("balanced", COMPRESSIBLE_JSON);
    let fields = stats_fields(&report);
    let labels: Vec<&str> = fields.iter().map(|(l, _)| l.as_str()).collect();
    assert_eq!(
        labels,
        [
            "bytes before",
            "bytes after",
            "byte ratio",
            "est tokens before",
            "est tokens after",
            "token ratio",
            "encoder",
            "tokenizer",
        ],
        "the report's field order is part of its contract: {report}"
    );
    let value = |label: &str| -> String {
        fields
            .iter()
            .find(|(l, _)| l == label)
            .unwrap_or_else(|| panic!("no {label:?} line in {report}"))
            .1
            .clone()
    };
    let number = |label: &str| -> f64 {
        value(label)
            .parse()
            .unwrap_or_else(|e| panic!("{label:?} is not a number: {e}"))
    };

    let bytes_before = number("bytes before");
    let bytes_after = number("bytes after");
    let est_before = number("est tokens before");
    let est_after = number("est tokens after");

    #[allow(clippy::cast_precision_loss)]
    let input_len = COMPRESSIBLE_JSON.len() as f64;
    assert!(
        (bytes_before - input_len).abs() < f64::EPSILON,
        "`bytes before` must be the input's own length, {input_len}: {report}"
    );

    // The one measurement no report can check against itself: what the same pass
    // actually writes. `stats` and `compress` share `config_for`, so the byte count
    // one prints is the length of what the other emits.
    let rendered = run_tokfold(&["compress", "--profile", "balanced"], COMPRESSIBLE_JSON);
    assert!(rendered.status.success());
    #[allow(clippy::cast_precision_loss)]
    let rendered_len = rendered.stdout.len() as f64;
    assert!(
        (bytes_after - rendered_len).abs() < f64::EPSILON,
        "`bytes after` must be the length of the rendering compress emits, \
         {rendered_len}: {report}"
    );

    // Both ratios are `after / before` at four decimals, and the input was chosen so
    // both directions are a real win — a report that swapped the two counts, or paired
    // a ratio with the wrong one, would land somewhere else.
    assert!(
        (number("byte ratio") - bytes_after / bytes_before).abs() < 5e-5,
        "`byte ratio` must be `bytes after / bytes before`: {report}"
    );
    assert!(
        (number("token ratio") - est_after / est_before).abs() < 5e-5,
        "`token ratio` must be `est tokens after / est tokens before`: {report}"
    );
    assert!(
        bytes_after < bytes_before && est_after < est_before,
        "the grid encoder wins on this input in both bytes and tokens: {report}"
    );
    assert!(
        est_before > 0.0 && est_after > 0.0,
        "a non-empty document estimates to a non-zero token count: {report}"
    );
}

/// Every diagnostic used to go out through `eprintln!`, which *panics* when the write
/// fails. Stderr is routinely the stream a caller drops first, and Rust starts every
/// process with `SIGPIPE` ignored, so a stderr whose reader has gone comes back as an
/// error rather than a signal: a `compress` that had correctly passed its input through
/// then died with exit `101` and an "Uncaught panic" report, and a caller dispatching
/// on the exit code read a success as a crash.
///
/// Every command that writes a diagnostic is driven: `compress` passing a rejected
/// input through (exit `0`), `expand` refusing a document that is not an archive (exit
/// `3`, which must not become `101` either), `stats` refusing the same input (exit
/// `2`), and `mcp`, whose start-up notice is a stderr write that comes before the
/// server reads anything (exit `0` at end of input). `stats` was missing while the
/// sentence above already claimed every command, and it is the one that shares its
/// exit code with a failed write.
///
/// A clap usage error is driven too, because it is the one diagnostic tokfold does not
/// format itself: `--bogus` is answered by `usage_failure`, which drops a failed write
/// exactly as `warn` does, and must still exit `2` rather than lose the code.
///
/// The child's stderr is closed *before* its stdin is fed, so the pipe is already
/// broken by the time the input is read and the first diagnostic is written — without
/// that ordering the diagnostic could win the race into the pipe buffer and the test
/// would pass without exercising anything. `mcp` writes its notice without waiting for
/// input, so for it that race is not fully closed; it is the start-up write the
/// ordering cannot guarantee to break, and the case still pins the exit code.
#[test]
fn a_closed_stderr_does_not_cost_the_run_its_exit_code() {
    /// One command line, with the exit code and standard output it must still produce
    /// once its standard error is closed.
    struct Case {
        command: &'static str,
        args: &'static [&'static str],
        /// `None` is a command line that exits without reading standard input; feeding
        /// one would race the child's exit and fail on a broken pipe.
        input: Option<&'static [u8]>,
        code: i32,
        stdout: &'static [u8],
    }

    let cases = [
        Case {
            command: "compress",
            args: &["compress"],
            input: Some(b"not json"),
            code: 0,
            stdout: b"not json",
        },
        Case {
            command: "expand",
            args: &["expand"],
            input: Some(b"not an archive"),
            code: 3,
            stdout: b"",
        },
        Case {
            command: "stats",
            args: &["stats"],
            input: Some(b"not json"),
            code: 2,
            stdout: b"",
        },
        Case {
            command: "mcp",
            args: &["mcp"],
            input: Some(b""),
            code: 0,
            stdout: b"",
        },
        Case {
            command: "--bogus",
            args: &["--bogus"],
            input: None,
            code: 2,
            stdout: b"",
        },
    ];
    for Case {
        command,
        args,
        input,
        code,
        stdout,
    } in cases
    {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
            .args(args)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn tokfold");
        drop(child.stderr.take().expect("child stderr"));
        if let Some(input) = input {
            child
                .stdin
                .take()
                .expect("child stdin")
                .write_all(input)
                .expect("write child stdin");
        }

        let finished = finished_within_ten_seconds(&mut child);
        let out = child
            .wait_with_output()
            .expect("collect the child's output");
        assert!(
            finished,
            "{command}: the child hung with nobody reading its stderr"
        );
        assert_eq!(
            out.status.code(),
            Some(code),
            "{command}: an undeliverable diagnostic must not change the exit code; \
             exit 101 means a diagnostic panicked"
        );
        assert_eq!(
            out.stdout, stdout,
            "{command}: standard output must be what it is with stderr open"
        );
    }
}

/// Standard error is unbuffered, so a diagnostic written with `eprintln!` reached it as
/// one `write` per formatting fragment. A reader that takes each `write` as a record —
/// here a datagram socket, where every `write` is exactly one datagram — saw a
/// diagnostic with an argument arrive as several broken pieces. Each line must be one
/// `write`, so each datagram is exactly one complete line.
///
/// The name is a claim about every diagnostic, so both writers of standard error are
/// driven. tokfold formats its own through `warn`: a rejected `compress --archive`
/// over a stale archive writes three, two of them carrying arguments. clap renders the
/// other kind, and until `usage_failure` took the non-terminal path, clap's printer
/// sent one `write` per fragment — `--bogus` measured ten datagrams, `compress
/// --profile nope` fourteen, none of them a whole line. The clap case is pinned whole
/// rather than by record count, because a count says nothing about where the breaks
/// fell.
#[cfg(unix)]
#[test]
fn every_diagnostic_line_reaches_stderr_in_one_write() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixDatagram;

    fn stderr_records(args: &[&str]) -> (Option<i32>, Vec<String>) {
        let (ours, theirs) = UnixDatagram::pair().expect("datagram pair");
        let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(OwnedFd::from(theirs)))
            .output()
            .expect("run tokfold");

        ours.set_nonblocking(true).expect("non-blocking reads");
        let mut records = Vec::new();
        let mut buf = [0_u8; 4096];
        while let Ok(n) = ours.recv(&mut buf) {
            records
                .push(String::from_utf8_lossy(buf.get(..n).expect("received length")).into_owned());
        }
        (out.status.code(), records)
    }

    let dir = scratch_dir("one_write_per_line");
    let json = dir.join("in.json");
    let archive = dir.join("a.tkfd");
    seed_real_archive(&json, &archive);
    fs::write(&json, b"not json").expect("make the input one the engine rejects");

    let (code, records) = stderr_records(&[
        "compress",
        "--input",
        path_str(&json),
        "--archive",
        path_str(&archive),
    ]);
    assert_eq!(code, Some(0), "a rejected input is passed through");
    assert_eq!(
        records,
        [
            format!(
                "tokfold: removed {}: it opens with the tokfold archive magic\n",
                archive.display()
            ),
            "tokfold: passing input through uncompressed: \
             invalid JSON at byte 0: expected a JSON value\n"
                .to_owned(),
            "tokfold: no recovery archive written \
             (the input was passed through unchanged)\n"
                .to_owned(),
        ],
        "each diagnostic must arrive as exactly one write of one complete line"
    );

    let (code, records) = stderr_records(&["--bogus"]);
    assert_eq!(code, Some(2), "an unknown argument is a usage error");
    assert_eq!(
        records,
        ["error: unexpected argument '--bogus' found\n\n\
             Usage: tokfold <COMMAND>\n\n\
             For more information, try '--help'.\n"
            .to_owned(),],
        "a clap usage error must arrive as one write, not one per rendered fragment"
    );
}

/// `write_stdout` swallows exactly two errors — `BrokenPipe` and `ConnectionReset`,
/// both a reader that has gone — and must report every other write failure. Only the
/// swallowing half was tested, so widening the guard to accept *any* stdout failure was invisible.
///
/// Hand the child an unbound datagram socket as its standard output: writing to it
/// fails with "destination address required", which is emphatically not a broken pipe,
/// so the failure has to surface as exit 2.
#[cfg(unix)]
#[test]
fn a_stdout_failure_that_is_not_a_broken_pipe_exits_2() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixDatagram;

    let sink = UnixDatagram::unbound().expect("unbound datagram socket");

    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .arg("compress")
        .stdin(Stdio::piped())
        .stdout(Stdio::from(OwnedFd::from(sink)))
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokfold");
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(b"this is not json at all")
        .expect("write child stdin");
    let out = child.wait_with_output().expect("wait for tokfold");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "a stdout failure that is not a broken pipe must exit 2, stderr: {stderr}"
    );
    assert!(
        stderr.contains("writing to standard output"),
        "the write failure must be explained on stderr: {stderr}"
    );
}

/// `cmd_compress` documents that the recovery archive is persisted *before* the
/// rendering reaches stdout, "so a caller never sees output without its recovery
/// blob". Nothing tested that ordering, and it is exactly the kind of contract a
/// harmless-looking refactor reverses.
///
/// Point `--archive` at a path inside a directory that does not exist: the write
/// must fail, and stdout must then be completely empty.
#[test]
fn a_failed_archive_write_suppresses_the_rendering() {
    let unwritable = archive_path("no_such_directory").join("archive.tkfd");
    let unwritable_str = unwritable.to_str().expect("utf-8 archive path");
    assert!(
        !unwritable.parent().expect("parent").exists(),
        "test precondition: the archive's parent directory must not exist"
    );

    let out = run_tokfold(
        &["compress", "--archive", unwritable_str],
        COMPRESSIBLE_JSON,
    );
    assert_eq!(
        out.status.code(),
        Some(2),
        "a failed archive write is an I/O failure, exit 2: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stdout.is_empty(),
        "rendering was emitted despite the archive write failing: {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
}

// ---------------------------------------------------------------------------
// The archive path: it is destructive, so it may not be the input, and it may not
// outlive the pass that wrote it.
// ---------------------------------------------------------------------------

/// The regression test for the worst bug this binary could produce.
///
/// `compress` treats an input the engine rejects as a passthrough and still exits
/// `0`. It used to leave the archive of an *earlier*, successful run untouched at
/// `--archive`, and that archive still verified its own checksum. A pipeline that
/// re-ran `compress` and then `expand` therefore saw two clean exits and got back a
/// *different* document, with nothing anywhere signalling that it was stale.
///
/// This drives that exact sequence end to end: succeed, then fail onto the same
/// archive path, then try to expand it.
#[test]
fn a_rejected_compress_deletes_the_archive_an_earlier_run_left_behind() {
    let dir = scratch_dir("stale_archive");
    let archive = dir.join("recovery.tkfd");
    let good = dir.join("good.json");
    let bad = dir.join("bad.txt");
    fs::write(&good, COMPRESSIBLE_JSON).expect("write the compressible input");
    fs::write(&bad, b"this is not json at all").expect("write the rejected input");

    let first = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&good),
        "--archive",
        path_str(&archive),
    ]);
    assert!(
        first.status.success(),
        "the first compress failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(
        archive.is_file(),
        "test precondition: run one must leave a recovery archive behind"
    );
    assert_eq!(
        fs::read(&archive)
            .expect("read the archive run one wrote")
            .get(..4),
        Some(&b"TKFD"[..]),
        "test precondition: the file the reject path must delete is a real archive"
    );

    let second = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&bad),
        "--archive",
        path_str(&archive),
    ]);
    assert!(
        second.status.success(),
        "a rejected input is still a clean passthrough: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(
        second.stdout, b"this is not json at all",
        "the rejected bytes must pass through unmodified"
    );
    assert!(
        !archive.exists(),
        "the previous run's archive survived a rejected pass — `expand` would now \
         reconstruct a document that has nothing to do with what compress emitted"
    );

    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(
        stderr.contains("it opens with the tokfold archive magic"),
        "deleting the user's file has to be said out loud: {stderr}"
    );

    // The end of the pipeline the bug actually corrupted: expanding what is left must
    // fail loudly rather than hand back run one's document.
    let expanded = run_tokfold_without_stdin(&["expand", "--input", path_str(&archive)]);
    assert_eq!(
        expanded.status.code(),
        Some(2),
        // Not 3: an archive that is not there is a bad input, not a corrupt one, and
        // "any non-zero code" would accept a panic or a signal death as the fix.
        "a missing archive is an I/O failure on the input, stderr: {}",
        String::from_utf8_lossy(&expanded.stderr)
    );
    assert!(
        expanded.stdout.is_empty(),
        "expand emitted bytes for an archive that no longer exists: {:?}",
        String::from_utf8_lossy(&expanded.stdout)
    );
}

/// A missing archive is the normal first-run case, and it must stay silent. Treating
/// `NotFound` as a failure would turn every ordinary passthrough into exit `2`.
#[test]
fn a_rejected_compress_without_a_previous_archive_is_still_a_clean_passthrough() {
    let dir = scratch_dir("no_stale_archive");
    let archive = dir.join("recovery.tkfd");

    let out = run_tokfold(&["compress", "--archive", path_str(&archive)], b"not json");
    assert!(
        out.status.success(),
        "a first-run passthrough must exit 0: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"not json");
    assert!(
        !archive.exists(),
        "a rejected pass must not create an archive"
    );

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("it opens with the tokfold archive magic"),
        "nothing was there to remove, so nothing may be claimed: {stderr}"
    );
    let expected = format!(
        "tokfold: no recovery archive written at {} (the input was passed through \
         unchanged)",
        archive.display()
    );
    assert!(
        stderr.contains(&expected),
        "the caller still has to be told there is no archive, and where: {stderr}"
    );
}

/// The mirror of `a_failed_archive_write_suppresses_the_rendering`, for the reject
/// path. There the archive I/O is a read and possibly a removal, and it is fatal for
/// the same reason: emitting bytes that a surviving archive contradicts is precisely
/// the corruption the clearing exists to prevent.
///
/// A directory at the archive path is one the clearing cannot resolve either way —
/// on Unix it opens and then fails the read, on Windows it fails the open — so the
/// run can neither prove the path is harmless nor make it so.
#[test]
fn a_stale_archive_that_cannot_be_removed_suppresses_the_passthrough() {
    let dir = scratch_dir("unremovable_archive");
    let archive = dir.join("recovery.tkfd");
    fs::create_dir(&archive).expect("create the directory standing in for an archive");

    let out = run_tokfold(&["compress", "--archive", path_str(&archive)], b"not json");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "an archive that cannot be cleared is an I/O failure, stderr: {stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "the passthrough was emitted while a contradicting archive was still on disk"
    );
    assert!(
        (stderr.contains("inspecting the archive path")
            || stderr.contains("removing stale archive"))
            && stderr.contains(path_str(&archive)),
        "the failure must name the path it could not clear: {stderr}"
    );
}

/// The deletion is keyed to the archive magic, and a file without it is out of reach.
///
/// `--archive` names a path the user typed, and a typo is all it takes to aim it at
/// a file that has nothing to do with tokfold. Only a file carrying the archive
/// magic can be expanded back into a stale document, so the magic is what the reject
/// path checks before it removes anything: `compress --archive notes.md` on a
/// rejected input has to hand `notes.md` back byte for byte. The magic is a
/// necessary condition for the hazard, not a sufficient one -- four bytes of `TKFD`
/// are enough to be deleted and nowhere near enough to be expanded -- so the promise
/// pinned here holds only for a file that does not open with the magic;
/// `only_the_archive_magic_marks_a_file_the_reject_path_may_delete` pins the other
/// direction. Nothing stale survives the restraint, because `expand` fails closed on
/// anything that is not an archive.
#[test]
fn a_non_tokfold_file_at_the_archive_path_is_left_untouched() {
    let dir = scratch_dir("foreign_archive_path");
    let notes = dir.join("notes.md");
    let contents: &[u8] = b"# my notes\n\nnothing in here is a tokfold archive.\n";
    fs::write(&notes, contents).expect("write the bystanding file");

    let out = run_tokfold(&["compress", "--archive", path_str(&notes)], b"not json");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "a rejected input is still a clean passthrough: {stderr}"
    );
    assert_eq!(
        out.stdout, b"not json",
        "the rejected bytes must pass through unmodified"
    );
    assert_eq!(
        fs::read(&notes).expect("re-read the bystanding file"),
        contents,
        "compress destroyed a file that was never one of its archives"
    );
    assert!(
        stderr.contains(&format!(
            "left {} untouched: it is not a tokfold archive",
            path_str(&notes)
        )),
        "declining to touch the path has to be said out loud: {stderr}"
    );
    assert!(
        !stderr.contains("it opens with the tokfold archive magic"),
        "nothing was removed, so nothing may be claimed: {stderr}"
    );
}

/// The magic alone decides, and it decides in both directions.
///
/// Four bytes are all it takes for `expand` to *enter* the archive path rather than
/// bail with "not a recognized payload" — reading one back to the end takes at least
/// 43 bytes and a matching digest, 43 being a floor rather than a size because the
/// ULEB128 length field gains a byte for every 7 bits the original grows — so a
/// truncated or corrupt archive is still an archive and
/// still has to go. Waiting for a file that decodes would let the stale-document
/// hazard back in through every damaged one. The near misses pin the other edge:
/// three bytes cannot carry the magic at all, and a file that merely opens with
/// similar letters belongs to somebody else.
#[test]
fn only_the_archive_magic_marks_a_file_the_reject_path_may_delete() {
    let dir = scratch_dir("archive_magic_only");

    let truncated = dir.join("truncated.tkfd");
    fs::write(&truncated, b"TKFD and then nothing that decodes").expect("write the stub archive");
    let out = run_tokfold(
        &["compress", "--archive", path_str(&truncated)],
        b"not json",
    );
    assert!(
        out.status.success(),
        "a rejected input is still a clean passthrough: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !truncated.exists(),
        "a damaged archive is still an archive — it must not outlive the run that \
         invalidated it just because it would fail to decode"
    );

    for (name, bytes) in [
        ("three_bytes", &b"TKF"[..]),
        ("no_bytes", &b""[..]),
        ("near_miss", &b"TKFE, close but not the magic"[..]),
    ] {
        let path = dir.join(name);
        fs::write(&path, bytes).expect("write the bystanding file");
        let out = run_tokfold(&["compress", "--archive", path_str(&path)], b"not json");
        assert!(
            out.status.success(),
            "{name}: a rejected input is still a clean passthrough: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            fs::read(&path).expect("re-read the bystanding file"),
            bytes,
            "{name} was destroyed by a run that had no claim on it"
        );
        // A file shorter than the magic is foreign, not absent: the caller is told
        // it was left alone, never that the slot was empty.
        let stderr = String::from_utf8_lossy(&out.stderr);
        let left = format!(
            "tokfold: left {} untouched: it is not a tokfold archive",
            path.display()
        );
        assert!(
            stderr.contains(&left) && !stderr.contains(" written at "),
            "{name} was not reported as a foreign file: {stderr}"
        );
    }
}

/// A standard output that is open but not writable is a write failure, on both
/// `compress` outcomes and on `expand`.
///
/// `io::stdout()` treats `EBADF` as success, so before the binary wrote through a
/// duplicate of descriptor 1 each of these exited `0` with the payload gone, and the
/// rejected pass said on stderr that it had passed the input through. A descriptor
/// opened read-only is the portable way to get `EBADF` from a write; a *closed* one is
/// not, because the runtime reopens it on `/dev/null` before `main` runs.
#[cfg(unix)]
#[test]
fn a_standard_output_that_cannot_be_written_fails_the_command() {
    let dir = scratch_dir("read_only_stdout");
    let sink = dir.join("sink");
    fs::write(&sink, b"").expect("write the read-only sink");
    let valid = dir.join("valid.json");
    fs::write(&valid, br#"{ "a" : 1 }"#).expect("write the valid input");
    let invalid = dir.join("invalid.txt");
    fs::write(&invalid, b"not json").expect("write the invalid input");
    let archive = dir.join("recovery.tkfd");

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_tokfold"))
            .args(args)
            .stdin(Stdio::null())
            .stdout(fs::File::open(&sink).expect("open the sink read-only"))
            .stderr(Stdio::piped())
            .output()
            .expect("run tokfold")
    };

    let out = run(&["compress", "-i", path_str(&invalid)]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "rejected pass, stderr: {stderr}"
    );
    assert!(
        stderr.contains("writing to standard output")
            && stderr.contains("and passing it through failed")
            && !stderr.contains("passing input through"),
        "a passthrough that never happened was announced: {stderr}"
    );

    // With `--archive` the rejected pass has a second line that claims the input
    // reached stdout; it must not be printed either.
    let rejected_archive = dir.join("rejected.tkfd");
    let out = run(&[
        "compress",
        "-i",
        path_str(&invalid),
        "--archive",
        path_str(&rejected_archive),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "rejected pass with an archive, stderr: {stderr}"
    );
    assert!(
        stderr.contains("and passing it through failed")
            && !stderr.contains("no recovery archive written")
            && !stderr.contains("passing input through"),
        "an announcement that says the input was passed through was printed: {stderr}"
    );
    assert!(
        !rejected_archive.exists(),
        "a rejected pass created an archive"
    );

    let out = run(&[
        "compress",
        "-i",
        path_str(&valid),
        "--archive",
        path_str(&archive),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "successful pass, stderr: {stderr}"
    );
    assert!(stderr.contains("writing to standard output"), "{stderr}");

    let out = run(&["expand", "-i", path_str(&archive)]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "expand, stderr: {stderr}");
    assert!(stderr.contains("writing to standard output"), "{stderr}");

    let out = run(&["stats", "-i", path_str(&valid)]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stats, stderr: {stderr}");
    assert!(stderr.contains("writing to standard output"), "{stderr}");
}

/// The one exception the README states for a standard output that cannot be written:
/// a `compress` or `expand` whose payload is zero bytes writes nothing, so no write can
/// fail, and it exits `0`. Both halves are reached here — a rejected pass over an
/// empty input, whose passthrough is empty, and an `expand` of an archive whose
/// original is empty. The compressor never emits that archive (it rejects an empty
/// input, so every archive it writes holds at least one byte), so it is built by
/// hand from the layout in `tokfold-core/src/format.rs`: magic, version `1`, encoder
/// `0`, tokenizer and flags `0`, a `ULEB128` length of `0`, and the SHA-256 of the
/// empty original.
#[cfg(unix)]
#[test]
fn a_zero_byte_payload_exits_0_on_a_standard_output_that_cannot_be_written() {
    let dir = scratch_dir("read_only_stdout_empty_payload");
    let sink = dir.join("sink");
    fs::write(&sink, b"").expect("write the read-only sink");
    let empty = dir.join("empty");
    fs::write(&empty, b"").expect("write the empty input");
    let archive = dir.join("empty.tkfd");
    let mut bytes = b"TKFD".to_vec();
    bytes.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0]);
    bytes.extend_from_slice(&[
        0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f, 0xb9,
        0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b, 0x78, 0x52,
        0xb8, 0x55,
    ]);
    assert_eq!(bytes.len(), 43, "the smallest header there is");
    fs::write(&archive, &bytes).expect("write the hand-built archive");

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_tokfold"))
            .args(args)
            .stdin(Stdio::null())
            .stdout(fs::File::open(&sink).expect("open the sink read-only"))
            .stderr(Stdio::piped())
            .output()
            .expect("run tokfold")
    };

    let out = run(&["compress", "-i", path_str(&empty)]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "empty compress, stderr: {stderr}"
    );
    assert!(
        stderr.contains("passing input through uncompressed")
            && !stderr.contains("writing to standard output"),
        "{stderr}"
    );

    let out = run(&["expand", "-i", path_str(&archive)]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "empty expand, stderr: {stderr}");
    assert_eq!(stderr, "", "an empty original expands silently");
    assert_eq!(fs::read(&sink).expect("reread the sink"), b"");
}

/// `--help` and `--version` reach standard output through the same guard, and so does
/// `mcp`: before, clap printed through `io::stdout()` and exited `0` with nothing
/// written, and the transport dropped every reply and exited `0` as well.
#[cfg(unix)]
#[test]
fn help_version_and_mcp_fail_on_a_standard_output_that_cannot_be_written() {
    let dir = scratch_dir("read_only_stdout_text");
    let sink = dir.join("sink");
    fs::write(&sink, b"").expect("write the read-only sink");
    for args in [&["--help"][..], &["--version"], &["compress", "--help"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
            .args(args)
            .stdin(Stdio::null())
            .stdout(fs::File::open(&sink).expect("open the sink read-only"))
            .stderr(Stdio::piped())
            .output()
            .expect("run tokfold");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}, stderr: {stderr}");
        assert!(stderr.contains("writing to standard output"), "{stderr}");
    }

    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(fs::File::open(&sink).expect("open the sink read-only"))
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokfold mcp");
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n")
        .expect("write child stdin");
    assert!(
        finished_within_ten_seconds(&mut child),
        "mcp hung on a read-only stdout"
    );
    let out = child.wait_with_output().expect("wait for tokfold mcp");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "mcp, stderr: {stderr}");
    assert!(stderr.contains("the stdio transport failed"), "{stderr}");
}

/// A standard input that is open but not readable is a read failure for every
/// subcommand, not an empty document.
///
/// `io::stdin()` treats `EBADF` as end of input, so in 0.0.1 `compress --archive` read
/// nothing, passed nothing through and exited `0`; `expand` reported a bad magic and
/// exited `3`; `stats` called the empty input invalid JSON; and `mcp` ended its session
/// at once with `0`. A descriptor opened write-only is the portable way to get `EBADF`
/// from a read.
///
/// Both binaries leave an earlier run's archive at the `--archive` path, for different
/// reasons, and the last assertion here pins that: 0.0.1 had read an empty input and
/// declined to compress it ("no recovery archive written (compression did not run)"),
/// and this binary never reaches the clearing step, because the read failure is raised
/// before compression runs. The clearing is on the path where compression ran and the
/// input was rejected, not on an I/O failure reading the input.
#[cfg(unix)]
#[test]
fn a_standard_input_that_cannot_be_read_fails_the_command() {
    let dir = scratch_dir("write_only_stdin");
    let source = dir.join("source");
    fs::write(&source, b"").expect("write the write-only source");
    let archive = dir.join("recovery.tkfd");
    let input = dir.join("input.json");
    seed_real_archive(&input, &archive);
    let seeded = fs::read(&archive).expect("read the seeded archive");

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_tokfold"))
            .args(args)
            .stdin(
                fs::OpenOptions::new()
                    .append(true)
                    .open(&source)
                    .expect("open the source write-only"),
            )
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("run tokfold")
    };

    for args in [
        &["compress", "--archive", path_str(&archive)][..],
        &["expand"],
        &["stats"],
        &["mcp"],
    ] {
        let out = run(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}, stderr: {stderr}");
        assert!(out.stdout.is_empty(), "{args:?} wrote to stdout");
        assert!(
            stderr.contains("Bad file descriptor") || stderr.contains("os error 9"),
            "{args:?} must report the read failure: {stderr}"
        );
    }
    assert_eq!(
        fs::read(&archive).expect("the archive survives"),
        seeded,
        "an unreadable stdin cost the caller a valid archive"
    );
}

/// `NotFound` is the one `File::open` failure the reject path is allowed to swallow,
/// and it swallows it into the quietest outcome the binary has: "no archive here",
/// the passthrough on stdout, exit `0`. Widening that guard to accept *any* open
/// failure reinstates the stale-archive hazard in its worst form — an archive that is
/// still sitting there, still verifying its own checksum, reported as absent because
/// it could not be opened to find out.
///
/// Two Unix failures pin the guard from opposite sides. A symlink that points at
/// itself fails with `ELOOP`, which no privilege level talks its way past, so that half
/// always runs. (A regular file standing where a directory component has to be is no
/// longer such a failure: `ENOTDIR` on the path as typed says no file is there, the
/// way the successful write finds it, and is an empty slot.) An archive whose mode bits deny the process fails
/// with `EACCES`, which is the hazard itself rather than a stand-in for it — but a
/// process running as root opens it anyway, so a canary establishes that the mode
/// bits bite before that half is relied on. Windows reports the first case as
/// `NotFound`, which is why this is `cfg(unix)`.
#[cfg(unix)]
#[test]
fn an_archive_path_that_cannot_be_opened_is_not_treated_as_an_absent_archive() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = scratch_dir("unopenable_archive");

    // (a) ELOOP — a symlink that resolves to itself.
    let behind = dir.join("loop.tkfd");
    std::os::unix::fs::symlink(&behind, &behind).expect("create the self-referencing link");

    let out = run_tokfold(&["compress", "--archive", path_str(&behind)], b"not json");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "an archive path that cannot be inspected is an I/O failure, stderr: {stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "the passthrough was emitted without establishing what sits at --archive"
    );
    assert!(
        stderr.contains("inspecting the archive path") && stderr.contains(path_str(&behind)),
        "the failure must name the path it could not inspect: {stderr}"
    );
    assert!(
        !stderr.contains("no recovery archive written"),
        "a path that could not be opened was reported as an empty one: {stderr}"
    );
    assert!(
        !stderr.contains("passing input through"),
        "a run that emitted nothing announced a passthrough: {stderr}"
    );
    assert!(
        stderr.contains("the input was rejected (invalid JSON at byte 0")
            && stderr.contains("and not passed through"),
        "the failure must still say why the input was rejected: {stderr}"
    );

    // (b) EACCES on a genuine archive. Root ignores the mode bits, so prove they bite
    //     here before asserting on them.
    let canary = dir.join("canary");
    fs::write(&canary, b"canary").expect("write the permission canary");
    fs::set_permissions(&canary, fs::Permissions::from_mode(0o000))
        .expect("drop the canary's permissions");
    if fs::read(&canary).is_ok() {
        return; // running with privileges that ignore the mode bits
    }

    let good = dir.join("good.json");
    let archive = dir.join("real.tkfd");
    fs::write(&good, COMPRESSIBLE_JSON).expect("write the compressible input");
    let first = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&good),
        "--archive",
        path_str(&archive),
    ]);
    assert!(
        first.status.success() && archive.is_file(),
        "test precondition: run one must leave a recovery archive behind: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    fs::set_permissions(&archive, fs::Permissions::from_mode(0o000))
        .expect("drop the archive's permissions");

    let out = run_tokfold(&["compress", "--archive", path_str(&archive)], b"not json");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "an archive that cannot be opened is an I/O failure, stderr: {stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "the passthrough was emitted while an archive that contradicts it survived"
    );
    assert!(
        stderr.contains("inspecting the archive path")
            && stderr.contains(path_str(&archive))
            && stderr.contains("and not passed through"),
        "the failure must name the archive it could not open: {stderr}"
    );
    assert!(
        archive.is_file(),
        "an archive that could not even be opened must not be reported as removed"
    );
}

/// An inspection error names the file the failing step was handed, not only the path
/// the caller typed.
///
/// `inspect_archive_slot` resolves the archive path before it reads anything, so that
/// the file it inspects is the file a rejected pass would remove, and three of its
/// steps are therefore handed the resolved target rather than the typed path: the
/// `stat` that follows the resolution, the open, and the read of the magic. Every one
/// of those errors named the typed path alone until this was measured, which describes
/// the wrong file as soon as the two spellings differ -- a symlink aimed at a mode-`000`
/// file reported "Permission denied" for a link whose own mode is `lrwxr-xr-x`, and one
/// aimed at a directory reported "Is a directory" for a path that is a symlink.
///
/// Two of the three are driven here, the open and the read. The `stat` between them is
/// reachable only by a race against the resolution that precedes it -- a parent losing
/// its search permission in the window between the two calls -- so this test makes no
/// claim about that one.
///
/// The coverage next door could not see any of it.
/// `an_archive_path_that_cannot_be_opened_is_not_treated_as_an_absent_archive` reaches
/// `ELOOP`, where the resolution itself fails and there is no target to name, and
/// `EACCES` on a file named directly, where the two spellings are one string. Neither
/// input resolves anywhere else, and a test is a claim only about the cases its inputs
/// reach.
///
/// Both spellings are asserted on. The typed one is what the caller wrote and the only
/// string they can find in their own command line; the resolved one is the file whose
/// mode and type the message is describing. The resolved spelling is taken from
/// `canonicalize` rather than assumed to equal the path built here, so the test states
/// what the code states and does not depend on the fixture root being free of symlinks.
/// Root ignores the mode bits, so the `EACCES` half is skipped behind a canary, as its
/// neighbours are; the directory half needs no privilege and runs either way.
#[test]
#[cfg(unix)]
fn an_inspection_error_names_the_resolved_file_and_not_only_the_typed_path() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = scratch_dir("inspection_error_names");

    // (a) EISDIR through a link. The resolution lands on a directory, the open succeeds
    //     on one and the read fails, so the step that failed was handed the directory.
    let adir = dir.join("a_directory");
    fs::create_dir(&adir).expect("create the directory behind the link");
    let to_dir = dir.join("link_to_dir");
    std::os::unix::fs::symlink(&adir, &to_dir).expect("link the archive path at it");
    let resolved_dir = fs::canonicalize(&adir).expect("resolve the directory");

    let out = run_tokfold(&["compress", "--archive", path_str(&to_dir)], b"not json");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "an archive path that cannot be inspected must fail the pass: {stderr}"
    );
    assert!(
        stderr.contains("Is a directory") && stderr.contains(path_str(&resolved_dir)),
        "the directory the link resolves to is what the read was given, so the error \
         must name it: {stderr}"
    );
    assert!(
        stderr.contains(path_str(&to_dir)),
        "the path the caller typed must still be named: {stderr}"
    );

    // (b) EACCES through a link. Root ignores the mode bits, so prove they bite first.
    let canary = dir.join("canary");
    fs::write(&canary, b"canary").expect("write the permission canary");
    fs::set_permissions(&canary, fs::Permissions::from_mode(0o000))
        .expect("drop the canary's permissions");
    if fs::read(&canary).is_ok() {
        return; // running with privileges that ignore the mode bits
    }

    let unreadable = dir.join("unreadable.tkfd");
    fs::write(&unreadable, b"TKFD and a little more").expect("write the unreadable file");
    let resolved_file = fs::canonicalize(&unreadable).expect("resolve the file");
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000))
        .expect("drop the file's permissions");
    let to_file = dir.join("link_to_file");
    std::os::unix::fs::symlink(&unreadable, &to_file).expect("link the archive path at it");

    let out = run_tokfold(&["compress", "--archive", path_str(&to_file)], b"not json");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "an archive that cannot be opened must fail the pass: {stderr}"
    );
    assert!(
        stderr.contains("Permission denied") && stderr.contains(path_str(&resolved_file)),
        "the file the link resolves to is what the open was given, so the error must \
         name it: {stderr}"
    );
    assert!(
        stderr.contains(path_str(&to_file)),
        "the path the caller typed must still be named: {stderr}"
    );
}

/// The rejected pass is **not** contained by the successful one, and this pins the
/// first of the two ways it escapes.
///
/// The claim these tests exist to refute was once in the source: deleting a
/// magic-bearing file is safe because "a successful pass truncates that path anyway".
/// It is false, because the two paths do not use the same system calls. Success `open`s
/// the file for writing before it replaces it (`fs::write` in 0.0.1), and
/// therefore needs write permission on *the file*; the reject path is
/// `fs::remove_file`, which needs write permission on *the directory* and does not care
/// about the file's own mode. So a read-only archive in a writable directory survives
/// every successful pass — loudly, at exit `2` — and is deleted by the first rejected
/// one, at exit `0`.
///
/// Nothing in this file asserted that split before: the closest tests vary the
/// archive's *bytes* or its *parent*, never its mode against the two outcomes. Both
/// halves therefore have to run in one test, on one file, or the asymmetry is not what
/// is being measured. Root ignores the mode bits, so a canary establishes that they
/// bite before either half is believed.
#[cfg(unix)]
#[test]
fn a_read_only_archive_survives_a_successful_pass_and_is_deleted_by_a_rejected_one() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = scratch_dir("archive_mode_asymmetry");

    let canary = dir.join("canary");
    fs::write(&canary, b"canary").expect("write the permission canary");
    fs::set_permissions(&canary, fs::Permissions::from_mode(0o444))
        .expect("make the canary read-only");
    if fs::write(&canary, b"overwritten").is_ok() {
        return; // running with privileges that ignore the mode bits
    }

    let input = dir.join("good.json");
    let archive = dir.join("read_only.tkfd");
    seed_real_archive(&input, &archive);
    let seeded = fs::read(&archive).expect("read the seeded archive");
    fs::set_permissions(&archive, fs::Permissions::from_mode(0o444))
        .expect("make the archive read-only");

    // (a) The winning path cannot touch it, and says so.
    let out = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&input),
        "--archive",
        path_str(&archive),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "a successful compression that cannot write its archive is an I/O failure, \
         stderr: {stderr}"
    );
    assert!(
        stderr.contains("writing archive to") && stderr.contains(path_str(&archive)),
        "the failure must name the archive it could not write: {stderr}"
    );
    assert_eq!(
        fs::read(&archive).expect("re-read the archive after the successful pass"),
        seeded,
        "the successful pass must have left the read-only archive byte-for-byte intact"
    );

    // (b) The rejected path deletes the very same file, at exit 0.
    let out = run_tokfold(&["compress", "--archive", path_str(&archive)], b"not json");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "a rejected input is still a clean passthrough: {stderr}"
    );
    assert!(
        !archive.exists(),
        "the asymmetry this test pins has been closed, or has moved: a read-only \
         archive that a successful pass could not replace was also spared by the \
         rejected one. If that is deliberate, the permissions asymmetry described \
         on `clear_stale_archive` and in the crate README is now wrong"
    );
    assert!(
        stderr.contains("it opens with the tokfold archive magic"),
        "a deletion this wide must at least be announced: {stderr}"
    );
}

/// The two paths used not to agree on which file a spelling names.
///
/// Success `stat`s the path exactly as typed, and a trailing separator after a file is
/// an `ENOTDIR` there. The reject path used to resolve it with `fs::canonicalize` first,
/// and a `realpath` that normalises the separator away handed the removal the file
/// behind it: `--archive a.tkfd/` was refused by a successful pass and deleted by a
/// rejected one. It now asks the typed path the way success does, so both leave it.
#[cfg(unix)]
#[test]
fn a_trailing_separator_after_the_archive_is_left_alone_by_both_paths() {
    let dir = scratch_dir("archive_spelling_asymmetry");

    let input = dir.join("good.json");
    let archive = dir.join("slot.tkfd");
    seed_real_archive(&input, &archive);
    let seeded = fs::read(&archive).expect("read the seeded archive");

    let mut spelled = archive.clone().into_os_string();
    spelled.push("/");
    let spelled = PathBuf::from(spelled);

    // (a) The winning path refuses the spelling outright.
    let out = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&input),
        "--archive",
        path_str(&spelled),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "a spelling the winning path cannot stat is an I/O failure, stderr: {stderr}"
    );
    assert_eq!(
        fs::read(&archive).expect("re-read the archive after the successful pass"),
        seeded,
        "the successful pass must have left the archive it refused to name intact"
    );

    // (b) The rejected path finds no archive at that spelling either.
    let out = run_tokfold(&["compress", "--archive", path_str(&spelled)], b"not json");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "a rejected input is still a clean passthrough: {stderr}"
    );
    assert_eq!(
        fs::read(&archive).expect("the rejected pass must not have deleted the archive"),
        seeded,
        "a spelling the successful pass cannot reach must not be deleted: {stderr}"
    );
    assert!(
        !stderr.contains("it opens with the tokfold archive magic"),
        "nothing was removed, so nothing may be announced as removed: {stderr}"
    );
}

/// The deletion the trailing separator reached was not only an archive's: every
/// same-file guard asks `stat`, which refuses `x/`, so none of them saw that
/// `--archive x/` named the input, and a rejected pass — an archive is not JSON —
/// resolved the spelling to `x` and deleted it at exit `0`. `0.0.1` never deleted
/// anything. Each way the input can arrive is driven: `--input`, `<` and, with the
/// input elsewhere, `>>` onto the file named.
#[cfg(unix)]
#[test]
fn an_input_named_as_its_own_archive_with_a_trailing_separator_is_not_deleted() {
    let dir = scratch_dir("trailing_separator_input");
    let json = dir.join("good.json");
    let x = dir.join("x");
    seed_real_archive(&json, &x);
    let seeded = fs::read(&x).expect("read the seeded archive");
    let not_json = dir.join("n.txt");
    fs::write(&not_json, b"not json").expect("write the rejected input");
    let spelled = format!("{}/", x.display());

    let input_args = [
        "compress",
        "--input",
        path_str(&x),
        "--archive",
        spelled.as_str(),
    ];
    let stdin_args = ["compress", "--archive", spelled.as_str()];
    let append_args = [
        "compress",
        "--input",
        path_str(&not_json),
        "--archive",
        spelled.as_str(),
    ];
    let cases: [(&str, &[&str]); 3] = [
        ("--input", &input_args),
        ("stdin", &stdin_args),
        ("append", &append_args),
    ];
    for (how, args) in cases {
        fs::write(&x, &seeded).expect("restore the archive");
        let stdin = if how == "stdin" {
            Stdio::from(fs::File::open(&x).expect("open the archive as stdin"))
        } else {
            Stdio::null()
        };
        let stdout = if how == "append" {
            append_to(&x)
        } else {
            fs::File::create(dir.join("out")).expect("create the output sink")
        };
        let out = run_tokfold_on(args, stdin, stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{how}: a rejected input is a clean passthrough, as in 0.0.1: {stderr}"
        );
        let after = fs::read(&x).expect("the input must still exist");
        assert!(
            after.starts_with(&seeded),
            "{how}: the file named with a trailing separator must survive: {stderr}"
        );
        assert!(
            !stderr.contains("it opens with the tokfold archive magic"),
            "{how}: {stderr}"
        );
    }
}

/// The clearing has to survive the removal *failing*, and until this test existed
/// nothing reached that branch: every test that aimed at it put a directory or an
/// unreadable file at the archive path, and both of those fail earlier, during the
/// inspection. Replacing the whole `remove_file(..)?` with `let _ = remove_file(..)`
/// therefore left the suite green while the binary reported "removed a stale
/// recovery archive" over an archive that was still sitting there — the silent
/// substitution this feature exists to prevent, with a reassuring message on top.
///
/// A read-only *parent* is what separates the two: the archive still opens and still
/// reads as an archive, and only the unlink is refused.
#[test]
#[cfg(unix)]
fn a_stale_archive_whose_removal_fails_is_named_and_left_intact() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = scratch_dir("unremovable_stale_archive");
    let readonly = dir.join("ro");
    fs::create_dir(&readonly).expect("create the read-only directory");
    let archive = readonly.join("recovery.tkfd");
    seed_real_archive(&dir.join("good.json"), &archive);

    fs::set_permissions(&readonly, fs::Permissions::from_mode(0o555))
        .expect("drop the directory's write permission");
    if fs::write(readonly.join("canary"), b"canary").is_ok() {
        // Running with privileges that ignore the mode bits; the branch is
        // unreachable here, so asserting on it would assert on the platform.
        fs::set_permissions(&readonly, fs::Permissions::from_mode(0o755))
            .expect("restore the directory's permissions");
        return;
    }

    let out = run_tokfold(&["compress", "--archive", path_str(&archive)], b"not json");
    // Restore before asserting, so a failing assertion cannot leave a directory
    // behind that the next run's `scratch_dir` is unable to wipe.
    let survived = archive.is_file();
    fs::set_permissions(&readonly, fs::Permissions::from_mode(0o755))
        .expect("restore the directory's permissions");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "an archive that cannot be removed is an I/O failure, stderr: {stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "the passthrough was emitted while the archive that contradicts it survived"
    );
    assert!(
        stderr.contains("removing stale archive") && stderr.contains(path_str(&archive)),
        "the failure must name the archive it could not remove, and must reach the \
         removal rather than stopping at the inspection: {stderr}"
    );
    assert!(
        !stderr.contains("it opens with the tokfold archive magic"),
        "a removal that failed was reported as having succeeded: {stderr}"
    );
    assert!(
        survived,
        "test precondition: the read-only parent must have kept the archive"
    );
}

/// The symlink test was once named as if it also covered a relative spelling. It
/// promised a relative spelling and never tested one: every path a test builds comes
/// from `scratch_dir`, which is absolute. A guard rewritten to `if a.is_relative() ||
/// b.is_relative() { return a == b; }` passed the whole suite while
/// `--input ./data.json --archive data.json` destroyed the input.
#[test]
fn the_same_file_guard_sees_a_relative_spelling_of_one_file() {
    let dir = scratch_dir("relative_same_file");
    let doc = dir.join("data.json");
    fs::write(&doc, COMPRESSIBLE_JSON).expect("write the input");

    let out = run_tokfold_in(
        &dir,
        &[
            "compress",
            "--input",
            "./data.json",
            "--archive",
            "data.json",
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "two spellings of one file must be refused: {stderr}"
    );
    // The whole line, so the clause after the semicolon is pinned too: it once
    // predicted that "a successful pass would overwrite the input with its own
    // archive", which a read-only input or a macOS `/dev/fd` spelling of a non-empty
    // one refutes. It may state only the rule that was checked.
    assert_eq!(
        stderr,
        "tokfold: --archive data.json and --input ./data.json name the same file; \
         the archive may not be aimed at its own input\n",
        "the refusal must say why: {stderr}"
    );
    assert_eq!(
        fs::read(&doc).expect("read the input back"),
        COMPRESSIBLE_JSON,
        "the input was destroyed by an archive aimed at it under another spelling"
    );
}

/// Two hard links are one file under two names, and no amount of path resolution
/// separates them: `canonicalize` answers with the spelling it was handed, so a
/// guard built on paths lets `--input real.json --archive alias.json` overwrite the
/// input it was written to protect. Only the filesystem's own identity sees it.
#[test]
#[cfg(unix)]
fn the_same_file_guard_sees_a_hard_link_to_the_input() {
    let dir = scratch_dir("hard_link_same_file");
    let real = dir.join("real.json");
    let alias = dir.join("alias.json");
    fs::write(&real, COMPRESSIBLE_JSON).expect("write the input");
    fs::hard_link(&real, &alias).expect("hard-link the input under a second name");

    let out = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&real),
        "--archive",
        path_str(&alias),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "a hard link to the input is the input: {stderr}"
    );
    assert_eq!(
        fs::read(&real).expect("read the input back"),
        COMPRESSIBLE_JSON,
        "the input was overwritten through a hard link the guard could not see"
    );
}

/// Run the built `tokfold` binary with `args`, its standard input redirected from the
/// file at `stdin_file` — the shell's `< file`, which hands the child a descriptor on
/// the file itself rather than a pipe carrying its bytes. Both callers are
/// `cfg(unix)`, so this is too, for the same reason as `seed_real_archive`.
#[cfg(unix)]
fn run_tokfold_reading_stdin_from(args: &[&str], stdin_file: &Path) -> Output {
    let file = fs::File::open(stdin_file).expect("open the file to redirect as stdin");
    Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(args)
        .stdin(Stdio::from(file))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run tokfold")
}

/// `tokfold compress --archive log.json < log.json` has no `--input` path to compare
/// with, but the shell's redirection gives the binary a descriptor on `log.json`
/// itself, and a descriptor has the same `(dev, ino)` identity a path resolves to.
/// The guard asks it — through `AsFd` and an owned duplicate, without `unsafe` — so
/// the redirect is refused like `--input log.json` is, and through a hard link too.
/// A *different* regular file on stdin must sail through, or the guard would have
/// traded one destructive shape for refusing every redirect.
#[test]
#[cfg(unix)]
fn the_same_file_guard_sees_the_input_redirected_onto_standard_input() {
    let dir = scratch_dir("stdin_redirect_same_file");
    let doc = dir.join("log.json");
    let alias = dir.join("alias.json");
    let other = dir.join("other.json");
    fs::write(&doc, COMPRESSIBLE_JSON).expect("write the input");
    fs::hard_link(&doc, &alias).expect("hard-link the input under a second name");
    fs::write(&other, COMPRESSIBLE_JSON).expect("write a second, distinct file");

    for archive in [&doc, &alias] {
        let out =
            run_tokfold_reading_stdin_from(&["compress", "--archive", path_str(archive)], &doc);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{} is the file on stdin and must be refused: {stderr}",
            archive.display()
        );
        assert_eq!(
            stderr,
            format!(
                "tokfold: --archive {} names the file on standard input; \
                 the archive may not be aimed at its own input\n",
                archive.display()
            ),
            "the refusal must say what it saw: {stderr}"
        );
        assert!(
            out.stdout.is_empty(),
            "a refused pass must emit nothing on stdout"
        );
        assert_eq!(
            fs::read(&doc).expect("read the input back"),
            COMPRESSIBLE_JSON,
            "the input on stdin was overwritten by its own archive"
        );
    }

    let out = run_tokfold_reading_stdin_from(&["compress", "--archive", path_str(&other)], &doc);
    assert!(
        out.status.success(),
        "a different regular file on stdin is not the archive: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stdout.starts_with(SENTINEL_PREFIX),
        "the pass must still compress"
    );
    assert!(
        fs::read(&other)
            .expect("read the archive back")
            .starts_with(b"TKFD"),
        "the archive must have been written to the other file"
    );
}

/// `tokfold compress --archive a.tkfd >> a.tkfd` hands the binary a standard output
/// on the archive path itself. A rejected pass then deleted the file its own
/// passthrough was being appended to — the stale archive and the payload both gone,
/// with exit `0` and stderr reporting a passthrough — and a successful one wrote the
/// archive and the rendering into one file. Both outcomes, and both an appending
/// descriptor (`>>`) and one that neither appends nor truncates, are refused before anything is read or written; a different regular file on stdout
/// is not the archive and must sail through.
#[test]
#[cfg(unix)]
fn the_same_file_guard_sees_standard_output_redirected_into_the_archive() {
    let dir = scratch_dir("stdout_redirect_same_file");
    let good = dir.join("good.json");
    let bad = dir.join("bad.txt");
    let archive = dir.join("a.tkfd");
    let other = dir.join("out.txt");
    seed_real_archive(&good, &archive);
    fs::write(&bad, b"not json").expect("write a rejected input");
    let seeded = fs::read(&archive).expect("read the seeded archive");

    for input in [&good, &bad] {
        for append in [true, false] {
            let stdout = fs::OpenOptions::new()
                .append(append)
                .write(true)
                .open(&archive)
                .expect("open the archive as stdout");
            let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
                .args([
                    "compress",
                    "--input",
                    path_str(input),
                    "--archive",
                    path_str(&archive),
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::from(stdout))
                .stderr(Stdio::piped())
                .output()
                .expect("run tokfold");
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(
                out.status.code(),
                Some(2),
                "{} with stdout on the archive must be refused: {stderr}",
                input.display()
            );
            assert_eq!(
                stderr,
                format!(
                    "tokfold: --archive {} names the file standard output is \
                     redirected to; the archive may not be aimed at the output\n",
                    archive.display()
                ),
                "the refusal must say what it saw: {stderr}"
            );
            assert_eq!(
                fs::read(&archive).expect("read the archive back"),
                seeded,
                "a refused pass must leave the archive byte-for-byte as it was"
            );
        }
    }

    let stdout = fs::File::create(&other).expect("create a distinct stdout file");
    let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args([
            "compress",
            "--input",
            path_str(&good),
            "--archive",
            path_str(&archive),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::piped())
        .output()
        .expect("run tokfold");
    assert!(
        out.status.success(),
        "a different regular file on stdout is not the archive: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        fs::read(&other)
            .expect("read the output back")
            .starts_with(SENTINEL_PREFIX),
        "the rendering must have reached the other file"
    );
}

/// Run the binary with `stdin` and `stdout` bound to the given files, capturing stderr.
///
/// The run is killed after ten seconds and the test fails: with the output guard
/// removed, `mcp` answering into its own input is a feedback loop that never ends
/// and grows the file without bound, so an unbounded wait would hang the suite and
/// fill the disk instead of failing.
#[cfg(unix)]
fn run_tokfold_on(args: &[&str], stdin: Stdio, stdout: fs::File) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(args)
        .stdin(stdin)
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::piped())
        .spawn()
        .expect("run tokfold");
    let finished = finished_within_ten_seconds(&mut child);
    assert!(finished, "{args:?} was still running after ten seconds");
    child.wait_with_output().expect("collect tokfold's stderr")
}

/// Open `path` for appending, as the shell's `>>` does.
#[cfg(unix)]
fn append_to(path: &Path) -> fs::File {
    fs::OpenOptions::new()
        .append(true)
        .open(path)
        .expect("open the file for appending")
}

/// Every command writes to standard output, so a standard output appended to the
/// file the command reads — through `--input` or through standard input — writes the
/// output into its own input. Each of `compress`, `expand`, `stats` and `mcp` must
/// refuse that with exit `2` before it reads or writes anything, leaving the file
/// byte-for-byte as it was. Under `mcp` the unrefused run was a feedback loop: the
/// server read its own replies back as requests and answered each of them, and the
/// file grew until the process was killed.
#[test]
#[cfg(unix)]
fn standard_output_redirected_into_the_input_is_refused() {
    let dir = scratch_dir("stdout_into_input");
    let json = dir.join("in.json");
    let archive = dir.join("a.tkfd");
    let requests = dir.join("requests.jsonl");
    seed_real_archive(&json, &archive);
    fs::write(
        &requests,
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n",
    )
    .expect("write the requests");

    let cases: [(&[&str], &Path); 7] = [
        (&["compress", "--input", path_str(&json)], &json),
        (&["compress"], &json),
        (&["expand", "--input", path_str(&archive)], &archive),
        (&["expand"], &archive),
        (&["stats", "--input", path_str(&json)], &json),
        (&["stats"], &json),
        (&["mcp"], &requests),
    ];
    for (args, file) in cases {
        let before = fs::read(file).expect("read the input");
        let stdin = if args.len() == 1 {
            Stdio::from(fs::File::open(file).expect("open the input as stdin"))
        } else {
            Stdio::null()
        };
        let out = run_tokfold_on(args, stdin, append_to(file));
        let stderr = String::from_utf8_lossy(&out.stderr);
        let named = if args.len() == 1 {
            "standard input".to_owned()
        } else {
            format!("--input {}", file.display())
        };
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?} must be refused: {stderr}"
        );
        // The whole line: the refusal once said "the output would be written into
        // the input", which is false for an `expand` of a corrupt archive or a
        // `stats` of non-JSON — neither writes a byte. It states the rule only.
        assert_eq!(
            stderr,
            format!(
                "tokfold: {named} is the file standard output is redirected to; \
                 output may not be written into the input it is read from\n"
            ),
            "{args:?}: the refusal must name the input it saw: {stderr}"
        );
        assert_eq!(
            fs::read(file).expect("read the input back"),
            before,
            "{args:?}: a refused run must leave its input as it was"
        );
    }
}

/// `>` empties its file before tokfold starts, so a `compress --archive` whose
/// standard output truncated its own input read an empty document, rejected it, and
/// deleted the archive at `--archive` as stale — in a command line where that archive
/// was the last copy of the document. The refusal must come before the clearing.
#[test]
#[cfg(unix)]
fn an_input_emptied_by_its_own_redirect_does_not_cost_the_archive() {
    let dir = scratch_dir("stdout_truncates_input");
    let json = dir.join("in.json");
    let archive = dir.join("a.tkfd");
    seed_real_archive(&json, &archive);
    let seeded = fs::read(&archive).expect("read the seeded archive");
    let truncated = fs::File::create(&json).expect("truncate the input, as `>` does");

    let out = run_tokfold_on(
        &[
            "compress",
            "--input",
            path_str(&json),
            "--archive",
            path_str(&archive),
        ],
        Stdio::null(),
        truncated,
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "must be refused: {stderr}");
    assert!(
        !stderr.contains("it opens with the tokfold archive magic"),
        "the archive must not be cleared: {stderr}"
    );
    assert_eq!(
        fs::read(&archive).expect("the archive must survive"),
        seeded,
        "the archive is the only copy of the document left"
    );
}

/// macOS reports `/dev/stdin`, `/dev/stdout` and `/dev/fd/N` to `stat` with the
/// inode of the file behind the descriptor but the device of its `fdesc` filesystem,
/// so every same-file guard compared an identity that could never match and let
/// these spellings through: `--archive /dev/stdout >> a.tkfd` wrote the archive and
/// the rendering into one file, and `--input /dev/stdin --archive log.json <
/// log.json` overwrote the input with its own archive. Linux resolves the same paths
/// through `/proc/self/fd` to the file itself; both must be refused.
#[test]
#[cfg(unix)]
fn the_same_file_guards_see_through_dev_spellings_of_a_descriptor() {
    let dir = scratch_dir("dev_fd_spellings");
    let json = dir.join("in.json");
    let archive = dir.join("a.tkfd");
    seed_real_archive(&json, &archive);
    let seeded = fs::read(&archive).expect("read the seeded archive");
    let document = fs::read(&json).expect("read the input");

    for spelling in ["/dev/stdout", "/dev/fd/1"] {
        let out = run_tokfold_on(
            &[
                "compress",
                "--input",
                path_str(&json),
                "--archive",
                spelling,
            ],
            Stdio::null(),
            append_to(&archive),
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{spelling}: {stderr}");
        // The archive here is non-empty, so on macOS a successful pass would refuse
        // the spelling ("opening it did not empty it") rather than write into it: the
        // message may not predict that outcome, only state the rule.
        assert_eq!(
            stderr,
            format!(
                "tokfold: --archive {spelling} names the file standard output is \
                 redirected to; the archive may not be aimed at the output\n"
            ),
            "{spelling}: {stderr}"
        );
        assert_eq!(fs::read(&archive).expect("read the archive"), seeded);
    }

    for spelling in ["/dev/stdin", "/dev/fd/0"] {
        let out = run_tokfold_on(
            &[
                "compress",
                "--input",
                spelling,
                "--archive",
                path_str(&json),
            ],
            Stdio::from(fs::File::open(&json).expect("open the input as stdin")),
            fs::File::create(dir.join("out.txt")).expect("create a distinct stdout"),
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{spelling}: {stderr}");
        assert_eq!(
            stderr,
            format!(
                "tokfold: --archive {} and --input {spelling} name the same file; \
                 the archive may not be aimed at its own input\n",
                json.display()
            ),
            "{spelling}: {stderr}"
        );
        assert_eq!(fs::read(&json).expect("read the input"), document);
    }
}

/// An archive path that reopens a descriptor rather than a file — `/dev/stderr`
/// here — is truncated on Linux, where the path reaches the file itself, and is not
/// on macOS, where the open duplicates the descriptor and keeps its offset and append
/// mode, so the archive landed after the bytes already there and the command exited
/// `0` with a file `expand` rejects. Either outcome is acceptable except that one: a
/// clean exit must leave exactly the archive, and a refusal must leave the file as
/// it was.
#[test]
#[cfg(unix)]
fn an_archive_path_that_does_not_empty_on_open_is_refused() {
    let dir = scratch_dir("archive_not_emptied");
    let json = dir.join("in.json");
    let reference = dir.join("reference.tkfd");
    let target = dir.join("stderr.log");
    seed_real_archive(&json, &reference);
    fs::write(&target, b"earlier log line\n").expect("seed the stderr file");

    let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args([
            "compress",
            "--input",
            path_str(&json),
            "--archive",
            "/dev/stderr",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(append_to(&target)))
        .output()
        .expect("run tokfold");
    let written = fs::read(&target).expect("read the target back");
    match out.status.code() {
        Some(0) => assert_eq!(
            written,
            fs::read(&reference).expect("read the reference archive"),
            "a clean exit must leave exactly the archive"
        ),
        Some(2) => {
            let text = String::from_utf8_lossy(&written);
            assert!(
                text.starts_with("earlier log line\n")
                    && text.contains(
                        "tokfold: refusing to write the archive to /dev/stderr: \
                         opening it did not empty it"
                    )
                    && !written.windows(4).any(|w| w == b"TKFD"),
                "a refusal must write no archive bytes: {text}"
            );
        }
        other => panic!(
            "unexpected exit {other:?}: {}",
            String::from_utf8_lossy(&written)
        ),
    }
}

/// A symlink at `--archive` is the one shape where inspecting and removing can
/// disagree about which file they mean: `File::open` follows the link and reads the
/// archive behind it, while `fs::remove_file` does not follow and unlinks the link.
/// Acting on the typed path therefore deleted the *link*, left the stale archive
/// fully readable, and printed "removed a stale recovery archive" over the top of it.
///
/// The success path follows the link and replaces the target, keeping the link, so the
/// target is what a rejected pass has to clear.
#[test]
#[cfg(unix)]
fn a_symlink_at_the_archive_path_clears_the_archive_behind_it() {
    let dir = scratch_dir("symlinked_archive");
    let real = dir.join("real.tkfd");
    let link = dir.join("link.tkfd");
    seed_real_archive(&dir.join("good.json"), &real);
    std::os::unix::fs::symlink(&real, &link).expect("link to the archive");
    let resolved = fs::canonicalize(&real).expect("resolve the archive");

    let out = run_tokfold(&["compress", "--archive", path_str(&link)], b"not json");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "a rejected input is still a clean passthrough: {stderr}"
    );
    assert_eq!(out.stdout, b"not json");
    // The link itself survives the removal, dangling, so the message must name the
    // file that went, not the link that is still there.
    let removed = format!(
        "tokfold: removed {}, the file the symlink {} resolves to: it opens with the \
         tokfold archive magic\n",
        resolved.display(),
        link.display()
    );
    assert!(
        stderr.starts_with(&removed),
        "the archive behind the link was cleared, so name it: {stderr}"
    );
    assert!(
        fs::symlink_metadata(&link).is_ok(),
        "the link itself is not what was removed"
    );
    assert!(
        !real.exists(),
        "the archive behind the link survived, so `expand` still returns the stale \
         document the passthrough contradicts"
    );
}

/// Through a chain `l1 -> l2 -> real.tkfd` the typed link points at `l2`, which
/// survives the removal along with `l1`; the file that went is `real.tkfd`. The
/// warning once said "the file the symlink l1 points at", naming a relation that is
/// false for every chain longer than one link.
#[test]
#[cfg(unix)]
fn a_symlink_chain_at_the_archive_path_names_the_file_it_resolves_to() {
    let dir = scratch_dir("symlink_chain_archive");
    let real = dir.join("real.tkfd");
    let middle = dir.join("l2.tkfd");
    let link = dir.join("l1.tkfd");
    seed_real_archive(&dir.join("good.json"), &real);
    std::os::unix::fs::symlink(&real, &middle).expect("link to the archive");
    std::os::unix::fs::symlink(&middle, &link).expect("link to the link");
    let resolved = fs::canonicalize(&real).expect("resolve the archive");

    let out = run_tokfold(&["compress", "--archive", path_str(&link)], b"not json");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.starts_with(&format!(
            "tokfold: removed {}, the file the symlink {} resolves to: it opens with \
             the tokfold archive magic\n",
            resolved.display(),
            link.display()
        )),
        "{stderr}"
    );
    assert!(
        !real.exists(),
        "the archive at the end of the chain survived"
    );
    assert!(
        fs::symlink_metadata(&middle).is_ok() && fs::symlink_metadata(&link).is_ok(),
        "neither link is what was removed"
    );
}

/// A read-only input named twice is refused like a writable one, and the message states
/// the rule the guard checked rather than an outcome, because the guard runs before
/// either outcome is known.
///
/// Both outcomes were once described here as harmless over a read-only file, on
/// `0.0.1`'s evidence. Only the successful pass is: it needs write permission on *the
/// file* and `0.0.1` stopped at "Permission denied". The rejected pass reaches a
/// read-only file, because `fs::remove_file` needs write permission on the *directory*
/// and ignores the file's own mode -- the asymmetry
/// `a_read_only_archive_survives_a_successful_pass_and_is_deleted_by_a_rejected_one`
/// pins on an archive at its own path. `0.0.1` is harmless on that leg only because it
/// has no clearing step at all: it passed the input through at exit `0`.
#[test]
#[cfg(unix)]
fn a_read_only_input_named_as_its_own_archive_is_refused_without_a_prediction() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch_dir("read_only_same_file");
    let doc = dir.join("ro.json");
    fs::write(&doc, COMPRESSIBLE_JSON).expect("write the input");
    fs::set_permissions(&doc, fs::Permissions::from_mode(0o444)).expect("chmod 444");

    let out = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&doc),
        "--archive",
        path_str(&doc),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(out.stdout.is_empty(), "a refused pass emits nothing");
    assert_eq!(
        stderr,
        format!(
            "tokfold: --archive {0} and --input {0} name the same file; \
             the archive may not be aimed at its own input\n",
            doc.display()
        )
    );
    assert_eq!(
        fs::read(&doc).expect("read the input back"),
        COMPRESSIBLE_JSON
    );
}

/// Opening a FIFO blocks until the other end appears — a writer for the read, a reader
/// for the write — so an archive path that happens to name one turns `--archive` into an unbounded hang. A FIFO also holds no bytes a
/// later `expand` could read back, so neither path may open it: the rejected input must
/// leave it alone and still pass through cleanly, and the *winning* pass must refuse
/// before it opens anything rather than stall with the archive unwritten and the
/// rendering unemitted.
///
/// Only the rejected leg was ever driven, and the winning one hung: the fix that taught
/// the inspection not to open a FIFO covered the path that inspects, not the path that
/// writes.
#[test]
#[cfg(unix)]
fn a_fifo_at_the_archive_path_neither_hangs_nor_is_removed() {
    let dir = scratch_dir("fifo_archive");
    let rejected = dir.join("rejected.tkfd");
    let winning = dir.join("winning.tkfd");
    for fifo in [&rejected, &winning] {
        let made = Command::new("mkfifo")
            .arg(path_str(fifo))
            .status()
            .is_ok_and(|status| status.success());
        if !made {
            return; // no `mkfifo` on this box; nothing to assert about
        }
    }

    let drive = |archive: &Path, stdin_bytes: &[u8]| -> (Output, bool) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
            .args(["compress", "--archive", path_str(archive)])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn tokfold");
        child
            .stdin
            .take()
            .expect("child stdin")
            .write_all(stdin_bytes)
            .expect("write child stdin");
        let finished = finished_within_ten_seconds(&mut child);
        let out = child
            .wait_with_output()
            .expect("collect the child's output");
        (out, finished)
    };

    let (out, finished) = drive(&rejected, b"not json");
    assert!(
        finished,
        "a FIFO at --archive hung the passthrough; it was killed after 10s"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "a rejected input is still a clean passthrough: {stderr}"
    );
    assert_eq!(out.stdout, b"not json");
    // The whole message here too, for the reason the winning leg spells out below: the
    // clearing path and the write path share the suffix "it is not a regular file", so
    // only the operation and the path tell them apart. Before this assertion the
    // rejected leg checked no message at all, and the two sites that did check this one
    // were both descriptor spellings (`/dev/fd/3`, `/dev/null`) -- never a FIFO.
    assert!(
        stderr.contains(&format!(
            "left {} untouched: it is not a regular file",
            path_str(&rejected)
        )),
        "the clearing must name the operation and the path it left alone: {stderr}"
    );
    assert!(
        fs::symlink_metadata(&rejected).is_ok(),
        "a FIFO cannot hold a stale archive, so it must be left where it was"
    );

    let (out, finished) = drive(&winning, COMPRESSIBLE_JSON);
    assert!(
        finished,
        "a FIFO at --archive hung the winning pass; it was killed after 10s"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "an archive that cannot be written is an I/O failure, exit 2: {stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "the rendering must not be emitted when the archive it recovers was never \
         written: {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    // The whole message, not the four words the two refusals share. `main` has two
    // that end in "it is not a regular file": the clearing path's "left X untouched"
    // and the write path's "refusing to write the archive to X". A `contains` on the
    // common suffix passes for either, so it would not notice the winning pass naming
    // the wrong operation -- and the path is asserted because that is the one thing a
    // caller needs from the message and the one thing a refusal can get wrong.
    assert!(
        stderr.contains(&format!(
            "refusing to write the archive to {}: it is not a regular file",
            path_str(&winning)
        )),
        "the refusal must name the operation and the path it refused: {stderr}"
    );
    assert!(
        fs::symlink_metadata(&winning).is_ok(),
        "the refused FIFO must be left where it was"
    );
}

/// `--archive X --input X` would have the recovery archive overwrite the document it
/// exists to recover. It has to be refused, and refused *before* anything is read or
/// written, so the input is still byte-identical afterwards.
#[test]
fn compress_refuses_an_archive_that_would_overwrite_its_own_input() {
    let dir = scratch_dir("archive_is_input");
    let doc = dir.join("data.json");
    fs::write(&doc, COMPRESSIBLE_JSON).expect("write the input");

    let out = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&doc),
        "--archive",
        path_str(&doc),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "a self-destructive invocation is a usage error, stderr: {stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "nothing may be emitted for a refused invocation"
    );
    assert_eq!(
        stderr,
        format!(
            "tokfold: --archive {0} and --input {0} name the same file; \
             the archive may not be aimed at its own input\n",
            doc.display()
        ),
        "the refusal has to say what is wrong: {stderr}"
    );
    assert_eq!(
        fs::read(&doc).expect("the input file must still be readable"),
        COMPRESSIBLE_JSON,
        "the input file was modified by an invocation that was supposed to be refused"
    );
}

/// The guard's sharpest edge. Once a rejected pass deletes the archive path, the
/// same-file case stops being a mere overwrite and becomes an outright `rm` of the
/// user's document — the input is rejected, so there is no rendering to recover it
/// from either.
#[test]
fn the_guard_stops_a_rejected_pass_from_deleting_its_own_input() {
    let dir = scratch_dir("archive_is_rejected_input");
    let doc = dir.join("notes.txt");
    fs::write(&doc, b"this is not json at all").expect("write the input");

    let out = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&doc),
        "--archive",
        path_str(&doc),
    ]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        doc.is_file(),
        "the user's input file was deleted by the stale-archive removal"
    );
    assert_eq!(
        fs::read(&doc).expect("read the input back"),
        b"this is not json at all",
        "the input file must be untouched"
    );
}

/// A literal string comparison would call `alias.json` and `data.json` two different
/// files and let the destructive path through. Canonicalization is what closes that,
/// and only a symlink test can tell the two implementations apart.
#[cfg(unix)]
#[test]
fn the_same_file_guard_sees_through_a_symlink() {
    let dir = scratch_dir("archive_is_input_symlink");
    let doc = dir.join("data.json");
    let alias = dir.join("alias.json");
    fs::write(&doc, COMPRESSIBLE_JSON).expect("write the input");
    std::os::unix::fs::symlink(&doc, &alias).expect("create the symlink");

    let out = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&alias),
        "--archive",
        path_str(&doc),
    ]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "a symlinked spelling of the input must be refused too, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read(&doc).expect("the input file must still be readable"),
        COMPRESSIBLE_JSON,
        "the input file was overwritten through its symlink"
    );

    // Two genuinely different files must still be allowed: a guard that refused
    // everything would pass every assertion above and break the tool.
    let archive = dir.join("recovery.tkfd");
    let allowed = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&doc),
        "--archive",
        path_str(&archive),
    ]);
    assert!(
        allowed.status.success() && archive.is_file(),
        "distinct paths must still compress: {}",
        String::from_utf8_lossy(&allowed.stderr)
    );
}

// ---------------------------------------------------------------------------
// Diagnostics: every failure names what it was looking at.
// ---------------------------------------------------------------------------

/// A directory handed to `--input` reaches `fs::read` as a platform-specific errno —
/// "Is a directory" on Unix, but "Access is denied" on Windows, which sends the
/// reader off checking permissions on a path whose real problem is its type.
#[test]
fn an_input_that_is_a_directory_is_reported_as_a_directory() {
    let dir = scratch_dir("input_is_a_directory");

    let out = run_tokfold_without_stdin(&["compress", "--input", path_str(&dir)]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "a directory is bad input, stderr: {stderr}"
    );
    assert!(
        stderr.contains("is a directory, not a file") && stderr.contains(path_str(&dir)),
        "the message must name both the mistake and the path: {stderr}"
    );
}

/// Zero bytes really do fail the magic check, but reporting that as "bad magic" sends
/// the reader hunting for corruption inside a file that has no content at all. The
/// exit code stays `3` — an empty archive is still unrecoverable.
#[test]
fn an_empty_archive_is_refused_with_exit_3_and_says_it_is_empty() {
    let dir = scratch_dir("empty_archive");
    let archive = dir.join("recovery.tkfd");
    fs::write(&archive, b"").expect("create the empty archive");

    let out = run_tokfold_without_stdin(&["expand", "--input", path_str(&archive)]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(3),
        "an unrecoverable archive is exit 3, stderr: {stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "an empty archive must not produce output"
    );
    // Not merely `contains("empty")`: the scratch path itself carries that word, so a
    // looser assertion passes even when the special case is gone and the message has
    // reverted to the generic magic failure.
    assert!(
        stderr.contains("the archive is empty (0 bytes)") && stderr.contains(path_str(&archive)),
        "the message must say it is empty and name it: {stderr}"
    );
    assert!(
        !stderr.contains("bad magic"),
        "zero bytes must not be reported as corruption inside a file that has none: \
         {stderr}"
    );

    // The same distinction over the pathless source, which has no filename to lean on.
    let piped = run_tokfold(&["expand"], b"");
    let piped_stderr = String::from_utf8_lossy(&piped.stderr);
    assert_eq!(
        piped.status.code(),
        Some(3),
        "an empty archive on standard input is exit 3 too, stderr: {piped_stderr}"
    );
    assert!(
        piped_stderr.contains("the archive is empty (0 bytes)")
            && piped_stderr.contains("standard input")
            && !piped_stderr.contains("bad magic"),
        "the pathless source needs the same diagnostic: {piped_stderr}"
    );
}

/// A script that expands archives in a loop learns nothing from "cannot expand
/// archive"; it needs to know which one. Bytes piped in have no path, so that source
/// has to be named in words instead.
#[test]
fn expand_names_the_source_of_an_archive_it_cannot_read() {
    let dir = scratch_dir("expand_names_source");
    let archive = dir.join("recovery.tkfd");
    fs::write(&archive, b"definitely not a tkfd archive").expect("write the junk archive");

    let from_file = run_tokfold_without_stdin(&["expand", "--input", path_str(&archive)]);
    let stderr = String::from_utf8_lossy(&from_file.stderr);
    assert_eq!(from_file.status.code(), Some(3), "stderr: {stderr}");
    assert!(
        stderr.contains(path_str(&archive)),
        "the failure must name the archive it read: {stderr}"
    );

    let piped = run_tokfold(&["expand"], b"definitely not a tkfd archive");
    let piped_stderr = String::from_utf8_lossy(&piped.stderr);
    assert_eq!(piped.status.code(), Some(3), "stderr: {piped_stderr}");
    assert!(
        piped_stderr.contains("standard input"),
        "an archive with no path still has a source worth naming: {piped_stderr}"
    );
}

// ---------------------------------------------------------------------------
// Usage surface: the exit code for a malformed command line is normative too.
// ---------------------------------------------------------------------------

/// Exit `2` for a usage error is part of the published contract, but it was inherited
/// from clap's default and nothing pinned it — a clap upgrade or a `#[command(...)]`
/// tweak could move it without a single test noticing. Each case also has to name the
/// token the user actually got wrong.
#[test]
fn a_malformed_command_line_exits_2_and_names_what_is_wrong() {
    for (args, needle) in [
        (vec!["compress", "--bogus"], "--bogus"),
        (vec!["compress", "--archive"], "--archive"),
        (vec!["stats", "--profile", "turbo"], "turbo"),
        (vec!["frobnicate"], "frobnicate"),
    ] {
        let out = run_tokfold_without_stdin(&args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "usage error {args:?} must exit 2, stderr: {stderr}"
        );
        assert!(
            stderr.contains(needle),
            "the message for {args:?} must name {needle:?}: {stderr}"
        );
    }

    // An unusable `--profile` value must list the ones that exist; "invalid value" on
    // its own leaves the user guessing.
    let profile = run_tokfold_without_stdin(&["stats", "--profile", "turbo"]);
    let stderr = String::from_utf8_lossy(&profile.stderr);
    for value in ["conservative", "balanced", "aggressive"] {
        assert!(
            stderr.contains(value),
            "a rejected profile must list {value:?}: {stderr}"
        );
    }
}

/// `--help` is where a pipeline author looks for the stream and exit-code contract,
/// and it used to state neither.
#[test]
fn help_states_the_stream_and_exit_code_contract() {
    let out = run_tokfold_without_stdin(&["--help"]);
    assert!(out.status.success(), "--help must exit 0");
    let help = String::from_utf8_lossy(&out.stdout);

    for fragment in [
        "standard input",
        "standard output",
        "standard error",
        "Exit codes",
    ] {
        assert!(help.contains(fragment), "--help omits {fragment:?}: {help}");
    }
    for subcommand in ["compress", "expand", "stats", "mcp"] {
        assert!(
            help.contains(subcommand),
            "--help omits the {subcommand:?} subcommand: {help}"
        );
    }

    // A flag that overwrites and deletes files has to say so where a user looks it
    // up, not only in a README — including which of the two a rejected pass does, and
    // to what.
    let compress = run_tokfold_without_stdin(&["compress", "--help"]);
    let compress_help = String::from_utf8_lossy(&compress.stdout);
    // "same file as --input" rather than a bare "--input": every `compress --help`
    // screen names that flag, so the shorter needle passed no matter what the text
    // said about the collision it exists to check.
    for phrase in [
        "overwrites",
        "deletes",
        "TKFD",
        "left untouched",
        "same file as --input",
    ] {
        assert!(
            compress_help.contains(phrase),
            "`compress --help` must document that --archive is destructive and how far \
             that goes; it never says {phrase:?}: {compress_help}"
        );
    }
}

/// An archive holds the input in the clear, and the surface where that matters is the
/// one where a path is chosen: `compress --help`. Three of the six READMEs committed at
/// `0f759f6^` carried the "exactly as sensitive as its plaintext" warning — the root
/// one, `tokfold-core`'s and the npm launcher's — and the one crate documenting
/// `--archive` did not. The count is dated because the set moves: `df6a0fc` added a
/// seventh README, and the CLI README now carries the warning too, in its own words.
/// Matched against the flattened screen, because clap re-wraps long help to the
/// terminal width and a phrase that sits on one line in the source need not sit on one
/// here.
#[test]
fn compress_help_says_what_an_archive_actually_holds() {
    let help = flatten(&run_tokfold_without_stdin(&["compress", "--help"]).stdout);
    for phrase in [
        "original bytes verbatim",
        "not encrypted",
        "as sensitive as the input",
        "the saving is in tokens",
    ] {
        assert!(
            help.contains(phrase),
            "`compress --help` must say that an archive is the input in the clear and \
             saves nothing on disk; it never says {phrase:?}: {help}"
        );
    }
}

/// The same help puts a size on the header — "43 to 46 bytes" — and no test read it:
/// `compress_help_says_what_an_archive_actually_holds` pins phrases, none of them a number, and a number on a help screen
/// is a claim like any other. The figure is derived here, not trusted: the header is
/// 42 fixed bytes plus the original length as a `ULEB128` varint, which gains a byte at
/// each power of 128, so an original under 128 bytes gets 43 and one of 2^21 bytes or
/// more gets 46 — the top of the ladder, because the next step is 2^28 and the binary
/// refuses anything over 16 MiB. The ladder is measured on `Header::encode_into` at
/// each boundary, and its top on the binary itself: an original of exactly 16 MiB, the
/// largest `compress` accepts, leaves an `--archive` file 46 bytes longer than itself.
#[test]
fn compress_help_header_size_is_the_measured_ladder() {
    use tokfold_core::format::{Flags, Header};

    let help = flatten(&run_tokfold_without_stdin(&["compress", "--help"]).stdout);
    assert!(
        help.contains("a header of 43 to 46 bytes"),
        "`compress --help` must size the header as the measured ladder; it says: {help}"
    );

    let header_len = |original_len: u64| {
        let mut out = Vec::new();
        Header::new(0, 0, Flags::default(), original_len, [0; 32]).encode_into(&mut out);
        out.len()
    };
    let ceiling = 16 * 1024 * 1024;
    for (original_len, expected) in [
        (0, 43),
        (127, 43),
        (128, 44),
        (16_383, 44),
        (16_384, 45),
        (2_097_151, 45),
        (2_097_152, 46),
        (ceiling, 46),
        (1 << 28, 47),
    ] {
        assert_eq!(
            header_len(original_len),
            expected,
            "header length for an original of {original_len} bytes"
        );
    }

    // Valid JSON, because an input `compress` rejects passes through with no archive
    // at all — and almost all whitespace, because the debug binary parses 16 MiB of
    // spaces in under a second and a 16 MiB string in half a minute.
    let archive = archive_path("header_ladder_top.tkfd");
    let mut input = vec![b' '; usize::try_from(ceiling).expect("16 MiB fits usize")];
    input.pop();
    input.push(b'0');
    let out = run_tokfold(&["compress", "--archive", path_str(&archive)], &input);
    assert!(
        out.status.success() && out.stderr.is_empty(),
        "an original of exactly 16 MiB must be accepted and compressed, not passed \
         through: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let archive_len = fs::metadata(&archive).expect("stat the archive").len();
    assert_eq!(
        archive_len,
        ceiling + 46,
        "the archive of a 16 MiB original must be the original plus a 46-byte header"
    );
}

/// The callers the contract was written for — pipelines and agent harnesses that
/// branch on `$?` — open `tokfold compress --help`, not the bare root screen. clap
/// does not propagate `after_help` down a subcommand tree, so every screen that
/// claims the contract has to opt in by hand and nothing but a test keeps a newly
/// added subcommand from silently dropping it.
#[test]
fn every_payload_subcommand_repeats_the_stream_and_exit_code_contract() {
    for subcommand in ["compress", "expand", "stats"] {
        let out = run_tokfold_without_stdin(&[subcommand, "--help"]);
        assert!(out.status.success(), "`{subcommand} --help` must exit 0");
        let help = String::from_utf8_lossy(&out.stdout);

        for fragment in [
            "standard input",
            "standard output",
            "standard error",
            "Exit codes",
        ] {
            assert!(
                help.contains(fragment),
                "`{subcommand} --help` omits {fragment:?}: {help}"
            );
        }
    }

    // `mcp` is excluded on purpose. It speaks a JSON-RPC stream rather than reading a
    // payload, takes no --input, and never exits 3, so most of the contract would be
    // a false statement there rather than a redundant one. It can still exit 2: a
    // stdio transport failure reaches the same error arm as any other command.
    let mcp = run_tokfold_without_stdin(&["mcp", "--help"]);
    let mcp_help = String::from_utf8_lossy(&mcp.stdout);
    assert!(
        !mcp_help.contains("Exit codes"),
        "`mcp --help` must not claim the payload exit-code contract: {mcp_help}"
    );

    // Sharing one text across the three screens is only safe while the text is true
    // of all three, and it was not. `stats` is the one payload subcommand that emits
    // no payload — its own one-line description says so — and the shared text told
    // its callers below it on the same help screen that "the payload always goes to standard
    // output". clap wraps `after_help` to the terminal width, so match on flattened
    // whitespace rather than on the laid-out lines.
    let stats_help = flatten(&run_tokfold_without_stdin(&["stats", "--help"]).stdout);
    assert!(
        stats_help.contains("`stats` writes no payload"),
        "`stats --help` must say it emits no payload: {stats_help}"
    );
    assert!(
        !stats_help.contains("The payload goes to standard output"),
        "`stats --help` claims a payload it never writes: {stats_help}"
    );

    // The root screen is the only one that lists `mcp` beside the payload
    // subcommands, so it is the only one that has to say `mcp` is not covered.
    let root_help = flatten(&run_tokfold_without_stdin(&["--help"]).stdout);
    assert!(
        root_help.contains("`mcp` is outside this contract"),
        "the root screen lists `mcp` without excluding it from the contract: {root_help}"
    );
}

/// Help output with every run of whitespace collapsed to one space, so an assertion
/// about a phrase does not depend on where clap chose to wrap it.
fn flatten(stdout: &[u8]) -> String {
    String::from_utf8_lossy(stdout)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The version string is what a bug report quotes, so it has to be the real crate
/// version rather than a hand-maintained literal that drifts.
#[test]
fn version_reports_the_crate_version() {
    let out = run_tokfold_without_stdin(&["--version"]);
    assert!(out.status.success(), "--version must exit 0");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("tokfold {}", env!("CARGO_PKG_VERSION"))
    );
}

/// Substring assertions could not catch what went wrong here: `compress --help` said
/// "a pass that falls back to passthrough deletes what is there" and "2 bad input or
/// usage", and every needle the tests looked for — "deletes", "overwrites", "Exit
/// codes" — was present in both. The words were right and the outcomes they were
/// attached to were wrong. So this pins the help against the binary's observed
/// behaviour rather than against a word list: each of the three claims is checked by
/// running the case the sentence describes.
#[test]
fn the_help_screen_agrees_with_the_outcomes_it_describes() {
    let dir = scratch_dir("help-agrees-with-behaviour");
    let archive = dir.join("recovery.tkfd");
    let compress_help =
        String::from_utf8_lossy(&run_tokfold_without_stdin(&["compress", "--help"]).stdout)
            .into_owned();

    // Claim 1: a pass the passthrough *encoder* wins is a success that still writes.
    // `{"a":1}` has no whitespace to strip and nothing to hoist, so no encoder beats
    // the input and `stats` reports `passthrough` — the word the old help used for
    // the deleting path.
    let incompressible = dir.join("incompressible.json");
    fs::write(&incompressible, br#"{"a":1}"#).unwrap();
    let stats = run_tokfold_without_stdin(&["stats", "--input", path_str(&incompressible)]);
    assert!(
        String::from_utf8_lossy(&stats.stdout).contains("passthrough"),
        "test precondition: this input must be the passthrough case"
    );
    let won = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&incompressible),
        "--archive",
        path_str(&archive),
    ]);
    assert!(
        won.status.success(),
        "the passthrough encoder winning is a success"
    );
    assert_eq!(
        fs::read(&archive)
            .expect("the passthrough encoder still writes an archive")
            .get(..4),
        Some(&b"TKFD"[..]),
        "a pass the passthrough encoder wins must leave a real archive behind"
    );
    assert!(
        !compress_help.contains("falls back to passthrough deletes"),
        "`compress --help` must not credit the deletion to the encoder that writes: \
         {compress_help}"
    );

    // Claim 2: only a *rejected* input deletes, and it still exits 0. The archive
    // written just above is the stale one this clears.
    let rejected = dir.join("rejected.json");
    fs::write(&rejected, b"not json at all").unwrap();
    let out = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&rejected),
        "--archive",
        path_str(&archive),
    ]);
    assert!(
        out.status.success(),
        "a rejected `compress` exits 0, so the help must not send a harness to a 2 arm"
    );
    assert!(!archive.exists(), "a rejected pass clears the archive slot");
    assert!(
        !compress_help.contains("2 bad input or usage"),
        "`compress --help` claimed 2 for an input this command forwards with 0: \
         {compress_help}"
    );

    // Claim 3: the exit code the help does attribute to a rejected input is `stats`'.
    let refused = run_tokfold_without_stdin(&["stats", "--input", path_str(&rejected)]);
    assert_eq!(
        refused.status.code(),
        Some(2),
        "the help names `stats` as the subcommand that refuses a rejected input"
    );
    assert!(
        compress_help.contains("rejected by `stats`"),
        "`compress --help` must say which subcommand a rejected input exits 2 on: \
         {compress_help}"
    );
}

/// Run `tokfold compress --archive /dev/fd/3` with descriptor 3 opened by the shell
/// through `redirect` (`3>`, `3<>`, `3>>`) on `slot`, feeding `stdin_bytes`.
#[cfg(unix)]
fn compress_into_descriptor_3(redirect: &str, slot: &Path, stdin_bytes: &[u8]) -> Output {
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!(
            "exec \"$0\" compress --archive /dev/fd/3 3{redirect}\"$1\""
        ))
        .arg(env!("CARGO_BIN_EXE_tokfold"))
        .arg(slot)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run tokfold under sh");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(stdin_bytes)
        .expect("feed stdin");
    child.wait_with_output().expect("wait for tokfold")
}

/// A rejected pass whose `--archive` names a descriptor on an empty file passes its
/// input through, as `0.0.1` did. On macOS `realpath` of `/dev/fd/3` returns
/// `/dev/fd/<the file's basename>`, which names nothing, and the stale-archive check
/// once followed it there and failed the run with "No such file or directory".
#[test]
#[cfg(unix)]
fn a_rejected_pass_through_a_descriptor_spelling_still_passes_through() {
    let dir = scratch_dir("descriptor-slot-empty");
    let slot = dir.join("arch.tkfd");
    let out = compress_into_descriptor_3(">", &slot, b"not json");
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"not json");
    assert_eq!(fs::read(&slot).expect("read the slot"), b"");
}

/// A stale archive behind a descriptor spelling cannot be removed — no name reaches
/// it — so a rejected pass refuses rather than passing through beside it, and says the
/// input was not passed through, because nothing reached stdout, and exits `2`. A file
/// of four bytes or more behind a write-only descriptor cannot be read to rule an archive out, and is
/// refused the same way. macOS only: Linux resolves `/dev/fd/3` to the file's own
/// path, where the ordinary removal applies.
#[test]
#[cfg(target_os = "macos")]
fn a_stale_archive_behind_a_descriptor_spelling_is_refused_not_kept() {
    let dir = scratch_dir("descriptor-slot-stale");
    let archive = dir.join("a.tkfd");
    seed_real_archive(&dir.join("in.json"), &archive);
    let before = fs::read(&archive).expect("read the seeded archive");
    let out = compress_into_descriptor_3("<>", &archive, b"not json");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        out.stdout, b"",
        "nothing may pass through beside the archive"
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "tokfold: the input was rejected (invalid JSON at byte 0: expected a JSON value) \
         and not passed through: a file opening with the tokfold archive magic is open \
         behind /dev/fd/3, which names a descriptor rather than a file, so it cannot be \
         removed\n"
    );
    assert_eq!(fs::read(&archive).expect("reread the archive"), before);

    let log = dir.join("log");
    fs::write(&log, b"earlier log line\n").expect("seed the log");
    let out = compress_into_descriptor_3(">>", &log, b"not json");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout, b"");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("and not passed through: inspecting the archive path /dev/fd/3"),
        "{stderr}"
    );
    assert_eq!(
        fs::read(&log).expect("reread the log"),
        b"earlier log line\n"
    );
}

/// The magic behind a descriptor spelling is read at offset `0`, and the caller's
/// offset is not moved. macOS opens `/dev/stdin` by duplicating the descriptor, and a
/// duplicate shares the offset: a plain read took four bytes from the caller's stream,
/// and read from where that stream stood — here just past the magic, so a stale archive
/// was called "not a tokfold archive" and the input passed through beside it. The
/// descriptor is open for reading and writing, so the archive write reaches it and a
/// stale archive there is one a successful pass would have replaced.
#[test]
#[cfg(target_os = "macos")]
fn a_descriptor_slot_is_read_from_its_start_without_moving_the_callers_offset() {
    use std::io::{Read as _, Seek as _};

    let dir = scratch_dir("descriptor-slot-offset");
    let archive = dir.join("a.tkfd");
    seed_real_archive(&dir.join("in.json"), &archive);
    let before = fs::read(&archive).expect("read the seeded archive");
    let bad = dir.join("bad.txt");
    fs::write(&bad, b"not json").expect("write the rejected input");

    let mut caller = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&archive)
        .expect("open the archive as stdin");
    let mut magic = [0u8; 4];
    caller.read_exact(&mut magic).expect("move past the magic");
    let stdin = caller.try_clone().expect("share the descriptor");
    let out = run_tokfold_on(
        &[
            "compress",
            "--input",
            path_str(&bad),
            "--archive",
            "/dev/stdin",
        ],
        Stdio::from(stdin),
        fs::File::create(dir.join("out")).expect("create the output file"),
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(
        stderr.contains("a file opening with the tokfold archive magic is open behind /dev/stdin"),
        "{stderr}"
    );
    assert_eq!(
        caller.stream_position().expect("read the caller's offset"),
        4,
        "inspecting the slot moved the caller's offset"
    );
    assert_eq!(fs::read(&archive).expect("reread the archive"), before);
}

/// A stale archive behind a read-only descriptor spelling is not a slot the archive
/// write reaches — a successful pass fails on it with `Permission denied` — so there is
/// nothing a rejected pass must clear, and it passes its input through at exit `0`, as
/// `0.0.1` did, leaving the file as it was and saying so. Here the archive is its own
/// input: every byte of it reaches stdout.
#[test]
#[cfg(target_os = "macos")]
fn a_stale_archive_behind_a_read_only_descriptor_is_not_the_archive_slot() {
    let dir = scratch_dir("descriptor-slot-read-only");
    let archive = dir.join("a.tkfd");
    seed_real_archive(&dir.join("in.json"), &archive);
    let before = fs::read(&archive).expect("read the seeded archive");
    let out_path = dir.join("out");
    let out = run_tokfold_on(
        &["compress", "--archive", "/dev/stdin"],
        Stdio::from(fs::File::open(&archive).expect("open the archive read-only")),
        fs::File::create(&out_path).expect("create the output file"),
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    assert!(
        stderr.contains("tokfold: left /dev/stdin untouched: it cannot be opened for writing\n"),
        "{stderr}"
    );
    assert_eq!(fs::read(&out_path).expect("read the output"), before);
    assert_eq!(fs::read(&archive).expect("reread the archive"), before);
}

/// The write-reach question is asked before the length, so a read-only descriptor gets
/// the same answer whatever its file holds: one too short to carry the magic is not
/// reported as "not a tokfold archive" while a longer one would be reported as nothing.
#[test]
#[cfg(target_os = "macos")]
fn a_short_file_behind_a_read_only_descriptor_is_reported_like_a_long_one() {
    let dir = scratch_dir("descriptor-slot-read-only-short");
    let input = dir.join("bad.txt");
    fs::write(&input, b"not json").expect("write the input");
    let short = dir.join("short");
    fs::write(&short, b"TK").expect("write the short file");
    let out = Command::new("/bin/sh")
        .arg("-c")
        .arg("exec \"$0\" compress --input \"$1\" --archive /dev/fd/3 3<\"$2\"")
        .arg(env!("CARGO_BIN_EXE_tokfold"))
        .arg(&input)
        .arg(&short)
        .stdin(Stdio::null())
        .output()
        .expect("run tokfold under sh");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(out.stdout, b"not json");
    assert!(
        stderr.contains("tokfold: left /dev/fd/3 untouched: it cannot be opened for writing\n"),
        "{stderr}"
    );
    assert_eq!(fs::read(&short).expect("reread the short file"), b"TK");
}

/// The error for a write-only descriptor slot begins exactly at the magic's width,
/// because the length shortcut runs before the read that a write-only descriptor
/// refuses. Three bytes cannot carry the magic, so the slot is settled as foreign
/// without being read and the rejected input passes through at exit `0`; four bytes
/// (`ARCHIVE_MAGIC.len()`) could, so the read is attempted, fails with `EACCES`, and
/// the pass is refused at exit `2` with nothing on stdout. The slot itself is untouched
/// at both widths.
///
/// The wide side costs the caller a document `0.0.1` handed back: `0.0.1` inspected no
/// slot at all and passed the input through at either width, measured on the published
/// `tokfold-darwin-arm64` binary (`sha1 8e2ed283`) as exit `0` with the input on
/// stdout. That divergence is deliberate -- an unreadable slot may hold a stale archive
/// the rejected pass has to clear, and clearing it is the whole reason the slot is
/// inspected -- but whether it is worth the document is a judgement this test only
/// records, not one it settles.
#[test]
#[cfg(target_os = "macos")]
fn the_write_only_descriptor_slot_error_begins_at_the_magics_width() {
    let dir = scratch_dir("descriptor-slot-write-only-width");

    let narrow = dir.join("narrow");
    fs::write(&narrow, b"TKF").expect("seed three bytes");
    let out = compress_into_descriptor_3(">>", &narrow, b"not json");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(
        out.stdout, b"not json",
        "a slot too short for the magic is foreign, so the input is passed through"
    );
    assert!(
        stderr.contains("tokfold: left /dev/fd/3 untouched: it is not a tokfold archive\n"),
        "{stderr}"
    );
    assert_eq!(fs::read(&narrow).expect("reread the narrow slot"), b"TKF");

    let wide = dir.join("wide");
    fs::write(&wide, b"TKF!").expect("seed the magic's width");
    let out = compress_into_descriptor_3(">>", &wide, b"not json");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "one more byte makes the slot readable in principle: {stderr}"
    );
    assert_eq!(
        out.stdout, b"",
        "the rejected document is lost at this width, unlike in 0.0.1"
    );
    assert!(
        stderr.contains("and not passed through: inspecting the archive path /dev/fd/3"),
        "{stderr}"
    );
    assert_eq!(fs::read(&wide).expect("reread the wide slot"), b"TKF!");
}

/// A directory behind a descriptor spelling is reported as a directory, exit `2`, as
/// one named by its own path is — not skipped as a file that holds no archive.
#[test]
#[cfg(target_os = "macos")]
fn a_directory_behind_a_descriptor_spelling_is_reported_as_one() {
    let dir = scratch_dir("descriptor-slot-directory");
    let input = dir.join("bad.txt");
    fs::write(&input, b"not json").expect("write the input");
    let out = Command::new("/bin/sh")
        .arg("-c")
        .arg("exec \"$0\" compress --input \"$1\" --archive /dev/fd/3 3<\"$2\"")
        .arg(env!("CARGO_BIN_EXE_tokfold"))
        .arg(&input)
        .arg(&dir)
        .stdin(Stdio::null())
        .output()
        .expect("run tokfold under sh");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(out.stdout.is_empty(), "{stderr}");
    assert!(
        stderr.contains("inspecting the archive path /dev/fd/3: Is a directory"),
        "{stderr}"
    );
}

/// A pipe behind a descriptor spelling is left alone even when it holds the magic: it
/// is not a file a later `expand` could read back, so the rejected pass passes through
/// and never reads from it. macOS reports the bytes waiting in a pipe as its size, so
/// only the `is_file` check keeps this pipe from being read for the magic — and the
/// `cat` after tokfold proves not one byte of it was consumed. Nothing was read, so
/// stderr says it is not a regular file, not that it is not an archive.
#[test]
#[cfg(target_os = "macos")]
fn a_pipe_behind_a_descriptor_spelling_is_neither_read_nor_refused() {
    let dir = scratch_dir("descriptor-slot-pipe");
    let input = dir.join("in.txt");
    fs::write(&input, b"not json").expect("write the input");
    let out = Command::new("/bin/sh")
        .arg("-c")
        .arg(
            "printf TKFDabcdef | { sleep 0.2; \"$0\" compress --archive /dev/fd/3 \
             3<&0 0<\"$1\"; code=$?; cat; exit $code; }",
        )
        .arg(env!("CARGO_BIN_EXE_tokfold"))
        .arg(&input)
        .stdin(Stdio::null())
        .output()
        .expect("run tokfold under sh");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(out.stdout, b"not jsonTKFDabcdef", "stderr: {stderr}");
    assert!(
        stderr.contains("left /dev/fd/3 untouched: it is not a regular file"),
        "{stderr}"
    );
}

/// A standard output opened read-only on the input cannot destroy it, so it is not
/// reported as a collision: the run fails on the first write, as any read-only stdout
/// does.
#[test]
#[cfg(unix)]
fn a_read_only_stdout_on_the_input_is_not_called_a_collision() {
    let dir = scratch_dir("read-only-stdout-on-input");
    let doc = dir.join("in.json");
    fs::write(&doc, COMPRESSIBLE_JSON).expect("write the input");
    let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(["compress", "--input", path_str(&doc)])
        .stdin(Stdio::null())
        .stdout(fs::File::open(&doc).expect("open the input read-only"))
        .stderr(Stdio::piped())
        .output()
        .expect("run tokfold");
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("tokfold: writing to standard output: "),
        "{stderr}"
    );
    assert_eq!(fs::read(&doc).expect("reread the input"), COMPRESSIBLE_JSON);
}

/// Only a regular file can be destroyed, so the same-file guard compares nothing
/// else: `--input /dev/null --archive /dev/null` names one device twice, and a
/// rejected pass over it passes the empty input through and exits `0`, as `0.0.1`
/// did, rather than being refused as a collision.
#[test]
#[cfg(unix)]
fn the_same_file_guard_ignores_two_spellings_of_one_device() {
    let out =
        run_tokfold_without_stdin(&["compress", "--input", "/dev/null", "--archive", "/dev/null"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(!stderr.contains("name the same file"), "{stderr}");
    assert!(
        stderr.contains("left /dev/null untouched: it is not a regular file"),
        "{stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "an empty input passed through must leave stdout empty, not {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// A standard input opened write-only on the archive reads nothing through that
/// descriptor, so it is not an input the archive could destroy. It must fail as the
/// unreadable standard input it is — exit `2`, the `EBADF` read error — and leave
/// the archive as it was, not be reported as a collision.
#[test]
#[cfg(unix)]
fn a_write_only_stdin_on_the_archive_is_a_read_failure_not_a_collision() {
    let dir = scratch_dir("write-only-stdin-on-archive");
    let good = dir.join("good.json");
    let archive = dir.join("a.tkfd");
    seed_real_archive(&good, &archive);
    let seeded = fs::read(&archive).expect("read the seeded archive");
    let stdin = fs::OpenOptions::new()
        .append(true)
        .open(&archive)
        .expect("open the archive write-only");
    let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(["compress", "--archive", path_str(&archive)])
        .stdin(Stdio::from(stdin))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .expect("run tokfold");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.starts_with("tokfold: reading standard input: "),
        "{stderr}"
    );
    assert!(!stderr.contains("redirected"), "{stderr}");
    assert_eq!(fs::read(&archive).expect("reread the archive"), seeded);
}

/// An input that does not exist is not a file the archive could destroy, even when
/// `--archive` spells the same path — and neither is a dangling symlink. The read
/// must fail with its real reason, as in `0.0.1`, not be called a collision.
#[test]
fn a_missing_input_named_as_its_own_archive_is_a_read_failure() {
    let dir = scratch_dir("missing-input-as-archive");
    let missing = dir.join("nope");
    let dangling = dir.join("dangling");
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("absent-target"), &dangling)
        .expect("create a dangling symlink");
    let paths: &[&Path] = if cfg!(unix) {
        &[&missing, &dangling]
    } else {
        &[&missing]
    };
    for path in paths {
        let out = run_tokfold_without_stdin(&[
            "compress",
            "--input",
            path_str(path),
            "--archive",
            path_str(path),
        ]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{stderr}");
        assert!(
            stderr.starts_with(&format!("tokfold: reading input file {}: ", path.display())),
            "{stderr}"
        );
        assert!(!stderr.contains("name the same file"), "{stderr}");
    }
}

/// `--archive /dev/stdin` over a standard input opened read-only on the input — with
/// the input also named by `--input`, and without it: on
/// macOS the path reopens that descriptor, the write-only open the archive needs is
/// refused, and nothing written through it could reach the input — so a rejected
/// pass passes the input through and exits `0`, as `0.0.1` did, rather than being
/// refused as a collision. Linux reopens the file itself, writably, so there it is a
/// real collision and is refused. Either way the input is left as it was.
#[test]
#[cfg(unix)]
fn a_read_only_descriptor_spelling_of_the_archive_is_not_a_collision() {
    let dir = scratch_dir("read-only-descriptor-archive");
    let input = dir.join("bad.txt");
    fs::write(&input, b"not json").expect("write the input");
    let named: &[&str] = &["--input", path_str(&input)];
    for input_args in [named, &[]] {
        let mut args = vec!["compress"];
        args.extend_from_slice(input_args);
        args.extend_from_slice(&["--archive", "/dev/stdin"]);
        let out = run_tokfold_on(
            &args,
            Stdio::from(fs::File::open(&input).expect("open the input read-only")),
            fs::File::create(dir.join("out.txt")).expect("create a distinct stdout"),
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        if cfg!(target_os = "macos") {
            assert_eq!(out.status.code(), Some(0), "{args:?}: {stderr}");
            assert!(!stderr.contains("the same file"), "{args:?}: {stderr}");
            assert!(!stderr.contains("on standard input"), "{args:?}: {stderr}");
            assert_eq!(
                fs::read(dir.join("out.txt")).expect("read the output"),
                b"not json"
            );
        } else {
            assert_eq!(out.status.code(), Some(2), "{args:?}: {stderr}");
        }
        assert_eq!(fs::read(&input).expect("reread the input"), b"not json");
    }
}

/// `--input /dev/stdin` over a standard input opened write-only on the archive: on
/// macOS the read-only open the input read makes is refused, so there is no input to
/// protect and the honest failure is that read's own `Permission denied`, as in
/// `0.0.1`. Linux reopens the file itself, readably, so there the archive would
/// overwrite what is read and the run is refused as a collision. Either way the
/// archive is left as it was.
#[test]
#[cfg(unix)]
fn a_write_only_stdin_spelled_as_the_input_is_a_read_failure_on_macos() {
    let dir = scratch_dir("write-only-stdin-as-input");
    let good = dir.join("good.json");
    let archive = dir.join("a.tkfd");
    seed_real_archive(&good, &archive);
    let seeded = fs::read(&archive).expect("read the seeded archive");
    let out = run_tokfold_on(
        &[
            "compress",
            "--input",
            "/dev/stdin",
            "--archive",
            path_str(&archive),
        ],
        Stdio::from(append_to(&archive)),
        fs::File::create(dir.join("out.txt")).expect("create a distinct stdout"),
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    if cfg!(target_os = "macos") {
        assert!(
            stderr.starts_with("tokfold: reading input file /dev/stdin: "),
            "{stderr}"
        );
        assert!(!stderr.contains("name the same file"), "{stderr}");
    } else {
        assert!(stderr.contains("name the same file"), "{stderr}");
    }
    assert_eq!(fs::read(&archive).expect("reread the archive"), seeded);
}

/// `--input /dev/stdout` over a standard output opened for appending to a file: on
/// macOS the read-only open the input read makes is refused, so nothing is read from
/// that file and nothing written to it can be the input. The run fails on that read,
/// with `0.0.1`'s `Permission denied`, rather than being called output-into-input.
/// Linux reopens the file itself, readably, so there it is refused as output into
/// input. Either way the file is left as it was.
#[test]
#[cfg(unix)]
fn a_write_only_stdout_spelled_as_the_input_is_a_read_failure_on_macos() {
    let dir = scratch_dir("write-only-stdout-as-input");
    let target = dir.join("t.json");
    fs::write(&target, COMPRESSIBLE_JSON).expect("write the file");
    let out = run_tokfold_on(
        &["compress", "--input", "/dev/stdout"],
        Stdio::null(),
        append_to(&target),
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    if cfg!(target_os = "macos") {
        assert!(
            stderr.starts_with("tokfold: reading input file /dev/stdout: "),
            "{stderr}"
        );
        assert!(!stderr.contains("redirected"), "{stderr}");
    } else {
        assert!(stderr.contains("redirected"), "{stderr}");
    }
    assert_eq!(
        fs::read(&target).expect("reread the file"),
        COMPRESSIBLE_JSON
    );
}

/// The length shortcut behind a descriptor spelling settles only what is *shorter*
/// than the magic. A file of exactly four bytes is long enough to be one, so it is
/// read: `TKFD` behind a read-write descriptor is a stale archive that cannot be
/// removed, and four bytes behind a write-only descriptor cannot be read to rule one
/// out. Both are refused at exit `2`. macOS only, like the other descriptor-slot tests.
#[test]
#[cfg(target_os = "macos")]
fn a_four_byte_file_behind_a_descriptor_spelling_is_read_not_assumed_foreign() {
    let dir = scratch_dir("descriptor-slot-four-bytes");

    let magic = dir.join("magic.tkfd");
    fs::write(&magic, b"TKFD").expect("seed the four-byte magic");
    let out = compress_into_descriptor_3("<>", &magic, b"not json");
    assert_eq!(
        out.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"", "nothing may pass through beside the magic");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("so it cannot be removed"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read(&magic).expect("reread the slot"), b"TKFD");

    let log = dir.join("log");
    fs::write(&log, b"abcd").expect("seed four bytes");
    let out = compress_into_descriptor_3(">>", &log, b"not json");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout, b"");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("and not passed through: inspecting the archive path /dev/fd/3"),
        "{stderr}"
    );
    assert_eq!(fs::read(&log).expect("reread the log"), b"abcd");
}

/// A successful pass whose archive path cannot even be `stat`ed for a reason other
/// than "not there" fails on that inspection, not on the open that would follow it:
/// here a regular file is used as a directory (`ENOTDIR`). The message names the
/// step that failed, and nothing reaches stdout.
#[test]
#[cfg(unix)]
fn an_archive_path_that_cannot_be_inspected_fails_the_successful_pass_on_the_inspection() {
    let dir = scratch_dir("archive_path_not_a_directory");
    let input = dir.join("good.json");
    fs::write(&input, COMPRESSIBLE_JSON).expect("write the compressible input");
    let not_a_dir = dir.join("plain");
    fs::write(&not_a_dir, b"x").expect("write the plain file");
    let archive = not_a_dir.join("a.tkfd");

    let out = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&input),
        "--archive",
        path_str(&archive),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(out.stdout.is_empty(), "no rendering without its archive");
    assert!(
        stderr.contains(&format!(
            "inspecting the archive path {}",
            path_str(&archive)
        )),
        "{stderr}"
    );
    assert_eq!(fs::read(&not_a_dir).expect("reread the plain file"), b"x");
}

/// A directory at the archive path of a *rejected* pass is fatal, where a FIFO at the
/// same path is not: the clearing admits a directory on purpose -- the slot check
/// `clear_stale_archive` delegates to, `inspect_archive_slot`, settles `NotAFile` on
/// `!meta.is_file() && !meta.is_dir()`, so a directory goes on to the magic probe, where
/// `File::open` succeeds on it and `read_exact` fails with `EISDIR`. (The `is_file() ||
/// is_dir()` spelling is `write_file`'s, which governs the *successful* pass's half of
/// this pair.) So the passthrough that a rejected input would otherwise get is lost --
/// exit `2` with nothing on stdout --
/// while `a_fifo_at_the_archive_path_neither_hangs_nor_is_removed` shows the other
/// member of "not a regular file" passing through at exit `0`. The directory is left
/// exactly as it was; nothing in it is read or removed.
///
/// The error number is asserted because a message's number is a claim of its own: 21 is
/// `EISDIR` on both macOS and Linux, which is as far as `cfg(unix)` reaches here.
#[test]
#[cfg(unix)]
fn a_directory_at_the_archive_path_of_a_rejected_pass_costs_the_passthrough() {
    let dir = scratch_dir("archive_path_is_a_directory_rejected");
    let input = dir.join("broken.json");
    fs::write(&input, b"not json").expect("write the rejected input");
    let archive = dir.join("slot");
    fs::create_dir(&archive).expect("create the directory slot");
    fs::write(archive.join("inside"), b"kept").expect("seed a file inside the slot");

    let out = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&input),
        "--archive",
        path_str(&archive),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(
        out.stdout.is_empty(),
        "the rejected document is lost, unlike the FIFO case: {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        stderr.contains(&format!(
            "and not passed through: inspecting the archive path {}: Is a directory (os error 21)",
            path_str(&archive)
        )),
        "the refusal must name the step, the path and the platform error: {stderr}"
    );
    assert!(
        !stderr.contains("not a regular file"),
        "a directory is admitted by the clearing, not refused by it: {stderr}"
    );
    assert!(archive.is_dir(), "the directory must be left where it was");
    assert_eq!(
        fs::read(archive.join("inside")).expect("reread the file inside the slot"),
        b"kept"
    );
}

/// A directory at the archive path of a successful pass is not refused as "not a
/// regular file": it falls through to the open, so the caller sees the platform's own
/// diagnostic, as `write_file` documents. Nothing reaches stdout and the directory is
/// left as it was.
#[test]
#[cfg(unix)]
fn a_directory_at_the_archive_path_of_a_successful_pass_reports_the_platform_error() {
    let dir = scratch_dir("archive_path_is_a_directory");
    let input = dir.join("good.json");
    fs::write(&input, COMPRESSIBLE_JSON).expect("write the compressible input");
    let archive = dir.join("slot");
    fs::create_dir(&archive).expect("create the directory slot");

    let out = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&input),
        "--archive",
        path_str(&archive),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(out.stdout.is_empty(), "no rendering without its archive");
    assert!(
        stderr.contains(&format!("writing archive to {}", path_str(&archive)))
            && stderr.contains("Is a directory")
            && !stderr.contains("not a regular file"),
        "{stderr}"
    );
    assert!(archive.is_dir());
}

/// Every fixture in this file must sit under a root this process owns alone.
///
/// The two helpers are the only places that name the temp directory, so a revert to
/// the shared path shows up here: `fixture_root` must end in this process's id, and
/// both `archive_path` and `scratch_dir` must build on it rather than on
/// `CARGO_TARGET_TMPDIR` itself.
#[test]
fn every_fixture_path_sits_under_a_root_named_for_this_process() {
    let root = fixture_root();
    assert_eq!(
        root.parent(),
        Some(Path::new(env!("CARGO_TARGET_TMPDIR"))),
        "the root belongs directly under the integration-test temp directory"
    );
    assert_eq!(
        root.file_name().and_then(|name| name.to_str()),
        Some(std::process::id().to_string().as_str()),
        "the root must be keyed on the process id, or two instances share it"
    );
    assert!(root.is_dir(), "the root is created before any fixture");

    assert_eq!(
        archive_path("fixture-root-check.tkfd"),
        root.join("fixture-root-check.tkfd"),
        "an archive path goes through the root"
    );
    let scratch = scratch_dir("fixture-root-check");
    assert_eq!(
        scratch,
        root.join("fixture-root-check"),
        "a scratch directory goes through the root"
    );
}

/// Two instances of this suite must not wipe each other's fixtures.
///
/// While the root was shared, a test that starts by wiping its own fixture directory
/// wiped the directory of every other instance using that name, and the gate's own
/// two legs are two such instances: run concurrently, both came back red. Drive the
/// narrowest case there is — one fixture-owning test, in two children of this very
/// binary, at the same time — and require both to pass. Hand-reverting
/// `fixture_root` to `CARGO_TARGET_TMPDIR` itself fails this test, since the two
/// children then race over one `stale_archive` directory.
#[test]
fn two_instances_of_this_suite_do_not_wipe_each_others_fixtures() {
    let exe = std::env::current_exe().expect("the path of this test binary");
    let mut children: Vec<Child> = (0..2)
        .map(|_| {
            Command::new(&exe)
                .args([
                    "--exact",
                    "a_rejected_compress_deletes_the_archive_an_earlier_run_left_behind",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn a second instance of this suite")
        })
        .collect();

    for child in &mut children {
        assert!(
            finished_within_ten_seconds(child),
            "an instance was still running after ten seconds"
        );
    }
    for child in children {
        let out = child
            .wait_with_output()
            .expect("collect a concurrent instance's output");
        assert!(
            out.status.success(),
            "a concurrent instance failed: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// A successful pass writes the file at the end of a symlink chain, not the links.
///
/// `docs/threat-model.md` says both the write and the clearing resolve a symlink at
/// the archive path and act on its target — "through a chain `l1 -> l2 -> real` it is
/// `real` that is written or removed, and both links survive". Only the removing half
/// was held, by `a_symlink_chain_at_the_archive_path_names_the_file_it_resolves_to`;
/// a conjunction is a claim about both operations, so drive the writing half too.
/// Drive it at the member the sentence does not exclude and the removing test cannot
/// reach — a chain whose end does not exist yet, where `create(true)` decides where
/// the file is born — and then at the same chain again, now overwriting. Measured
/// against `cargo build --release -p tokfold-cli` + `--workspace --all-features`
/// (SHA-1 `ca2cfc4a…`, which commit `166873f` builds — measured 2026-10-14) on
/// 2026-10-10: both land in `real`, both links stay links, and
/// `expand` reads the original back out of `real`. `cfg(unix)` because the fixture is
/// two `std::os::unix::fs::symlink` calls, which do not compile off Unix.
#[cfg(unix)]
#[test]
fn a_successful_pass_writes_through_a_symlink_chain_and_keeps_both_links() {
    let dir = scratch_dir("symlink_chain_write");
    let input = dir.join("good.json");
    let real = dir.join("real.tkfd");
    let middle = dir.join("l2.tkfd");
    let link = dir.join("l1.tkfd");
    fs::write(&input, COMPRESSIBLE_JSON).expect("write the compressible input");
    std::os::unix::fs::symlink(&real, &middle).expect("link to the archive");
    std::os::unix::fs::symlink(&middle, &link).expect("link to the link");
    assert!(
        !real.exists(),
        "the chain must dangle first: that is the half the removing test cannot reach"
    );

    for pass in ["a dangling chain", "an existing file at the end"] {
        let out = run_tokfold_without_stdin(&[
            "compress",
            "--input",
            path_str(&input),
            "--archive",
            path_str(&link),
        ]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{pass}: {stderr}");
        assert_eq!(
            fs::read(&real)
                .expect("read the archive at the end of the chain")
                .get(..4),
            Some(&b"TKFD"[..]),
            "{pass}: the archive must be born at the end of the chain"
        );
        assert!(
            fs::symlink_metadata(&middle).is_ok_and(|meta| meta.file_type().is_symlink())
                && fs::symlink_metadata(&link).is_ok_and(|meta| meta.file_type().is_symlink()),
            "{pass}: neither link is what was written"
        );
        let archive = fs::read(&real).expect("read the archive");
        let expanded = run_tokfold(&["expand"], &archive);
        assert_eq!(
            expanded.stdout,
            COMPRESSIBLE_JSON,
            "{pass}: the archive at the end of the chain must restore the input: {}",
            String::from_utf8_lossy(&expanded.stderr)
        );
    }
}

/// `write_file`'s `metadata` follows a symlink, so a link aimed at a FIFO is refused.
///
/// The comment above that check says so in those words, and it is the whole reason the
/// check is a `metadata` and not a `symlink_metadata`: a `symlink_metadata` would see
/// a symlink, which is neither a regular file nor a directory, and refuse every link —
/// including the chain the test above requires to work. Nothing drove a link aimed at
/// a file type the check rejects. Measured against the same build as the test above:
/// exit `2`, nothing on standard output, and the refusal names the path the caller
/// typed — the link — because that is the path `metadata` was asked about and no write
/// ever happened. Both the link and the FIFO are left where they were. `cfg(unix)`
/// because `std::os::unix::fs::symlink` does not compile off Unix, and a FIFO is POSIX.
#[cfg(unix)]
#[test]
fn a_symlink_aimed_at_a_fifo_is_refused_by_the_write_path() {
    let dir = scratch_dir("symlink_to_fifo_archive");
    let input = dir.join("good.json");
    let fifo = dir.join("pipe");
    let link = dir.join("link.tkfd");
    fs::write(&input, COMPRESSIBLE_JSON).expect("write the compressible input");
    let made = Command::new("mkfifo")
        .arg(path_str(&fifo))
        .status()
        .is_ok_and(|status| status.success());
    if !made {
        return; // no `mkfifo` on this box; nothing to assert about
    }
    std::os::unix::fs::symlink(&fifo, &link).expect("link to the fifo");

    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args([
            "compress",
            "--input",
            path_str(&input),
            "--archive",
            path_str(&link),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokfold");
    assert!(
        finished_within_ten_seconds(&mut child),
        "a link aimed at a FIFO blocked the write; the refusal is what keeps it from \
         hanging, so a hang here is the finding"
    );
    let out = child
        .wait_with_output()
        .expect("collect the child's output");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "an archive that cannot be written is an I/O failure, exit 2: {stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "the rendering must not be emitted when the archive it recovers was never \
         written: {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        stderr.contains(&format!(
            "refusing to write the archive to {}: it is not a regular file",
            path_str(&link)
        )),
        "the refusal must name the operation and the path the caller typed: {stderr}"
    );
    assert!(
        fs::symlink_metadata(&link).is_ok_and(|meta| meta.file_type().is_symlink()),
        "the refused link must be left where it was"
    );
    assert!(
        fs::symlink_metadata(&fifo).is_ok(),
        "the FIFO behind the link must be left where it was"
    );
}

/// A new archive is asked for mode `0600` whatever the input's mode is, and an overwrite
/// keeps the file's own: *Archive path handling* in `docs/threat-model.md`.
///
/// std cannot set a umask, so each pass runs under `sh -c 'umask N; …'`. `cfg(unix)`
/// because `PermissionsExt` does not compile off Unix.
#[cfg(unix)]
#[test]
fn a_new_archive_is_its_owners_alone_and_an_existing_one_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = scratch_dir("archive_umask");
    let input = dir.join("good.json");
    fs::write(&input, COMPRESSIBLE_JSON).expect("write the compressible input");
    // Wider than the archive must be, so that a copied mode would show.
    fs::set_permissions(&input, fs::Permissions::from_mode(0o644)).expect("widen the input");

    let quote = |path: &Path| {
        let text = path_str(path).to_string();
        assert!(
            !text.contains('\''),
            "a fixture path with a quote in it would break the script: {text}"
        );
        format!("'{text}'")
    };
    let drive = |umask: &str, archive: &Path| -> Output {
        let script = format!(
            "umask {umask}; exec {} compress --input {} --archive {}",
            quote(Path::new(env!("CARGO_BIN_EXE_tokfold"))),
            quote(&input),
            quote(archive),
        );
        Command::new("sh")
            .arg("-c")
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("run tokfold under a umask")
    };
    let mode_of = |path: &Path| {
        fs::metadata(path)
            .expect("stat the file whose mode this reads")
            .permissions()
            .mode()
            & 0o777
    };

    // The umask can only narrow the mode asked for: `277` leaves the owner no write bit.
    for (umask, expected) in [
        ("022", 0o600),
        ("077", 0o600),
        ("000", 0o600),
        ("277", 0o400),
    ] {
        let archive = dir.join(format!("u{umask}.tkfd"));
        let out = drive(umask, &archive);
        assert!(
            out.status.success(),
            "umask {umask}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(mode_of(&archive), expected, "umask {umask}");
    }

    let existing = dir.join("existing.tkfd");
    fs::write(&existing, b"").expect("create the file the pass will overwrite");
    fs::set_permissions(&existing, fs::Permissions::from_mode(0o666)).expect("widen the mode");
    let out = drive("077", &existing);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        mode_of(&existing),
        0o666,
        "an overwrite re-applies no mode, so the file's own survives the umask"
    );
    assert_eq!(
        fs::read(&existing).expect("read the archive").get(..4),
        Some(&b"TKFD"[..]),
        "the overwrite must actually have happened for the mode above to mean anything"
    );
}

/// A Claude Code `PostToolUse` event for an MCP tool whose result is `response`, as the
/// JSON text Claude Code writes on the hook's standard input.
fn hook_event(response: &str) -> Vec<u8> {
    tokfold_mcp::json::Object::new()
        .set("session_id", tokfold_mcp::json::Value::string("s"))
        .set(
            "hook_event_name",
            tokfold_mcp::json::Value::string("PostToolUse"),
        )
        .set(
            "tool_name",
            tokfold_mcp::json::Value::string("mcp__demo__query"),
        )
        .set("tool_input", tokfold_mcp::json::Object::new().build())
        .set("tool_response", tokfold_mcp::json::Value::string(response))
        .set("tool_use_id", tokfold_mcp::json::Value::string("toolu_1"))
        .build()
        .to_string()
        .into_bytes()
}

/// The hook's whole job, through the binary: an MCP result the grid encoder shrinks
/// comes back as exactly the object Claude Code reads, carrying exactly what
/// `tokfold compress` prints for the same text, and nothing goes to standard error.
#[test]
fn hook_replaces_a_compressible_mcp_result_with_its_rendering() {
    let text = std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8 fixture");
    let out = run_tokfold(&["hook"], &hook_event(text));
    assert_eq!(out.status.code(), Some(0));
    assert!(
        out.stderr.is_empty(),
        "{:?}",
        String::from_utf8_lossy(&out.stderr)
    );

    let stdout = String::from_utf8(out.stdout).expect("the reply is UTF-8");
    assert!(
        stdout.ends_with('\n') && stdout.matches('\n').count() == 1,
        "{stdout:?}"
    );
    let reply = tokfold_mcp::json::parse(stdout.trim_end()).expect("the reply is JSON");
    let inner = reply.get("hookSpecificOutput").expect("hookSpecificOutput");
    assert_eq!(
        inner.get("hookEventName").and_then(|v| v.as_str()),
        Some("PostToolUse")
    );
    let updated = inner
        .get("updatedToolOutput")
        .and_then(|v| v.as_str())
        .expect("updatedToolOutput is a string");

    let compressed = run_tokfold(&["compress"], COMPRESSIBLE_JSON);
    assert_eq!(updated.as_bytes(), &compressed.stdout[..]);
    assert!(updated.as_bytes().starts_with(SENTINEL_PREFIX));
    assert!(updated.len() < text.len(), "a replacement must be shorter");
}

/// A result of several blocks through the binary: prose, a table, an image and a table
/// again. The reply is the array with the two tables' texts replaced by what
/// `tokfold compress` prints, everything else byte for byte as it came, and the log is
/// one line that sums the two.
#[test]
fn hook_replaces_only_the_winning_blocks_of_a_result() {
    let dir = scratch_dir("hook_blocks");
    let log = dir.join("hook.jsonl");
    let quoted = |text: &[u8]| {
        tokfold_mcp::json::Value::string(std::str::from_utf8(text).expect("utf-8")).to_string()
    };
    let blocks = |table: &str| {
        format!(
            r#"[{{"type":"text","text":"Found:"}},{{"type":"text","text":{table},"annotations":{{"priority":0.5}}}},{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}}}},{{"type":"text","text":{table}}}]"#
        )
    };
    let event = format!(
        r#"{{"hook_event_name":"PostToolUse","tool_name":"mcp__demo__query","tool_response":{}}}"#,
        blocks(&quoted(COMPRESSIBLE_JSON))
    );
    let out = run_tokfold(&["hook", "--log", path_str(&log)], event.as_bytes());
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty(), "{out:?}");

    let compressed = run_tokfold(&["compress"], COMPRESSIBLE_JSON);
    assert_eq!(
        String::from_utf8(out.stdout).expect("utf-8"),
        format!(
            "{{\"hookSpecificOutput\":{{\"hookEventName\":\"PostToolUse\",\"updatedToolOutput\":{}}}}}\n",
            blocks(&quoted(&compressed.stdout))
        )
    );
    assert_eq!(
        fs::read_to_string(&log).expect("read the log"),
        "{\"tool\":\"mcp__demo__query\",\"outcome\":\"replaced\",\"encoder\":\"grid\",\
         \"bytesBefore\":306,\"bytesAfter\":162,\"estTokensBefore\":112,\"estTokensAfter\":80,\
         \"realTokensBefore\":null,\"realTokensAfter\":null,\"texts\":3,\"outcomeTexts\":2}\n"
    );
}

/// Every reason to leave a result alone ends the same way through the binary: nothing
/// on standard output, nothing on standard error, exit `0`. The passthrough case is
/// the one that matters most — its rendering is the result itself.
#[test]
fn hook_leaves_every_other_result_alone_silently_and_exits_zero() {
    let bash_shaped = br#"{"hook_event_name":"PostToolUse","tool_name":"Bash","tool_response":{"stdout":"[1,2,3]","stderr":"","interrupted":false,"isImage":false}}"#;
    let pre_tool_use = String::from_utf8(hook_event(
        std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8 fixture"),
    ))
    .expect("utf-8 event")
    .replace("PostToolUse", "PreToolUse");
    let cases: [(&str, Vec<u8>); 8] = [
        ("passthrough", hook_event("\"a short string\"")),
        ("not JSON", hook_event("plain text, not JSON")),
        ("empty result", hook_event("")),
        ("object result", bash_shaped.to_vec()),
        ("other event", pre_tool_use.into_bytes()),
        ("empty stdin", Vec::new()),
        ("garbage stdin", b"not json at all".to_vec()),
        ("invalid UTF-8", b"\xff\xfe{}".to_vec()),
    ];
    for (name, stdin) in cases {
        let out = run_tokfold(&["hook"], &stdin);
        assert_eq!(out.status.code(), Some(0), "{name}");
        assert!(
            out.stdout.is_empty(),
            "{name}: {:?}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            out.stderr.is_empty(),
            "{name}: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// `--profile` reaches the engine: `conservative` has no table encoder and minify
/// finds nothing to remove in compact JSON, so the result `balanced` replaces stands.
#[test]
fn hook_honours_the_profile_flag() {
    let event = hook_event(std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8 fixture"));
    let out = run_tokfold(&["hook", "--profile", "conservative"], &event);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let out = run_tokfold(&["hook", "--profile", "balanced"], &event);
    assert_ne!(String::from_utf8_lossy(&out.stdout), "");
}

/// A table array the byte rule and the token rule disagree on: its grid rendering is
/// shorter (40 bytes against 57) and costs more real tokens (31 against 30, in both
/// `cl100k` and `o200k`).
const SHORTER_BUT_DEARER: &str = r#"[{"n":9},{"n":0},{"n":9},{"n":3},{"n":8},{"n":5},{"n":6}]"#;

/// A table array the two exact tokenizers disagree on: its grid rendering (61 bytes
/// against 74) costs 34 real tokens in both, the input 34 in `cl100k` and 42 in
/// `o200k`, so the counts tie under one and the rendering wins under the other.
#[cfg(feature = "tiktoken")]
const TIES_IN_CL100K: &str =
    r#"[{"b":-3},{"b":-25,"a":-29},{"b":-32,"a":-54},{"b":-85,"a":-25},{"b":-84}]"#;

/// The default `--tokenizer heuristic` keeps the byte rule: a shorter rendering is
/// forwarded, whatever it costs in tokens.
#[test]
fn hook_compares_bytes_by_default() {
    let compressed = run_tokfold(&["compress"], SHORTER_BUT_DEARER.as_bytes());
    assert!(compressed.stdout.len() < SHORTER_BUT_DEARER.len());
    for args in [&["hook"][..], &["hook", "--tokenizer", "heuristic"]] {
        let out = run_tokfold(args, &hook_event(SHORTER_BUT_DEARER));
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert!(!out.stdout.is_empty(), "{args:?}");
    }
}

/// With an exact tokenizer the hook forwards a rendering only on strictly fewer real
/// tokens: the byte-shorter fixture is withheld under both, `COMPRESSIBLE_JSON` (54
/// tokens; its rendering 38 in both) is forwarded under both, and `TIES_IN_CL100K` is
/// withheld under `cl100k`, where the counts tie, and forwarded under `o200k`.
#[cfg(feature = "tiktoken")]
#[test]
fn hook_with_an_exact_tokenizer_replaces_only_on_fewer_tokens() {
    let compressible = std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8 fixture");
    for (tokenizer, input, replaced) in [
        ("cl100k", SHORTER_BUT_DEARER, false),
        ("o200k", SHORTER_BUT_DEARER, false),
        ("cl100k", compressible, true),
        ("o200k", compressible, true),
        ("cl100k", TIES_IN_CL100K, false),
        ("o200k", TIES_IN_CL100K, true),
    ] {
        let out = run_tokfold(&["hook", "--tokenizer", tokenizer], &hook_event(input));
        assert_eq!(out.status.code(), Some(0), "{tokenizer}");
        assert!(
            out.stderr.is_empty(),
            "{tokenizer}: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(!out.stdout.is_empty(), replaced, "{tokenizer} on {input}");
        if replaced {
            let reply = tokfold_mcp::json::parse(
                std::str::from_utf8(&out.stdout).expect("utf-8").trim_end(),
            )
            .expect("the reply is JSON");
            let updated = reply
                .get("hookSpecificOutput")
                .and_then(|h| h.get("updatedToolOutput"))
                .and_then(|v| v.as_str())
                .expect("updatedToolOutput");
            let compressed = run_tokfold(&["compress"], input.as_bytes());
            assert_eq!(updated.as_bytes(), &compressed.stdout[..]);
        }
    }
}

/// A build without `tiktoken` cannot count with `cl100k` or `o200k`. A running hook
/// reports no failure of its own, so it leaves every result alone, silently, with exit
/// `0` — even one the byte rule would replace. `--print-config` is a setup step, so it
/// refuses with exit `2` and prints no fragment that would install such a hook.
#[cfg(not(feature = "tiktoken"))]
#[test]
fn a_build_without_tiktoken_passes_through_but_refuses_to_print_the_config() {
    let event = hook_event(std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8 fixture"));
    for name in ["cl100k", "o200k"] {
        let out = run_tokfold(&["hook", "--tokenizer", name], &event);
        assert_eq!(out.status.code(), Some(0), "{name}");
        assert!(
            out.stdout.is_empty(),
            "{name}: {:?}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            out.stderr.is_empty(),
            "{name}: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );

        let config = run_tokfold_without_stdin(&["hook", "--print-config", "--tokenizer", name]);
        assert_eq!(config.status.code(), Some(2), "{name}");
        assert!(config.stdout.is_empty(), "{name}");
        assert_eq!(
            String::from_utf8_lossy(&config.stderr),
            format!(
                "tokfold: --tokenizer {name} needs a tokfold built with the `tiktoken` feature; this build has only the heuristic estimate\n"
            )
        );
    }
}

/// The command `--print-config` installs carries the flags it was given, so the
/// installed hook runs the way the setup step was asked for, and omits the defaults.
#[test]
fn hook_print_config_carries_non_default_flags_into_the_command() {
    let mut cases = vec![
        (
            vec!["--profile", "conservative"],
            "tokfold hook --profile conservative",
        ),
        (
            vec!["--profile", "balanced", "--tokenizer", "heuristic"],
            "tokfold hook",
        ),
    ];
    if cfg!(feature = "tiktoken") {
        cases.push((
            vec!["--profile", "aggressive", "--tokenizer", "o200k"],
            "tokfold hook --profile aggressive --tokenizer o200k",
        ));
        cases.push((
            vec!["--tokenizer", "cl100k"],
            "tokfold hook --tokenizer cl100k",
        ));
    }
    for (flags, command) in cases {
        let mut args = vec!["hook", "--print-config"];
        args.extend(&flags);
        let out = run_tokfold_without_stdin(&args);
        assert_eq!(out.status.code(), Some(0), "{flags:?}");
        let text = String::from_utf8(out.stdout).expect("utf-8");
        let settings = tokfold_mcp::json::parse(text.trim_end()).expect("the fragment is JSON");
        let installed = settings
            .get("hooks")
            .and_then(|h| h.get("PostToolUse"))
            .and_then(|a| a.as_array())
            .and_then(|a| a.first())
            .and_then(|e| e.get("hooks"))
            .and_then(|h| h.as_array())
            .and_then(|a| a.first())
            .and_then(|h| h.get("command"))
            .and_then(|c| c.as_str())
            .map(str::to_owned);
        assert_eq!(installed.as_deref(), Some(command), "{flags:?}");
    }
}

/// A hook whose reply cannot be delivered still reports no failure: a
/// read-only standard output loses the reply and the exit code stays `0`, and so does
/// an unreadable standard input. The setup command is not a hook run, so the same
/// output failure there is reported and exits `2`.
#[cfg(unix)]
#[test]
fn an_undeliverable_hook_reply_still_exits_zero_but_print_config_does_not() {
    let dir = scratch_dir("hook-read-only-stdout");
    let sink = dir.join("out");
    fs::write(&sink, b"").expect("create the sink");
    let event = dir.join("event.json");
    fs::write(
        &event,
        hook_event(std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8 fixture")),
    )
    .expect("write the event");

    let read_only = || fs::File::open(&sink).expect("open the sink read-only");
    let hook = run_tokfold_on(
        &["hook"],
        Stdio::from(fs::File::open(&event).expect("open the event")),
        read_only(),
    );
    assert_eq!(
        hook.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&hook.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&hook.stderr), "");

    // The input side's mirror: a standard input open for writing only is a read
    // failure, which every payload subcommand reports with `2`. A hook stays silent.
    let write_only = fs::OpenOptions::new()
        .write(true)
        .open(&event)
        .expect("open the event write-only");
    let unreadable = run_tokfold_on(
        &["hook"],
        Stdio::from(write_only),
        fs::File::create(dir.join("out2")).expect("create a writable sink"),
    );
    assert_eq!(
        unreadable.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&unreadable.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&unreadable.stderr), "");
    assert!(
        fs::read(dir.join("out2"))
            .expect("read the sink")
            .is_empty(),
        "an unreadable event must produce no reply"
    );

    let config = run_tokfold_on(&["hook", "--print-config"], Stdio::null(), read_only());
    assert_eq!(
        config.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&config.stderr)
    );
}

/// `--print-config` prints a `settings.json` object that installs the hook for every
/// MCP tool, and reads nothing from standard input.
#[test]
fn hook_print_config_prints_the_settings_fragment() {
    let out = run_tokfold_without_stdin(&["hook", "--print-config"]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).expect("utf-8");
    let settings = tokfold_mcp::json::parse(text.trim_end()).expect("the fragment is JSON");
    let entry = &settings
        .get("hooks")
        .and_then(|h| h.get("PostToolUse"))
        .and_then(|a| a.as_array())
        .and_then(|a| a.first())
        .expect("a PostToolUse entry");
    assert_eq!(
        entry.get("matcher").and_then(|m| m.as_str()),
        Some("mcp__.*")
    );
    let hook = &entry
        .get("hooks")
        .and_then(|h| h.as_array())
        .and_then(|a| a.first())
        .expect("a hook entry");
    assert_eq!(
        hook.get("command").and_then(|c| c.as_str()),
        Some("tokfold hook")
    );
}

/// The help screens say what a hook author needs before trusting it: the exit code is
/// always `0` once the arguments parse and `2` with a usage message when they do not,
/// and the exact object it prints.
#[test]
fn hook_help_states_its_contract() {
    let help = flatten(&run_tokfold_without_stdin(&["hook", "--help"]).stdout);
    for phrase in [
        "always 0 as a hook once its arguments parse",
        "exit 2 with a usage message before the event is read",
        "a --log path cannot be made absolute or is not UTF-8",
        "updatedToolOutput",
        "prints nothing",
        "--print-config exits 2",
        "left alone",
        "strictly fewer tokens",
        "each text block is judged on its own text",
        "cannot count with its --tokenizer",
    ] {
        assert!(
            help.contains(phrase),
            "`hook --help` omits {phrase:?}: {help}"
        );
    }
    let root = flatten(&run_tokfold_without_stdin(&["--help"]).stdout);
    assert!(root.contains("hook"), "{root}");
    assert!(root.contains("So is `hook`"), "{root}");
}

/// One synthetic Claude Code transcript for the `bench` tests: three requests on the
/// main chain, an MCP tool whose result the grid encoder shrinks, a built-in tool
/// whose result is a list of text parts, a sidechain record that must not be billed,
/// and a line that is not JSON.
///
/// Request usage is the same for all three: 10 input, 2 output, 100 cache reads and 40
/// one-hour cache writes. So the bill is 30 + 6 × 5 + 300 × 0.1 + 120 × 2 = 330 units
/// and the write multiplier is (30 + 240) / 150 = 1.8. The MCP result is followed by
/// two requests (written once, read once), the `Bash` result by one (written once).
fn bench_transcript() -> String {
    use tokfold_mcp::json::Value;
    let assistant = |request: &str, tool: Option<(&str, &str)>| {
        let content = tool.map_or_else(String::new, |(id, name)| {
            format!(r#"{{"type":"tool_use","id":"{id}","name":"{name}","input":{{}}}}"#)
        });
        format!(
            r#"{{"type":"assistant","requestId":"{request}","message":{{"usage":{{"input_tokens":10,"output_tokens":2,"cache_read_input_tokens":100,"cache_creation":{{"ephemeral_1h_input_tokens":40,"ephemeral_5m_input_tokens":0}}}},"content":[{content}]}}}}"#
        )
    };
    let json = Value::string(std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8"));
    [
        assistant("r1", Some(("t1", "mcp__srv__list"))),
        format!(
            r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t1","content":{json}}}]}}}}"#
        ),
        assistant("r2", Some(("t2", "Bash"))),
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","content":[{"type":"text","text":"secret-listing.txt"}]}]}}"#.to_owned(),
        assistant("r3", None),
        r#"{"isSidechain":true,"type":"assistant","requestId":"side","message":{"usage":{"input_tokens":999},"content":[]}}"#.to_owned(),
        "not json".to_owned(),
    ]
    .join("\n")
        + "\n"
}

/// A directory holding [`bench_transcript`] as `session.jsonl`, plus a file `bench`
/// must ignore because of its extension.
fn bench_dir(name: &str) -> PathBuf {
    let dir = scratch_dir(name);
    fs::create_dir_all(dir.join("project")).expect("create the project directory");
    fs::write(
        dir.join("project").join("session.jsonl"),
        bench_transcript(),
    )
    .expect("write the transcript");
    fs::write(dir.join("notes.txt"), "{\"not\":\"a transcript\"}\n").expect("write notes");
    dir
}

/// Run `bench` with `args` and no standard input, bounded at ten seconds, and return
/// its output.
///
/// The bound is what lets a `bench` that never returns — on a FIFO, say — fail its
/// test instead of stalling the run.
fn run_bench(args: &[&str]) -> Output {
    run_bench_within(args, Duration::from_secs(10))
}

/// How long a `bench` that loads an exact tokenizer is given.
///
/// Building a BPE table is slow in a debug build: measured on 2026-11-19 on an Apple
/// silicon Mac, one `bench --json --tokenizer` child over [`bench_dir`] took 1.06 s for
/// `cl100k` and 2.62 s for `o200k` unloaded in debug, 0.10 s and 0.09 s in release.
/// That test runs two such children and builds both tables in-process as well, and took
/// 8.07 s unloaded against the ten-second bound [`run_bench`] uses: running this file's
/// Rust 1.85 debug test binary 20 times, four at a time, the same day, that bound failed
/// [`bench_counts_with_an_exact_tokenizer`] in 12 of the 20 runs and nothing else. Its
/// subject is the numbers, not termination, so it waits longer; a hang still fails
/// rather than stalls.
#[cfg(feature = "tiktoken")]
const EXACT_TOKENIZER_BENCH_LIMIT: Duration = Duration::from_secs(120);

/// Run `bench` with `args` and no standard input, bounded at `limit`, and return its
/// output.
fn run_bench_within(args: &[&str], limit: Duration) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .arg("bench")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokfold");
    // Both pipes are tiny here, so polling before draining cannot deadlock.
    assert!(
        finished_within(&mut child, limit),
        "bench {args:?} did not finish within {limit:?}"
    );
    child.wait_with_output().expect("collect bench's output")
}

/// `bench --json` reports every number the model defines, each derived here from the
/// core crate rather than only pinned: the MCP result is replaced by its rendering, the
/// `Bash` list result is not, the sidechain request is not billed, and the shares follow
/// `W + r × (N − 1)` per token.
#[test]
#[allow(clippy::too_many_lines)] // one fixture, every field of the report
fn bench_json_reports_the_model_on_a_synthetic_transcript() {
    use tokfold_core::{Compressor, Config, HeuristicEstimator, Profile, TokenEstimator};
    use tokfold_mcp::json::{self, Value};

    let dir = bench_dir("bench_json");
    let out = run_bench(&["--json", path_str(&dir)]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).expect("utf-8 report");
    assert!(
        stdout.ends_with("}\n") && stdout.lines().count() == 1,
        "{stdout}"
    );
    let report = json::parse(stdout.trim_end()).expect("the report is JSON");
    let int = |value: &Value, key: &str| value.get(key).and_then(Value::as_i64);
    let float = |value: &Value, key: &str| match value.get(key) {
        Some(Value::Float(x)) => *x,
        #[allow(clippy::cast_precision_loss)]
        Some(Value::Int(n)) => *n as f64,
        other => panic!("{key} is not a number: {other:?}"),
    };

    let input = std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8");
    let rendering = Compressor::new(Config::builder().profile(Profile::Balanced).build())
        .compress(COMPRESSIBLE_JSON)
        .expect("the fixture compresses")
        .rendering;
    let est = |text: &str| i64::try_from(HeuristicEstimator.estimate(text)).expect("fits");
    let (mcp_before, mcp_after) = (est(input), est(&rendering));
    let bash = est("secret-listing.txt");
    assert!(mcp_after < mcp_before, "the fixture must be a real saving");
    assert_eq!(
        (mcp_before, mcp_after, bash),
        (56, 40, 6),
        "pinned derivation"
    );

    assert_eq!(
        report.get("tokenizer").and_then(Value::as_str),
        Some("heuristic")
    );
    assert_eq!(int(&report, "tokenizerId"), Some(0));
    assert_eq!(
        report.get("profile").and_then(Value::as_str),
        Some("balanced")
    );
    for (key, want) in [
        ("files", 1),
        ("skippedEntries", 0),
        ("unreadable", 0),
        ("records", 5),
        ("sidechainRecordsSkipped", 1),
        ("unparsedLines", 1),
        ("repeatedResults", 0),
        ("failedMcpResults", 0),
        ("compactions", 0),
    ] {
        assert_eq!(int(&report, key), Some(want), "{key}");
    }

    let tools = report
        .get("tools")
        .and_then(Value::as_array)
        .expect("tools");
    let names: Vec<_> = tools
        .iter()
        .map(|tool| tool.get("tool").and_then(Value::as_str))
        .collect();
    assert_eq!(
        names,
        [Some("mcp__srv__list"), Some("Bash")],
        "most tokens first"
    );
    let mcp = tools.first().expect("the mcp row");
    assert_eq!(mcp.get("hookMatcher").and_then(Value::as_bool), Some(true));
    assert_eq!(int(mcp, "tokensBefore"), Some(mcp_before));
    assert_eq!(int(mcp, "tokensAfter"), Some(mcp_after));
    assert_eq!(int(mcp, "replaced"), Some(1));
    let bash_row = tools.get(1).expect("the Bash row");
    assert_eq!(
        bash_row.get("hookMatcher").and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(int(bash_row, "tokensAfter"), Some(bash));
    assert_eq!(int(bash_row, "replaced"), Some(0));
    let total = report.get("total").expect("total");
    assert_eq!(int(total, "tokensBefore"), Some(mcp_before + bash));
    assert_eq!(int(total, "tokensAfter"), Some(mcp_after + bash));
    let hooked = report.get("hookMatched").expect("hookMatched");
    assert_eq!(int(hooked, "tokensBefore"), Some(mcp_before));

    let bill = report.get("bill").expect("bill");
    for (key, want) in [
        ("requests", 3),
        ("inputTokens", 30),
        ("cacheWrite5mTokens", 0),
        ("cacheWrite1hTokens", 120),
        ("cacheReadTokens", 300),
        ("outputTokens", 6),
    ] {
        assert_eq!(int(bill, key), Some(want), "bill.{key}");
    }
    let close = |got: f64, want: f64, what: &str| {
        assert!((got - want).abs() < 1e-9, "{what}: {got} != {want}");
    };
    close(float(bill, "units"), 330.0, "units");
    close(float(bill, "writeMultiplier"), 1.8, "writeMultiplier");
    #[allow(clippy::cast_precision_loss)]
    let (mb, ma, b) = (mcp_before as f64, mcp_after as f64, bash as f64);
    close(
        float(bill, "meanLaterRequests"),
        mb.mul_add(2.0, b) / (mb + b),
        "meanLaterRequests",
    );
    close(
        float(bill, "toolResultShare"),
        mb.mul_add(1.9, b * 1.8) / 330.0,
        "toolResultShare",
    );
    close(
        float(bill, "savingShare"),
        (mb - ma) * 1.9 / 330.0,
        "savingShare",
    );
    close(
        float(bill, "hookMatchedSavingShare"),
        (mb - ma) * 1.9 / 330.0,
        "hookMatchedSavingShare",
    );
}

/// `bench --json` explains its ratio: the results by class for the named profile, one
/// row per MCP server, and the three profiles side by side, each derived from the core
/// crate. The classes partition each row, and the servers sum to the hook-matched row.
#[test]
#[allow(clippy::too_many_lines)] // one fixture, three new sections
fn bench_json_breaks_the_ratio_down_by_class_server_and_profile() {
    use tokfold_core::{HeuristicEstimator, TokenEstimator};
    use tokfold_mcp::json::{self, Value};

    let dir = bench_dir("bench_json_classes");
    let out = run_bench(&["--json", path_str(&dir)]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stdout = String::from_utf8(out.stdout).expect("utf-8 report");
    let report = json::parse(stdout.trim_end()).expect("the report is JSON");
    let int = |value: &Value, key: &str| value.get(key).and_then(Value::as_i64);
    let get = |value: &'_ Value, key: &str| value.get(key).cloned().expect(key);
    let est = |text: &str| i64::try_from(HeuristicEstimator.estimate(text)).expect("fits");
    let (mcp_before, mcp_after) = (56, 40); // derived in the test above
    let bash = est("secret-listing.txt");

    let count = |class: &Value| (int(class, "results"), int(class, "tokensBefore"));
    let total = get(&get(&report, "total"), "classes");
    assert_eq!(count(&get(&total, "notJson")), (Some(1), Some(bash)));
    for empty in ["tooLarge", "tooDeep", "refusedOther", "passthrough"] {
        assert_eq!(count(&get(&total, empty)), (Some(0), Some(0)), "{empty}");
    }
    assert_eq!(
        get(&total, "alreadyReplaced").to_string(),
        r#"{"results":0,"tokensFound":0,"reconstructedTokensBefore":0,"foundOverReconstructed":null}"#
    );
    let not_shorter = get(&total, "notShorter");
    assert_eq!(count(&not_shorter), (Some(0), Some(0)));
    assert_eq!(int(&not_shorter, "renderingTokens"), Some(0));
    assert_eq!(
        not_shorter
            .get("encoders")
            .and_then(Value::as_array)
            .map(<[Value]>::len),
        Some(0)
    );
    let replaced = get(&total, "replaced");
    assert_eq!(count(&replaced), (Some(1), Some(mcp_before)));
    assert_eq!(int(&replaced, "renderingTokens"), Some(mcp_after));
    let encoders = replaced
        .get("encoders")
        .and_then(Value::as_array)
        .expect("encoders");
    assert_eq!(encoders.len(), 1, "{encoders:?}");
    let grid = encoders.first().expect("one encoder");
    // The name `stats --json` gives this encoder, not the text report's `e5-grid`.
    assert_eq!(grid.get("encoder").and_then(Value::as_str), Some("grid"));
    assert_eq!(int(grid, "encoderId"), Some(5));
    assert_eq!(count(grid), (Some(1), Some(mcp_before)));
    assert_eq!(int(grid, "renderingTokens"), Some(mcp_after));

    let hooked = get(&get(&report, "hookMatched"), "classes");
    assert_eq!(count(&get(&hooked, "notJson")), (Some(0), Some(0)));
    assert_eq!(
        count(&get(&hooked, "replaced")),
        (Some(1), Some(mcp_before))
    );
    let mcp_row = get(&report, "tools")
        .as_array()
        .and_then(|tools| tools.first().cloned())
        .expect("the mcp row");
    assert_eq!(get(&mcp_row, "classes"), hooked, "one tool, one server");

    let servers = get(&report, "servers");
    let servers = servers.as_array().expect("servers");
    assert_eq!(servers.len(), 1, "{servers:?}");
    let srv = servers.first().expect("one server");
    assert_eq!(srv.get("server").and_then(Value::as_str), Some("srv"));
    for (key, want) in [
        ("tools", 1),
        ("results", 1),
        ("tokensBefore", mcp_before),
        ("tokensAfter", mcp_after),
        ("replaced", 1),
    ] {
        assert_eq!(int(srv, key), Some(want), "servers[0].{key}");
    }
    assert_eq!(get(srv, "classes"), hooked);

    let profiles = get(&report, "profiles");
    let profiles = profiles.as_array().expect("profiles");
    let names: Vec<_> = profiles
        .iter()
        .map(|p| p.get("profile").and_then(Value::as_str))
        .collect();
    assert_eq!(
        names,
        [Some("conservative"), Some("balanced"), Some("aggressive")]
    );
    let saving = f64::from(u32::try_from(mcp_before - mcp_after).expect("saving")) * 1.9 / 330.0;
    for (profile, (replaced, total_after, hook_after, share)) in profiles.iter().zip([
        (0, mcp_before + bash, mcp_before, 0.0),
        (1, mcp_after + bash, mcp_after, saving),
        (1, mcp_after + bash, mcp_after, saving),
    ]) {
        for (key, after) in [("total", total_after), ("hookMatched", hook_after)] {
            let at = get(profile, key);
            assert_eq!(int(&at, "replaced"), Some(replaced), "{profile:?}.{key}");
            assert_eq!(int(&at, "tokensAfter"), Some(after), "{profile:?}.{key}");
            let got = match at.get("savingShare") {
                Some(Value::Float(x)) => *x,
                #[allow(clippy::cast_precision_loss)]
                Some(Value::Int(n)) => *n as f64,
                other => panic!("savingShare: {other:?}"),
            };
            assert!((got - share).abs() < 1e-9, "{profile:?}.{key}: {got}");
        }
    }
    // The named profile's entry repeats the bill's saving share.
    let balanced = get(profiles.get(1).expect("balanced"), "total");
    assert_eq!(
        balanced.get("savingShare"),
        get(&report, "bill").get("savingShare")
    );
}

/// The `distribution` key holds the median and the unchanged share under every profile,
/// for results of any size and for the large ones, on both sides of the hook matcher.
#[test]
fn bench_json_gives_the_distribution_of_the_results() {
    use tokfold_core::{HeuristicEstimator, TokenEstimator};
    use tokfold_mcp::json::{self, Value};

    // One more result, of the built-in tool: plain text of over 1 000 tokens.
    let dir = bench_dir("bench_distribution");
    let large = "word ".repeat(2_000);
    assert!(HeuristicEstimator.estimate(&large) >= 1_000);
    let transcript = bench_transcript()
        + r#"{"type":"assistant","requestId":"r4","message":{"content":[{"type":"tool_use","id":"t3","name":"Bash","input":{}}]}}"#
        + "\n"
        + &format!(
            r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t3","content":"{large}"}}]}}}}"#
        )
        + "\n";
    fs::write(dir.join("project").join("session.jsonl"), transcript).expect("write");

    let out = run_bench(&["--json", path_str(&dir)]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stdout = String::from_utf8(out.stdout).expect("utf-8 report");
    let report = json::parse(stdout.trim_end()).expect("the report is JSON");
    let distribution = report.get("distribution").expect("distribution");
    let int = |value: &Value, key: &str| value.get(key).and_then(Value::as_i64);
    assert_eq!(
        distribution.get("tokenizer").and_then(Value::as_str),
        Some("heuristic")
    );
    assert_eq!(int(distribution, "largeFromTokens"), Some(1_000));
    for key in ["result", "medianRatio", "unchanged"] {
        let text = distribution.get("definitions").and_then(|d| d.get(key));
        assert!(text.and_then(Value::as_str).is_some(), "{key}: {text:?}");
    }

    let profiles = distribution
        .get("profiles")
        .and_then(Value::as_array)
        .expect("profiles");
    let names: Vec<_> = profiles
        .iter()
        .map(|p| p.get("profile").and_then(Value::as_str))
        .collect();
    assert_eq!(
        names,
        [Some("conservative"), Some("balanced"), Some("aggressive")]
    );
    let shrunk = 40.0 / 56.0; // the MCP result, as in the test of the breakdowns
    for (profile, (mcp_ratio, mcp_unchanged)) in
        profiles.iter().zip([(1.0, 1), (shrunk, 0), (shrunk, 0)])
    {
        // Of three results, two unchanged, the median is 1 whatever the third is.
        for (side, size, results, median, unchanged) in [
            ("total", "allSizes", 3, Some(1.0), 2 + mcp_unchanged),
            ("total", "large", 1, Some(1.0), 1),
            ("hookMatched", "allSizes", 1, Some(mcp_ratio), mcp_unchanged),
            ("hookMatched", "large", 0, None, 0),
        ] {
            let at = profile
                .get(side)
                .and_then(|s| s.get(size))
                .unwrap_or_else(|| panic!("{side}.{size}: {profile:?}"));
            assert_eq!(int(at, "results"), Some(results), "{side}.{size}");
            assert_eq!(int(at, "unchanged"), Some(unchanged), "{side}.{size}");
            let float = |key: &str| match at.get(key) {
                Some(Value::Float(x)) => Some(*x),
                #[allow(clippy::cast_precision_loss)]
                Some(Value::Int(n)) => Some(*n as f64),
                Some(Value::Null) => None,
                other => panic!("{side}.{size}.{key}: {other:?}"),
            };
            #[allow(clippy::cast_precision_loss)]
            let share = (results > 0).then_some(unchanged as f64 / results as f64);
            for (key, want) in [("medianRatio", median), ("unchangedShare", share)] {
                match (float(key), want) {
                    (Some(got), Some(want)) => {
                        assert!((got - want).abs() < 1e-9, "{side}.{size}.{key}: {got}");
                    }
                    (got, want) => assert_eq!(got, want, "{side}.{size}.{key}"),
                }
            }
        }
    }
}

/// A failed MCP call never reaches the hook. Its result is in the tool's row and the
/// total, out of every figure on the hook's side, and counted in both report forms.
#[test]
fn bench_leaves_a_failed_mcp_result_out_of_the_hook_side() {
    use tokfold_mcp::json::{self, Value};
    let dir = bench_dir("bench_failed");
    let report = |dir: &Path| {
        let out = run_bench(&["--json", path_str(dir)]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        json::parse(std::str::from_utf8(&out.stdout).expect("utf-8").trim_end()).expect("JSON")
    };
    let results = |report: &Value, key: &str| {
        report
            .get(key)
            .and_then(|row| row.get("results"))
            .and_then(Value::as_i64)
    };
    let ok = report(&dir);
    assert_eq!(results(&ok, "hookMatched"), Some(1));

    let failed = bench_transcript().replacen(
        r#""type":"tool_result","tool_use_id":"t1""#,
        r#""type":"tool_result","is_error":true,"tool_use_id":"t1""#,
        1,
    );
    fs::write(dir.join("project").join("session.jsonl"), failed).expect("write the transcript");
    let report = report(&dir);
    assert_eq!(
        report.get("failedMcpResults").and_then(Value::as_i64),
        Some(1)
    );
    assert_eq!(results(&report, "hookMatched"), Some(0));
    assert_eq!(report.get("tools"), ok.get("tools"));
    assert_eq!(report.get("total"), ok.get("total"));
    assert_eq!(
        report
            .get("servers")
            .and_then(Value::as_array)
            .map(<[Value]>::len),
        Some(0)
    );

    let out = run_bench(&[path_str(&dir)]);
    let text = String::from_utf8(out.stdout).expect("utf-8 report");
    assert!(
        text.contains(" 1 failed mcp__ results (in no hook matcher row), "),
        "{text}"
    );
}

/// The records of a subagent for the `bench` tests, every one a sidechain record: an MCP
/// result the grid encoder shrinks, a failed MCP call, a built-in tool's plain text, and
/// a second copy of the first result after a compaction.
fn bench_sidechain() -> String {
    use tokfold_mcp::json::Value;
    let json = Value::string(std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8"));
    let call = |id: &str, name: &str| {
        format!(
            r#"{{"isSidechain":true,"type":"assistant","requestId":"side-{id}","message":{{"usage":{{"input_tokens":999}},"content":[{{"type":"tool_use","id":"{id}","name":"{name}","input":{{}}}}]}}}}"#
        )
    };
    let result = |id: &str, more: &str, content: &str| {
        format!(
            r#"{{"isSidechain":true,"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"{id}"{more},"content":{content}}}]}}}}"#
        )
    };
    let table = json.to_string();
    [
        call("s1", "mcp__hidden__list"),
        result("s1", "", &table),
        call("s2", "mcp__hidden__get"),
        result("s2", r#","is_error":true"#, r#""hidden failure""#),
        call("s3", "HiddenTool"),
        result("s3", "", r#""hidden-listing.txt""#),
        r#"{"isSidechain":true,"type":"system","subtype":"compact_boundary"}"#.to_owned(),
        result("s1", "", &table),
    ]
    .join("\n")
        + "\n"
}

/// `value` without its `classes`, at any depth.
fn without_classes(value: &tokfold_mcp::json::Value) -> tokfold_mcp::json::Value {
    use tokfold_mcp::json::Value;
    match value {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .filter(|(key, _)| key.as_str() != "classes")
                .map(|(key, value)| (key.clone(), without_classes(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(without_classes).collect()),
        other => other.clone(),
    }
}

/// A transcript recorded with the hook installed: the main-chain and the sidechain result
/// are renderings. Each is in the class `alreadyReplaced`, with a reconstructed count
/// before, and every other figure is the one the same transcript gives when the texts do
/// not decode: the ratio rows, the servers, the distribution and the bill take them as
/// found.
#[test]
fn bench_counts_a_rendering_apart_and_changes_no_other_figure() {
    use tokfold_core::{Compressor, Config, HeuristicEstimator, TokenEstimator as _};
    use tokfold_mcp::json::{self, Value};

    let original = std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8");
    let rendering = Compressor::new(Config::default())
        .compress(COMPRESSIBLE_JSON)
        .expect("the fixture compresses")
        .rendering;
    assert!(rendering.as_bytes().starts_with(SENTINEL_PREFIX));
    // Another digit in the sentinel, so nothing decodes and no token count moves.
    let broken = rendering.replacen("#tkfd1 ", "#tkfd2 ", 1);
    assert_ne!(broken, rendering);
    let est = |text: &str| HeuristicEstimator.estimate(text);
    assert_eq!(est(&broken), est(&rendering));

    let dir = scratch_dir("bench_already_replaced");
    let reports = |text: &str| {
        let transcript = (bench_transcript() + &bench_sidechain()).replace(
            &Value::string(original).to_string(),
            &Value::string(text).to_string(),
        );
        fs::write(dir.join("session.jsonl"), transcript).expect("write the transcript");
        let run = |args: &[&str]| {
            let out = run_bench(args);
            assert_eq!(out.status.code(), Some(0), "{out:?}");
            String::from_utf8(out.stdout).expect("utf-8")
        };
        (
            json::parse(run(&["--json", path_str(&dir)]).trim_end()).expect("JSON"),
            run(&[path_str(&dir)]),
        )
    };
    let (with, text) = reports(&rendering);
    let (without, plain) = reports(&broken);

    assert_eq!(
        without_classes(&with).to_string(),
        without_classes(&without).to_string()
    );
    let (found, before) = (est(&rendering), est(original));
    let class = |report: &Value, path: &[&str]| {
        path.iter()
            .chain(&["classes", "alreadyReplaced"])
            .try_fold(report, |value, key| value.get(key))
            .expect("the class")
            .to_string()
    };
    #[allow(clippy::cast_precision_loss)]
    let ratio = found as f64 / before as f64;
    for path in [
        &["total"][..],
        &["hookMatched"],
        &["sidechain", "total"],
        &["sidechain", "hookMatched"],
    ] {
        assert_eq!(
            class(&with, path),
            format!(
                r#"{{"results":1,"tokensFound":{found},"reconstructedTokensBefore":{before},"foundOverReconstructed":{ratio}}}"#
            ),
            "{path:?}"
        );
        assert!(class(&without, path).starts_with(r#"{"results":0,"#));
    }

    // The text says that the count before is a reconstruction wherever it prints one.
    let note = format!(
        "  already replaced: 1 result holds a text that opens as a tokfold rendering and \
         decodes\n    (who wrote it is not known): {found} tokens as found, {before} with the \
         JSON it decodes to\n    in its place -- a reconstruction, not the original text -- \
         ratio {ratio:.4}. Every other\n    figure counts it as found and unchanged, under \
         all three profiles.\n"
    );
    for label in [
        "\nall tools:\n",
        "\nmcp__.* (hook matcher):\n",
        "\nsidechain, all tools:\n",
        "\nsidechain, mcp__.* (hook matcher):\n",
    ] {
        assert!(text.contains(&format!("{label}{note}")), "{label}: {text}");
    }
    assert!(!plain.contains("already replaced:"), "{plain}");
    assert!(!text.contains("item0"), "{text}");
}

/// A saved rendering is recognised in a payload directory too, and both forms of the
/// report say what its count before is.
#[test]
fn bench_payloads_counts_a_rendering_apart() {
    let dir = scratch_dir("bench_payloads_rendering");
    fs::write(dir.join("a.json"), "#tkfd1 min\n{\"a\":\"canary\"}\n").expect("write");
    fs::write(dir.join("b.json"), "#tkfd1 min\n{\"a\":").expect("write");
    let run = |args: &[&str]| {
        let out = run_bench(args);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let stdout = String::from_utf8(out.stdout).expect("utf-8");
        assert!(!stdout.contains("canary"), "{stdout}");
        stdout
    };
    let text = run(&["--payloads", path_str(&dir)]);
    assert!(
        text.contains("\nrefused:   1 by the engine under profile balanced"),
        "{text}"
    );
    assert!(
        text.contains("\nalready replaced: 1 result holds a text that opens as a tokfold"),
        "{text}"
    );
    assert!(
        text.contains("in its place -- a reconstruction, not the original text -- ratio "),
        "{text}"
    );
    let json = run(&["--payloads", "--json", path_str(&dir)]);
    assert!(
        json.contains(r#""alreadyReplaced":{"results":1,"tokensFound":"#),
        "{json}"
    );

    fs::copy(dir.join("a.json"), dir.join("c.json")).expect("copy the rendering");
    let text = run(&["--payloads", path_str(&dir)]);
    assert!(
        text.contains("\nalready replaced: 2 results hold a text that opens as a tokfold"),
        "{text}"
    );
    assert!(
        text.contains("\n  figure counts them as found and unchanged"),
        "{text}"
    );
}

/// A subagent's results get rows of their own and change no other figure: every key an
/// earlier report had is the same with them as without them, except the count of records
/// left out. They are read from the subagent's own file, as Claude Code lays it out, or
/// from the session's.
#[test]
fn bench_json_reports_sidechain_results_apart_and_leaves_the_rest_alone() {
    use tokfold_core::{HeuristicEstimator, TokenEstimator as _};
    use tokfold_mcp::json::{self, Value};

    let report = |dir: &Path| {
        let out = run_bench(&["--json", path_str(dir)]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let stdout = String::from_utf8(out.stdout).expect("utf-8");
        for hidden in ["hidden", "HiddenTool"] {
            assert!(!stdout.contains(hidden), "{hidden} leaked: {stdout}");
        }
        match json::parse(stdout.trim_end()).expect("JSON") {
            Value::Object(fields) => fields,
            other => panic!("not an object: {other:?}"),
        }
    };
    let int = |value: &Value, path: &[&str]| {
        path.iter()
            .try_fold(value, |value, key| value.get(key))
            .and_then(Value::as_i64)
    };

    let dir = bench_dir("bench_sidechain_json");
    let session = dir.join("project").join("session.jsonl");
    let without = report(&dir);
    let subagents = dir.join("project").join("session").join("subagents");
    fs::create_dir_all(&subagents).expect("create the subagents directory");
    let own_file = subagents.join("agent-x.jsonl");
    fs::write(&own_file, bench_sidechain()).expect("write the subagent's file");
    let apart = report(&dir);
    fs::remove_file(&own_file).expect("remove the subagent's file");
    fs::write(&session, bench_transcript() + &bench_sidechain()).expect("write");
    let together = report(&dir);

    let tokens = |text: &str| i64::try_from(HeuristicEstimator.estimate(text)).expect("fits");
    let rest = tokens("hidden failure") + tokens("hidden-listing.txt");
    for (with, files) in [(&apart, 2), (&together, 1)] {
        assert_eq!(with.len(), without.len());
        for ((key, value), (old_key, old)) in with.iter().zip(&without) {
            assert_eq!(key, old_key);
            match key.as_str() {
                "files" => assert_eq!(value.as_i64(), Some(files)),
                // The records the main-chain figures leave out: one before, eight more now.
                "sidechainRecordsSkipped" => {
                    assert_eq!((old.as_i64(), value.as_i64()), (Some(1), Some(9)));
                }
                "sidechain" => {
                    assert_eq!(int(old, &["records"]), Some(1));
                    assert_eq!(int(old, &["total", "results"]), Some(0));
                    for (path, want) in [
                        (&["records"][..], 9),
                        (&["repeatedResults"], 1),
                        (&["failedMcpResults"], 1),
                        (&["resultsWithIdInSeveralFiles"], 0),
                        (&["total", "results"], 3),
                        (&["total", "tokensBefore"], 56 + rest),
                        (&["total", "tokensAfter"], 40 + rest),
                        (&["total", "classes", "notJson", "results"], 2),
                        (&["hookMatched", "results"], 1),
                        (&["hookMatched", "tokensBefore"], 56),
                        (&["hookMatched", "tokensAfter"], 40),
                    ] {
                        assert_eq!(int(value, path), Some(want), "{path:?}");
                    }
                    assert_eq!(value.get("priced").and_then(Value::as_bool), Some(false));
                    let array = |value: Option<&Value>| {
                        value
                            .and_then(|value| value.get("profiles"))
                            .and_then(Value::as_array)
                            .expect("profiles")
                            .to_vec()
                    };
                    let profiles = array(Some(value));
                    let spreads = array(value.get("distribution"));
                    assert_eq!((profiles.len(), spreads.len()), (3, 3));
                    for ((profile, spread), (name, replaced)) in profiles
                        .iter()
                        .zip(&spreads)
                        .zip([("conservative", 0), ("balanced", 1), ("aggressive", 1)])
                    {
                        for (side, results, before) in
                            [("total", 3, 56 + rest), ("hookMatched", 1, 56)]
                        {
                            assert_eq!(profile.get("profile").and_then(Value::as_str), Some(name));
                            assert_eq!(int(profile, &[side, "replaced"]), Some(replaced));
                            assert_eq!(
                                int(profile, &[side, "tokensAfter"]),
                                Some(before - 16 * replaced)
                            );
                            assert_eq!(int(spread, &[side, "allSizes", "results"]), Some(results));
                            assert_eq!(
                                int(spread, &[side, "allSizes", "unchanged"]),
                                Some(results - replaced)
                            );
                        }
                    }
                }
                _ => assert_eq!(value, old, "{key}"),
            }
        }
    }
}

/// The text form: the section is the last one, says that nothing in it is priced, and
/// names no tool; without a result it is one line.
#[test]
fn bench_text_puts_sidechain_results_in_a_last_section() {
    let dir = bench_dir("bench_sidechain_text");
    let text = |dir: &Path| {
        let out = run_bench(&[path_str(dir)]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        String::from_utf8(out.stdout).expect("utf-8")
    };
    let none = text(&dir);
    assert!(
        none.ends_with(
            "\n\nsidechain (subagent) results: none counted in 1 sidechain records, 0 repeated\n"
        ),
        "{none}"
    );

    fs::write(dir.join("project").join("agent-x.jsonl"), bench_sidechain())
        .expect("write the subagent's file");
    let some = text(&dir);
    assert!(
        some.contains(", 9 sidechain records (apart, at the end), "),
        "{some}"
    );
    let (main, section) = some
        .split_once("\n\nsidechain (subagent) results, ")
        .expect("the section");
    // Before the section, the read line is the one line the subagent's file changes.
    let tables = |report: &str| {
        report
            .lines()
            .filter(|line| !line.starts_with("read: "))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let (old, _) = none
        .split_once("\n\nsidechain (subagent) results: ")
        .expect("the line");
    assert_eq!(tables(main), tables(old));
    for line in [
        "in no table above, counted with heuristic, by the same hook rule; measured in tokens \
         and not priced (the bill above is the main chain's):",
        "read:      9 sidechain records, 1 repeated results skipped, 1 failed mcp__ results (in \
         no hook matcher row), 0 counted results with an id that several files hold",
    ] {
        assert!(section.lines().any(|got| got == line), "{line:?}: {some}");
    }
    for row in [
        [
            "mcp__.* (hook matcher)",
            "conservative",
            "1",
            "56",
            "0",
            "56",
            "1.0000",
        ],
        [
            "mcp__.* (hook matcher)",
            "balanced",
            "1",
            "56",
            "1",
            "40",
            "0.7143",
        ],
        [
            "mcp__.* (hook matcher)",
            "aggressive",
            "1",
            "56",
            "1",
            "40",
            "0.7143",
        ],
    ] {
        let want = row.join(" ");
        let squeezed = |line: &str| line.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            section.lines().any(|line| squeezed(line) == want),
            "{want:?}: {some}"
        );
    }
    assert!(
        !some.contains("idden"),
        "a sidechain name or text leaked: {some}"
    );
    assert!(some.lines().all(|line| line == line.trim_end()), "{some}");
}

/// The text report states its tokenizer and profile beside the numbers, names the
/// tools, and prints no tool result, no message and no path inside the tree. Nothing is
/// written into the tree.
#[test]
fn bench_text_states_its_configuration_and_prints_no_content() {
    let dir = bench_dir("bench_text");
    let listing = |dir: &Path| {
        let mut names: Vec<_> = fs::read_dir(dir)
            .expect("list the tree")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        names.sort();
        names
    };
    let before = listing(&dir);
    let out = run_bench(&["--profile", "conservative", path_str(&dir)]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        listing(&dir),
        before,
        "bench must write nothing into the tree"
    );
    let stdout = String::from_utf8(out.stdout).expect("utf-8 report");
    assert!(stdout.contains(
        "tokenizer: heuristic (id 0) -- the engine's own estimate, not a real tokenizer\n"
    ));
    assert!(stdout.contains("profile:   conservative\n"));
    assert!(stdout.contains("tool results, counted with heuristic, profile conservative:\n"));
    assert!(stdout.contains(
        "shares of the bill mix units: tool results in heuristic tokens (profile \
         conservative), the bill in Claude tokens\n"
    ));
    assert!(stdout.contains("mcp__srv__list"), "{stdout}");
    assert!(stdout.contains("Bash"), "{stdout}");
    // Each breakdown's header names its configuration and how its rows are read.
    for header in [
        "\nresults by class, profile conservative, counted with heuristic (share = of the \
         column's tokens before; rendering = the renderings' tokens):\n",
        "\nmcp__ servers (hook matcher; the name between mcp__ and the next __ or the end), \
         counted with heuristic, profile conservative:\n",
        "\nthe three profiles side by side, counted with heuristic, by the same hook rule; \
         saving = share of the bill (the tables above use profile conservative):\n",
        "\ndistribution over results, counted with heuristic, by the same hook rule (size = \
         tokens before):\nresult:    one main-chain tool_result block with text, ",
        "of an even number of results, the mean of the middle two\n",
    ] {
        assert!(stdout.contains(header), "{header:?} missing: {stdout}");
    }
    // `conservative` has only the minifier, and the fixture has no whitespace to strip.
    assert!(
        stdout.contains(
            "all tools                      2             62             62   1.0000         0\n"
        ),
        "{stdout}"
    );
    // The class table follows the named profile: `conservative` accepts the MCP result
    // and no encoder wins on it; the `Bash` text is not JSON.
    for row in [
        "not JSON or JSON Lines            1              6    9.68%              -         0              0    0.00%              -\n",
        "accepted, no encoder won          1             56   90.32%              -         1             56  100.00%              -\n",
        "already replaced                  0              0    0.00%              -         0              0    0.00%              -\n",
        "replaced                          0              0    0.00%              0         0              0    0.00%              0\n",
    ] {
        assert!(stdout.contains(row), "{row:?} missing: {stdout}");
    }
    assert!(
        !stdout.contains("  e5-grid"),
        "no per-encoder row without a result: {stdout}"
    );
    assert!(
        stdout.contains("\nsrv         1         1             56             56   1.0000         0        0       1            0        0\n"),
        "{stdout}"
    );
    // The profile table measures all three whichever one is named.
    for row in [
        "conservative         0             62   1.0000     0.00%         0             56   1.0000     0.00%\n",
        "balanced             1             46   0.7419     9.21%         1             40   0.7143     9.21%\n",
        "aggressive           1             46   0.7419     9.21%         1             40   0.7143     9.21%\n",
        // The median of two results is the mean of 40/56 and 1.
        "any size                       conservative         2   1.0000    100.00%         1   1.0000    100.00%\n",
        "any size                       balanced             2   0.8571     50.00%         1   0.7143      0.00%\n",
        "1000 heuristic tokens or more  aggressive           0      n/a        n/a         0      n/a        n/a\n",
    ] {
        assert!(stdout.contains(row), "{row:?} missing: {stdout}");
    }
    for content in [
        "item0",
        "secret-listing",
        "session.jsonl",
        "project",
        "notes",
    ] {
        assert!(!stdout.contains(content), "{content} leaked: {stdout}");
    }
    assert!(
        stdout.lines().all(|line| line == line.trim_end()),
        "{stdout:?}"
    );
}

/// A tool name is untrusted text from the transcript: the text report escapes it, so
/// an escape sequence in a name cannot reach the terminal.
#[test]
fn bench_escapes_a_tool_name_in_the_text_report() {
    let dir = scratch_dir("bench_escape");
    fs::write(
        dir.join("a.jsonl"),
        concat!(
            r#"{"type":"assistant","requestId":"r1","message":{"usage":{"input_tokens":1},"content":[{"type":"tool_use","id":"t1","name":"mcp__x\u001b[31m"}]}}"#,
            "\n",
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#,
            "\n"
        ),
    )
    .expect("write the transcript");
    let out = run_bench(&[path_str(&dir)]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stdout = String::from_utf8(out.stdout).expect("utf-8 report");
    assert!(!stdout.contains('\u{1b}'), "{stdout:?}");
    assert!(stdout.contains("mcp__x\\u{1b}[31m"), "{stdout}");
    // The server name is cut from the tool name, and escaped the same way.
    assert!(
        stdout.lines().any(|line| line.starts_with("x\\u{1b}[31m ")),
        "{stdout}"
    );
}

/// Inside the tree, a FIFO named like a transcript and a link to a real transcript are
/// both skipped and counted, never opened: opening the FIFO would block forever with no
/// writer, and following the link would count the transcript twice. The root, by
/// contrast, is refused when it is a FIFO, before it is opened.
#[cfg(unix)]
#[test]
fn bench_never_opens_a_fifo_or_follows_a_link() {
    use tokfold_mcp::json::{self, Value};

    let dir = bench_dir("bench_fifo");
    let fifo = dir.join("pipe.jsonl");
    let made = Command::new("mkfifo")
        .arg(path_str(&fifo))
        .status()
        .is_ok_and(|status| status.success());
    if !made {
        return; // no `mkfifo` on this box; nothing to assert about
    }
    std::os::unix::fs::symlink(
        dir.join("project").join("session.jsonl"),
        dir.join("link.jsonl"),
    )
    .expect("link to the transcript");

    let out = run_bench(&["--json", path_str(&dir)]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let report = json::parse(String::from_utf8_lossy(&out.stdout).trim_end()).expect("JSON");
    assert_eq!(report.get("files").and_then(Value::as_i64), Some(1));
    assert_eq!(
        report.get("skippedEntries").and_then(Value::as_i64),
        Some(2)
    );
    assert_eq!(report.get("unreadable").and_then(Value::as_i64), Some(0));

    let out = run_bench(&[path_str(&fifo)]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!(
            "tokfold: {} is neither a directory nor a regular file\n",
            fifo.display()
        )
    );
}

/// A tree without a transcript, and a path that does not exist, are bad input: exit 2,
/// nothing on standard output.
#[test]
fn bench_refuses_a_tree_without_transcripts() {
    let dir = scratch_dir("bench_empty");
    fs::write(dir.join("notes.txt"), "x").expect("write notes");
    let out = run_bench(&[path_str(&dir)]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!("tokfold: no .jsonl transcript under {}\n", dir.display())
    );

    let out = run_bench(&["/nonexistent/tokfold-bench-tree"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
}

/// A tree whose only transcripts sit in a subdirectory `bench` cannot list is refused
/// with the count of what was not read, so it is not mistaken for a tree without any.
///
/// Root lists a mode-`000` directory anyway, so a canary decides whether the mode bites.
#[cfg(unix)]
#[test]
fn bench_says_when_a_tree_without_transcripts_was_not_read_whole() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = bench_dir("bench_unlistable");
    let locked = dir.join("project");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("lock");
    let bites = fs::read_dir(&locked).is_err();
    let out = run_bench(&[path_str(&dir)]);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("unlock");
    if !bites {
        return;
    }
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!(
            "tokfold: no .jsonl transcript under {} (1 entry could not be read)\n",
            dir.display()
        )
    );
}

/// A build without the `tiktoken` feature refuses an exact tokenizer on `bench` with
/// the same message as on `stats`, before the path is looked at.
#[cfg(not(feature = "tiktoken"))]
#[test]
fn bench_refuses_an_exact_tokenizer_this_build_lacks() {
    for name in ["cl100k", "o200k"] {
        let out = run_bench(&["--tokenizer", name, "/nonexistent/tokfold-bench-tree"]);
        assert_eq!(out.status.code(), Some(2), "{name}: {out:?}");
        assert!(out.stdout.is_empty(), "{name}: stdout must stay empty");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!(
                "tokfold: --tokenizer {name} needs a tokfold built with the `tiktoken` \
                 feature; this build has only the heuristic estimate\n"
            )
        );
    }
}

/// With the `tiktoken` feature, `--tokenizer` changes what is counted and nothing that
/// is decided: the same result is replaced, and both sides are the exact tokenizer's
/// counts of the result and of its rendering.
#[cfg(feature = "tiktoken")]
#[test]
fn bench_counts_with_an_exact_tokenizer() {
    use tokfold_core::{
        Cl100kEstimator, Compressor, Config, O200kEstimator, Profile, TokenEstimator,
    };
    use tokfold_mcp::json::{self, Value};

    let dir = bench_dir("bench_exact");
    let input = std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8");
    let rendering = Compressor::new(Config::builder().profile(Profile::Balanced).build())
        .compress(COMPRESSIBLE_JSON)
        .expect("the fixture compresses")
        .rendering;
    let cl100k = Cl100kEstimator::new().expect("cl100k loads");
    let o200k = O200kEstimator::new().expect("o200k loads");
    let cases: [(&str, &dyn TokenEstimator, &str, i64); 2] = [
        ("cl100k", &cl100k, "cl100k-base", 2),
        ("o200k", &o200k, "o200k-base", 3),
    ];
    for (name, counter, label, id) in cases {
        let out = run_bench_within(
            &["--json", "--tokenizer", name, path_str(&dir)],
            EXACT_TOKENIZER_BENCH_LIMIT,
        );
        assert_eq!(out.status.code(), Some(0), "{name}: {out:?}");
        let report = json::parse(String::from_utf8_lossy(&out.stdout).trim_end()).expect("JSON");
        assert_eq!(report.get("tokenizer").and_then(Value::as_str), Some(label));
        assert_eq!(report.get("tokenizerId").and_then(Value::as_i64), Some(id));
        let hooked = report.get("hookMatched").expect("hookMatched");
        let count = |text: &str| i64::try_from(counter.estimate(text)).expect("fits");
        assert_eq!(
            hooked.get("tokensBefore").and_then(Value::as_i64),
            Some(count(input)),
            "{name}"
        );
        assert_eq!(
            hooked.get("tokensAfter").and_then(Value::as_i64),
            Some(count(&rendering)),
            "{name}"
        );
        assert_eq!(
            hooked.get("replaced").and_then(Value::as_i64),
            Some(1),
            "{name}"
        );
    }
}

/// Four objects pretty-printed one per line. Under `balanced` all three
/// clear the gate; E2 and E5 are estimated alike, and E5 wins because it is shorter.
const PRETTY_ROWS: &[u8] = b"[\n  {\"id\": 1, \"name\": \"a\"},\n  {\"id\": 2, \"name\": \"b\"},\n  {\"id\": 3, \"name\": \"c\"},\n  {\"id\": 4, \"name\": \"d\"}\n]";

/// Run `stats` with `args` over `input` and return stdout, asserting success.
fn stats_with(args: &[&str], input: &[u8]) -> String {
    let out = run_tokfold(args, input);
    assert!(
        out.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("stats output is utf-8")
}

/// `stats --explain` is the plain report, unchanged, with the margin row and one row per
/// candidate appended, in the order the profile tries them. Every estimate and byte
/// length is pinned: they are the numbers the help says the rows carry.
#[test]
fn stats_explain_appends_the_candidates_to_the_unchanged_report() {
    let cases: [(&str, &str); 3] = [
        (
            "conservative",
            "min saving:         0 bps\n\
             candidate:          e1-minify (id 1): won, est 41 tokens, 92 bytes\n",
        ),
        (
            "balanced",
            "min saving:         0 bps\n\
             candidate:          e1-minify (id 1): lost, est 41 tokens, 92 bytes\n\
             candidate:          e2-tabular (id 2): lost, est 32 tokens, 64 bytes\n\
             candidate:          e5-grid (id 5): won, est 32 tokens, 53 bytes\n",
        ),
        (
            "aggressive",
            "min saving:         0 bps\n\
             candidate:          e1-minify (id 1): lost, est 41 tokens, 92 bytes\n\
             candidate:          e2-tabular (id 2): lost, est 32 tokens, 64 bytes\n\
             candidate:          e3-refs (id 3): declined\n\
             candidate:          e5-grid (id 5): won, est 32 tokens, 53 bytes\n",
        ),
    ];
    for (profile, appended) in cases {
        let plain = stats_report(profile, PRETTY_ROWS);
        let explained = stats_with(&["stats", "--explain", "--profile", profile], PRETTY_ROWS);
        assert_eq!(
            explained,
            format!("{plain}{appended}"),
            "--profile {profile}"
        );
    }
    // The winner's row repeats the report's own `after` rows.
    let plain = stats_report("balanced", PRETTY_ROWS);
    for row in [
        "bytes after:        53",
        "est tokens after:   32",
        "encoder:            e5-grid (id 5)",
    ] {
        assert!(
            plain.lines().any(|line| line == row),
            "{row:?} not in {plain}"
        );
    }
}

/// A small list: both tables are estimated below the input, and too little below it to be
/// kept. The text and the JSON name that refusal.
#[test]
fn stats_explain_names_a_table_under_the_margin() {
    let rows = br#"[{"n":1},{"n":2},{"n":4},{"n":7},{"n":4},{"n":8}]"#;
    let text = stats_with(&["stats", "--explain"], rows);
    assert!(
        text.ends_with(
            "candidate:          e1-minify (id 1): not a win, est 35 tokens, 60 bytes\n\
             candidate:          e2-tabular (id 2): under the margin, est 28 tokens, 50 bytes\n\
             candidate:          e5-grid (id 5): under the margin, est 28 tokens, 37 bytes\n"
        ),
        "{text}"
    );
    let json = stats_with(&["stats", "--explain", "--json"], rows);
    assert_eq!(
        json.matches("\"verdict\":\"under_margin\"").count(),
        2,
        "{json}"
    );
}

/// A JSON Lines input under `conservative` is offered no encoder at all, and the report
/// says so in one row rather than listing nothing.
#[test]
fn stats_explain_says_when_the_profile_offered_no_candidate() {
    let records = b"{\"a\":1}\n{\"a\":2}\n";
    let plain = stats_report("conservative", records);
    let explained = stats_with(
        &["stats", "--explain", "--profile", "conservative"],
        records,
    );
    assert_eq!(
        explained,
        format!("{plain}min saving:         0 bps\ncandidates:         none offered\n")
    );
    let json = stats_with(
        &["stats", "--json", "--explain", "--profile", "conservative"],
        records,
    );
    assert!(json.ends_with(",\"candidates\":[]}\n"), "{json}");
}

/// `stats --json --explain` is the `--json` line with a `candidates` array as its last
/// key, `null` for a declined encoder's estimate and length; the encoder names are the
/// MCP object's.
#[test]
fn stats_json_explain_appends_the_candidates_last() {
    let plain = stats_with(&["stats", "--json", "--profile", "aggressive"], PRETTY_ROWS);
    let explained = stats_with(
        &["stats", "--json", "--explain", "--profile", "aggressive"],
        PRETTY_ROWS,
    );
    let object = plain.strip_suffix("}\n").expect("one object, one newline");
    assert_eq!(
        explained,
        format!(
            "{object},\"candidates\":[\
             {{\"encoder\":\"minify\",\"encoderId\":1,\"verdict\":\"lost\",\"estTokens\":41,\"bytes\":92}},\
             {{\"encoder\":\"tabular\",\"encoderId\":2,\"verdict\":\"lost\",\"estTokens\":32,\"bytes\":64}},\
             {{\"encoder\":\"refs\",\"encoderId\":3,\"verdict\":\"declined\",\"estTokens\":null,\"bytes\":null}},\
             {{\"encoder\":\"grid\",\"encoderId\":5,\"verdict\":\"won\",\"estTokens\":32,\"bytes\":53}}]}}\n"
        )
    );
}

/// With an exact tokenizer too, the four `real...` keys keep their place right after
/// the MCP object and the candidates come after them; the candidates' estimates stay
/// the heuristic's, since the exact tokenizer never prices a candidate.
#[cfg(feature = "tiktoken")]
#[test]
fn stats_json_explain_puts_the_candidates_after_the_exact_counts() {
    let exact = stats_with(
        &[
            "stats",
            "--json",
            "--tokenizer",
            "o200k",
            "--profile",
            "balanced",
        ],
        PRETTY_ROWS,
    );
    let both = stats_with(
        &[
            "stats",
            "--json",
            "--explain",
            "--tokenizer",
            "o200k",
            "--profile",
            "balanced",
        ],
        PRETTY_ROWS,
    );
    let object = exact.strip_suffix("}\n").expect("one object, one newline");
    assert!(object.ends_with(",\"realTokenizerId\":3"), "{object}");
    assert_eq!(
        both,
        format!(
            "{object},\"candidates\":[\
             {{\"encoder\":\"minify\",\"encoderId\":1,\"verdict\":\"lost\",\"estTokens\":41,\"bytes\":92}},\
             {{\"encoder\":\"tabular\",\"encoderId\":2,\"verdict\":\"lost\",\"estTokens\":32,\"bytes\":64}},\
             {{\"encoder\":\"grid\",\"encoderId\":5,\"verdict\":\"won\",\"estTokens\":32,\"bytes\":53}}]}}\n"
        )
    );
}

/// The `matcher` and `command` of the one entry a `--print-config` snippet installs.
fn printed_hook_entry(flags: &[&str]) -> (Option<String>, Option<String>) {
    let mut args = vec!["hook", "--print-config"];
    args.extend(flags);
    let out = run_tokfold_without_stdin(&args);
    assert_eq!(out.status.code(), Some(0), "{flags:?}");
    let text = String::from_utf8(out.stdout).expect("utf-8");
    let settings = tokfold_mcp::json::parse(text.trim_end()).expect("the fragment is JSON");
    let entry = settings
        .get("hooks")
        .and_then(|h| h.get("PostToolUse"))
        .and_then(|a| a.as_array())
        .and_then(|a| a.first())
        .cloned()
        .expect("a PostToolUse entry");
    let matcher = entry
        .get("matcher")
        .and_then(|m| m.as_str())
        .map(str::to_owned);
    let command = entry
        .get("hooks")
        .and_then(|h| h.as_array())
        .and_then(|a| a.first())
        .and_then(|h| h.get("command"))
        .and_then(|c| c.as_str())
        .map(str::to_owned);
    (matcher, command)
}

/// `--matcher` replaces the snippet's `mcp__.*` with the value as given and stays out
/// of the installed command, so one server can get its own `--profile`.
#[test]
fn hook_print_config_matcher_selects_the_tools_and_stays_out_of_the_command() {
    assert_eq!(
        printed_hook_entry(&[]),
        (Some("mcp__.*".to_owned()), Some("tokfold hook".to_owned()))
    );
    assert_eq!(
        printed_hook_entry(&[
            "--matcher",
            "mcp__servicenow__.*",
            "--profile",
            "aggressive"
        ]),
        (
            Some("mcp__servicenow__.*".to_owned()),
            Some("tokfold hook --profile aggressive".to_owned())
        )
    );
    // Printed unchecked: a quote and a backslash come back as the same string.
    assert_eq!(
        printed_hook_entry(&["--matcher", "a\"b\\c"]).0.as_deref(),
        Some("a\"b\\c")
    );
}

/// `--matcher` belongs to the setup step. A hook run given it is a usage error -- exit
/// `2`, nothing on stdout -- like any other flag the hook does not take.
#[test]
fn hook_matcher_without_print_config_is_a_usage_error() {
    let out = run_tokfold(&["hook", "--matcher", "mcp__.*"], b"{}");
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("--print-config"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A hook run clap refuses is the one hook run that does not exit `0`: an unknown flag,
/// a misspelt value, an empty `--log` and `--matcher` without `--print-config` each exit
/// `2` with a usage message on standard error and nothing on standard output. Standard
/// input is held open and never written, so a run that waited for the event would be
/// killed at the bound: the refusal comes before the event is read.
#[test]
fn a_hook_run_clap_refuses_exits_two_before_reading_the_event() {
    for args in [
        &["--bogus"][..],
        &["--profile", "agressive"],
        &["--log", ""],
        &["--matcher", "mcp__.*"],
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
            .arg("hook")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn tokfold");
        assert!(
            finished_within_ten_seconds(&mut child),
            "hook {args:?} waited for an event it should have refused before reading"
        );
        let out = child.wait_with_output().expect("collect the output");
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "", "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).starts_with("error: "),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// Run `tokfold hook` with `args` over `stdin`, bounded at ten seconds, and return its
/// output; a run that outlives the bound fails the test instead of stalling it.
fn hook_within_ten_seconds(args: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .arg("hook")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokfold");
    let _ = child.stdin.take().expect("child stdin").write_all(stdin);
    assert!(
        finished_within_ten_seconds(&mut child),
        "hook {args:?} did not finish: a hook that hangs holds up the tool's result"
    );
    child.wait_with_output().expect("collect the hook's output")
}

/// `--log` appends one line per run after the reply, and the reply is the one a run
/// without `--log` prints. Two runs give two lines in order: a replacement with its
/// numbers, then a built-in tool's object result with none.
#[test]
fn hook_log_appends_one_line_per_run_and_leaves_the_reply_alone() {
    let dir = scratch_dir("hook_log_lines");
    let log = dir.join("hook.jsonl");
    let event = hook_event(std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8"));
    let plain = hook_within_ten_seconds(&[], &event);
    let logged = hook_within_ten_seconds(&["--log", path_str(&log)], &event);
    assert_eq!(logged.status.code(), Some(0));
    assert_eq!(logged.stdout, plain.stdout, "--log changed the reply");
    assert!(!logged.stdout.is_empty(), "the fixture is a replacement");
    assert_eq!(String::from_utf8_lossy(&logged.stderr), "");

    let builtin = String::from_utf8(event.clone()).expect("utf-8").replace(
        &format!(
            "\"tool_response\":{}",
            tokfold_mcp::json::Value::string(std::str::from_utf8(COMPRESSIBLE_JSON).unwrap())
        ),
        "\"tool_response\":{\"stdout\":\"\"}",
    );
    assert_ne!(builtin.as_bytes(), &event[..], "the fixture edit applied");
    let second = hook_within_ten_seconds(&["--log", path_str(&log)], builtin.as_bytes());
    assert_eq!(second.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&second.stdout), "");

    assert_eq!(
        fs::read_to_string(&log).expect("read the log"),
        "{\"tool\":\"mcp__demo__query\",\"outcome\":\"replaced\",\"encoder\":\"grid\",\
         \"bytesBefore\":153,\"bytesAfter\":81,\"estTokensBefore\":56,\"estTokensAfter\":40,\
         \"realTokensBefore\":null,\"realTokensAfter\":null,\"texts\":1,\"outcomeTexts\":1}\n\
         {\"tool\":\"mcp__demo__query\",\"outcome\":\"not_a_string\",\"encoder\":null,\
         \"bytesBefore\":null,\"bytesAfter\":null,\"estTokensBefore\":null,\
         \"estTokensAfter\":null,\"realTokensBefore\":null,\"realTokensAfter\":null,\
         \"texts\":null,\"outcomeTexts\":null}\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&log)
            .expect("stat the log")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "a new log is private to its owner");
    }
}

/// A log that cannot be written costs the call nothing: exit `0`, the same reply,
/// nothing on standard error. A directory and a missing parent are skipped; on Unix
/// so are a read-only file, which is left as it was, a FIFO with no reader, which
/// would otherwise block the open forever, and `/dev/stdout`, which would otherwise
/// put a log line into the reply Claude Code parses.
#[test]
fn hook_log_that_cannot_be_written_costs_the_call_nothing() {
    let dir = scratch_dir("hook_log_unwritable");
    let event = hook_event(std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8"));
    let plain = hook_within_ten_seconds(&[], &event);
    let mut paths = vec![dir.clone(), dir.join("missing").join("hook.jsonl")];
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let read_only = dir.join("read-only.jsonl");
        fs::write(&read_only, "kept\n").expect("write the read-only log");
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o444)).expect("chmod 444");
        paths.push(read_only);
        let fifo = dir.join("pipe");
        if Command::new("mkfifo")
            .arg(path_str(&fifo))
            .status()
            .is_ok_and(|status| status.success())
        {
            paths.push(fifo);
        }
        paths.push(PathBuf::from("/dev/stdout"));
    }
    for path in &paths {
        let out = hook_within_ten_seconds(&["--log", path_str(path)], &event);
        assert_eq!(out.status.code(), Some(0), "{path:?}");
        assert_eq!(out.stdout, plain.stdout, "{path:?}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{path:?}");
    }
    assert!(!dir.join("missing").exists());
    #[cfg(unix)]
    assert_eq!(
        fs::read_to_string(dir.join("read-only.jsonl")).expect("read it back"),
        "kept\n"
    );
}

/// The log says `replaced` only for a reply whose write returned no error. The same
/// event, with the same numbers, is logged `write_failed` when standard output is open
/// read-only (`EBADF`) and when its reader has gone before the reply (`EPIPE`); both
/// runs still exit `0` and say nothing on standard error.
///
/// Unix only: off Unix the reply goes through `io::stdout()`, and which of its
/// failures that handle reports as a success was not measured.
#[cfg(unix)]
#[test]
fn hook_log_says_when_the_reply_could_not_be_written() {
    let dir = scratch_dir("hook_log_write_failed");
    let event = hook_event(std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8"));
    let line = |outcome: &str| {
        format!(
            "{{\"tool\":\"mcp__demo__query\",\"outcome\":\"{outcome}\",\"encoder\":\"grid\",\
             \"bytesBefore\":153,\"bytesAfter\":81,\"estTokensBefore\":56,\
             \"estTokensAfter\":40,\"realTokensBefore\":null,\"realTokensAfter\":null,\
             \"texts\":1,\"outcomeTexts\":1}}\n"
        )
    };

    // The control: a reply that is written is `replaced`.
    let delivered = dir.join("delivered.jsonl");
    let out = hook_within_ten_seconds(&["--log", path_str(&delivered)], &event);
    assert!(!out.stdout.is_empty(), "the fixture is a replacement");
    assert_eq!(
        fs::read_to_string(&delivered).expect("read the log"),
        line("replaced")
    );

    // A standard output open for reading only: the write returns `EBADF`.
    let event_file = dir.join("event.json");
    fs::write(&event_file, &event).expect("write the event");
    let sink = dir.join("sink");
    fs::write(&sink, b"").expect("create the sink");
    let read_only = dir.join("read-only.jsonl");
    let out = run_tokfold_on(
        &["hook", "--log", path_str(&read_only)],
        Stdio::from(fs::File::open(&event_file).expect("open the event")),
        fs::File::open(&sink).expect("open the sink read-only"),
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    assert_eq!(
        fs::read_to_string(&read_only).expect("read the log"),
        line("write_failed")
    );

    // A reader that has gone: the read end is closed before the event is sent, so the
    // hook, which reads the whole event first, can only write into a closed pipe.
    let gone = dir.join("reader-gone.jsonl");
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(["hook", "--log", path_str(&gone)])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tokfold");
    drop(child.stdout.take().expect("child stdout"));
    let _ = child.stdin.take().expect("child stdin").write_all(&event);
    assert!(
        finished_within_ten_seconds(&mut child),
        "the hook did not finish after its reader went away"
    );
    let out = child.wait_with_output().expect("collect the hook's output");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    assert_eq!(
        fs::read_to_string(&gone).expect("read the log"),
        line("write_failed")
    );
}

/// A log path made only of characters no shell treats specially is written as it is,
/// without quotes; one other character and the whole word is quoted.
///
/// Unix only: a Windows absolute path always holds a `\`, which is not in the plain
/// set, so there every path is quoted and the unquoted half cannot be reached. It is
/// skipped, with a note, when the fixture root itself holds a character outside the
/// set, since then no path under it is plain either.
#[cfg(unix)]
#[test]
fn hook_print_config_leaves_a_plain_log_path_unquoted() {
    let dir = scratch_dir("hook_log_print_config_plain");
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+:@%,=".contains(c);
    let root = std::path::absolute(&dir).expect("absolute");
    if !path_str(&root).chars().all(plain) {
        eprintln!(
            "skipped: the fixture root {} is not plain, so no log path under it is",
            root.display()
        );
        return;
    }
    for (name, quoted) in [
        ("log_1.jsonl", false),
        ("a+b@c%d,e=f:g.jsonl", false),
        ("a b.jsonl", true),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
            .args(["hook", "--print-config", "--log", name])
            .current_dir(&dir)
            .stdin(Stdio::null())
            .output()
            .expect("run tokfold");
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let text = String::from_utf8(out.stdout).expect("utf-8");
        let absolute = std::path::absolute(dir.join(name)).expect("absolute");
        let absolute = path_str(&absolute);
        assert_eq!(absolute.chars().all(plain), !quoted, "{absolute}");
        let word = if quoted {
            format!("'{absolute}'")
        } else {
            absolute.to_owned()
        };
        let expected = format!("tokfold hook --log {word}");
        let expected_json = tokfold_mcp::json::Value::string(&expected).to_string();
        assert!(text.contains(&expected_json), "{name}: {text}");
    }
}

/// `--print-config --log` writes the path into the installed command, made absolute
/// against the working directory and in the POSIX quoted form. The text only: what a
/// shell makes of it is `the_printed_hook_command_reaches_its_log_path_through_sh`.
#[test]
fn hook_print_config_carries_the_log_path_absolute_and_quoted() {
    let dir = scratch_dir("hook_log_print_config");
    let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(["hook", "--print-config", "--log", "it's here.jsonl"])
        .current_dir(&dir)
        .stdin(Stdio::null())
        .output()
        .expect("run tokfold");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = String::from_utf8(out.stdout).expect("utf-8");
    let settings = tokfold_mcp::json::parse(text.trim_end()).expect("the fragment is JSON");
    let command = settings
        .get("hooks")
        .and_then(|h| h.get("PostToolUse"))
        .and_then(|a| a.as_array())
        .and_then(|a| a.first())
        .and_then(|e| e.get("hooks"))
        .and_then(|h| h.as_array())
        .and_then(|a| a.first())
        .and_then(|h| h.get("command"))
        .and_then(|c| c.as_str())
        .map(str::to_owned);
    let absolute = std::path::absolute(dir.join("it's here.jsonl")).expect("absolute");
    let quoted = format!("'{}'", path_str(&absolute).replace('\'', "'\\''"));
    assert_eq!(command, Some(format!("tokfold hook --log {quoted}")));
    assert!(
        !dir.join("it's here.jsonl").exists(),
        "the setup step writes no log"
    );
}

/// The command `--print-config --log` prints is quoted for a POSIX shell, and this is
/// that claim measured rather than read off the text: `sh -c` runs the printed command,
/// with this build's directory first on `PATH` so that `tokfold` is this binary, and
/// the log line lands in the one file whose name holds a space, both quotes, `$`, a
/// backslash, glob characters, `;`, `&`, a backtick, `#`, a tab and a newline. No other
/// shell is run.
#[cfg(unix)]
#[test]
fn the_printed_hook_command_reaches_its_log_path_through_sh() {
    let dir = scratch_dir("hook_log_through_sh");
    let log = dir.join("it's \"here\" $HOME \\ *?[a] ;& `id` #\t\n.jsonl");
    let (_, command) = printed_hook_entry(&["--log", path_str(&log)]);
    let command = command.expect("the snippet has a command");
    let bin_dir = Path::new(env!("CARGO_BIN_EXE_tokfold"))
        .parent()
        .expect("the binary sits in a directory");
    let search = std::env::join_paths(std::iter::once(bin_dir.to_path_buf()).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .expect("join PATH");
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(&command)
        .env("PATH", search)
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sh");
    let event = hook_event(std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8"));
    let _ = child.stdin.take().expect("child stdin").write_all(&event);
    assert!(
        finished_within_ten_seconds(&mut child),
        "sh did not finish running {command:?}"
    );
    let out = child.wait_with_output().expect("collect the output");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{command:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.stdout.is_empty(), "the fixture is a replacement");
    let written: Vec<_> = fs::read_dir(&dir)
        .expect("list the scratch directory")
        .map(|entry| entry.expect("read an entry").file_name())
        .collect();
    assert_eq!(
        written,
        [log.file_name().expect("the log has a name").to_owned()],
        "{command:?} wrote something other than the one log"
    );
    assert_eq!(
        fs::read_to_string(&log)
            .expect("read the log")
            .lines()
            .count(),
        1
    );
}

/// `--print-config --log` needs the working directory to make a relative path absolute.
/// When that directory has been deleted it cannot: the setup step says so and exits `2`
/// with no fragment. An absolute path needs no working directory and is printed there
/// as anywhere else.
#[cfg(unix)]
#[test]
fn hook_print_config_refuses_a_relative_log_path_it_cannot_make_absolute() {
    let dir = scratch_dir("hook_print_config_no_cwd");
    let from_a_deleted_directory = |log: &str| {
        let gone = dir.join("gone");
        fs::create_dir(&gone).expect("create the directory to delete");
        let mut child = Command::new("sh")
            .arg("-c")
            .arg("cd \"$1\" && rmdir \"$1\" && exec \"$0\" hook --print-config --log \"$2\"")
            .arg(env!("CARGO_BIN_EXE_tokfold"))
            .arg(path_str(&gone))
            .arg(log)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn sh");
        assert!(
            finished_within_ten_seconds(&mut child),
            "--print-config --log {log} did not finish"
        );
        assert!(!gone.exists(), "the working directory was not deleted");
        child.wait_with_output().expect("collect the output")
    };

    let relative = from_a_deleted_directory("rel.jsonl");
    assert_eq!(relative.status.code(), Some(2), "{relative:?}");
    assert_eq!(String::from_utf8_lossy(&relative.stdout), "");
    assert!(
        String::from_utf8_lossy(&relative.stderr).contains("cannot make --log rel.jsonl absolute"),
        "{}",
        String::from_utf8_lossy(&relative.stderr)
    );

    let absolute = dir.join("abs.jsonl");
    let printed = from_a_deleted_directory(path_str(&absolute));
    assert_eq!(printed.status.code(), Some(0), "{printed:?}");
    assert!(
        String::from_utf8_lossy(&printed.stdout).contains("abs.jsonl"),
        "{}",
        String::from_utf8_lossy(&printed.stdout)
    );
}

/// The names in `dir`, sorted, so a leftover temporary file is a failed comparison.
#[cfg(unix)]
fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("list the directory")
        .map(|entry| {
            let name = entry.expect("read a directory entry").file_name();
            name.to_string_lossy().into_owned()
        })
        .collect();
    names.sort();
    names
}

/// The first bytes of an archive of [`large_input`] are written long before the last:
/// at 1 MiB it is past every file size limit the tests below set.
#[cfg(unix)]
fn large_input() -> Vec<u8> {
    let rows: Vec<String> = (0..20_000)
        .map(|id| format!(r#"{{"id":{id},"name":"a row with some text","active":true}}"#))
        .collect();
    let json = format!("[{}]", rows.join(","));
    assert!(json.len() > 1 << 20, "the input must exceed the limits");
    json.into_bytes()
}

/// Run a `compress` that is allowed to write files of 64 KiB at most (`ulimit -f` counts
/// 512-byte blocks in `sh`, 1024-byte ones where `sh` is bash outside its POSIX mode).
/// `before` is a shell command that runs first and decides what the signal does.
#[cfg(unix)]
fn compress_under_a_file_size_limit(before: &str, input: &Path, archive: &Path) -> Output {
    Command::new("sh")
        .arg("-c")
        .arg(format!(
            r#"{before}; ulimit -f 64; exec "$0" compress --input "$1" --archive "$2""#
        ))
        .arg(env!("CARGO_BIN_EXE_tokfold"))
        .arg(input)
        .arg(archive)
        .stdin(Stdio::null())
        .output()
        .expect("run tokfold under a file size limit")
}

/// An archive write that fails partway leaves the earlier archive byte for byte, removes
/// its temporary file, exits `2` and emits nothing. `SIGXFSZ` is ignored so the write
/// returns `EFBIG`. A path with nothing at it, and a dangling symbolic link, are left as
/// they were too.
#[test]
#[cfg(unix)]
fn a_failed_archive_write_leaves_the_earlier_archive_whole() {
    let dir = scratch_dir("atomic_failed_write");
    let store = dir.join("store");
    fs::create_dir(&store).expect("create the archive directory");
    let archive = store.join("a.tkfd");
    seed_real_archive(&dir.join("good.json"), &archive);
    let before = fs::read(&archive).expect("read the earlier archive");
    std::os::unix::fs::symlink("absent.tkfd", store.join("dangling.tkfd"))
        .expect("create a dangling link");
    let large = dir.join("large.json");
    fs::write(&large, large_input()).expect("write the large input");

    for name in ["a.tkfd", "new.tkfd", "dangling.tkfd"] {
        let path = store.join(name);
        let out = compress_under_a_file_size_limit("trap '' XFSZ", &large, &path);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{name}: {stderr}");
        assert!(
            stderr.contains(&format!("writing archive to {}", path.display())),
            "{name}: the failure must be the archive write's: {stderr}"
        );
        assert!(
            out.stdout.is_empty(),
            "{name}: no rendering without archive"
        );
        assert_eq!(names_in(&store), ["a.tkfd", "dangling.tkfd"], "{name}");
        assert_eq!(
            fs::read(&archive).expect("read the archive again"),
            before,
            "{name}: the earlier archive must be intact"
        );
    }
}

/// A process killed in the middle of the archive write leaves the earlier archive byte
/// for byte. Here the kernel kills it, with the default action of `SIGXFSZ`. What it
/// leaves beside the archive is the temporary file, under the name the docs give.
#[test]
#[cfg(unix)]
fn a_process_killed_in_the_archive_write_leaves_the_earlier_archive_whole() {
    use std::os::unix::process::ExitStatusExt as _;

    let dir = scratch_dir("atomic_killed_write");
    let store = dir.join("store");
    fs::create_dir(&store).expect("create the archive directory");
    let archive = store.join("a.tkfd");
    seed_real_archive(&dir.join("good.json"), &archive);
    let before = fs::read(&archive).expect("read the earlier archive");
    let large = dir.join("large.json");
    fs::write(&large, large_input()).expect("write the large input");

    let out = compress_under_a_file_size_limit("ulimit -c 0", &large, &archive);
    assert!(
        out.status.signal().is_some(),
        "the limit must kill the process: {:?}",
        out.status
    );
    assert_eq!(fs::read(&archive).expect("read the archive again"), before);

    let names = names_in(&store);
    assert_eq!(
        names.len(),
        2,
        "the archive and one temporary file: {names:?}"
    );
    let digits = names[0]
        .strip_prefix(".tokfold-")
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .unwrap_or_else(|| panic!("not a temporary file's name: {}", names[0]));
    assert!(
        digits.len() == 16 && digits.bytes().all(|b| b.is_ascii_hexdigit()),
        "{digits}"
    );
}

/// A successful pass leaves the archive and nothing else beside it, for a new file and
/// for an overwrite, through a path with a directory and through a bare file name. The
/// overwrite keeps the mode, and really is a replacement: another hard link to the
/// earlier archive keeps the earlier bytes.
#[test]
#[cfg(unix)]
fn a_replaced_archive_keeps_its_mode_and_leaves_no_temporary_file() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = scratch_dir("atomic_success");
    let archive = dir.join("a.tkfd");
    seed_real_archive(&dir.join("good.json"), &archive);
    let earlier = fs::read(&archive).expect("read the earlier archive");
    fs::hard_link(&archive, dir.join("other.tkfd")).expect("link the archive");
    fs::write(dir.join("next.json"), large_input()).expect("write the next input");

    for (mode, spelled) in [(0o640, path_str(&archive)), (0o606, "a.tkfd")] {
        fs::set_permissions(&archive, fs::Permissions::from_mode(mode)).expect("chmod");
        let out = run_tokfold_in(
            &dir,
            &["compress", "--input", "next.json", "--archive", spelled],
        );
        assert!(
            out.status.success(),
            "{spelled}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let meta = fs::metadata(&archive).expect("stat the new archive");
        assert_eq!(meta.permissions().mode() & 0o7777, mode, "{spelled}");
        assert_eq!(
            names_in(&dir),
            ["a.tkfd", "good.json", "next.json", "other.tkfd"],
            "{spelled}"
        );
    }
    let restored = run_tokfold_in(&dir, &["expand", "--input", "a.tkfd"]);
    assert_eq!(restored.stdout, large_input());
    assert_eq!(
        fs::read(dir.join("other.tkfd")).expect("read the other link"),
        earlier,
        "the other hard link still names the earlier archive"
    );
}

/// A symbolic link at the path is followed and kept: the file at its end is replaced,
/// with its mode, and the temporary file is made in that file's directory, not the
/// link's -- here the link's directory is not writable, so one made there would fail.
#[test]
#[cfg(unix)]
fn a_symlink_at_the_archive_path_survives_the_replacement_of_its_target() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = scratch_dir("atomic_symlink");
    let (links, store) = (dir.join("links"), dir.join("store"));
    fs::create_dir(&links).expect("create the link directory");
    fs::create_dir(&store).expect("create the archive directory");
    let archive = store.join("a.tkfd");
    seed_real_archive(&dir.join("good.json"), &archive);
    let earlier = fs::File::open(&archive).expect("hold the earlier archive open");
    fs::set_permissions(&archive, fs::Permissions::from_mode(0o640)).expect("chmod");
    let link = links.join("link.tkfd");
    std::os::unix::fs::symlink("../store/a.tkfd", &link).expect("create the link");
    fs::write(dir.join("next.json"), large_input()).expect("write the next input");

    fs::set_permissions(&links, fs::Permissions::from_mode(0o555)).expect("chmod");
    let out = run_tokfold_without_stdin(&[
        "compress",
        "--input",
        path_str(&dir.join("next.json")),
        "--archive",
        path_str(&link),
    ]);
    fs::set_permissions(&links, fs::Permissions::from_mode(0o755)).expect("chmod");

    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read_link(&link).expect("the link is still a link"),
        Path::new("../store/a.tkfd")
    );
    assert_eq!(names_in(&store), ["a.tkfd"]);
    let meta = fs::metadata(&archive).expect("stat the new archive");
    assert_eq!(meta.permissions().mode() & 0o7777, 0o640);
    assert!(meta.len() > 1 << 20, "the target holds the new archive");
    assert!(
        earlier.metadata().expect("stat the earlier archive").len() < 1 << 20,
        "the earlier file was replaced, not rewritten"
    );
}

/// A writable archive in a directory that is not writable cannot be replaced, so it is
/// rewritten in place, as it was before the archive write used a rename: the same file
/// holds the new bytes. A new file cannot be made there, which exits `2`.
#[test]
#[cfg(unix)]
fn an_archive_in_a_read_only_directory_is_rewritten_in_place() {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    let dir = scratch_dir("atomic_fallback");
    let store = dir.join("store");
    fs::create_dir(&store).expect("create the archive directory");
    let archive = store.join("a.tkfd");
    seed_real_archive(&dir.join("good.json"), &archive);
    let inode = fs::metadata(&archive).expect("stat the archive").ino();
    let input = dir.join("next.json");
    fs::write(&input, large_input()).expect("write the next input");

    fs::set_permissions(&store, fs::Permissions::from_mode(0o555)).expect("chmod");
    let privileged = fs::write(store.join("probe"), b"").is_ok();
    let compress = |to: &Path| {
        run_tokfold_without_stdin(&[
            "compress",
            "--input",
            path_str(&input),
            "--archive",
            path_str(to),
        ])
    };
    let overwrite = compress(&archive);
    let create = compress(&store.join("new.tkfd"));
    fs::set_permissions(&store, fs::Permissions::from_mode(0o755)).expect("chmod");
    if privileged {
        // Root is not refused by the mode, so there is no fallback to observe.
        return;
    }

    assert!(
        overwrite.status.success(),
        "{}",
        String::from_utf8_lossy(&overwrite.stderr)
    );
    let meta = fs::metadata(&archive).expect("stat the archive again");
    assert_eq!(meta.ino(), inode, "rewritten, not replaced");
    let restored = run_tokfold_without_stdin(&["expand", "--input", path_str(&archive)]);
    assert_eq!(restored.stdout, large_input());

    assert_eq!(create.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&create.stdout), "");
    assert_eq!(names_in(&store), ["a.tkfd"]);
}

/// A directory of payloads for `bench --payloads`: two equal files an encoder shortens,
/// one passthrough wins, one that is not JSON, one that is not UTF-8, an empty one, and
/// two files the mode must ignore because of their names. Every name holds `canary`.
fn payloads_dir(name: &str) -> PathBuf {
    let dir = scratch_dir(name);
    fs::create_dir_all(dir.join("canary-sub")).expect("create the subdirectory");
    for (file, bytes) in [
        ("canary-table.json", COMPRESSIBLE_JSON),
        ("canary-sub/canary-copy.json", COMPRESSIBLE_JSON),
        ("canary-small.json", b"[1]".as_slice()),
        ("canary-prose.json", b"no such object".as_slice()),
        ("canary-latin.json", b"[\"caf\xe9\"]".as_slice()),
        ("canary-empty.json", b"".as_slice()),
        ("canary-lines.jsonl", COMPRESSIBLE_JSON),
        ("canary-notes.txt", COMPRESSIBLE_JSON),
    ] {
        fs::write(dir.join(file), bytes).expect("write a payload");
    }
    dir
}

/// `bench --payloads --json`: each non-empty `*.json` file is one result, judged by the
/// transcript mode's rule, and the keys of a transcript report that mean nothing here are
/// absent. The five results are listed one by one, so each number is a sum of theirs.
#[test]
fn bench_payloads_reports_one_result_per_file() {
    use tokfold_core::{HeuristicEstimator, TokenEstimator as _};
    use tokfold_mcp::json::{self, Value};

    let dir = payloads_dir("bench_payloads_json");
    let out = run_bench(&["--payloads", "--json", path_str(&dir)]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).expect("utf-8");
    assert!(!stdout.contains("canary"), "{stdout}");
    let report = json::parse(stdout.trim_end()).expect("JSON");
    let Value::Object(fields) = &report else {
        panic!("not an object: {stdout}");
    };
    let keys: Vec<&str> = fields.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "mode",
            "tokenizer",
            "tokenizerId",
            "profile",
            "files",
            "skippedEntries",
            "unreadable",
            "emptyFiles",
            "total",
            "profiles",
            "distribution"
        ]
    );
    for absent in ["hookMatched", "savingShare", "sidechain"] {
        assert!(!stdout.contains(absent), "{absent}: {stdout}");
    }
    assert_eq!(report.get("mode").and_then(Value::as_str), Some("payloads"));

    let int = |value: &Value, path: &[&str]| {
        path.iter()
            .try_fold(value, |value, key| value.get(key))
            .and_then(Value::as_i64)
    };
    assert_eq!(int(&report, &["files"]), Some(6));
    assert_eq!(int(&report, &["emptyFiles"]), Some(1));
    assert_eq!(int(&report, &["unreadable"]), Some(0));

    let tokens = |text: &str| i64::try_from(HeuristicEstimator.estimate(text)).expect("fits");
    let table = std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8");
    let rest = tokens("[1]") + tokens("no such object") + tokens("[\"caf\u{fffd}\"]");
    assert_eq!(tokens(table), 56);
    let total = |path: &[&str]| int(report.get("total").expect("total"), path);
    assert_eq!(total(&["results"]), Some(5));
    assert_eq!(total(&["replaced"]), Some(2));
    assert_eq!(total(&["tokensBefore"]), Some(2 * 56 + rest));
    assert_eq!(total(&["tokensAfter"]), Some(2 * 40 + rest));
    for (class, results) in [
        ("notJson", 1),
        ("tooLarge", 0),
        ("tooDeep", 0),
        ("refusedOther", 1),
        ("passthrough", 1),
        ("notShorter", 0),
        ("replaced", 2),
    ] {
        assert_eq!(
            total(&["classes", class, "results"]),
            Some(results),
            "{class}"
        );
    }

    let array = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_array)
            .expect("an array")
            .to_vec()
    };
    let profiles = array(&report, "profiles");
    let spreads = array(
        report.get("distribution").expect("distribution"),
        "profiles",
    );
    assert_eq!((profiles.len(), spreads.len()), (3, 3));
    for ((profile, spread), (name, replaced)) in
        profiles
            .iter()
            .zip(&spreads)
            .zip([("conservative", 0), ("balanced", 2), ("aggressive", 2)])
    {
        for row in [profile, spread] {
            assert_eq!(row.get("profile").and_then(Value::as_str), Some(name));
        }
        assert_eq!(int(profile, &["total", "replaced"]), Some(replaced));
        assert_eq!(
            int(profile, &["total", "tokensAfter"]),
            Some(2 * 56 + rest - replaced * 16)
        );
        assert_eq!(int(spread, &["total", "allSizes", "results"]), Some(5));
        assert_eq!(
            int(spread, &["total", "allSizes", "unchanged"]),
            Some(5 - replaced)
        );
        assert_eq!(int(spread, &["total", "large", "results"]), Some(0));
    }
}

/// The text form of the same report: what a result is, what is left out and why, and the
/// two tables with one group of columns.
#[test]
fn bench_payloads_text_says_what_a_result_is_and_what_is_left_out() {
    let dir = payloads_dir("bench_payloads_text");
    let out = run_bench(&["--payloads", path_str(&dir)]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = String::from_utf8(out.stdout).expect("utf-8");
    for line in [
        "tokfold bench --payloads: saved tool results, one per file",
        "tokenizer: heuristic (id 0) -- the engine's own estimate, not a real tokenizer",
        "left out:  the bill, the tools, the servers and the hook matcher; a file records no \
         request and no tool name",
        "read:      6 files, 1 empty (no result), 0 entries skipped (links, special files), 0 \
         unreadable",
        "refused:   2 by the engine under profile balanced, so unchanged: 1 not JSON, 0 over \
         the size limit, 0 nested too deep, 1 for another reason (not UTF-8)",
        "result:    one file that is not empty, its bytes counted as found (not minified \
         first); files with equal bytes are separate results",
        "profile       replaced   tokens after    ratio",
        "size                           profile        results   median  unchanged",
        "any size                       conservative         5   1.0000    100.00%",
        "any size                       balanced             5   1.0000     60.00%",
        "1000 heuristic tokens or more  balanced             0      n/a        n/a",
    ] {
        assert!(text.lines().any(|got| got == line), "{line:?}: {text}");
    }
    assert!(text.lines().all(|line| line == line.trim_end()), "{text}");
    for absent in ["canary", "mcp__", "tools:", "saving", "sidechain"] {
        assert!(!text.contains(absent), "{absent}: {text}");
    }
}

/// A regular file named as `PATH` is one payload whatever its name, and a transcript read
/// that way is one result too: the mode, not the file, decides.
#[test]
fn bench_payloads_reads_a_named_file_whatever_its_name() {
    let dir = payloads_dir("bench_payloads_file");
    let out = run_bench(&["--payloads", path_str(&dir.join("canary-notes.txt"))]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = String::from_utf8(out.stdout).expect("utf-8");
    assert!(
        text.contains("\nresults:   1, 56 tokens before\n"),
        "{text}"
    );
    assert!(!text.contains("canary"), "{text}");
}

/// Without a payload the mode exits `2` naming `PATH` alone, on a tree the transcript mode
/// accepts, and a tree of empty files is a report of no results rather than an error.
#[test]
fn bench_payloads_refuses_a_tree_without_payloads() {
    let dir = bench_dir("bench_payloads_none");
    let out = run_bench(&["--payloads", path_str(&dir)]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!("tokfold: no .json payload under {}\n", dir.display())
    );

    fs::write(dir.join("empty.json"), "").expect("write an empty payload");
    let out = run_bench(&["--payloads", path_str(&dir)]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = String::from_utf8(out.stdout).expect("utf-8");
    assert!(text.contains("\nresults:   0, 0 tokens before\n"), "{text}");
}

/// The walk is the transcript mode's: a FIFO and a link are skipped and counted, never
/// opened, and a file that cannot be opened is counted without its name.
#[cfg(unix)]
#[test]
fn bench_payloads_skips_what_is_not_a_regular_file() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = scratch_dir("bench_payloads_fifo");
    let outside = scratch_dir("bench_payloads_outside");
    fs::write(dir.join("a.json"), COMPRESSIBLE_JSON).expect("write a payload");
    fs::write(outside.join("b.json"), COMPRESSIBLE_JSON).expect("write a payload");
    std::os::unix::fs::symlink(outside.join("b.json"), dir.join("link.json")).expect("link");
    std::os::unix::fs::symlink(&outside, dir.join("linked-dir")).expect("link a directory");
    let made = Command::new("mkfifo")
        .arg(path_str(&dir.join("pipe.json")))
        .status()
        .is_ok_and(|status| status.success());
    let secret = dir.join("canary.json");
    fs::write(&secret, "[]").expect("write the unreadable payload");
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).expect("chmod");
    // A user who reads past the mode bits (root) measures this file instead.
    let unreadable = u8::from(fs::File::open(&secret).is_err());

    let out = run_bench(&["--payloads", path_str(&dir)]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    let text = String::from_utf8(out.stdout).expect("utf-8");
    let skipped = 2 + u8::from(made);
    let read = format!(
        "\nread:      2 files, 0 empty (no result), {skipped} entries skipped (links, special \
         files), {unreadable} unreadable\nresults:   {}, ",
        2 - unreadable
    );
    assert!(text.contains(&read), "{read:?}: {text}");
    assert!(!text.contains("canary"), "{text}");
}

/// Run `bench` with its standard output appended to `output`, as the shell's `>>` does.
#[cfg(unix)]
fn bench_appending_to(args: &[&str], stdin: Stdio, output: &Path) -> Output {
    run_tokfold_on(&[&["bench"], args].concat(), stdin, append_to(output))
}

/// The refusal of a `bench` whose standard output it would read; `which` is what the
/// message calls the file.
#[cfg(unix)]
fn assert_bench_refused_its_output(out: &Output, which: &str) {
    assert_eq!(out.status.code(), Some(2), "{which}: {out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!(
            "tokfold: {which} is the file standard output is redirected to; \
             output may not be written into a file it is read from\n"
        )
    );
}

/// `bench x.jsonl >> x.jsonl` once appended the report to the transcript. The file is
/// recognised by identity, so a symlink, a hard link and a descriptor spelling are the same
/// file, in both modes. Another file is not, and gets the report.
#[cfg(unix)]
#[test]
fn bench_refuses_a_standard_output_it_would_read() {
    let dir = scratch_dir("bench_own_output");
    let file = dir.join("x.jsonl");
    let symlink = dir.join("symlink.jsonl");
    let hard = dir.join("hard.jsonl");
    let other = dir.join("other.jsonl");
    let content = bench_transcript();
    fs::write(&file, &content).expect("write the transcript");
    fs::write(&other, &content).expect("write a file with equal bytes");
    std::os::unix::fs::symlink(&file, &symlink).expect("symlink");
    fs::hard_link(&file, &hard).expect("hard link");
    let read = |path: &Path| fs::read_to_string(path).expect("read back");

    for mode in [&[][..], &["--payloads"]] {
        for (named, output) in [
            (&file, &file),
            (&symlink, &file),
            (&file, &symlink),
            (&hard, &file),
            (&file, &hard),
        ] {
            let args = [mode, &[path_str(named)]].concat();
            let out = bench_appending_to(&args, Stdio::null(), output);
            assert_bench_refused_its_output(&out, &format!("PATH {}", named.display()));
        }
        let stdin = Stdio::from(fs::File::open(&file).expect("open the transcript"));
        let args = [mode, &["/dev/stdin"]].concat();
        let out = bench_appending_to(&args, stdin, &file);
        assert_bench_refused_its_output(&out, "PATH /dev/stdin");
        assert_eq!(read(&file), content, "{mode:?}");

        let args = [mode, &[path_str(&file)]].concat();
        let out = bench_appending_to(&args, Stdio::null(), &other);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        assert!(read(&other).starts_with(&format!("{content}tokfold bench")));
        fs::write(&other, &content).expect("reset the other file");

        // After `>` the file is empty before the run, and stays so.
        let emptied = fs::File::create(&other).expect("truncate as `>` does");
        let args = [&["bench"], mode, &[path_str(&other)]].concat();
        let out = run_tokfold_on(&args, Stdio::null(), emptied);
        assert_bench_refused_its_output(&out, &format!("PATH {}", other.display()));
        assert_eq!(read(&other), "");
        fs::write(&other, &content).expect("reset the other file");

        let null = fs::OpenOptions::new()
            .write(true)
            .open("/dev/null")
            .expect("open /dev/null");
        let args = [&["bench"], mode, &[path_str(&file)]].concat();
        let out = run_tokfold_on(&args, Stdio::null(), null);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
    }
}

/// Under a directory every file the walk found is compared, and no other: a file with
/// another extension, and one reached only by a link inside the tree, get the report. The
/// refusal names `PATH` and not the file.
#[cfg(unix)]
#[test]
fn bench_refuses_a_standard_output_inside_the_tree() {
    for (mode, extension, ignored) in [
        (&[][..], "jsonl", "json"),
        (&["--payloads"][..], "json", "jsonl"),
    ] {
        let dir = scratch_dir(&format!("bench_output_in_tree_{extension}"));
        let outside = scratch_dir(&format!("bench_output_off_tree_{extension}"));
        fs::create_dir_all(dir.join("sub")).expect("create the subdirectory");
        let named = |name: &str| dir.join(format!("{name}.{extension}"));
        let (hard, linked) = (outside.join("hard"), outside.join("linked"));
        for path in [
            named("a"),
            named("sub/canary"),
            hard.clone(),
            linked.clone(),
        ] {
            fs::write(path, bench_transcript()).expect("write a file");
        }
        fs::hard_link(&hard, named("hard")).expect("hard link");
        std::os::unix::fs::symlink(&linked, named("linked")).expect("symlink");
        let args = [mode, &[path_str(&dir)]].concat();
        let refused = format!("a file under PATH {}", dir.display());

        for output in [named("a"), named("sub/canary"), hard] {
            let out = bench_appending_to(&args, Stdio::null(), &output);
            assert_bench_refused_its_output(&out, &refused);
            assert_eq!(
                fs::read_to_string(&output).expect("read back"),
                bench_transcript()
            );
        }
        // `> new` inside the tree: the shell made the file before the walk.
        let created = fs::File::create(named("new")).expect("create as `>` does");
        let out = run_tokfold_on(&[&["bench"], &args[..]].concat(), Stdio::null(), created);
        assert_bench_refused_its_output(&out, &refused);
        assert_eq!(fs::read(named("new")).expect("read back"), b"");

        let report = dir.join(format!("report.{ignored}"));
        fs::write(&report, "").expect("create a file the mode ignores");
        for output in [report, linked] {
            let before = fs::read_to_string(&output).expect("read before");
            let out = bench_appending_to(&args, Stdio::null(), &output);
            assert_eq!(out.status.code(), Some(0), "{out:?}");
            let after = fs::read_to_string(&output).expect("read back");
            assert!(
                after.starts_with(&format!("{before}tokfold bench")),
                "{after}"
            );
        }
    }
}

/// `bench` reads standard input when `PATH` names it and in no other case, and the help
/// says so. A pipe there is not a regular file and is refused unread.
#[cfg(unix)]
#[test]
fn bench_reads_standard_input_only_when_path_names_it() {
    let dir = scratch_dir("bench_stdin");
    let (file, other) = (dir.join("x.jsonl"), dir.join("other.jsonl"));
    fs::write(&file, bench_transcript()).expect("write the transcript");
    fs::write(&other, "not json\n").expect("write the other file");
    let run = |args: &[&str], stdin: Stdio| {
        let report = dir.join("report.txt");
        let stdout = fs::File::create(&report).expect("create the report");
        let out = run_tokfold_on(&[&["bench"], args].concat(), stdin, stdout);
        (out, fs::read_to_string(&report).expect("read the report"))
    };
    let open = |path: &Path| Stdio::from(fs::File::open(path).expect("open"));

    for mode in [&["--json"][..], &["--json", "--payloads"]] {
        let by_name = [mode, &[path_str(&file)]].concat();
        let by_stdin = [mode, &["/dev/stdin"]].concat();
        let (out, expected) = run(&by_name, Stdio::null());
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        for (args, stdin) in [(&by_stdin, &file), (&by_name, &other)] {
            let (out, report) = run(args, open(stdin));
            assert_eq!(out.status.code(), Some(0), "{args:?}: {out:?}");
            assert_eq!(report, expected, "{args:?}");
        }
        let (out, report) = run(&by_stdin, Stdio::piped());
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert_eq!(report, "");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "tokfold: /dev/stdin is neither a directory nor a regular file\n"
        );
    }

    let help = flatten(&run_tokfold_without_stdin(&["bench", "--help"]).stdout);
    assert!(
        help.contains("standard input only when PATH names it, as /dev/stdin does"),
        "{help}"
    );
    let root = flatten(&run_tokfold_without_stdin(&["--help"]).stdout);
    assert!(
        root.contains("takes no --input, reads standard input only when PATH names it"),
        "{root}"
    );
    for text in [help, root] {
        assert!(!text.contains("no standard input"), "{text}");
    }
}

// ---------------------------------------------------------------------------
// `bench --since`, `--project` and `--top`.
// ---------------------------------------------------------------------------

/// One transcript line: a record's object with an optional `timestamp` and `cwd` before
/// `body`, the rest of its fields.
fn dated(timestamp: Option<&str>, cwd: Option<&str>, body: &str) -> String {
    use tokfold_mcp::json::Value;
    let field = |key: &str, value: Option<&str>| {
        value.map_or_else(String::new, |value| {
            format!(r#""{key}":{},"#, Value::string(value))
        })
    };
    format!(
        "{{{}{}{body}}}",
        field("timestamp", timestamp),
        field("cwd", cwd)
    )
}

/// The body of an assistant record whose request is `request`, calling `tool` as `id`.
fn filtered_call(request: &str, tool: Option<(&str, &str)>) -> String {
    let content = tool.map_or_else(String::new, |(id, name)| {
        format!(r#"{{"type":"tool_use","id":"{id}","name":"{name}","input":{{}}}}"#)
    });
    format!(
        r#""type":"assistant","requestId":"{request}","message":{{"usage":{{"input_tokens":10,"output_tokens":2,"cache_read_input_tokens":100,"cache_creation":{{"ephemeral_1h_input_tokens":40,"ephemeral_5m_input_tokens":0}}}},"content":[{content}]}}"#
    )
}

/// The body of a user record holding the result `id` with the one text `text`.
fn filtered_result(id: &str, text: &str) -> String {
    use tokfold_mcp::json::Value;
    format!(
        r#""type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"{id}","content":{}}}]}}"#,
        Value::string(text)
    )
}

/// A transcript for `--since 2026-12-01 --project /w/app`, each record annotated with
/// what those filters do with it. Every request has the usage of [`bench_transcript`].
fn filtered_transcript() -> String {
    let table = std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8");
    let (app, sub, other) = (Some("/w/app"), Some("/w/app/sub"), Some("/w/other"));
    let day = |time: &str| format!("2026-12-01T{time}Z");
    let side = |body: String| format!(r#""isSidechain":true,{body}"#);
    [
        // Before --since: a call, its result, and the call of a result admitted later.
        dated(
            Some("2026-11-30T10:00:00Z"),
            app,
            &filtered_call("r0", Some(("t0", "mcp__old__list"))),
        ),
        dated(
            Some("2026-11-30T10:00:01Z"),
            app,
            &filtered_result("t0", table),
        ),
        dated(
            Some("2026-11-30T23:59:59.999Z"),
            app,
            &filtered_call("r1", Some(("t1", "mcp__srv__list"))),
        ),
        // Admitted, and named by the call above.
        dated(Some(&day("00:00:00")), app, &filtered_result("t1", table)),
        // Admitted, and a repeat of a result left out.
        dated(Some(&day("00:00:01")), app, &filtered_result("t0", table)),
        // Another project.
        dated(
            Some(&day("01:00:00")),
            other,
            &filtered_call("r2", Some(("t2", "Bash"))),
        ),
        dated(
            Some(&day("01:00:01")),
            other,
            &filtered_result("t2", "ls output"),
        ),
        // Admitted below the project; its result has no timestamp.
        dated(
            Some(&day("02:00:00")),
            sub,
            &filtered_call("r3", Some(("t3", "mcp__srv__get"))),
        ),
        dated(None, sub, &filtered_result("t3", table)),
        // Admitted.
        dated(
            Some(&day("03:00:00")),
            app,
            &filtered_call("r4", Some(("t4", "Read"))),
        ),
        dated(
            Some(&day("03:00:01")),
            app,
            &filtered_result("t4", "file text"),
        ),
        // A compaction in another project: left out, and still the end of every life.
        dated(
            Some(&day("04:00:00")),
            other,
            r#""type":"system","subtype":"compact_boundary""#,
        ),
        dated(Some(&day("05:00:00")), app, &filtered_call("r5", None)),
        // No cwd.
        dated(Some(&day("06:00:00")), None, r#""type":"summary""#),
        // Sidechain: one admitted call, a result before --since, an admitted result.
        dated(
            Some(&day("07:00:00")),
            app,
            &side(filtered_call("r6", Some(("u1", "mcp__side__x")))),
        ),
        dated(
            Some("2026-11-01T00:00:00Z"),
            app,
            &side(filtered_result("u1", table)),
        ),
        dated(
            Some(&day("07:00:02")),
            app,
            &side(filtered_result("u2", "side text")),
        ),
    ]
    .join("\n")
        + "\n"
}

/// `bench --json` with `args` on `dir`, as an object.
fn bench_object(args: &[&str], dir: &Path) -> tokfold_mcp::json::Value {
    use tokfold_mcp::json;
    let out = run_bench(&[&["--json"], args, &[path_str(dir)]].concat());
    assert_eq!(out.status.code(), Some(0), "{args:?}: {out:?}");
    json::parse(String::from_utf8(out.stdout).expect("utf-8").trim_end()).expect("JSON")
}

/// The integer at `path` under `value`.
fn int_at(value: &tokfold_mcp::json::Value, path: &[&str]) -> i64 {
    path.iter()
        .try_fold(value, |value, key| value.get(key))
        .and_then(tokfold_mcp::json::Value::as_i64)
        .unwrap_or_else(|| panic!("no integer at {path:?} in {value}"))
}

/// The number at `path` under `value`.
fn float_at(value: &tokfold_mcp::json::Value, path: &[&str]) -> f64 {
    use tokfold_mcp::json::Value;
    match path.iter().try_fold(value, |value, key| value.get(key)) {
        Some(Value::Float(x)) => *x,
        Some(Value::Int(n)) => f64::from(i32::try_from(*n).expect("a small integer")),
        _ => panic!("no number at {path:?} in {value}"),
    }
}

/// The tool rows of a report, by name.
fn tool_rows(report: &tokfold_mcp::json::Value) -> Vec<(String, tokfold_mcp::json::Value)> {
    use tokfold_mcp::json::Value;
    report
        .get("tools")
        .and_then(Value::as_array)
        .expect("tools")
        .iter()
        .map(|row| {
            let name = row.get("tool").and_then(Value::as_str).expect("a name");
            (name.to_owned(), row.clone())
        })
        .collect()
}

/// The filters count what they admit and say what they left out: every left-out record by
/// its first failing test, the results it held after the repeat rule, the requests only it
/// carried. A result they admit is the unfiltered report's result, with its tool, tokens and
/// class, even when its call or a first copy was left out; and a left-out compaction still
/// ends the life of the results before it.
#[test]
#[allow(clippy::too_many_lines)] // one fixture, every count the filters change
fn bench_filters_count_what_they_admit_and_say_what_they_left_out() {
    use tokfold_core::{HeuristicEstimator, TokenEstimator as _};
    use tokfold_mcp::json::Value;

    let dir = scratch_dir("bench_filters");
    fs::write(dir.join("a.jsonl"), filtered_transcript()).expect("write the transcript");
    let all = bench_object(&[], &dir);
    let some = bench_object(&["--since", "2026-12-01", "--project", "/w/app/"], &dir);
    assert!(
        all.get("filter").is_none(),
        "no filter key without a filter"
    );

    let filter = some.get("filter").expect("the filter object");
    assert_eq!(
        filter.get("since").and_then(Value::as_str),
        Some("2026-12-01T00:00:00Z")
    );
    assert_eq!(
        filter.get("project").and_then(Value::as_str),
        Some("/w/app/")
    );
    let counts = |keys: &[&str]| {
        keys.iter()
            .map(|key| int_at(filter, &[key]))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        counts(&[
            "beforeSince",
            "withoutTimestamp",
            "otherProject",
            "withoutCwd",
            "recordsLeftOut"
        ]),
        [4, 1, 3, 1, 9]
    );
    assert_eq!(
        counts(&[
            "resultsLeftOut",
            "sidechainResultsLeftOut",
            "requestsLeftOut"
        ]),
        [3, 1, 3]
    );

    // What is admitted plus what is left out is what the unfiltered report counts.
    let records = |report: &Value| {
        int_at(report, &["records"]) + int_at(report, &["sidechainRecordsSkipped"])
    };
    assert_eq!((int_at(&all, &["records"]), records(&all)), (14, 17));
    assert_eq!((int_at(&some, &["records"]), records(&some)), (6, 8));
    assert_eq!(
        records(&some) + int_at(filter, &["recordsLeftOut"]),
        records(&all)
    );
    for (path, left) in [
        (&["total", "results"][..], "resultsLeftOut"),
        (
            &["sidechain", "total", "results"],
            "sidechainResultsLeftOut",
        ),
        (&["bill", "requests"], "requestsLeftOut"),
    ] {
        assert_eq!(
            int_at(&some, path) + int_at(filter, &[left]),
            int_at(&all, path),
            "{path:?}"
        );
    }
    assert_eq!(int_at(&some, &["total", "results"]), 2);
    assert_eq!(int_at(&some, &["bill", "requests"]), 3);
    // The admitted copy of `t0` is a repeat in both reports, its first copy left out or
    // not. The compaction is counted only where it is admitted.
    assert_eq!(int_at(&some, &["repeatedResults"]), 1);
    assert_eq!(int_at(&all, &["repeatedResults"]), 1);
    assert_eq!(int_at(&all, &["compactions"]), 1);
    assert_eq!(int_at(&some, &["compactions"]), 0);

    // An admitted result keeps the tool its left-out call named, and its row is the
    // unfiltered one; no row is made of a left-out result.
    let (all_rows, some_rows) = (tool_rows(&all), tool_rows(&some));
    let names: Vec<&str> = some_rows.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["mcp__srv__list", "Read"]);
    for (name, row) in &some_rows {
        let unfiltered = all_rows
            .iter()
            .find(|(other, _)| other == name)
            .expect("a row");
        assert_eq!(row, &unfiltered.1, "{name}");
    }
    assert_eq!(all_rows.len(), 5);

    // The bill holds the three admitted requests: 3 × (10 + 2 × 5 + 100 × 0.1 + 40 × 2).
    assert!((float_at(&some, &["bill", "units"]) - 330.0).abs() < 1e-9);
    // Only admitted requests carry a result, and the left-out compaction ends the life of
    // `t4`: `t1` is carried by `r3` and `r4`, `t4` by none (`r5` is after the compaction).
    let est = |text: &[u8]| {
        let tokens = HeuristicEstimator.estimate(std::str::from_utf8(text).unwrap());
        f64::from(u32::try_from(tokens).unwrap())
    };
    let (t1, t4) = (est(COMPRESSIBLE_JSON), est(b"file text"));
    let mean = float_at(&some, &["bill", "meanLaterRequests"]);
    assert!((mean - 2.0 * t1 / (t1 + t4)).abs() < 1e-12, "{mean}");
}

/// A filter that admits every record changes no figure: the report is the unfiltered one
/// with the `filter` key, or the `filter:` line, added.
#[test]
fn bench_filters_that_admit_everything_change_no_number() {
    use tokfold_mcp::json::Value;

    let dir = scratch_dir("bench_filters_admit_all");
    let stamped: String = bench_transcript()
        .lines()
        .map(|line| {
            line.replacen('{', r#"{"timestamp":"2026-12-01T00:00:00Z","cwd":"/w","#, 1) + "\n"
        })
        .collect();
    fs::write(dir.join("a.jsonl"), stamped).expect("write the transcript");
    let flags = ["--since", "2026-12-01T01:00:00+01:00", "--project", "/w"];
    let all = bench_object(&[], &dir);
    let some = bench_object(&flags, &dir);
    let Value::Object(fields) = some else {
        panic!("an object")
    };
    let (filter, rest): (Vec<_>, Vec<_>) = fields.into_iter().partition(|(key, _)| key == "filter");
    assert_eq!(Value::Object(rest), all);
    let filter = &filter.first().expect("a filter key").1;
    assert_eq!(int_at(filter, &["recordsLeftOut"]), 0);
    assert_eq!(int_at(filter, &["requestsLeftOut"]), 0);

    let text = |args: &[&str]| {
        let out = run_bench(&[args, &[path_str(&dir)]].concat());
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        String::from_utf8(out.stdout).expect("utf-8")
    };
    let (plain, filtered) = (text(&[]), text(&flags));
    let (lines, extra): (Vec<&str>, Vec<&str>) = filtered
        .lines()
        .partition(|line| !line.starts_with("filter:"));
    assert_eq!(lines, plain.lines().collect::<Vec<_>>());
    assert_eq!(
        extra,
        [
            "filter:    records with a timestamp at or after 2026-12-01T00:00:00Z (UTC; records' \
          own timestamps) and a cwd of /w or below it (compared as text); left out: 0 records \
          (0 before --since, 0 without a timestamp, 0 in another project, 0 without a cwd), 0 \
          main-chain and 0 sidechain results, 0 requests (not in the bill)"
        ]
    );
}

/// `--top N` cuts the tool table to its first `N` rows and sums the rest in one, in both
/// forms; the sums and the other tables keep every tool.
#[test]
fn bench_top_lists_the_largest_tools_and_sums_the_others() {
    use tokfold_mcp::json::Value;

    let dir = scratch_dir("bench_top");
    fs::write(dir.join("a.jsonl"), filtered_transcript()).expect("write the transcript");
    let all = bench_object(&[], &dir);
    let top = bench_object(&["--top", "2"], &dir);
    let rows = tool_rows(&all);
    // Results of one size tie and are listed by name.
    let names: Vec<&str> = rows.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "mcp__old__list",
            "mcp__srv__get",
            "mcp__srv__list",
            "Bash",
            "Read"
        ]
    );
    assert_eq!(tool_rows(&top), rows[..2]);
    let others = top.get("toolsLeftOut").expect("toolsLeftOut");
    assert_eq!(int_at(others, &["tools"]), 3);
    for key in ["results", "tokensBefore", "tokensAfter", "replaced"] {
        let sum: i64 = rows[2..].iter().map(|(_, row)| int_at(row, &[key])).sum();
        assert_eq!(int_at(others, &[key]), sum, "{key}");
    }
    let Value::Object(fields) = &top else {
        panic!("an object")
    };
    let rest: Vec<_> = fields
        .iter()
        .filter(|(key, _)| key != "toolsLeftOut" && key != "tools")
        .cloned()
        .collect();
    let Value::Object(fields) = &all else {
        panic!("an object")
    };
    let plain: Vec<_> = fields
        .iter()
        .filter(|(key, _)| key != "tools")
        .cloned()
        .collect();
    assert_eq!(rest, plain, "every other key is unchanged");
    assert!(all.get("toolsLeftOut").is_none());
    let wide = bench_object(&["--top", "9"], &dir);
    assert_eq!(tool_rows(&wide), rows);
    assert_eq!(
        int_at(wide.get("toolsLeftOut").expect("toolsLeftOut"), &["tools"]),
        0
    );

    let out = run_bench(&["--top", "2", path_str(&dir)]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = String::from_utf8(out.stdout).expect("utf-8");
    assert!(
        text.contains("profile balanced, the 2 with the most tokens before (--top) and the others in one row:\n"),
        "{text}"
    );
    let table: Vec<&str> = text
        .lines()
        .skip_while(|line| !line.starts_with("tool results"))
        .skip(2)
        .take_while(|line| !line.is_empty())
        .map(|line| line.split("  ").next().unwrap_or(""))
        .collect();
    assert_eq!(
        table,
        [
            "mcp__old__list",
            "mcp__srv__get",
            "(3 other tools)",
            "all tools",
            "mcp__.* (hook matcher)"
        ]
    );
}

/// What cannot be read, or means nothing, is refused before any file is read: a moment
/// without a time zone, a day the calendar lacks, a relative project, `--top 0`, and any
/// of the three with `--payloads`, which reads files with no timestamp, no cwd and no
/// tool. A project is printed escaped.
#[test]
fn bench_refuses_filters_it_cannot_apply_and_escapes_the_project() {
    let dir = bench_dir("bench_filter_refusals");
    let tree = path_str(&dir);
    for (args, says) in [
        (
            &["--since", "2026-12-01T09:00:00"][..],
            "no Z and no offset",
        ),
        (&["--since", "2026-02-30"], "names no day of the calendar"),
        (&["--since", "last week"], "is not a moment"),
        (&["--project", "w/app"], "is not absolute"),
        (&["--top", "0"], "0 is not in 1.."),
        (
            &["--payloads", "--since", "2026-12-01"],
            "cannot be used with",
        ),
        (&["--payloads", "--project", "/w"], "cannot be used with"),
        (&["--payloads", "--top", "1"], "cannot be used with"),
    ] {
        let out = run_bench(&[args, &[tree]].concat());
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(says), "{args:?}: {stderr}");
    }

    let out = run_bench(&["--project", "/w/\u{1b}[31m", tree]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = String::from_utf8(out.stdout).expect("utf-8");
    assert!(!text.contains('\u{1b}'), "{text:?}");
    assert!(
        text.contains("a cwd of /w/\\u{1b}[31m or below it"),
        "{text}"
    );
    // `bench_transcript` records no cwd: every record is left out and says why.
    assert!(
        text.contains("left out: 6 records (0 in another project, 6 without a cwd)"),
        "{text}"
    );

    let help = flatten(&run_tokfold_without_stdin(&["bench", "--help"]).stdout);
    for needle in [
        "the file's modification time is not read",
        "no time zone is assumed",
        "--top cuts the tool table alone",
    ] {
        assert!(help.contains(needle), "{needle}: {help}");
    }
}

// ---------------------------------------------------------------------------
// `bench --base-price`.
// ---------------------------------------------------------------------------

/// `--base-price` prices the four figures the shares are made of at `PRICE` per million
/// base-input units, adds the `money` object and the amounts with their caveat, and
/// changes nothing else.
#[test]
fn bench_base_price_prices_the_bill_and_says_it_is_a_model() {
    use tokfold_mcp::json::Value;

    let dir = bench_dir("bench_base_price");
    let plain = bench_object(&[], &dir);
    let priced = bench_object(&["--base-price", "2.5"], &dir);
    let money = priced
        .get("bill")
        .and_then(|bill| bill.get("money"))
        .expect("the money object");
    assert!(
        plain
            .get("bill")
            .and_then(|bill| bill.get("money"))
            .is_none()
    );
    assert!((float_at(money, &["basePrice"]) - 2.5).abs() < 1e-12);
    assert!((float_at(money, &["unitsPerBasePrice"]) - 1e6).abs() < 1e-12);
    // The bill of `bench_transcript` is 330 units.
    let close = |a: f64, b: f64| (a - b).abs() <= 1e-12 * b.abs().max(1e-9);
    let per_unit = 2.5 / 1e6;
    assert!(close(float_at(money, &["bill"]), 330.0 * per_unit));
    for (amount, share) in [
        ("toolResults", "toolResultShare"),
        ("saving", "savingShare"),
        ("hookMatchedSaving", "hookMatchedSavingShare"),
    ] {
        let expected = float_at(&plain, &["bill", share]) * 330.0 * per_unit;
        assert!(close(float_at(money, &[amount]), expected), "{amount}");
        assert!(float_at(money, &[amount]) > 0.0, "{amount}");
    }
    // Every other key is the unpriced report's.
    let strip = |report: &Value| {
        let Value::Object(fields) = report else {
            panic!("an object")
        };
        Value::Object(
            fields
                .iter()
                .map(|(key, value)| {
                    let value = match (key.as_str(), value) {
                        ("bill", Value::Object(bill)) => Value::Object(
                            bill.iter()
                                .filter(|(key, _)| key != "money")
                                .cloned()
                                .collect(),
                        ),
                        _ => value.clone(),
                    };
                    (key.clone(), value)
                })
                .collect(),
        )
    };
    assert_eq!(strip(&priced), plain);

    let text = |args: &[&str]| {
        let out = run_bench(&[args, &[path_str(&dir)]].concat());
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        String::from_utf8(out.stdout).expect("utf-8")
    };
    let (without, with) = (text(&[]), text(&["--base-price", "2.5"]));
    let added: Vec<&str> = with
        .lines()
        .skip_while(|line| !line.starts_with("in money"))
        .take_while(|line| !line.is_empty())
        .collect();
    let kept: Vec<&str> = with.lines().filter(|line| !added.contains(line)).collect();
    assert_eq!(kept, without.lines().collect::<Vec<_>>());
    assert_eq!(
        added[..5],
        [
            "in money, at --base-price 2.5 per 1000000 base-input units (one unit = one \
             uncached input token), in the currency of that price:",
            "bill:                           0.0008",
            &format!(
                "tool results:                   {:.4}",
                float_at(money, &["toolResults"])
            ),
            &format!(
                "saving, all tools:              {:.4}",
                float_at(money, &["saving"])
            ),
            &format!(
                "saving, mcp__.* (hook matcher): {:.4}",
                float_at(money, &["hookMatchedSaving"])
            ),
        ]
    );
    let caveat = added[5..].join("\n");
    for needle in [
        "a model, not an invoice",
        "A price list with other ratios",
        "nor a subagent's requests",
        "counted in heuristic tokens, priced\n  as if they were Claude's.",
    ] {
        assert!(caveat.contains(needle), "{needle}: {caveat}");
    }
    let help = flatten(&run_tokfold_without_stdin(&["bench", "--help"]).stdout);
    for needle in [
        "a model, not an invoice",
        "no price or currency is built in",
    ] {
        assert!(help.contains(needle), "{needle}: {help}");
    }
}

/// An amount the bill cannot give is `n/a`, `null` in JSON: the results' cost and savings
/// without a write multiplier, and an amount too large to be a finite number. A bill is
/// priced whenever its amount is finite.
#[test]
fn bench_base_price_prints_no_amount_it_cannot_compute() {
    use tokfold_mcp::json::Value;

    let dir = scratch_dir("bench_base_price_na");
    let table = std::str::from_utf8(COMPRESSIBLE_JSON).expect("utf-8");
    let usage = |usage: &str| {
        [
            format!(
                r#"{{"type":"assistant","requestId":"r1","message":{{"usage":{usage},"content":[{{"type":"tool_use","id":"t1","name":"mcp__srv__list","input":{{}}}}]}}}}"#
            ),
            format!("{{{}}}", filtered_result("t1", table)),
            format!(
                r#"{{"type":"assistant","requestId":"r2","message":{{"usage":{usage},"content":[]}}}}"#
            ),
        ]
        .join("\n")
            + "\n"
    };
    let report = |name: &str, usage_json: &str, price: &str| {
        let sub = dir.join(name);
        fs::create_dir_all(&sub).expect("create the directory");
        fs::write(sub.join("a.jsonl"), usage(usage_json)).expect("write the transcript");
        let value = bench_object(&["--base-price", price], &sub);
        let out = run_bench(&["--base-price", price, path_str(&sub)]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        (value, String::from_utf8(out.stdout).expect("utf-8"))
    };
    let money = |value: &Value, key: &str| {
        value
            .get("bill")
            .and_then(|bill| bill.get("money"))
            .and_then(|money| money.get(key))
            .cloned()
            .expect("a key")
    };

    // Output tokens only: 2 × 10 × 5 units, and no write multiplier.
    let (value, text) = report("output_only", r#"{"output_tokens":10}"#, "4");
    assert!((float_at(&value, &["bill", "money", "bill"]) - 100.0 * 4.0 / 1e6).abs() < 1e-15);
    for key in ["toolResults", "saving", "hookMatchedSaving"] {
        assert_eq!(money(&value, key), Value::Null, "{key}");
    }
    assert!(
        text.contains("\ntool results:                   n/a\n"),
        "{text}"
    );

    // 2 × 10^7 input tokens at the largest finite price: the bill does not fit an f64, and
    // is `n/a` alone; the results' cost, a few hundred units, does fit.
    let huge = format!("{:e}", f64::MAX);
    let (value, text) = report("too_large", r#"{"input_tokens":10000000}"#, &huge);
    assert_eq!(money(&value, "bill"), Value::Null);
    assert!(float_at(&value, &["bill", "money", "toolResults"]).is_finite());
    assert!(
        text.contains("\nbill:                           n/a\n"),
        "{text}"
    );
    // Dividing first keeps an amount that fits: 2 units at 10^308 per million, where
    // `2 × 10^308` alone would overflow.
    let (value, _) = report("fits", r#"{"input_tokens":1}"#, "1e308");
    assert!((float_at(&value, &["bill", "money", "bill"]) / 2e302 - 1.0).abs() < 1e-12);
}

/// A price that is not a finite number above zero is refused before any file is read, and
/// so is a price with `--payloads`, which has no bill.
#[test]
fn bench_refuses_a_base_price_that_is_not_a_price() {
    let dir = bench_dir("bench_base_price_refusals");
    let tree = path_str(&dir);
    for (args, says) in [
        (&["--base-price", "NaN"][..], "is not a number"),
        (&["--base-price", "inf"], "is not finite"),
        (&["--base-price", "1e400"], "is not finite"),
        (&["--base-price", "0"], "is not above zero"),
        (&["--base-price=-0"], "is not above zero"),
        (&["--base-price", "1e-400"], "is not above zero"),
        (&["--base-price=-3"], "is not above zero"),
        (&["--base-price", "3,50"], "is not a number"),
        (&["--base-price", "$3"], "is not a number"),
        (&["--payloads", "--base-price", "3"], "cannot be used with"),
    ] {
        let out = run_bench(&[args, &[tree]].concat());
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(says), "{args:?}: {stderr}");
    }
}
