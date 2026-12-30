#![allow(clippy::unwrap_used, clippy::expect_used)]
#![allow(
    missing_docs,
    clippy::panic,
    clippy::missing_docs_in_private_items,
    clippy::indexing_slicing
)]

//! The shipped rendering decoder, [`tokfold_core::decode`]: what it returns for each
//! tag, every error it can give with the offset and the message pinned, the bounds it
//! keeps on hostile text, and a property that no byte string makes it panic or return
//! anything but valid JSON within its limits.
//!
//! That every rendering `compress` writes decodes to its input is pinned where the
//! renderings are generated: `prop01b` in `roundtrip.rs` and `check_accepted` in
//! `hostile.rs`, and for the frozen fixtures in `golden.rs`.

#[path = "oracle.rs"]
mod oracle;
use oracle::json_semantically_eq;

use proptest::prelude::*;
use tokfold_core::tape::parse;
use tokfold_core::{Compressor, Config, DecodeError, EncoderId, Profile, decode};

/// The explanation line of every `refs` rendering, newline included.
const REFS: &str = "#refs a value \"$N\" is a reference: replace it with entry N (from 0) of $= before reading the data\n";

fn ok(rendering: &str) -> (EncoderId, String) {
    let decoded = decode(rendering.as_bytes())
        .unwrap_or_else(|e| panic!("{rendering:?} does not decode: {e}"));
    (decoded.encoder(), decoded.into_json())
}

fn err(rendering: &str) -> DecodeError {
    match decode(rendering.as_bytes()) {
        Ok(d) => panic!("{rendering:?} decoded to {:?}", d.json()),
        Err(e) => e,
    }
}

/// The `Malformed` offset and reason of a rejected rendering, and the message that
/// carries them.
fn malformed(rendering: &str) -> (usize, &'static str) {
    match err(rendering) {
        DecodeError::Malformed {
            byte_offset,
            reason,
        } => {
            let e = DecodeError::Malformed {
                byte_offset,
                reason,
            };
            assert_eq!(
                e.to_string(),
                format!("malformed rendering at byte {byte_offset}: {reason}")
            );
            (byte_offset, reason)
        }
        other => panic!("{rendering:?}: expected Malformed, got {other:?}"),
    }
}

// ---------------------------------------------------------------- what each tag returns

#[test]
fn passthrough_is_the_text_itself() {
    assert_eq!(
        ok("{ \"a\" : 1.0 }\n"),
        (EncoderId::PASSTHROUGH, "{ \"a\" : 1.0 }\n".to_owned())
    );
}

#[test]
fn passthrough_json_lines_is_the_records_array() {
    assert_eq!(
        ok("{\"a\":1}\n\n{ \"a\" : 2 }\n"),
        (
            EncoderId::PASSTHROUGH,
            "[{\"a\":1},{ \"a\" : 2 }]".to_owned()
        )
    );
}

#[test]
fn min_is_its_body() {
    assert_eq!(
        ok("#tkfd1 min\n{\"a\":[1,2]}"),
        (EncoderId::E1_MINIFY, "{\"a\":[1,2]}".to_owned())
    );
}

#[test]
fn tbl_pairs_every_cell_with_its_key_and_keeps_a_deviating_row() {
    assert_eq!(
        ok(
            "#tkfd1 tbl\n{\"r\":\n#3[\"a\",\"b\"]\n+[1,[2,\",\"]]\n*{\"c\":3}\n+[{\"x\":\"]\"},null]\n}"
        ),
        (
            EncoderId::E2_TABULAR,
            "{\"r\":[{\"a\":1,\"b\":[2,\",\"]},{\"c\":3},{\"a\":{\"x\":\"]\"},\"b\":null}]}"
                .to_owned()
        )
    );
}

#[test]
fn a_block_of_no_rows_is_an_empty_array() {
    // `#0` is the one row count that opens with a zero and has no leading zero.
    assert_eq!(
        ok("#tkfd1 tbl\n\n#0[\"a\"]\n"),
        (EncoderId::E2_TABULAR, "[]".to_owned())
    );
    assert_eq!(
        ok("#tkfd1 jsonl\n\n#0[\"a\"]\n"),
        (EncoderId::E4_JSONL, "[]".to_owned())
    );
}

#[test]
fn jsonl_is_the_records_array() {
    assert_eq!(
        ok("#tkfd1 jsonl\n\n#2[\"a\"]\n+[1]\n+[2]\n"),
        (EncoderId::E4_JSONL, "[{\"a\":1},{\"a\":2}]".to_owned())
    );
}

#[test]
fn grid_nests_paths_fills_constants_and_drops_absent_cells() {
    assert_eq!(
        ok("#tkfd1 grid\n[\n#3[id,ref.link,ref.\"v w\",k=true,\"a\"]\n+1,\"l\",2,~\n+~,~,~,\"x\"\n*{\"z\":0}\n]"),
        (
            EncoderId::E5_GRID,
            "[[{\"id\":1,\"ref\":{\"link\":\"l\",\"v w\":2},\"k\":true},{\"k\":true,\"a\":\"x\"},{\"z\":0}]]"
                .to_owned()
        )
    );
}

#[test]
fn a_grid_column_absent_from_every_row_writes_nothing() {
    assert_eq!(
        ok("#tkfd1 grid\n\n#2[a,b=~]\n+1\n+2\n"),
        (EncoderId::E5_GRID, "[{\"a\":1},{\"a\":2}]".to_owned())
    );
}

