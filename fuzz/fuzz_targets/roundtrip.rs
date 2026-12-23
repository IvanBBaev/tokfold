//! `compress` then `decompress`, on arbitrary bytes and every profile.
//!
//! The first input byte picks the configuration; the rest is the document.
//!
//! * bits 0-1: profile (`0` conservative, `1` balanced, `2` and `3` aggressive);
//! * bit 2: when set, `min_saving_bps` is overridden with `700 * bits 3-6`
//!   (0 to 10 500, which `compress` clamps to 10 000);
//! * bit 7: when set, `max_depth` is lowered to 4 so the depth refusal is reached.
//!
//! Must never panic. On success the Option B contract must hold — the archive
//! decompresses to the input byte for byte, and the rendering the encoder vouches for
//! is `json_semantically_eq` to it — and so must the do-no-harm gate and determinism.
//! Every entry of `Stats::candidates` must carry the verdict its own estimate earns
//! under the margins the pass applies, and the one that won must be the rendering.
//! Every rendering decodes through `Compressor::decode` with the encoder that wrote
//! it, and for a single JSON document to JSON semantically equal to the input.
//! On failure the error must be the right one: the engine is total on valid JSON
//! within its limits.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tokfold_core::{
    Candidate, CandidateVerdict, CompressError, Compressor, Config, HeuristicEstimator, Profile,
    TokenEstimator,
};
use tokfold_fuzz::{oracle_eq, oracle_valid};

const LOW_DEPTH: usize = 4;

