//! The conformance fixtures in `tests/conformance/`, checked against the crate.
//!
//! `tests/conformance/manifest.json` lists every case, and the section "Conformance
//! fixtures" of `FORMAT.md` says what each field means. The fixtures are for someone
//! who writes a second reader from `FORMAT.md`; this file keeps them true:
//!
//! * a `compress` case is what [`Compressor::compress`] writes for its input under its
//!   profile today, rendering and archive byte for byte, with the encoder it names;
//! * every `decode` case decodes, through [`decode`], to its `decoded` file byte for
//!   byte, and that file is semantically equal to the input (for JSON Lines, to the
//!   array of its records); every archive restores its input byte for byte;
//! * the frozen cases (`0.0.1`, `a21a26a`) are the bytes of `tests/golden/`;
//! * every refused rendering and archive is refused, with the message the manifest
//!   pins;
//! * the manifest names every file in the directory and nothing else, its cases reach
//!   every encoder and every old frame tag, and `FORMAT.md` documents every field.
//!
//! When an intended change makes a fixture stale, rewrite the generated files with
//! `TOKFOLD_WRITE_CONFORMANCE=1 cargo test -p tokfold-core --test conformance`, then
//! run the suite again without the variable and read the diff. While the variable is
//! set, the three tests that compare generated files return at once. The writer
//! rewrites the renderings and archives of the `compress` cases and every `decoded`
//! file; the inputs, the `hand` renderings, the refusals and the manifest are written
//! by hand, and a refusal's `error` is copied from the failure message.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

#[path = "oracle.rs"]
#[allow(dead_code)]
mod oracle;
use oracle::json_semantically_eq;

use std::collections::BTreeSet;
use std::path::PathBuf;

use tokfold_core::tape::{NodeKind, parse};
use tokfold_core::{Compressor, Config, EncoderId, Profile, decode};

/// The variable that turns the suite into the writer of the generated files.
const WRITE_VAR: &str = "TOKFOLD_WRITE_CONFORMANCE";

/// The fields each kind of case carries, and no other.
const DECODE_COMPRESS: &[&str] = &[
    "about",
    "archive",
    "case",
    "decoded",
    "encoder",
    "id",
    "input",
    "profile",
    "rendering",
    "source",
];
const DECODE_FROZEN: &[&str] = &[
    "about",
    "archive",
    "case",
    "decoded",
    "encoder",
    "id",
    "input",
    "rendering",
    "source",
];
const DECODE_HAND: &[&str] = &[
    "about",
    "case",
    "decoded",
    "encoder",
    "id",
    "input",
    "rendering",
    "source",
];
const REFUSE_RENDERING: &[&str] = &["case", "error", "id", "rendering", "rule"];
const REFUSE_ARCHIVE: &[&str] = &["archive", "case", "error", "id", "rule"];

/// The fields that name a file in the directory.
const FILE_FIELDS: &[&str] = &["input", "rendering", "decoded", "archive"];

/// One case of the manifest: its fields in manifest order. Every value is a string
/// or a small integer, kept as its text.
struct Case(Vec<(String, String)>);

impl Case {
    fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn field(&self, key: &str) -> &str {
        self.get(key)
            .unwrap_or_else(|| panic!("{}: no field {key}", self.id()))
    }

    fn id(&self) -> &str {
        self.get("id").unwrap_or("<no id>")
    }

    fn keys(&self) -> BTreeSet<&str> {
        self.0.iter().map(|(k, _)| k.as_str()).collect()
    }

    fn file(&self, key: &str) -> Vec<u8> {
        read(self.field(key))
    }
}

fn dir() -> PathBuf {
    [env!("CARGO_MANIFEST_DIR"), "tests", "conformance"]
        .iter()
        .collect()
}

