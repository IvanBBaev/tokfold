//! Rendering decoding: on arbitrary bytes, and on renderings `compress` really wrote.
//!
//! Must never panic. Beyond that, the two promises `tokfold_core::decode` makes:
//!
//! * **Bounded and valid.** Whatever it returns parses under the configured depth —
//!   one level more for a JSON Lines records array — and is never longer than the
//!   configured input limit plus 2 bytes. Both halves below run under a lowered
//!   limit (`MAX_INPUT_BYTES`, `MAX_DEPTH`) so the fuzzer can reach the refusals with
//!   inputs of the size it writes; the renderings are written under the same limits.
//! * **Every rendering `compress` writes decodes.** An unedited rendering is accepted,
//!   with the encoder that wrote it, to JSON semantically equal to the document (for
//!   JSON Lines, to its records array).
//!
//! The first half hands the input bytes to `decode` as they are. The second reads them
//! as an edit to a rendering `compress` wrote, with the scheme `decompress.rs` uses:
//! `data[0] >> 6` picks the operation (`0` and `1` overwrite, `2` truncate, `3`
//! insert), `data[0] & 0x3F` picks the rendering, `data[1..3]` is a big-endian offset
//! taken modulo the rendering's length in bytes, and `data[3..]` is the bytes to write
//! or insert. An offset may fall inside a multi-byte character, which `decode` must
//! refuse as `NotUtf8` like any other non-UTF-8 text. A three-byte input under the
//! overwrite or insert arm leaves the rendering unedited, which is the input the
//! second promise needs; the assertions read the bytes and not the arm, so an overwrite
//! with the bytes already there counts as unedited too.
//!
//! What an *edited* rendering decodes to is not checked against the document: a body
//! edited into another valid body decodes to what that body now describes, and the
//! module docs say so. A rendering carries no checksum; the archive does.

#![no_main]

use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use tokfold_core::{Compressor, Config, EncoderId, Profile, tape};
use tokfold_fuzz::{oracle_eq, oracle_valid};

/// The input limit both halves run under: small enough that a row count or a constant
/// column in a fuzzer-sized rendering can pass it, large enough for every document.
const MAX_INPUT_BYTES: usize = 4096;
/// The depth limit both halves run under: below the oracle's own cap, above every
/// document's nesting.
const MAX_DEPTH: usize = 16;
/// The line that opens a passthrough rendering written before the `#tkfd1 <tag>`
/// sentinel; its body is the passthrough text.
const RAW_FRAME_LINE: &[u8] = "⟦tkfd:v1:raw⟧\n".as_bytes();

static COMPRESSOR: OnceLock<Compressor> = OnceLock::new();
static RENDERINGS: OnceLock<Vec<Written>> = OnceLock::new();

/// A rendering `compress` wrote, beside what it must decode to.
struct Written {
    rendering: Vec<u8>,
    encoder: EncoderId,
    expected: String,
}

fn compressor() -> &'static Compressor {
    COMPRESSOR.get_or_init(|| {
        Compressor::new(
            Config::builder()
                .max_input_bytes(MAX_INPUT_BYTES)
                .max_depth(MAX_DEPTH)
                .build(),
        )
    })
}

