//! End-to-end tests of `tokfold inspect`, on archives `compress` wrote and on archives
//! damaged by hand, each compared with what tokfold-core's reader says about the same
//! bytes.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tokfold_core::{Compressor, Config, DecompressError};

/// A path in the test directory, with nothing at it.
fn fresh(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("inspect_{name}"));
    let _ = fs::remove_file(&path);
    path
}

/// Run `tokfold` with `args` and no standard input.
fn tokfold(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run tokfold")
}

fn text_of(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 path")
}

/// `inspect` on `bytes`, written to the file `name`: its exit code and its report, after
/// checking that standard error is empty.
fn inspect(name: &str, bytes: &[u8]) -> (i32, String) {
    let path = fresh(name);
    fs::write(&path, bytes).expect("write the archive");
    let out = tokfold(&["inspect", text_of(&path)]);
    assert!(out.stderr.is_empty(), "{out:?}");
    let code = out.status.code().expect("an exit code");
    (code, String::from_utf8(out.stdout).expect("UTF-8"))
}

/// The archive tokfold-core writes for `input`.
fn archive_of(input: &[u8]) -> Vec<u8> {
    Compressor::new(Config::default())
        .compress(input)
        .expect("the input is accepted")
        .archive
}

/// The text after `label:` on the line that starts with it.
fn row<'a>(report: &'a str, label: &str) -> &'a str {
    let prefix = format!("{label}:");
    report
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .map_or_else(|| panic!("no {label} row in\n{report}"), str::trim_start)
}

/// What `expand` reports for `bytes`, from tokfold-core's reader: `None` when it reads
/// them back.
fn reader_says(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        // `expand` says this before the bytes reach the reader.
        return Some("the archive is empty (0 bytes)".to_owned());
    }
    Compressor::new(Config::default())
        .decompress(bytes)
        .err()
        .map(|err| err.to_string())
}

/// `inspect` agrees with the reader on `bytes`: it exits `3` and quotes the reader's
/// message exactly when the reader refuses them for anything but the checksum, and
/// exits `0` otherwise. `file` is the test file the bytes go to, one per test.
fn assert_agrees(file: &str, case: &str, bytes: &[u8]) {
    let (code, report) = inspect(file, bytes);
    let verdict = row(&report, "verdict");
    match reader_says(bytes) {
        Some(message) if message != DecompressError::ChecksumMismatch.to_string() => {
            assert_eq!(code, 3, "{case}: {report}");
            assert_eq!(
                verdict,
                format!("tokfold expand refuses this archive: {message}"),
                "{case}: {report}"
            );
        }
        _ => {
            assert_eq!(code, 0, "{case}: {report}");
            assert!(verdict.starts_with("no fault found"), "{case}: {report}");
        }
    }
}