#[test]
fn a_grid_row_with_no_varying_column_is_a_bare_plus() {
    assert_eq!(
        ok("#tkfd1 grid\n\n#2[a=1]\n+\n+\n"),
        (EncoderId::E5_GRID, "[{\"a\":1},{\"a\":1}]".to_owned())
    );
}

#[test]
fn a_quoted_grid_segment_that_could_be_bare_is_the_same_key() {
    // `a` and `"a"` name one key, so the paths below it nest into one object, and
    // the key is written quoted either way.
    assert_eq!(
        ok("#tkfd1 grid\n\n#1[a.x,\"a\".y]\n+1,2\n"),
        (EncoderId::E5_GRID, "[{\"a\":{\"x\":1,\"y\":2}}]".to_owned())
    );
    assert_eq!(
        malformed("#tkfd1 grid\n\n#1[a,\"a\"]\n+1,2\n"),
        (18, "a column path collides with another")
    );
}

#[test]
fn refs_resolves_references_and_unescapes_escaped_values_but_never_keys() {
    let rendering = format!(
        "#tkfd1 refs\n{REFS}$=[\"long value\",\"x\"]\n{{\"$0\":\"$0\",\"k\":[\"$1\",\"$$0\",\"$$$7\",\"$\",\"$0a\"]}}"
    );
    assert_eq!(
        ok(&rendering),
        (
            EncoderId::E3_REFS,
            "{\"$0\":\"long value\",\"k\":[\"x\",\"$0\",\"$$7\",\"$\",\"$0a\"]}".to_owned()
        )
    );
}

#[test]
fn refs_over_a_grid_body_resolves_cells_and_constants() {
    let rendering = format!("#tkfd1 refs\n{REFS}$=[\"v\"]\n\n#2[a,b=\"$0\"]\n+\"$0\"\n+\"$$0\"\n");
    assert_eq!(
        ok(&rendering),
        (
            EncoderId::E3_REFS,
            "[{\"a\":\"v\",\"b\":\"v\"},{\"a\":\"$0\",\"b\":\"v\"}]".to_owned()
        )
    );
}

#[test]
fn legacy_frames_decode_like_their_sentinels() {
    assert_eq!(
        ok("\u{27E6}tkfd:v1:raw\u{27E7}\n{\"a\":1}"),
        (EncoderId::PASSTHROUGH, "{\"a\":1}".to_owned())
    );
    assert_eq!(
        ok("\u{27E6}tkfd:v1:min\u{27E7}\n[1]"),
        (EncoderId::E1_MINIFY, "[1]".to_owned())
    );
    assert_eq!(
        ok("\u{27E6}tkfd:v1:tbl\u{27E7}\n\n#1[\"a\"]\n+[1]\n"),
        (EncoderId::E2_TABULAR, "[{\"a\":1}]".to_owned())
    );
    assert_eq!(
        ok("\u{27E6}tkfd:v1:jsonl\u{27E7}\n\n#1[\"a\"]\n+[1]\n"),
        (EncoderId::E4_JSONL, "[{\"a\":1}]".to_owned())
    );
}

#[test]
fn decoded_exposes_the_same_json_by_reference_and_by_value() {
    let decoded = decode(b"#tkfd1 min\n[1]").unwrap();
    assert_eq!(decoded.json(), "[1]");
    assert_eq!(decoded.clone().into_json(), "[1]");
    assert_eq!(decoded.encoder(), EncoderId::E1_MINIFY);
}

// ---------------------------------------------------------------- every error, pinned

#[test]
fn not_utf8_names_the_first_bad_byte() {
    let e = decode(b"#tkfd1 min\n[\"\xFF\"]").unwrap_err();
    assert_eq!(e, DecodeError::NotUtf8 { byte_offset: 13 });
    assert_eq!(e.to_string(), "rendering is not valid UTF-8 at byte 13");
}

#[test]
fn text_that_is_neither_a_rendering_nor_json_says_where_json_failed() {
    let e = err("hello");
    let DecodeError::NotARendering { byte_offset, msg } = &e else {
        panic!("{e:?}");
    };
    assert_eq!(*byte_offset, 0);
    assert_eq!(
        e.to_string(),
        format!(
            "not a tokfold rendering: no sentinel line, and not JSON or JSON Lines (invalid JSON at byte 0: {msg})"
        )
    );
}

#[test]
fn a_legacy_raw_frame_with_a_body_that_is_not_json_is_malformed() {
    // The frame line is a sentinel, so the text is a rendering whose body breaks the
    // frame's grammar, not "no sentinel line". The offset counts the frame line and
    // is where parsing the body as one JSON document failed.
    let frame = "\u{27E6}tkfd:v1:raw\u{27E7}\n";
    let reason = "a legacy raw frame's body is neither JSON nor JSON Lines";
    assert_eq!(
        malformed(&format!("{frame}[1,x]")),
        (frame.len() + 3, reason)
    );
    assert_eq!(malformed(&format!("{frame}hello")), (frame.len(), reason));
    // An empty body ends the text where the body would start.
    assert_eq!(malformed(frame), (frame.len(), reason));
    assert_eq!(
        err(&format!("{frame}[1,x]")).to_string(),
        format!("malformed rendering at byte {}: {reason}", frame.len() + 3)
    );
}