fuzz_target!(|data: &[u8]| {
    let Some((&selector, input)) = data.split_first() else {
        return;
    };
    let profile = match selector & 0b11 {
        0 => Profile::Conservative,
        1 => Profile::Balanced,
        _ => Profile::Aggressive,
    };
    let mut builder = Config::builder().profile(profile);
    if selector & 0b100 != 0 {
        builder = builder.min_saving_bps(u32::from((selector >> 3) & 0x0F) * 700);
    }
    let low_depth = selector & 0x80 != 0;
    if low_depth {
        builder = builder.max_depth(LOW_DEPTH);
    }
    let compressor = Compressor::new(builder.build());

    match compressor.compress(input) {
        Ok(artifact) => {
            let text = std::str::from_utf8(input).expect("compress accepted non-UTF-8");

            // Reversibility: byte-exact, and that is the whole of it. Byte equality
            // already settles the semantic half of the contract, so asking the oracle
            // about the restored bytes here would be `oracle_eq(text, text)` — true for
            // any implementation, including one that returns its own argument. The
            // oracle earns its place below, on the minified body, which is not the
            // input. If byte-exactness is ever relaxed, the oracle call belongs back
            // here and this comment is the reason it was removed.
            let restored = compressor
                .decompress(&artifact.archive)
                .expect("an archive compress just wrote does not decompress");
            assert_eq!(restored, input, "the archive does not restore the input");

            // The rendering: the input itself on passthrough; otherwise one sentinel
            // line, then a body the encoder vouches for.
            let stats = &artifact.stats;
            if stats.encoder.0 == 0 {
                assert_eq!(artifact.rendering, text, "passthrough is not the input");
            } else {
                let (frame, body) = artifact
                    .rendering
                    .split_once('\n')
                    .expect("a framed rendering has no sentinel line");
                let tag = match stats.encoder.0 {
                    1 => "min",
                    2 => "tbl",
                    3 => "refs",
                    4 => "jsonl",
                    5 => "grid",
                    other => panic!("unknown encoder id {other}"),
                };
                assert_eq!(frame, format!("#tkfd1 {tag}"));
                if stats.encoder.0 == 1 {
                    if let Some(eq) = oracle_eq(text, body) {
                        assert!(eq, "the minified body is not semantically equal");
                    }
                }
            }

            // Every rendering this build writes decodes, under the same configuration
            // and with the encoder that wrote it. For an input the oracle reads as one
            // document the JSON must equal it; JSON Lines decodes to its records array,
            // which the oracle cannot be handed as the input, so only the encoder and
            // the decode's own success are checked there.
            let decoded = compressor
                .decode(artifact.rendering.as_bytes())
                .expect("a rendering compress just wrote does not decode");
            assert_eq!(
                decoded.encoder(),
                stats.encoder,
                "decode named another encoder"
            );
            if oracle_valid(text) == Some(true) {
                if let Some(eq) = oracle_eq(text, decoded.json()) {
                    assert!(eq, "the rendering decodes to other JSON");
                }
            }

            // The do-no-harm gate, recomputed from the default estimator.
            let estimator = HeuristicEstimator;
            assert_eq!(stats.bytes_before, input.len());
            assert_eq!(stats.est_tokens_before, estimator.estimate(text));
            if stats.encoder.0 == 0 {
                assert_eq!(stats.bytes_after, stats.bytes_before);
                assert_eq!(stats.est_tokens_after, stats.est_tokens_before);
            } else {
                assert_eq!(stats.bytes_after, artifact.rendering.len());
                assert_eq!(
                    stats.est_tokens_after,
                    estimator.estimate(&artifact.rendering)
                );
                assert!(stats.est_tokens_after < stats.est_tokens_before);
                let saved = (stats.est_tokens_before - stats.est_tokens_after) as u128;
                assert!(
                    saved >= estimator.framing_margin() as u128,
                    "an accepted rendering saves less than the framing margin"
                );
                assert!(
                    saved * 10_000
                        >= stats.est_tokens_before as u128 * u128::from(stats.min_saving_bps),
                    "an accepted rendering does not clear its own margin"
                );
            }

            // The candidates: each verdict recomputed from its estimate, the winner
            // matched against the rendering, the gate flag against the refusals.
            let before = stats.est_tokens_before as u128;
            let bar = before * u128::from(stats.min_saving_bps);
            // What every candidate must save.
            let framing = estimator.framing_margin() as u128;
            // What a table, grid or value dictionary must beat, and by how much.
            let minified = stats
                .candidates
                .iter()
                .find(|c| c.encoder.0 == 1)
                .and_then(|c| c.est_tokens)
                .map_or(stats.est_tokens_before, |e| e.min(stats.est_tokens_before));
            let margin = estimator.reencoding_margin(minified) as u128;
            let winner = stats
                .candidates
                .iter()
                .find(|c| c.verdict == CandidateVerdict::Won);
            assert_eq!(
                stats
                    .candidates
                    .iter()
                    .filter(|c| c.verdict == CandidateVerdict::Won)
                    .count(),
                usize::from(stats.encoder.0 != 0),
                "a winner exactly when an encoder won"
            );
            if let Some(winner) = winner {
                assert_eq!(winner.encoder, stats.encoder);
                assert_eq!(winner.est_tokens, Some(stats.est_tokens_after));
                assert_eq!(winner.bytes, Some(stats.bytes_after));
            }
            let mut refused = false;
            for candidate in &stats.candidates {
                assert_ne!(candidate.encoder.0, 0, "passthrough listed as a candidate");
                let (Some(est), Some(_)) = (candidate.est_tokens, candidate.bytes) else {
                    assert_eq!(candidate.verdict, CandidateVerdict::Declined);
                    assert_eq!((candidate.est_tokens, candidate.bytes), (None, None));
                    continue;
                };
                let est = est as u128;
                let expected = if est >= before {
                    CandidateVerdict::NotAWin
                } else if (before - est) * 10_000 < bar
                    || before - est < framing
                    || (matches!(candidate.encoder.0, 2 | 3 | 5) && est + margin > minified as u128)
                {
                    CandidateVerdict::UnderMargin
                } else if candidate.verdict == CandidateVerdict::Won {
                    CandidateVerdict::Won
                } else {
                    let winner = winner.expect("a candidate cleared the gate and nothing won");
                    // Fewer estimated tokens, then fewer bytes, then the lower id.
                    let rank = |c: &Candidate| (c.est_tokens, c.bytes, c.encoder.0);
                    assert!(
                        rank(winner) < rank(candidate),
                        "a losing candidate was preferable to the winner"
                    );
                    CandidateVerdict::Lost
                };
                assert_eq!(candidate.verdict, expected, "{candidate:?}");
                refused |= matches!(
                    expected,
                    CandidateVerdict::NotAWin | CandidateVerdict::UnderMargin
                );
            }
            assert_eq!(refused, stats.gate_rejected_candidate);

            // Determinism: the same bytes under the same config, byte-identical output.
            let again = compressor.compress(input).expect("second compress failed");
            assert_eq!(again.rendering, artifact.rendering);
            assert_eq!(again.archive, artifact.archive);
            assert_eq!(again.stats.candidates, artifact.stats.candidates);
        }
        Err(CompressError::NotUtf8 { byte_offset }) => {
            let err = std::str::from_utf8(input).expect_err("NotUtf8 on valid UTF-8");
            assert_eq!(byte_offset, err.valid_up_to());
        }
        Err(CompressError::InvalidJson { .. }) => {
            let text = std::str::from_utf8(input).expect("InvalidJson on non-UTF-8");
            if let Some(valid) = oracle_valid(text) {
                assert!(!valid, "compress refused a document the oracle accepts");
            }
        }
        Err(CompressError::DepthExceeded { limit, .. }) => {
            // The default limit (512) is beyond what the oracle may be asked about,
            // so only the lowered one is checked against the input's real nesting.
            if low_depth {
                assert_eq!(limit, LOW_DEPTH);
            }
        }
        Err(CompressError::InputTooLarge { .. }) => {
            panic!("InputTooLarge below the 16 MiB default on a fuzz-sized input");
        }
        Err(other) => panic!("unexpected error variant: {other:?}"),
    }
});