/// The whole report on the archive `FORMAT.md` spells out byte by byte, `{"a":1}`.
#[test]
fn the_archive_format_md_spells_out_reads_field_by_field() {
    let archive = fresh("format-md.tkfd");
    let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(["compress", "--archive", text_of(&archive)])
        .stdin(fs::File::open(write_input("format-md.json", br#"{"a":1}"#)).unwrap())
        .output()
        .expect("run tokfold compress");
    assert_eq!(out.status.code(), Some(0), "{out:?}");

    let out = tokfold(&["inspect", text_of(&archive)]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\
file length:      50 bytes
magic:            at 0   54 4b 46 44    TKFD
version:          at 4   01             1
encoder id:       at 5   00             0, passthrough
tokenizer id:     at 6   00 00          0, heuristic
flags:            at 8   00 00          0
original length:  at 10  07             7 bytes
checksum:         at 11  015abd7f5cc57a2dd94b7590f04ad8084273905ee33ec5cebeae62276a97f862 SHA-256 of the original, not verified
payload:          at 43                 7 bytes, the original length
not checked:      the payload against the checksum, and the payload itself; tokfold expand checks the first
verdict:          no fault found; tokfold expand can still refuse the archive if the payload does not match the checksum
"
    );
}

/// Write `bytes` to the test file `name` and return its path.
fn write_input(name: &str, bytes: &[u8]) -> PathBuf {
    let path = fresh(name);
    fs::write(&path, bytes).expect("write the input");
    path
}

/// The second read needs the prefix again. Starting it after the first read
/// gives EOF on a short payload and a shifted header on a long one.
#[test]
fn the_full_header_read_starts_at_zero_for_both_payload_sizes() {
    for input in [
        b"0".as_slice(),
        br#"{"message":"a payload longer than the prefix"}"#,
    ] {
        let bytes = archive_of(input);
        let (code, report) = inspect("second-read.tkfd", &bytes);
        assert_eq!(code, 0, "{report}");
    }
}

/// Every cut of an archive, and every header byte set to each of a few values, gets the
/// verdict tokfold-core's reader gives. This is what pins inspect's own order of checks
/// after `Header::decode` to `Compressor::decompress`, and its 52-byte read to the reader.
#[test]
fn every_cut_and_every_header_byte_agrees_with_the_reader() {
    let good = archive_of(br#"{"k":"hello","n":[1,2,3]}"#);
    let header_len = good.len() - 25;
    assert_eq!(header_len, 43, "the fixture's header moved");
    for cut in 0..=good.len() {
        assert_agrees(
            "cuts.tkfd",
            &format!("cut to {cut}"),
            good.get(..cut).unwrap(),
        );
    }
    for at in 0..header_len {
        let original = good[at];
        for value in [0x00, 0x01, 0x02, 0x80, 0xff, original ^ 0x01] {
            let mut bytes = good.clone();
            bytes[at] = value;
            assert_agrees(
                "cuts.tkfd",
                &format!("byte {at} set to {value:#04x}"),
                &bytes,
            );
        }
    }
    // A changed payload byte reaches the checksum, which inspect does not verify.
    let mut bytes = good;
    *bytes.last_mut().unwrap() ^= 0x01;
    assert_eq!(
        reader_says(&bytes),
        Some(DecompressError::ChecksumMismatch.to_string())
    );
    assert_agrees("cuts.tkfd", "a payload byte changed", &bytes);
}

/// Every combination of the faults the reader finds after the framing gets its verdict:
/// this is what pins the order of those checks, which one changed byte cannot reach.
#[test]
fn every_combination_of_faults_after_the_framing_agrees_with_the_reader() {
    let good = archive_of(br#"{"k":"hello"}"#);
    for mask in 0..16u8 {
        let mut bytes = good.clone();
        if mask & 1 != 0 {
            bytes[5] = 2;
        }
        if mask & 2 != 0 {
            bytes[6] = 1;
        }
        if mask & 4 != 0 {
            bytes[8] = 0x02;
        }
        if mask & 8 != 0 {
            bytes.pop();
        }
        assert_agrees("combined.tkfd", &format!("faults {mask:#06b}"), &bytes);
    }
}

/// Headers whose length field is wide: the reader's offsets 19 and 20, an overlong
/// spelling, and the widest header the format admits, which ends at byte 52.
#[test]
fn a_wide_length_field_agrees_with_the_reader() {
    let good = archive_of(br#"{"k":"hello"}"#);
    let spliced = |field: &[u8]| {
        let mut bytes = good[..10].to_vec();
        bytes.extend_from_slice(field);
        bytes.extend_from_slice(&good[11..]);
        bytes
    };
    let tenth = |last: u8| {
        let mut field = vec![0x80; 9];
        field.push(last);
        spliced(&field)
    };
    let mut widest = vec![0xff; 9];
    widest.push(0x01);
    for (case, bytes) in [
        ("nine 0x80 and a 0x82", tenth(0x82)),
        ("nine 0x80 and a 0x81", tenth(0x81)),
        ("nine 0x80 and a 0x80", tenth(0x80)),
        ("nine 0x80 and a 0x00", tenth(0x00)),
        ("nine 0x80 and a 0x01", tenth(0x01)),
        (
            "ten 0x80, 20 bytes long",
            [&good[..10], &[0x80; 10]].concat(),
        ),
        ("13 in two bytes", spliced(&[0x8d, 0x00])),
        ("u64::MAX, a 52-byte header", spliced(&widest)),
    ] {
        assert_agrees("wide.tkfd", case, &bytes);
        for cut in 10..bytes.len().min(60) {
            assert_agrees("wide.tkfd", &format!("{case}, cut to {cut}"), &bytes[..cut]);
        }
    }
}

/// A case of [`each_fault_is_explained_at_its_byte`]: its name, the bytes, the fault.
type FaultCase = (&'static str, Vec<u8>, &'static str);

/// One archive damaged in each way the reader can refuse it, with the fault inspect gives.
fn fault_cases() -> [FaultCase; 14] {
    let good = archive_of(br#"{"k":"hello"}"#);
    let with = |changes: &[(usize, u8)]| {
        let mut bytes = good.clone();
        for &(at, value) in changes {
            bytes[at] = value;
        }
        bytes
    };
    let tenth = |last: u8| {
        let mut bytes = good[..10].to_vec();
        bytes.extend_from_slice(&[0x80; 9]);
        bytes.push(last);
        bytes.extend_from_slice(&good[11..]);
        bytes
    };
    let mut ten_continuations = good[..10].to_vec();
    ten_continuations.extend_from_slice(&[0x80; 10]);
    [
        ("empty", Vec::new(), "the file is empty"),
        (
            "two bytes",
            b"TK".to_vec(),
            "at 0: the file is 2 bytes long, shorter than the magic",
        ),
        (
            "JSON",
            br#"{"k":"hello"}"#.to_vec(),
            "at 0: the file does not start with TKFD: it is not a tokfold archive",
        ),
        (
            "version 2",
            with(&[(4, 2)]),
            "at 4: version 2: this build reads version 1 only, and does not know how the fields after it are laid out",
        ),
        (
            "version 0",
            with(&[(4, 0)]),
            "at 4: version 0, which no build has written",
        ),
        (
            "cut to 7",
            good[..7].to_vec(),
            "at 6: the file ends inside the tokenizer id",
        ),
        (
            "reserved flag",
            with(&[(8, 0x08)]),
            "at 8: flags 0x0008: a reserved bit (3 to 15) is set",
        ),
        (
            "named flag",
            with(&[(8, 0x01)]),
            "at 8: flags 0x0001 (has_sidecar): these bits have names in the code and no writer; a reader refuses any value but 0",
        ),
        (
            "overlong",
            {
                let mut bytes = good[..10].to_vec();
                bytes.extend_from_slice(&[0x8d, 0x00]);
                bytes.extend_from_slice(&good[11..]);
                bytes
            },
            "at 11: the original length is spelt longer than it needs to be: its last byte is 00",
        ),
        (
            "overflow",
            tenth(0x82),
            "at 19: the original length does not fit in 64 bits",
        ),
        (
            "ten continuation bits",
            ten_continuations,
            "at 20: the original length asks for another byte after 10, the most it may have",
        ),
        (
            "cut in the length",
            {
                let mut bytes = good[..10].to_vec();
                bytes.push(0x8d);
                bytes
            },
            "at 11: the file ends inside the original length, which asks for byte 11",
        ),
        (
            "cut in the checksum",
            good[..20].to_vec(),
            "at 11: the file ends inside the checksum, which starts at byte 11: it holds 9 of its 32 bytes",
        ),
        (
            "cut in the payload",
            good[..50].to_vec(),
            "at 10: the payload holds 7 bytes and the original length says 13: the file was cut short or has bytes added",
        ),
    ]
}

/// The reason given for each fault, at the byte the reader names.
#[test]
fn each_fault_is_explained_at_its_byte() {
    for (case, bytes, fault) in fault_cases() {
        let (code, report) = inspect("explained.tkfd", &bytes);
        assert_eq!(code, 3, "{case}: {report}");
        assert_eq!(row(&report, "fault"), fault, "{case}: {report}");
        let message = reader_says(&bytes).unwrap();
        assert_eq!(
            row(&report, "verdict"),
            format!("tokfold expand refuses this archive: {message}"),
            "{case}: {report}"
        );
    }
}

/// Every fault after the framing is listed, in the order the reader checks them, and the
/// verdict is the first.
#[test]
fn every_fault_after_the_framing_is_listed_and_the_first_is_the_verdict() {
    let mut bytes = archive_of(br#"{"k":"hello"}"#);
    bytes[5] = 3;
    bytes[6] = 2;
    bytes[8] = 0x05;
    bytes.push(b'x');
    let (code, report) = inspect("all-faults.tkfd", &bytes);
    assert_eq!(code, 3, "{report}");
    let faults: Vec<&str> = report
        .lines()
        .filter_map(|line| line.strip_prefix("fault:"))
        .map(str::trim_start)
        .collect();
    assert_eq!(
        faults,
        [
            "at 5: encoder id 3 (e3-refs): this build expands encoder id 0 only, the one every archive so far was written with",
            "at 6: tokenizer id 2: a reader refuses any value but 0",
            "at 8: flags 0x0005 (has_sidecar, segment_lossy): these bits have names in the code and no writer; a reader refuses any value but 0",
        ],
        "{report}"
    );
    assert_eq!(
        row(&report, "encoder id"),
        "at 5   03             3, e3-refs"
    );
    assert_eq!(
        row(&report, "tokenizer id"),
        "at 6   02 00          2, cl100k-base"
    );
    assert!(
        row(&report, "payload").contains("not compared with the original length"),
        "{report}"
    );
    assert_eq!(
        row(&report, "verdict"),
        "tokfold expand refuses this archive: archive corrupted at byte 5"
    );
}

/// What `expand` prints on standard error is what `inspect` quotes, for one case of each
/// kind of message.
#[test]
fn expand_prints_the_verdict_inspect_quotes() {
    let good = archive_of(br#"{"k":"hello"}"#);
    let mut flagged = good.clone();
    flagged[8] = 0x10;
    let mut version = good.clone();
    version[4] = 7;
    for (case, bytes) in [
        ("empty", Vec::new()),
        ("not an archive", b"plain".to_vec()),
        ("version 7", version),
        ("reserved flag", flagged),
        ("cut in the payload", good[..50].to_vec()),
    ] {
        let path = write_input("expand.tkfd", &bytes);
        let expand = tokfold(&["expand", "--input", text_of(&path)]);
        assert_eq!(expand.status.code(), Some(3), "{case}: {expand:?}");
        let said = String::from_utf8(expand.stderr).unwrap();
        let message = said
            .trim_end()
            .strip_prefix(&format!("tokfold: cannot expand {}: ", text_of(&path)))
            .unwrap_or_else(|| panic!("{case}: {said}"))
            .to_owned();
        let (code, report) = inspect("expand-inspect.tkfd", &bytes);
        assert_eq!(code, 3, "{case}: {report}");
        assert_eq!(
            row(&report, "verdict"),
            format!("tokfold expand refuses this archive: {message}"),
            "{case}"
        );
    }
}

/// The help says what is not verified.
#[test]
fn help_says_what_is_not_checked() {
    let out = tokfold(&["inspect", "--help"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let help = String::from_utf8(out.stdout)
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        help.contains("Not checked: the SHA-256 of the payload against the checksum"),
        "{help}"
    );
    assert!(help.contains("it finds damage, not tampering"), "{help}");
}

/// A missing path, a directory: exit 2 before anything is read.
#[test]
fn a_path_that_is_not_a_regular_file_is_refused() {
    let missing = fresh("missing.tkfd");
    let out = tokfold(&["inspect", text_of(&missing)]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");

    let out = tokfold(&["inspect", env!("CARGO_TARGET_TMPDIR")]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("is not a regular file"),
        "{out:?}"
    );
}

/// A standard output appended to the archive is refused, and the archive stays as it was.
#[cfg(unix)]
#[test]
fn standard_output_redirected_into_the_archive_is_refused() {
    let bytes = archive_of(br#"{"k":"hello"}"#);
    let path = write_input("own-output.tkfd", &bytes);
    let stdout = fs::OpenOptions::new().append(true).open(&path).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(["inspect", text_of(&path)])
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::piped())
        .output()
        .expect("run tokfold");
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("is the file standard output is redirected to"),
        "{out:?}"
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

/// `/dev/stdin` with a file behind it is that file, read from its start whatever the
/// offset standard input was left at.
#[cfg(unix)]
#[test]
fn dev_stdin_reads_the_file_behind_it_from_its_start() {
    use std::io::{Read as _, Seek as _, SeekFrom};

    let bytes = archive_of(br#"{"k":"hello"}"#);
    let path = write_input("stdin.tkfd", &bytes);
    let mut stdin = fs::File::open(&path).unwrap();
    stdin.seek(SeekFrom::Start(3)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(["inspect", "/dev/stdin"])
        .stdin(stdin.try_clone().unwrap())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run tokfold");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let report = String::from_utf8(out.stdout).unwrap();
    assert_eq!(row(&report, "magic"), "at 0   54 4b 46 44    TKFD");
    assert_eq!(
        row(&report, "payload"),
        "at 43                 13 bytes, the original length"
    );
    // The offset it shares with this handle did not move.
    let mut rest = Vec::new();
    stdin.read_to_end(&mut rest).unwrap();
    assert_eq!(rest, bytes[3..]);
}

/// A symlink at `ARCHIVE` is followed to the archive.
#[cfg(unix)]
#[test]
fn a_symlink_is_followed_to_the_archive() {
    let bytes = archive_of(br#"{"k":"hello"}"#);
    let target = write_input("link-target.tkfd", &bytes);
    let link = fresh("link.tkfd");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let out = tokfold(&["inspect", text_of(&link)]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let report = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        row(&report, "original length"),
        "at 10  0d             13 bytes"
    );
}