/// The documents whose renderings the second half edits, each beside the JSON its
/// rendering decodes to: the document itself, or for JSON Lines its records array.
fn documents() -> Vec<(String, String)> {
    let table: Vec<String> = (0..8)
        .map(|row| format!(r#"{{"id":{row},"name":"row-{row}","ok":true}}"#))
        .collect();
    let table = format!("[{}]", table.join(","));

    // Six shapes of four keys each: the grid's union header would write 24 columns
    // for every row, past its size bound, so E5 declines and E2's table wins.
    let sparse: Vec<String> = (0..24)
        .map(|row| {
            let shape = row % 6;
            let cells: Vec<String> = ["a", "b", "c", "d"]
                .iter()
                .map(|c| format!(r#""field_{shape}_{c}":{row}"#))
                .collect();
            format!("{{{}}}", cells.join(","))
        })
        .collect();
    let sparse = format!("[{}]", sparse.join(","));

    let nested: Vec<String> = (0..6)
        .map(|row| {
            format!(r#"{{"id":{row},"user":{{"name":"u{row}","tags":["a","b"]}},"score":{row}.5}}"#)
        })
        .collect();
    let nested = format!(r#"{{"page":1,"items":[{}]}}"#, nested.join(","));

    let refs: Vec<String> = (0..12)
        .map(|i| {
            format!(
                r#"{{"id":{i},"s":"state-{}","r":{{"v":"https://example/{}"}}}}"#,
                i % 2,
                i % 2
            )
        })
        .collect();
    let refs = format!("[{}]", refs.join(","));

    let records: Vec<String> = (0..6)
        .map(|i| format!(r#"{{"level":"info","msg":"event {i}","n":{i}}}"#))
        .collect();
    let lines = format!("{}\n", records.join("\n"));
    let array = format!("[{}]", records.join(","));

    // Indented like `tests/golden/minify.json`, which minifies under every profile.
    let fields: Vec<String> = (0..30).map(|i| format!("    \"key{i}\": {i}")).collect();
    let pretty = format!("{{\n{}\n}}\n", fields.join(",\n"));

    vec![
        ("{}".to_owned(), "{}".to_owned()),
        (
            "{\"a\":1}\n{\"a\":2}\n".to_owned(),
            "[{\"a\":1},{\"a\":2}]".to_owned(),
        ),
        (pretty.clone(), pretty),
        (table.clone(), table),
        (sparse.clone(), sparse),
        (nested.clone(), nested),
        (refs.clone(), refs),
        (lines, array),
    ]
}

/// Each document's rendering under each profile, deduplicated, built once. Panics at
/// start-up unless every encoder that writes a rendering is among them.
fn renderings() -> &'static [Written] {
    RENDERINGS.get_or_init(|| {
        let mut written: Vec<Written> = Vec::new();
        for profile in [
            Profile::Conservative,
            Profile::Balanced,
            Profile::Aggressive,
        ] {
            let compressor = Compressor::new(
                Config::builder()
                    .profile(profile)
                    .max_input_bytes(MAX_INPUT_BYTES)
                    .max_depth(MAX_DEPTH)
                    .build(),
            );
            for (document, expected) in documents() {
                let artifact = compressor
                    .compress(document.as_bytes())
                    .expect("compress rejected a fixed document");
                let rendering = artifact.rendering.into_bytes();
                if written.iter().all(|w| w.rendering != rendering) {
                    written.push(Written {
                        rendering,
                        encoder: artifact.stats.encoder,
                        expected,
                    });
                }
            }
        }
        for encoder in [
            EncoderId::PASSTHROUGH,
            EncoderId::E1_MINIFY,
            EncoderId::E2_TABULAR,
            EncoderId::E3_REFS,
            EncoderId::E4_JSONL,
            EncoderId::E5_GRID,
        ] {
            assert!(
                written.iter().any(|w| w.encoder == encoder),
                "no document is rendered by encoder {}",
                encoder.0
            );
        }
        written
    })
}

/// The first promise, on whatever bytes are handed in. Returns what `decode` returned
/// when it accepted them.
fn bounded(bytes: &[u8]) -> Option<(EncoderId, String)> {
    let decoded = compressor().decode(bytes).ok()?;
    let json = decoded.json();
    assert!(
        json.len() <= MAX_INPUT_BYTES + 2,
        "decoded {} bytes under a {MAX_INPUT_BYTES}-byte limit",
        json.len()
    );
    // A records array is the only output allowed one level deeper than the limit.
    // From E4 that is an output that opens with `[`: a record-encoder body edited
    // into an object gets no extra level. From passthrough it is the output of a
    // JSON Lines body, which is exactly when what came back is not that body: the
    // whole text, or what follows a legacy `raw` frame line. Comparing with the whole
    // text would count a framed single document as records.
    let body = bytes.strip_prefix(RAW_FRAME_LINE).unwrap_or(bytes);
    let records = (decoded.encoder() == EncoderId::E4_JSONL && json.starts_with('['))
        || (decoded.encoder() == EncoderId::PASSTHROUGH && json.as_bytes() != body);
    let depth = if records { MAX_DEPTH + 1 } else { MAX_DEPTH };
    assert!(
        tape::parse(json, depth).is_ok(),
        "decode returned JSON that does not parse at depth {depth}"
    );
    if let Some(valid) = oracle_valid(json) {
        assert!(valid, "decode returned JSON the oracle rejects");
    }
    Some((decoded.encoder(), decoded.into_json()))
}

fuzz_target!(|data: &[u8]| {
    bounded(data);

    let Some((&selector, rest)) = data.split_first() else {
        return;
    };
    let (offset_bytes, replacement) = match rest {
        [high, low, tail @ ..] => ([*high, *low], tail),
        _ => return,
    };

    let all = renderings();
    let written = &all[usize::from(selector & 0x3F) % all.len()];
    let original = &written.rendering;
    let offset = usize::from(u16::from_be_bytes(offset_bytes)) % original.len();

    let mut patched = original.clone();
    match selector >> 6 {
        2 => patched.truncate(offset),
        3 => {
            let mut built = patched[..offset].to_vec();
            built.extend_from_slice(replacement);
            built.extend_from_slice(&patched[offset..]);
            patched = built;
        }
        _ => {
            let width = replacement.len().min(patched.len() - offset);
            patched[offset..offset + width].copy_from_slice(&replacement[..width]);
        }
    }

    let result = bounded(&patched);
    if patched == *original {
        let Some((encoder, json)) = result else {
            panic!("decode rejected a rendering compress wrote, unedited");
        };
        assert_eq!(encoder, written.encoder, "decode named another encoder");
        if let Some(eq) = oracle_eq(&json, &written.expected) {
            assert!(eq, "an unedited rendering decoded to other JSON");
        }
    }
});
