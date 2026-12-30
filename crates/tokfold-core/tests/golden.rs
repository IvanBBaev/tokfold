#![allow(clippy::unwrap_used, clippy::expect_used)]
#![allow(
    missing_docs,
    clippy::panic,
    clippy::missing_docs_in_private_items,
    clippy::indexing_slicing
)]

//! Golden compatibility fixtures: every archive and rendering an earlier build
//! produced must stay recoverable by this one.
//!
//! `tests/golden/` holds six inputs and, for each input `X`, the two outputs the
//! `tokfold compress` CLI wrote for it at commit `a21a26a` — the last commit whose
//! renderings carry the `⟦tkfd:v1:<tag>⟧` frame — under the default configuration:
//! `X.tkfd` (the `--archive` file) and `X.rendering` (stdout). The npm registry's
//! `tokfold-darwin-arm64` 0.0.1 binary (SHA-1 of `bin/tokfold`:
//! `8e2ed283eb205aca9cf34051a7b3ede6f4f70508`) wrote byte-identical files for the
//! five `.json` inputs. It rejects `records.jsonl` (JSON Lines support postdates
//! it): it prints that input unchanged, with no frame line, and writes no archive, so
//! those two outputs come from `a21a26a` alone.
//!
//! The fixtures pin five things:
//!
//! * every archive still decompresses to its input byte for byte;
//! * a fresh compression of each input still writes the very same archive bytes
//!   (the archive is the input behind a passthrough header, whatever encoder wins);
//! * every legacy rendering still decodes, through the legacy frame and a reference
//!   decoder for its tag, to a document semantically equal to its input;
//! * a fresh rendering of every input whose winning encoder is unchanged differs
//!   from the legacy one only in its frame: the body behind `#tkfd1 <tag>` is the
//!   legacy body byte for byte, and a `raw` (passthrough) rendering is now the
//!   input itself (`NOW_MINIFIED` lists the inputs that moved to E1);
//! * the shipped [`tokfold_core::decode`] reads every legacy rendering back to what
//!   the reference decoder rebuilds from it, every fresh rendering to a document
//!   semantically equal to its input, and every pinned `X.grid` to what the
//!   reference grid decoder rebuilds.
//!
//! The two table inputs are the exception to the last point: the E5 `grid` encoder
//! (id 5) postdates `a21a26a` and won them when it was added, so their legacy `tbl`
//! renderings are pinned only as decodable history. For those inputs `X.grid` holds the
//! rendering `tokfold compress` wrote then, and the suite pins that E5 still writes it
//! byte for byte and that a reference grid decoder rebuilds the input from it. Under the
//! default configuration `table.json` still gets its grid. `unicode-table.json` is now
//! minified, which costs fewer tokens (387 `o200k` against 398): the grid copies its
//! `\u` escapes and minification resolves them.

#[path = "oracle.rs"]
mod oracle;
use oracle::json_semantically_eq;

#[path = "support/grid.rs"]
mod grid;

use std::path::PathBuf;

use tokfold_core::{ByteLenEstimator, Compressor, Config, EncoderId};

/// Every fixture input, with the tag its legacy rendering carries.
const FIXTURES: &[(&str, &str)] = &[
    ("passthrough.json", "raw"),
    ("whitespace-escapes.json", "raw"),
    ("minify.json", "min"),
    ("table.json", "tbl"),
    ("unicode-table.json", "tbl"),
    ("records.jsonl", "jsonl"),
];

/// The inputs E5 won when it was added, whose grid is pinned in `X.grid` rather than
/// derived from the legacy body.
const GRID_FIXTURES: &[&str] = &["table.json", "unicode-table.json"];

/// The inputs whose winning encoder became E1 when the heuristic was recalibrated for
/// `0.0.2`, with their fresh rendering.
const NOW_MINIFIED: &[&str] = &["whitespace-escapes.json", "unicode-table.json"];

/// The legacy frame: `⟦tkfd:v1:` + tag + `⟧` + newline.
const LEGACY_OPEN: &str = "\u{27E6}tkfd:v1:";
const LEGACY_CLOSE: &str = "\u{27E7}\n";