fn read(name: &str) -> Vec<u8> {
    let path = dir().join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn writing() -> bool {
    std::env::var_os(WRITE_VAR).is_some()
}

/// A manifest string's text. The manifest uses no escape but `\"` and `\\`, and this
/// undoes those two.
fn unquote(lexeme: &str) -> String {
    let body = &lexeme[1..lexeme.len() - 1];
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(e @ ('"' | '\\')) => out.push(e),
                other => panic!("the manifest uses the escape \\{other:?}"),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The manifest: one array of flat objects whose values are strings or integers.
fn manifest() -> Vec<Case> {
    let text = String::from_utf8(read("manifest.json")).unwrap();
    let tape = parse(&text, 3).expect("the manifest is JSON");
    let lexeme = |i: usize| {
        let span = tape.nodes()[i].span;
        &text[span.start as usize..span.end as usize]
    };
    let nodes = tape.nodes();
    assert!(matches!(nodes[0].kind, NodeKind::ArrayStart { .. }));
    let mut cases = Vec::new();
    let mut i = 1;
    while !matches!(nodes[i].kind, NodeKind::ArrayEnd) {
        assert!(matches!(nodes[i].kind, NodeKind::ObjectStart { .. }));
        i += 1;
        let mut fields = Vec::new();
        while !matches!(nodes[i].kind, NodeKind::ObjectEnd) {
            assert!(matches!(nodes[i].kind, NodeKind::Key));
            let key = unquote(lexeme(i));
            let value = match nodes[i + 1].kind {
                NodeKind::String => unquote(lexeme(i + 1)),
                NodeKind::Number => lexeme(i + 1).to_owned(),
                other => panic!("{key}: a manifest value is a string or a number, not {other:?}"),
            };
            fields.push((key, value));
            i += 2;
        }
        cases.push(Case(fields));
        i += 1;
    }
    cases
}

fn cases_of<'a>(cases: &'a [Case], kind: &str) -> impl Iterator<Item = &'a Case> {
    cases.iter().filter(move |c| c.field("case") == kind)
}

fn profile(name: &str) -> Profile {
    match name {
        "conservative" => Profile::Conservative,
        "balanced" => Profile::Balanced,
        "aggressive" => Profile::Aggressive,
        other => panic!("unknown profile {other}"),
    }
}

/// The input's values as one JSON text: an input named `*.jsonl` is JSON Lines, and
/// its values are the array of its records.
fn as_document(name: &str, input: &[u8]) -> String {
    let text = std::str::from_utf8(input).unwrap();
    if std::path::Path::new(name)
        .extension()
        .is_none_or(|e| e != "jsonl")
    {
        return text.to_owned();
    }
    let records: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    format!("[{}]", records.join(","))
}

#[test]
fn every_case_has_the_fields_of_its_kind() {
    let cases = manifest();
    let mut ids = BTreeSet::new();
    for case in &cases {
        assert!(ids.insert(case.id().to_owned()), "{}: two cases", case.id());
        assert_eq!(
            case.keys().len(),
            case.0.len(),
            "{}: a repeated field",
            case.id()
        );
        let expected: &[&str] = match (case.field("case"), case.get("source")) {
            ("decode", Some("compress")) => DECODE_COMPRESS,
            ("decode", Some("0.0.1" | "a21a26a")) => DECODE_FROZEN,
            ("decode", Some("hand")) => DECODE_HAND,
            ("refuse-rendering", None) => REFUSE_RENDERING,
            ("refuse-archive", None) => REFUSE_ARCHIVE,
            (kind, source) => panic!("{}: case {kind} from {source:?}", case.id()),
        };
        assert_eq!(
            case.keys(),
            expected.iter().copied().collect(),
            "{}",
            case.id()
        );
    }
}

