//! The examples in `FORMAT.md`, checked against the crate.
//!
//! Each example is a marker comment, an input block and a rendering block. The input is
//! compressed under the profile the marker names and must give exactly the quoted
//! rendering; `decode-only` skips that half. Every quoted rendering must decode to the
//! input's values. The archive dump is compared with the archive of its input. The
//! prose around the examples is not checked by anything here.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "oracle.rs"]
#[allow(dead_code)]
mod oracle;
use oracle::json_semantically_eq;

use tokfold_core::{Compressor, Config, Profile, decode};

const DOC: &str = include_str!("../FORMAT.md");
const MARKER: &str = "<!-- format-example: ";

/// The first fenced block of `text` and what follows it.
fn block(text: &str) -> (&str, &str) {
    let (_, rest) = text.split_once("\n```").expect("an opening fence");
    let (_, rest) = rest.split_once('\n').expect("the end of the fence line");
    rest.split_once("```\n").expect("a closing fence")
}

/// `(name, mode, input, rendering)` of every example, in page order.
fn examples() -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
    DOC.split(MARKER)
        .skip(1)
        .map(|part| {
            let (head, rest) = part.split_once(" -->").expect("a closed marker");
            let (name, mode) = head.split_once(' ').expect("a name and a mode");
            let (input, rest) = block(rest);
            let (rendering, _) = block(rest);
            (name, mode, input, rendering)
        })
        .collect()
}

/// The input's values as one JSON text: JSON Lines as the array of its records.
fn as_document(name: &str, input: &str) -> String {
    if name == "jsonl" {
        format!("[{}]", input.lines().collect::<Vec<_>>().join(","))
    } else {
        input.to_owned()
    }
}

#[test]
fn the_page_has_an_example_of_every_tag() {
    let names: Vec<_> = examples().iter().map(|e| e.0).collect();
    assert_eq!(
        names,
        ["min", "grid", "grid-deviating", "tbl", "jsonl", "refs"]
    );
    for (name, _, _, rendering) in examples() {
        let tag = name.split('-').next().unwrap();
        assert_eq!(
            rendering.lines().next(),
            Some(format!("#tkfd1 {tag}").as_str()),
            "{name}"
        );
    }
}

#[test]
fn the_quoted_renderings_are_what_compress_writes() {
    let mut compared = 0;
    for (name, mode, input, quoted) in examples() {
        let profile = match mode {
            "balanced" => Profile::Balanced,
            "aggressive" => Profile::Aggressive,
            "decode-only" => continue,
            other => panic!("{name}: unknown mode {other}"),
        };
        let config = Config::builder().profile(profile).build();
        let output = Compressor::new(config).compress(input.as_bytes()).unwrap();
        // A fenced block always ends its last line; a rendering need not.
        assert_eq!(
            output.rendering.trim_end_matches('\n'),
            quoted.trim_end_matches('\n'),
            "{name}"
        );
        compared += 1;
    }
    assert_eq!(compared, 5);
}

#[test]
fn the_quoted_renderings_decode_to_their_inputs() {
    for (name, _, input, quoted) in examples() {
        let decoded = decode(quoted.as_bytes()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            json_semantically_eq(decoded.json(), &as_document(name, input)),
            "{name}: {}",
            decoded.json()
        );
    }
}

#[test]
fn the_archive_dump_is_the_archive_of_its_input() {
    let (_, rest) = DOC.split_once("<!-- format-archive -->").unwrap();
    let (dump, _) = block(rest);
    // Two hex digits at a time; the field names are set off by two or more spaces.
    let bytes: Vec<u8> = dump
        .lines()
        .flat_map(|line| line.split("  ").next().unwrap().split(' '))
        .map(|byte| u8::from_str_radix(byte, 16).unwrap())
        .collect();
    let output = Compressor::new(Config::default())
        .compress(br#"{"a":1}"#)
        .unwrap();
    assert_eq!(bytes, output.archive);
}