#[test]
fn an_unknown_tag_is_named_and_cut_to_forty_characters() {
    let e = err("#tkfd1 zip\n{}");
    assert_eq!(e, DecodeError::UnknownTag { tag: "zip".into() });
    assert_eq!(e.to_string(), "unknown rendering tag \"zip\"");
    let long = "ж".repeat(50);
    assert_eq!(
        err(&format!("#tkfd1 {long}\n{{}}")),
        DecodeError::UnknownTag {
            tag: "ж".repeat(40)
        }
    );
    // The legacy frame knows four tags; `grid` and `refs` postdate it.
    assert_eq!(
        err("\u{27E6}tkfd:v1:grid\u{27E7}\n{}"),
        DecodeError::UnknownTag { tag: "grid".into() }
    );
}

#[test]
#[allow(clippy::too_many_lines)] // one table: every reason, each at its offset
fn every_malformed_reason_is_reported_where_it_was_found() {
    // (rendering, offset, reason): each case breaks one rule and nothing else.
    let cases: &[(&str, usize, &str)] = &[
        ("#tkfd1 min", 10, "the sentinel line has no newline"),
        (
            "\u{27E6}tkfd:v1:min\n[1]",
            0,
            "the legacy frame line is not closed",
        ),
        (
            "\u{27E6}tkfd:v1:min\u{27E7}",
            0,
            "the legacy frame line is not closed",
        ),
        ("#tkfd1 tbl\n[1]", 11, "the body holds no block"),
        // The empty last line is let through only after a block.
        (
            "#tkfd1 tbl\n[1]\n",
            15,
            "a block header does not open with #",
        ),
        (
            "#tkfd1 tbl\n\n#3[\"a\"]\n+[1]",
            24,
            "a block has fewer rows than its count",
        ),
        // The empty segment after a final newline is the end of the input, not a row.
        (
            "#tkfd1 tbl\n\n#3[\"a\"]\n+[1]\n",
            25,
            "a block has fewer rows than its count",
        ),
        // A line that is there is read as the row it should be, even an empty one.
        (
            "#tkfd1 tbl\n\n#3[\"a\"]\n+[1]\n\n",
            25,
            "a table row is neither +[…] nor *{…}",
        ),
        (
            "#tkfd1 tbl\n+[1]\n#1[\"a\"]\n+[1]\n",
            11,
            "a block line where JSON text belongs",
        ),
        (
            "#tkfd1 tbl\n\n#1[\"a\"]\n+[1]\n*{}",
            25,
            "a block line where JSON text belongs",
        ),
        (
            "#tkfd1 tbl\n\n1[\"a\"]\n+[1]\n",
            12,
            "a block header does not open with #",
        ),
        (
            "#tkfd1 tbl\n\n#[\"a\"]\n",
            12,
            "a block header has no row count",
        ),
        (
            "#tkfd1 tbl\n\n#1x[\"a\"]\n+[1]\n",
            12,
            "a block header has no row count",
        ),
        (
            "#tkfd1 tbl\n\n#01[\"a\"]\n+[1]\n",
            12,
            "a block row count has a leading zero",
        ),
        (
            "#tkfd1 tbl\n\n#99999999999999999999999[\"a\"]\n",
            12,
            "a block row count does not fit in usize",
        ),
        (
            "#tkfd1 tbl\n\n#1[\"a\"\n+[1]\n",
            12,
            "a block header does not close with ]",
        ),
        (
            "#tkfd1 tbl\n\n#1[]\n+[1]\n",
            12,
            "a block header has no columns",
        ),
        (
            "#tkfd1 tbl\n\n#1[\"a\",1]\n+[1,2]\n",
            14,
            "a table header is not a JSON array of strings",
        ),
        (
            "#tkfd1 tbl\n\n#1[\"a\"\"b\"]\n+[1]\n",
            14,
            "a table header is not a JSON array of strings",
        ),
        (
            "#tkfd1 tbl\n\n#1[\"a\"]\n[1]\n",
            20,
            "a table row is neither +[…] nor *{…}",
        ),
        (
            "#tkfd1 tbl\n\n#1[\"a\"]\n+[1\n",
            20,
            "a table row is neither +[…] nor *{…}",
        ),
        (
            "#tkfd1 tbl\n\n#1[\"a\",\"b\"]\n+[1]\n",
            24,
            "a plain row has fewer cells than its header",
        ),
        (
            "#tkfd1 tbl\n\n#1[\"a\",\"b\"]\n+[1,]\n",
            28,
            "a row cell is empty",
        ),
        // The cell's offset is the row's plus the `+[` plus the cell's own, three here.
        (
            "#tkfd1 tbl\n\n#1[\"a\",\"b\"]\n+[12,]\n",
            29,
            "a row cell is empty",
        ),
        (
            "#tkfd1 tbl\n\n#1[\"a\"]\n+[1,2]\n",
            20,
            "a plain row has more cells than its header",
        ),
        (
            "#tkfd1 tbl\n\n#1[\"a\"]\n*[1]\n",
            20,
            "a deviating row is not an object",
        ),
        // Either brace alone is not enough.
        (
            "#tkfd1 tbl\n\n#1[\"a\"]\n*{\"a\":1}]\n",
            20,
            "a deviating row is not an object",
        ),
        (
            "#tkfd1 tbl\n\n#1[\"a\"]\n*[1]}\n",
            20,
            "a deviating row is not an object",
        ),
        (
            "#tkfd1 grid\n\n#1[\"a]\n+1\n",
            16,
            "a column key is not a closed string",
        ),
        // A later segment's key is reported at that segment, two bytes in.
        (
            "#tkfd1 grid\n\n#1[a.\"b]\n+1\n",
            18,
            "a column key is not a closed string",
        ),
        (
            "#tkfd1 grid\n\n#1[a,,b]\n+1,2\n",
            18,
            "a column path has an empty or bad segment",
        ),
        (
            "#tkfd1 grid\n\n#1[a.]\n+1\n",
            18,
            "a column path has an empty or bad segment",
        ),
        (
            "#tkfd1 grid\n\n#1[9a]\n+1\n",
            16,
            "a column path has an empty or bad segment",
        ),
        (
            "#tkfd1 grid\n\n#1[a=]\n+\n",
            17,
            "a constant column has no cell",
        ),
        (
            "#tkfd1 grid\n\n#1[a b]\n+1\n",
            17,
            "a column path holds an unexpected byte",
        ),
        (
            "#tkfd1 grid\n\n#1[a,a]\n+1,2\n",
            18,
            "a column path collides with another",
        ),
        (
            "#tkfd1 grid\n\n#1[a,a.b]\n+1,2\n",
            18,
            "a column path collides with another",
        ),
        (
            "#tkfd1 grid\n\n#1[a.b,a]\n+1,2\n",
            20,
            "a column path collides with another",
        ),
        (
            "#tkfd1 grid\n\n#1[a.b,c,a.d]\n+1,2,3\n",
            22,
            "a flattened key's columns are not contiguous",
        ),
        (
            "#tkfd1 grid\n\n#1[a]\n1\n",
            19,
            "a grid row is neither +… nor *{…}",
        ),
        (
            "#tkfd1 grid\n\n#1[a,b]\n+1\n",
            21,
            "a plain row has fewer cells than its header",
        ),
        ("#tkfd1 grid\n\n#1[a,b]\n+1,\n", 24, "a row cell is empty"),
        (
            "#tkfd1 grid\n\n#1[a]\n+1,2\n",
            19,
            "a plain row has more cells than its header",
        ),
        (
            "#tkfd1 refs\n#refs\n$=[\"v\"]\n[1]",
            12,
            "the refs explanation line is missing or altered",
        ),
    ];
    for (rendering, offset, reason) in cases {
        assert_eq!(
            malformed(rendering),
            (*offset, *reason),
            "rendering {rendering:?}"
        );
    }
    // (tail after the explanation line, offset into that tail, reason)
    let refs_cases: &[(&str, usize, &str)] = &[
        ("$=[\"v\"]", 0, "the refs legend line has no newline"),
        (
            "=[\"v\"]\n[1]",
            0,
            "the refs legend is not $= and a JSON array of strings",
        ),
        (
            "$=\"v\"\n[1]",
            0,
            "the refs legend is not $= and a JSON array of strings",
        ),
        (
            "$=[\"v\",1]\n[1]",
            0,
            "the refs legend is not $= and a JSON array of strings",
        ),
        (
            "$=[[\"v\"]]\n[1]",
            0,
            "the refs legend is not $= and a JSON array of strings",
        ),
        (
            "$=[\"v\"]\n+[1]\n#1[a]\n+1\n",
            8,
            "a block line where JSON text belongs",
        ),
    ];
    let lead = "#tkfd1 refs\n".len() + REFS.len();
    for (tail, offset, reason) in refs_cases {
        let rendering = format!("#tkfd1 refs\n{REFS}{tail}");
        assert_eq!(
            malformed(&rendering),
            (lead + offset, *reason),
            "refs tail {tail:?}"
        );
    }
}