fn golden(name: &str) -> Vec<u8> {
    let path: PathBuf = [env!("CARGO_MANIFEST_DIR"), "tests", "golden", name]
        .iter()
        .collect();
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn golden_str(name: &str) -> String {
    String::from_utf8(golden(name)).unwrap()
}

/// Split a legacy rendering into its tag and body.
fn legacy_frame(rendering: &str) -> (&str, &str) {
    let rest = rendering
        .strip_prefix(LEGACY_OPEN)
        .expect("a legacy rendering opens with the v1 frame");
    let close = rest.find(LEGACY_CLOSE).expect("the legacy frame closes");
    (&rest[..close], &rest[close + LEGACY_CLOSE.len()..])
}

/// Split a minified-JSON array or object `s` (opening bracket included) into its
/// top-level element slices, tracking nesting and string state so that a delimiter
/// inside a nested value or a string is not a split point.
fn split_top_level(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut elems = Vec::new();
    let (mut depth, mut in_str, mut esc, mut start) = (0i32, false, false, 1usize);
    for (i, &c) in bytes.iter().enumerate().skip(1) {
        if in_str {
            if esc {
                esc = false;
            } else if c == b'\\' {
                esc = true;
            } else if c == b'"' {
                in_str = false;
            }
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'[' | b'{' => depth += 1,
            b']' | b'}' if depth > 0 => depth -= 1,
            b']' | b'}' => {
                if i > start {
                    elems.push(&s[start..i]);
                }
                return elems;
            }
            b',' if depth == 0 => {
                elems.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    elems
}

/// Reference decoder for the `tbl`/`jsonl` body grammar (encoder ids 2 and 4): a
/// table block `\n#<N>[<keys>]` followed by `N` rows, each `+[<values>]` (paired
/// back with the header keys) or `*<object>` (verbatim), expands back into an array.
/// Everything else is minified JSON, copied as is.
fn reconstruct_table_body(body: &str) -> String {
    let lines: Vec<&str> = body.split('\n').collect();
    let mut out = String::new();
    let mut idx = 0;
    while idx < lines.len() {
        let line = lines[idx];
        idx += 1;
        let Some(header) = line.strip_prefix('#') else {
            out.push_str(line);
            continue;
        };
        let bracket = header.find('[').unwrap();
        let count: usize = header[..bracket].parse().unwrap();
        let keys = split_top_level(&header[bracket..]);
        out.push('[');
        for r in 0..count {
            if r > 0 {
                out.push(',');
            }
            let row = lines[idx];
            idx += 1;
            if let Some(cells) = row.strip_prefix('+') {
                let vals = split_top_level(cells);
                assert_eq!(vals.len(), keys.len(), "row {row:?}");
                out.push('{');
                for (k, (key, val)) in keys.iter().zip(&vals).enumerate() {
                    if k > 0 {
                        out.push(',');
                    }
                    out.push_str(key);
                    out.push(':');
                    out.push_str(val);
                }
                out.push('}');
            } else {
                out.push_str(row.strip_prefix('*').expect("a row marker"));
            }
        }
        out.push(']');
    }
    out
}

/// The legacy rendering's body decoded back to JSON, by its tag.
fn decode_legacy(tag: &str, body: &str) -> String {
    match tag {
        "raw" | "min" => body.to_owned(),
        "tbl" | "jsonl" => reconstruct_table_body(body),
        other => panic!("unknown legacy tag {other:?}"),
    }
}

/// What a decoded body must equal: the input itself, or for JSON Lines (tag
/// `jsonl`) the records gathered into one array (the shape that body describes).
fn expected_document(tag: &str, input: &str) -> String {
    if tag != "jsonl" {
        return input.to_owned();
    }
    let records: Vec<&str> = input.lines().filter(|l| !l.trim().is_empty()).collect();
    format!("[{}]", records.join(","))
}

#[test]
fn every_golden_archive_decompresses_to_its_input() {
    let compressor = Compressor::new(Config::default());
    for (name, _) in FIXTURES {
        let input = golden(name);
        let archive = golden(&format!("{name}.tkfd"));
        let restored = compressor
            .decompress(&archive)
            .unwrap_or_else(|e| panic!("{name}.tkfd: {e}"));
        assert_eq!(restored, input, "{name}.tkfd restores different bytes");
    }
}

#[test]
fn a_fresh_compression_writes_the_golden_archive_bytes() {
    let compressor = Compressor::new(Config::default());
    for (name, _) in FIXTURES {
        let artifact = compressor.compress(&golden(name)).unwrap();
        assert_eq!(
            artifact.archive,
            golden(&format!("{name}.tkfd")),
            "{name}: the archive bytes changed"
        );
    }
}

#[test]
fn every_legacy_rendering_decodes_to_its_input() {
    for (name, tag) in FIXTURES {
        let input = golden_str(name);
        let rendering = golden_str(&format!("{name}.rendering"));
        let (found_tag, body) = legacy_frame(&rendering);
        assert_eq!(found_tag, *tag, "{name}: legacy tag");
        if *tag == "raw" {
            assert_eq!(body, input, "{name}: a raw body is the input verbatim");
        }
        let decoded = decode_legacy(tag, body);
        assert!(
            json_semantically_eq(&decoded, &expected_document(tag, &input)),
            "{name}: decoded legacy body differs from the input\n{decoded}"
        );
    }
}

#[test]
fn a_fresh_rendering_is_the_legacy_body_under_the_new_frame() {
    let compressor = Compressor::new(Config::default());
    for (name, tag) in FIXTURES {
        let input = golden_str(name);
        let legacy = golden_str(&format!("{name}.rendering"));
        let (_, body) = legacy_frame(&legacy);
        let fresh = compressor.compress(input.as_bytes()).unwrap().rendering;
        if GRID_FIXTURES.contains(name) || NOW_MINIFIED.contains(name) {
            continue;
        }
        if *tag == "raw" {
            assert_eq!(fresh, input, "{name}: a passthrough rendering is the input");
        } else {
            assert_eq!(
                fresh,
                format!("#tkfd1 {tag}\n{body}"),
                "{name}: only the frame changed"
            );
        }
    }
}

#[test]
fn the_recalibrated_inputs_are_minified() {
    let compressor = Compressor::new(Config::default());
    for name in NOW_MINIFIED {
        let input = golden_str(name);
        let fresh = compressor.compress(input.as_bytes()).unwrap();
        assert_eq!(fresh.stats.encoder, EncoderId::E1_MINIFY, "{name}");
        assert_eq!(
            compressor.decompress(&fresh.archive).unwrap(),
            input.as_bytes()
        );
        let body = fresh.rendering.strip_prefix("#tkfd1 min\n").unwrap();
        assert!(json_semantically_eq(body, &input), "{name}: {body}");
    }
    let escapes = compressor
        .compress(&golden("whitespace-escapes.json"))
        .unwrap();
    assert_eq!(escapes.rendering, "#tkfd1 min\n{\"k\":\"A/b\",\"n\":1}");
}

/// Priced in bytes, so that the grid wins both inputs whatever the heuristic says.
#[test]
fn a_fresh_grid_of_a_table_input_is_the_golden_grid() {
    let by_bytes = Config::builder().estimator(std::sync::Arc::new(ByteLenEstimator));
    let compressor = Compressor::new(by_bytes.build());
    for name in GRID_FIXTURES {
        assert!(
            FIXTURES.iter().any(|(n, tag)| n == name && *tag == "tbl"),
            "{name}: a grid fixture is one of the legacy table inputs"
        );
        let input = golden_str(name);
        let pinned = golden_str(&format!("{name}.grid"));
        let fresh = compressor.compress(input.as_bytes()).unwrap().rendering;
        assert_eq!(fresh, pinned, "{name}: the grid rendering changed");
        if !NOW_MINIFIED.contains(name) {
            let default = Compressor::new(Config::default()).compress(input.as_bytes());
            assert_eq!(default.unwrap().rendering, pinned, "{name}: by default");
        }
        let decoded = grid::decode_grid_rendering(&pinned);
        assert!(
            json_semantically_eq(&decoded, &input),
            "{name}: the grid rendering decodes to a different document\n{decoded}"
        );
    }
}

/// The encoder `tokfold_core::decode` names for a legacy rendering's tag.
fn legacy_encoder(tag: &str) -> tokfold_core::EncoderId {
    match tag {
        "raw" => EncoderId::PASSTHROUGH,
        "min" => EncoderId::E1_MINIFY,
        "tbl" => EncoderId::E2_TABULAR,
        "jsonl" => EncoderId::E4_JSONL,
        other => panic!("unknown legacy tag {other:?}"),
    }
}

#[test]
fn the_shipped_decoder_reads_every_legacy_rendering() {
    for (name, tag) in FIXTURES {
        let input = golden_str(name);
        let rendering = golden(&format!("{name}.rendering"));
        let decoded = tokfold_core::decode(&rendering).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(decoded.encoder(), legacy_encoder(tag), "{name}: encoder");
        let text = golden_str(&format!("{name}.rendering"));
        let (_, body) = legacy_frame(&text);
        // Byte for byte what the reference decoder above rebuilds from the body:
        // a `raw` body is returned as it stands, whitespace and escapes included.
        assert_eq!(decoded.json(), decode_legacy(tag, body), "{name}: bytes");
        assert!(
            json_semantically_eq(decoded.json(), &expected_document(tag, &input)),
            "{name}: decoded legacy rendering differs from the input"
        );
    }
}

#[test]
fn the_shipped_decoder_reads_every_fresh_rendering() {
    let compressor = Compressor::new(Config::default());
    for (name, tag) in FIXTURES {
        let input = golden_str(name);
        let artifact = compressor.compress(input.as_bytes()).unwrap();
        let decoded = tokfold_core::decode(artifact.rendering.as_bytes())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(decoded.encoder(), artifact.stats.encoder, "{name}: encoder");
        assert!(
            json_semantically_eq(decoded.json(), &expected_document(tag, &input)),
            "{name}: decoded fresh rendering differs from the input"
        );
    }
    for name in GRID_FIXTURES {
        let pinned = golden_str(&format!("{name}.grid"));
        let decoded = tokfold_core::decode(pinned.as_bytes()).unwrap();
        assert_eq!(
            decoded.encoder(),
            tokfold_core::EncoderId::E5_GRID,
            "{name}"
        );
        assert_eq!(
            decoded.json(),
            grid::decode_grid_rendering(&pinned),
            "{name}: the shipped and the reference grid decoder disagree"
        );
    }
}