#[test]
fn the_manifest_names_every_file_in_the_directory() {
    let named: BTreeSet<String> = manifest()
        .iter()
        .flat_map(|c| FILE_FIELDS.iter().filter_map(|k| c.get(k)))
        .map(str::to_owned)
        .chain(["manifest.json".to_owned()])
        .collect();
    let present: BTreeSet<String> = std::fs::read_dir(dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(named, present);
}

/// Writes the generated files under [`WRITE_VAR`]; does nothing otherwise.
#[test]
fn write_the_generated_files_when_asked() {
    if !writing() {
        return;
    }
    let cases = manifest();
    for case in cases_of(&cases, "decode") {
        let input = case.file("input");
        if case.field("source") == "compress" {
            let config = Config::builder()
                .profile(profile(case.field("profile")))
                .build();
            let artifact = Compressor::new(config).compress(&input).unwrap();
            std::fs::write(dir().join(case.field("rendering")), &artifact.rendering).unwrap();
            std::fs::write(dir().join(case.field("archive")), &artifact.archive).unwrap();
        }
        let decoded =
            decode(&case.file("rendering")).unwrap_or_else(|e| panic!("{}: {e}", case.id()));
        std::fs::write(dir().join(case.field("decoded")), decoded.json()).unwrap();
    }
}

#[test]
fn every_compress_case_is_what_compress_writes() {
    if writing() {
        return;
    }
    let cases = manifest();
    let mut compared = 0;
    for case in cases_of(&cases, "decode").filter(|c| c.field("source") == "compress") {
        let id = case.id();
        let config = Config::builder()
            .profile(profile(case.field("profile")))
            .build();
        let artifact = Compressor::new(config)
            .compress(&case.file("input"))
            .unwrap();
        assert_eq!(
            artifact.rendering,
            String::from_utf8(case.file("rendering")).unwrap(),
            "{id}: the rendering is stale"
        );
        assert_eq!(
            artifact.archive,
            case.file("archive"),
            "{id}: the archive is stale"
        );
        assert_eq!(
            artifact.stats.encoder.0.to_string(),
            case.field("encoder"),
            "{id}: the encoder"
        );
        compared += 1;
    }
    assert_eq!(compared, 10);
}

#[test]
fn every_decode_case_decodes_to_its_decoded_file() {
    if writing() {
        return;
    }
    let cases = manifest();
    let compressor = Compressor::new(Config::default());
    let mut decoded_cases = 0;
    for case in cases_of(&cases, "decode") {
        let id = case.id();
        let input = case.file("input");
        let decoded = decode(&case.file("rendering")).unwrap_or_else(|e| panic!("{id}: {e}"));
        assert_eq!(
            decoded.encoder().0.to_string(),
            case.field("encoder"),
            "{id}: the encoder"
        );
        assert_eq!(
            decoded.json(),
            String::from_utf8(case.file("decoded")).unwrap(),
            "{id}: the decoded file is stale"
        );
        assert!(
            json_semantically_eq(decoded.json(), &as_document(case.field("input"), &input)),
            "{id}: the decoded file is not the input's values"
        );
        if let Some(archive) = case.get("archive") {
            assert_eq!(
                compressor.decompress(&read(archive)).unwrap(),
                input,
                "{id}: the archive restores other bytes"
            );
        }
        decoded_cases += 1;
    }
    assert_eq!(decoded_cases, 16);
}

/// A `hand` rendering is the rendering of a `compress` case of the same input with its
/// final newline removed or one added.
#[test]
fn every_hand_rendering_is_a_written_one_with_its_final_newline_changed() {
    if writing() {
        return;
    }
    let cases = manifest();
    let mut checked = 0;
    for case in cases_of(&cases, "decode").filter(|c| c.field("source") == "hand") {
        let hand = case.file("rendering");
        let found = cases_of(&cases, "decode")
            .filter(|c| c.field("source") == "compress" && c.field("input") == case.field("input"))
            .any(|c| {
                let written = c.file("rendering");
                hand.strip_suffix(b"\n") == Some(written.as_slice())
                    || written.strip_suffix(b"\n") == Some(hand.as_slice())
            });
        assert!(found, "{}: no written rendering it comes from", case.id());
        checked += 1;
    }
    assert_eq!(checked, 2);
}

/// The frozen cases are copies of `tests/golden/`, where `golden.rs` says which build
/// wrote them, and their renderings open with the old frame line.
#[test]
fn the_frozen_cases_are_the_golden_bytes() {
    let cases = manifest();
    let mut tags = BTreeSet::new();
    for case in cases_of(&cases, "decode") {
        if !matches!(case.field("source"), "0.0.1" | "a21a26a") {
            continue;
        }
        for key in ["input", "rendering", "archive"] {
            let name = case.field(key);
            let golden: PathBuf = [env!("CARGO_MANIFEST_DIR"), "tests", "golden", name]
                .iter()
                .collect();
            assert_eq!(
                read(name),
                std::fs::read(&golden).unwrap(),
                "{}: {name}",
                case.id()
            );
        }
        let rendering = String::from_utf8(case.file("rendering")).unwrap();
        let (line, _) = rendering.split_once('\n').unwrap();
        let tag = line
            .strip_prefix("\u{27E6}tkfd:v1:")
            .and_then(|rest| rest.strip_suffix('\u{27E7}'))
            .unwrap_or_else(|| panic!("{}: {line}", case.id()));
        tags.insert(tag.to_owned());
    }
    let expected: BTreeSet<String> = ["jsonl", "min", "raw", "tbl"].map(String::from).into();
    assert_eq!(tags, expected);
}

#[test]
fn every_refused_rendering_is_refused_with_its_message() {
    let cases = manifest();
    let mut wrong = Vec::new();
    let mut refused = 0;
    for case in cases_of(&cases, "refuse-rendering") {
        match decode(&case.file("rendering")) {
            Ok(d) => panic!("{}: decoded to {}", case.id(), d.json()),
            Err(e) if e.to_string() == case.field("error") => {}
            Err(e) => wrong.push(format!("{}: {e}", case.id())),
        }
        refused += 1;
    }
    assert!(wrong.is_empty(), "other messages:\n{}", wrong.join("\n"));
    assert_eq!(refused, 17);
}

#[test]
fn every_refused_archive_is_refused_with_its_message() {
    let cases = manifest();
    let compressor = Compressor::new(Config::default());
    let mut wrong = Vec::new();
    let mut refused = 0;
    for case in cases_of(&cases, "refuse-archive") {
        match compressor.decompress(&case.file("archive")) {
            Ok(bytes) => panic!("{}: restored {bytes:?}", case.id()),
            Err(e) if e.to_string() == case.field("error") => {}
            Err(e) => wrong.push(format!("{}: {e}", case.id())),
        }
        refused += 1;
    }
    assert!(wrong.is_empty(), "other messages:\n{}", wrong.join("\n"));
    assert_eq!(refused, 13);
}

/// Every refused archive is the archive of `{"a":1}` with one run of bytes changed: at
/// most one byte of it replaced, removed or written over by at most ten bytes.
#[test]
fn every_refused_archive_is_one_change_of_a_good_one() {
    let good = Compressor::new(Config::default())
        .compress(br#"{"a":1}"#)
        .unwrap()
        .archive;
    let cases = manifest();
    for case in cases_of(&cases, "refuse-archive") {
        let bad = case.file("archive");
        let prefix = good.iter().zip(&bad).take_while(|(a, b)| a == b).count();
        let room = good.len().min(bad.len()) - prefix;
        let suffix = good
            .iter()
            .rev()
            .zip(bad.iter().rev())
            .take(room)
            .take_while(|(a, b)| a == b)
            .count();
        let (removed, added) = (good.len() - prefix - suffix, bad.len() - prefix - suffix);
        assert!(
            removed <= 1 && added <= 10 && (removed, added) != (0, 0),
            "{}: {removed} bytes of the good archive became {added}",
            case.id()
        );
    }
}

/// Between them the generated cases are written by every encoder under every profile.
#[test]
fn the_cases_reach_every_encoder_and_every_profile() {
    let cases = manifest();
    let compress: Vec<&Case> = cases_of(&cases, "decode")
        .filter(|c| c.field("source") == "compress")
        .collect();
    let encoders: BTreeSet<&str> = compress.iter().map(|c| c.field("encoder")).collect();
    let every_encoder = [
        EncoderId::PASSTHROUGH,
        EncoderId::E1_MINIFY,
        EncoderId::E2_TABULAR,
        EncoderId::E3_REFS,
        EncoderId::E4_JSONL,
        EncoderId::E5_GRID,
    ]
    .map(|e| e.0.to_string());
    assert_eq!(encoders, every_encoder.iter().map(String::as_str).collect());
    let profiles: BTreeSet<&str> = compress.iter().map(|c| c.field("profile")).collect();
    assert_eq!(profiles, ["aggressive", "balanced", "conservative"].into());
}

/// The section of `FORMAT.md` that describes the manifest names every field the
/// manifest uses, in its table, and no other.
#[test]
fn format_md_documents_every_manifest_field() {
    let doc = include_str!("../FORMAT.md");
    let (_, section) = doc
        .split_once("\n## Conformance fixtures\n")
        .expect("the section");
    let section = section.split("\n## ").next().unwrap();
    let documented: BTreeSet<&str> = section
        .lines()
        .filter_map(|l| l.strip_prefix("| `"))
        .filter_map(|l| l.split_once('`'))
        .map(|(name, _)| name)
        .collect();
    let used: BTreeSet<&str> = [
        DECODE_COMPRESS,
        DECODE_FROZEN,
        DECODE_HAND,
        REFUSE_RENDERING,
        REFUSE_ARCHIVE,
    ]
    .concat()
    .into_iter()
    .collect();
    assert_eq!(documented, used);
}