#[test]
fn a_bad_reference_names_itself_cut_to_32_bytes_and_the_legend_size() {
    let e = err(&format!("#tkfd1 refs\n{REFS}$=[\"v\"]\n[\"$1\"]"));
    assert_eq!(
        e,
        DecodeError::BadReference {
            lexeme: "\"$1\"".into(),
            entries: 1
        }
    );
    assert_eq!(
        e.to_string(),
        "reference \"$1\" names no entry of a legend with 1 entries"
    );
    // A leading zero is no index the encoder writes.
    assert!(matches!(
        err(&format!("#tkfd1 refs\n{REFS}$=[\"v\"]\n[\"$00\"]")),
        DecodeError::BadReference { .. }
    ));
    // An index past `usize` is cut, not echoed whole.
    let huge = format!("\"${}\"", "9".repeat(60));
    assert_eq!(
        err(&format!("#tkfd1 refs\n{REFS}$=[\"v\"]\n[{huge}]")),
        DecodeError::BadReference {
            lexeme: huge[..32].to_owned(),
            entries: 1
        }
    );
}

#[test]
fn rebuilt_text_that_is_not_json_is_refused() {
    let e = err("#tkfd1 min\n{\"a\":}");
    let DecodeError::InvalidJson { byte_offset, msg } = &e else {
        panic!("{e:?}");
    };
    assert_eq!(*byte_offset, 5);
    assert_eq!(
        e.to_string(),
        format!("decoded text is not valid JSON at byte 5: {msg}")
    );
    // A cell that breaks the JSON it is pasted into.
    assert!(matches!(
        err("#tkfd1 tbl\n\n#1[\"a\"]\n+[1 2]\n"),
        DecodeError::InvalidJson { .. }
    ));
    assert!(matches!(
        err("#tkfd1 grid\n\n#1[a]\n+}\n"),
        DecodeError::InvalidJson { .. }
    ));
}

#[test]
fn decoded_nesting_past_the_limit_is_refused() {
    let c = Compressor::new(Config::builder().max_depth(3).build());
    let e = c.decode(b"#tkfd1 min\n[[[[1]]]]").unwrap_err();
    assert_eq!(e, DecodeError::DepthExceeded { depth: 4, limit: 3 });
    assert_eq!(e.to_string(), "decoded nesting depth 4 exceeds limit 3");
    // A grid path nests too: three segments under an array are four levels.
    assert_eq!(
        c.decode(b"#tkfd1 grid\n\n#1[a.b.c]\n+1\n").unwrap_err(),
        DecodeError::DepthExceeded { depth: 4, limit: 3 }
    );
    // A records array is allowed the one level it adds.
    assert!(c.decode(b"#tkfd1 jsonl\n\n#1[\"a\"]\n+[[[1]]]\n").is_ok());
    // An array is the only shape that level is for: a record-encoder body edited into
    // an object is held to the configured depth.
    assert_eq!(
        c.decode(b"#tkfd1 jsonl\n{\"x\":\n#1[\"a\"]\n+[[1]]\n}")
            .unwrap_err(),
        DecodeError::DepthExceeded { depth: 4, limit: 3 }
    );
    assert_eq!(
        c.decode(b"#tkfd1 jsonl\n{\"x\":\n#1[\"a\"]\n+[1]\n}")
            .unwrap()
            .json(),
        "{\"x\":[{\"a\":1}]}"
    );
    assert_eq!(
        c.decode(b"[[[1]]]\n[[[2]]]\n").unwrap().json(),
        "[[[[1]]],[[[2]]]]"
    );
    assert_eq!(
        c.decode(b"[[[[1]]]]\n[1]\n").unwrap_err(),
        DecodeError::DepthExceeded { depth: 4, limit: 3 }
    );
}

// ---------------------------------------------------------------- bounds on hostile text

fn limited(bytes: usize) -> Compressor {
    Compressor::new(Config::builder().max_input_bytes(bytes).build())
}

#[test]
fn output_past_the_limit_plus_two_is_refused_for_every_tag() {
    let c = limited(8);
    let too_large = DecodeError::OutputTooLarge { limit: 10 };
    assert_eq!(
        too_large.to_string(),
        "decoded output exceeds limit 10 bytes"
    );
    for rendering in [
        "#tkfd1 min\n[1,2,3,4,5]",
        "#tkfd1 tbl\n\n#2[\"a\"]\n+[1]\n+[2]\n",
        "#tkfd1 jsonl\n\n#2[\"a\"]\n+[1]\n+[2]\n",
        "#tkfd1 grid\n\n#2[a]\n+1\n+2\n",
    ] {
        assert_eq!(
            c.decode(rendering.as_bytes()).unwrap_err(),
            too_large,
            "{rendering:?}"
        );
    }
    let refs = format!("#tkfd1 refs\n{REFS}$=[\"0123456789\"]\n[\"$0\"]");
    assert_eq!(c.decode(refs.as_bytes()).unwrap_err(), too_large);
    // At the limit exactly, it decodes.
    assert_eq!(c.decode(b"[1,2,3,4]\n").unwrap().json().len(), 10);
}

#[test]
fn a_passthrough_body_past_the_limit_is_refused_on_its_length() {
    // Refused before it is parsed, so the refusal names the body's length, not an
    // output: neither JSON, nor JSON Lines whose records array would fit, nor text
    // that is not JSON at all decodes past it.
    let c = limited(8);
    let frame = "\u{27E6}tkfd:v1:raw\u{27E7}\n";
    for (body, len) in [
        ("[1,2,3,4,5]", 11),
        ("[1]\n[2]\n[3]\n[4]\n", 16),
        // Its records array, `[1,2]`, is 5 bytes.
        ("1\n\n\n\n\n\n\n\n\n2", 11),
        ("hello world", 11),
    ] {
        let expected = DecodeError::PassthroughTooLarge { len, limit: 10 };
        assert_eq!(c.decode(body.as_bytes()).unwrap_err(), expected, "{body:?}");
        let framed = format!("{frame}{body}");
        assert_eq!(
            c.decode(framed.as_bytes()).unwrap_err(),
            expected,
            "{framed:?}"
        );
    }
    assert_eq!(
        DecodeError::PassthroughTooLarge { len: 11, limit: 10 }.to_string(),
        "passthrough body is 11 bytes, over the 10-byte limit"
    );
    // At the limit exactly, the same JSON Lines body decodes.
    assert_eq!(c.decode(b"1\n\n\n\n\n\n\n\n2").unwrap().json(), "[1,2]");
}

#[test]
fn output_of_exactly_the_limit_decodes_on_every_bounded_path() {
    // Each bounded path is held at its own boundary: the limit is 12, and every
    // first rendering below rebuilds exactly 12 bytes, every second one 13.
    let c = limited(10);
    let too_large = DecodeError::OutputTooLarge { limit: 12 };
    for (at_limit, past_it) in [
        // JSON Lines passthrough: the records array is longer than the text.
        ("1\n2\n3\n4\n55", "1\n2\n3\n4\n5\n6"),
        // `min`: the body is the output.
        ("#tkfd1 min\n[1,2,3,4,55]", "#tkfd1 min\n[1,2,3,4,555]"),
        // A block body, built piece by piece.
        (
            "#tkfd1 jsonl\n\n#1[\"a\"]\n+[1234]\n",
            "#tkfd1 jsonl\n\n#1[\"a\"]\n+[12345]\n",
        ),
        (
            "#tkfd1 tbl\n\n#1[\"a\"]\n+[1234]\n",
            "#tkfd1 tbl\n\n#1[\"a\"]\n+[12345]\n",
        ),
    ] {
        let decoded = c.decode(at_limit.as_bytes());
        assert_eq!(
            decoded.as_ref().map(|d| d.json().len()),
            Ok(12),
            "{at_limit:?} -> {decoded:?}"
        );
        assert_eq!(
            c.decode(past_it.as_bytes()).unwrap_err(),
            too_large,
            "{past_it:?}"
        );
    }
}

#[test]
fn a_constant_column_cannot_amplify_past_the_limit() {
    // Each `+` row costs two bytes of rendering and repeats the whole constant cell.
    let cell = format!("\"{}\"", "x".repeat(4096));
    let rows = "+\n".repeat(10_000);
    let rendering = format!("#tkfd1 grid\n\n#10000[a={cell}]\n{rows}");
    let c = limited(1 << 20);
    assert_eq!(
        c.decode(rendering.as_bytes()).unwrap_err(),
        DecodeError::OutputTooLarge {
            limit: (1 << 20) + 2
        }
    );
}

#[test]
fn a_huge_row_count_reads_only_the_rows_that_are_there() {
    let rendering = format!("#tkfd1 grid\n\n#{}[a]\n+1", usize::MAX);
    assert_eq!(
        malformed(&rendering),
        (rendering.len(), "a block has fewer rows than its count")
    );
}

#[test]
fn a_block_cut_short_after_a_newline_has_fewer_rows_too() {
    // The segment after a final newline is the end of the input, not an empty row, so
    // the refusal is the same with and without it, for every block encoder.
    for header in ["#tkfd1 tbl", "#tkfd1 jsonl"] {
        for ending in ["", "\n"] {
            let rendering = format!("{header}\n\n#3[\"a\"]\n+[1]{ending}");
            assert_eq!(
                malformed(&rendering),
                (rendering.len(), "a block has fewer rows than its count"),
                "{rendering:?}"
            );
        }
    }
    for ending in ["", "\n"] {
        let rendering = format!("#tkfd1 grid\n\n#65535[a=1]\n+{ending}");
        assert_eq!(
            malformed(&rendering),
            (rendering.len(), "a block has fewer rows than its count"),
            "{rendering:?}"
        );
    }
    // An empty row that is not the end of the input is still not a row.
    assert_eq!(
        malformed("#tkfd1 grid\n\n#2[a]\n\n+1\n"),
        (19, "a grid row is neither +… nor *{…}")
    );
}

/// A block that is the whole document leaves the rendering ending in a newline, which a
/// shell's `$(…)` trims and `echo` doubles. Both decode to the same JSON.
#[test]
fn a_final_newline_trimmed_or_added_changes_nothing() {
    let refs = format!("{REFS}$=[\"abcdef\"]\n\n#2[a]\n+\"$0\"\n+\"$0\"\n");
    for (rendering, json) in [
        (
            "#tkfd1 tbl\n\n#2[\"a\"]\n+[1]\n+[2]\n",
            r#"[{"a":1},{"a":2}]"#,
        ),
        (
            "#tkfd1 jsonl\n\n#2[\"a\"]\n+[1]\n+[2]\n",
            r#"[{"a":1},{"a":2}]"#,
        ),
        (
            "#tkfd1 grid\n\n#2[a]\n+1\n+\"x\"\n",
            r#"[{"a":1},{"a":"x"}]"#,
        ),
        (
            &format!("#tkfd1 refs\n{refs}"),
            r#"[{"a":"abcdef"},{"a":"abcdef"}]"#,
        ),
        (
            "#tkfd1 tbl\n{\"r\":\n#1[\"a\"]\n+[1]\n}\n",
            r#"{"r":[{"a":1}]}"#,
        ),
    ] {
        let trimmed = rendering.strip_suffix('\n').unwrap();
        for text in [trimmed, rendering, &format!("{rendering}\n")] {
            // A text that closes the document on its own line takes no second newline.
            if text.ends_with("}\n\n") {
                continue;
            }
            assert_eq!(ok(text).1, json, "{text:?}");
        }
    }
}

/// A `refs` body with no array of objects is one line of minified JSON, and a newline
/// added after it is not the start of a block. Two are, as in a grid.
#[test]
fn a_newline_added_after_a_refs_body_of_minified_json_changes_nothing() {
    let rendering = format!("#tkfd1 refs\n{REFS}$=[\"abcdef\"]\n{{\"a\":\"$0\",\"b\":[\"$0\"]}}");
    let json = r#"{"a":"abcdef","b":["abcdef"]}"#;
    assert_eq!(ok(&rendering).1, json);
    assert_eq!(ok(&format!("{rendering}\n")).1, json);
    assert_eq!(
        malformed(&format!("{rendering}\n\n")),
        (rendering.len() + 1, "a block header does not open with #")
    );
    let _ = err(&format!("#tkfd1 refs\n{REFS}$=[\"abcdef\"]\n\n"));
}

/// A grid row has no closing bracket. One that ends in a number without its newline may
/// have lost digits too, and the shorter number must not be returned as the value.
#[test]
fn a_grid_cut_in_or_after_its_last_number_is_refused() {
    let refs = format!("#tkfd1 refs\n{REFS}$=[\"abcdef\"]\n\n#2[a,b]\n+\"$0\",1\n+\"$0\",-2507\n");
    for rendering in ["#tkfd1 grid\n\n#2[a,b]\n+\"x\",1\n+\"y\",-2507\n", &refs] {
        assert!(ok(rendering).1.ends_with("-2507}]"));
        assert!(ok(&format!("{rendering}\n")).1.ends_with("-2507}]"));
        for cut in 1..rendering.len() {
            let text = &rendering[..rendering.len() - cut];
            let _ = err(text);
            if cut <= 4 {
                assert_eq!(
                    malformed(text),
                    (
                        text.len(),
                        "the text ends in a number that may have been cut short"
                    ),
                    "{text:?}"
                );
            }
        }
    }
}

/// A rendering cut anywhere is refused or decodes to the whole document, never to
/// another value.
#[test]
fn a_cut_rendering_never_decodes_to_another_value() {
    // `N` differs per row, or the column would be a constant kept in the header.
    for last in [
        "N",
        "-1.N",
        "1eN",
        "\"n\\nN\"",
        "[1,N]",
        "{\"k\":N}",
        "true",
        "null",
    ] {
        let rows: Vec<String> = (0..12)
            .map(|i| {
                let v = last.replace('N', &(20 + i).to_string());
                format!(r#"{{"id":{i},"name":"name-{i}","state":"open","v":{v}}}"#)
            })
            .collect();
        // The same rows with the last value absent from the final one.
        let mut sparse = rows.clone();
        sparse.push(r#"{"id":12,"name":"name-12","state":"open"}"#.to_owned());
        for input in [
            format!("[{}]", rows.join(",")),
            format!("[{}]", sparse.join(",")),
            rows.join("\n"),
        ] {
            for profile in [Profile::Balanced, Profile::Aggressive] {
                let compressor = Compressor::new(Config::builder().profile(profile).build());
                let rendering = compressor.compress(input.as_bytes()).unwrap().rendering;
                assert!(rendering.starts_with("#tkfd1 "), "{rendering}");
                let whole = compressor.decode(rendering.as_bytes()).unwrap();
                for end in (0..rendering.len()).filter(|&end| rendering.is_char_boundary(end)) {
                    if let Ok(cut) = compressor.decode(&rendering.as_bytes()[..end]) {
                        assert_eq!(cut, whole, "{:?}", &rendering[..end]);
                    }
                }
            }
        }
    }
}

/// The tolerance is for the end of a finished document only.
#[test]
fn a_document_cut_after_its_block_is_still_refused() {
    for cut in ["", "\n", "\n\n"] {
        let text = format!("#tkfd1 tbl\n{{\"r\":\n#1[\"a\"]\n+[1]{cut}");
        assert!(
            matches!(err(&text), DecodeError::InvalidJson { .. }),
            "{text:?}: {:?}",
            err(&text)
        );
    }
    // Two newlines past the end, or one in front of another block, are not a rendering.
    assert_eq!(
        malformed("#tkfd1 tbl\n\n#1[\"a\"]\n+[1]\n\n\n"),
        (26, "a block header does not open with #")
    );
}

#[test]
fn a_reference_cannot_amplify_past_the_limit() {
    let entry = format!("\"{}\"", "y".repeat(1000));
    let data = format!("[{}]", vec!["\"$0\""; 2000].join(","));
    let rendering = format!("#tkfd1 refs\n{REFS}$=[{entry}]\n{data}");
    let c = limited(1 << 16);
    assert_eq!(
        c.decode(rendering.as_bytes()).unwrap_err(),
        DecodeError::OutputTooLarge {
            limit: (1 << 16) + 2
        }
    );
}

#[test]
fn a_deep_grid_path_does_not_recurse() {
    // 100 000 segments: the tree is built and written without recursion, and the
    // depth limit refuses the result.
    let path = vec!["a"; 100_000].join(".");
    let rendering = format!("#tkfd1 grid\n\n#1[{path}]\n+1\n");
    assert!(matches!(
        decode(rendering.as_bytes()).unwrap_err(),
        DecodeError::DepthExceeded { .. }
    ));
}

#[test]
fn compressor_decode_reads_what_that_compressor_writes_at_its_limits() {
    let c = Compressor::new(
        Config::builder()
            .profile(Profile::Aggressive)
            .max_input_bytes(4096)
            .max_depth(4)
            .build(),
    );
    let rows: Vec<String> = (0..20)
        .map(|i| {
            format!(
                "{{\"id\":{i},\"state\":\"pending review\",\"r\":{{\"l\":\"https://x/{}\"}}}}",
                i % 3
            )
        })
        .collect();
    let input = format!("[{}]", rows.join(","));
    let artifact = c.compress(input.as_bytes()).unwrap();
    let decoded = c.decode(artifact.rendering.as_bytes()).unwrap();
    assert_eq!(decoded.encoder(), artifact.stats.encoder);
    assert!(json_semantically_eq(&input, decoded.json()));
}

#[test]
fn a_min_rendering_gives_back_canonical_escapes_and_every_other_the_inputs() {
    // Minification canonicalizes string escapes in what it writes and the decoder
    // copies the rendering's lexemes, so a `min` rendering loses the input's escapes
    // and a `grid` one keeps them. A number keeps its spelling under both.
    let rows: Vec<String> = (0..12)
        .map(|i| format!("{{\"id\":{i},\"s\":\"\\u0041\\/{}\",\"n\":1.0E+2}}", i % 2))
        .collect();
    let input = format!("[{}]", rows.join(","));
    let escaped = "\"s\":\"\\u0041\\/0\"";
    let canonical = "\"s\":\"A/0\"";
    for (profile, encoder, kept, lost) in [
        (
            Profile::Conservative,
            EncoderId::E1_MINIFY,
            canonical,
            escaped,
        ),
        (Profile::Balanced, EncoderId::E5_GRID, escaped, canonical),
        (Profile::Aggressive, EncoderId::E5_GRID, escaped, canonical),
    ] {
        let c = Compressor::new(Config::builder().profile(profile).build());
        let rendering = c.compress(input.as_bytes()).unwrap().rendering;
        let decoded = decode(rendering.as_bytes()).unwrap();
        let json = decoded.json();
        assert_eq!(decoded.encoder(), encoder, "{profile:?}");
        assert!(
            json.contains(kept) && !json.contains(lost),
            "{profile:?}: {json}"
        );
        assert_eq!(
            json.matches("\"n\":1.0E+2").count(),
            12,
            "{profile:?}: {json}"
        );
        assert!(json_semantically_eq(&input, json), "{profile:?}: {json}");
    }
}

// ---------------------------------------------------------------- no input panics

/// The decode contract for text that is not a rendering compress wrote: an error,
/// or valid JSON within the limits.
fn check_any(
    c: &Compressor,
    limit: usize,
    depth: usize,
    bytes: &[u8],
) -> Result<(), TestCaseError> {
    if let Ok(decoded) = c.decode(bytes) {
        prop_assert!(
            decoded.json().len() <= limit + 2,
            "{} bytes",
            decoded.json().len()
        );
        // A records array (the record encoder, or JSON Lines passed through, which is
        // the one passthrough whose JSON is not the rendering) gets the level it adds.
        // Only an array: a record-encoder body edited into an object gets no extra level.
        let records = (decoded.encoder() == EncoderId::E4_JSONL && decoded.json().starts_with('['))
            || (decoded.encoder() == EncoderId::PASSTHROUGH && decoded.json().as_bytes() != bytes);
        let depth = if records { depth + 1 } else { depth };
        prop_assert!(
            parse(decoded.json(), depth).is_ok(),
            "not JSON: {:?}",
            decoded.json()
        );
    }
    Ok(())
}

/// A sample rendering of every tag, for the mutation property to start from.
fn seeds() -> Vec<String> {
    let aggressive = Compressor::new(Config::builder().profile(Profile::Aggressive).build());
    let table: Vec<String> = (0..12)
        .map(|i| {
            format!(
                "{{\"id\":{i},\"s\":\"state-{}\",\"r\":{{\"v\":\"https://example/{}\"}}}}",
                i % 2,
                i % 2
            )
        })
        .collect();
    let mut seeds = vec![
        "{\"a\":[1,2,{\"b\":null}]}".to_owned(),
        "{\"a\":1}\n{\"a\":2}\n".to_owned(),
        "#tkfd1 min\n{\"a\":1}".to_owned(),
        "#tkfd1 tbl\n{\"r\":\n#2[\"a\",\"b\"]\n+[1,\"x\"]\n*{\"c\":2}\n}".to_owned(),
        "#tkfd1 jsonl\n\n#2[\"a\"]\n+[1]\n+[2]\n".to_owned(),
        "#tkfd1 grid\n\n#2[a.b,c=1,\"d e\"]\n+1,~\n+~,2\n".to_owned(),
        format!("#tkfd1 refs\n{REFS}$=[\"v\"]\n[\"$0\",\"$$0\"]"),
        format!("#tkfd1 refs\n{REFS}$=[\"v\"]\n\n#1[a,b=\"$0\"]\n+\"$0\"\n"),
        "\u{27E6}tkfd:v1:tbl\u{27E7}\n\n#1[\"a\"]\n+[1]\n".to_owned(),
    ];
    seeds.push(
        aggressive
            .compress(format!("[{}]", table.join(",")).as_bytes())
            .unwrap()
            .rendering,
    );
    seeds
}

fn arb_mutated() -> impl Strategy<Value = Vec<u8>> {
    let seeds = seeds();
    let alphabet: &[u8] = b"#+*~$=.,:\"[]{}\n\\0129ax ";
    (
        0..seeds.len(),
        prop::collection::vec(
            (
                any::<prop::sample::Index>(),
                0..3u8,
                prop::sample::select(alphabet.to_vec()),
            ),
            0..6,
        ),
    )
        .prop_map(move |(seed, edits)| {
            let mut bytes = seeds[seed].clone().into_bytes();
            for (at, op, byte) in edits {
                let len = bytes.len();
                match op {
                    0 if len > 0 => {
                        bytes.remove(at.index(len));
                    }
                    1 => bytes.insert(at.index(len + 1), byte),
                    _ if len > 0 => {
                        let i = at.index(len);
                        bytes[i] = byte;
                    }
                    _ => {}
                }
            }
            bytes
        })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2048, ..ProptestConfig::default() })]

    #[test]
    fn arbitrary_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
        check_any(&Compressor::new(Config::default()), 16 * 1024 * 1024, 512, &bytes)?;
    }

    #[test]
    fn mutated_renderings_never_panic_and_stay_bounded(bytes in arb_mutated()) {
        let c = Compressor::new(Config::builder().max_input_bytes(64).max_depth(3).build());
        check_any(&c, 64, 3, &bytes)?;
        check_any(&Compressor::new(Config::default()), 16 * 1024 * 1024, 512, &bytes)?;
    }
}
