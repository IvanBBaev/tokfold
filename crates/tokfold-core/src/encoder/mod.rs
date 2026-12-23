//! The sealed encoder set and the candidate-based selection that chooses one.
//!
//! # Why the set is sealed
//!
//! `Encoder` is a `pub(crate)` enum, never a public trait. A third-party encoder
//! could emit a rendering it cannot reversibly reconstruct, silently breaking the
//! archive contract that every artifact recovers the original bytes exactly, and its
//! trait would freeze this module's internal interfaces into public API. The **only**
//! public extension point in the crate is [`TokenEstimator`]: a caller may supply a
//! cost model, not a codec. An encoder reaches callers solely as an id inside `Stats`.
//!
//! # The candidate rule
//!
//! Selection is a comparison, not a guess. For every enabled encoder `select`
//! renders a candidate and keeps it only when the estimator rates it *strictly*
//! below the original, by at least the estimator's
//! [`framing_margin`](TokenEstimator::framing_margin); the lowest estimate wins, ties broken by fewer bytes and then by
//! the lower encoder id, for determinism. A re-encoder (E2, E3 or E5) must also beat the
//! minified text by the estimator's
//! [`reencoding_margin`](TokenEstimator::reencoding_margin). If nothing wins the result is `Encoder::Passthrough` at ratio 1.0 — "couldn't compress" is a
//! statistic, never an error.
//!
//! A gate blind to bytes is mandatory, not cosmetic: minification is **not**
//! uniformly a token win, because bytes and tokens are priced by a lookup table
//! rather than by a rule. cl100k/o200k spend a single token on many indentation
//! widths — 4, 8, 16 and 128 spaces all cost 1 — so stripping a run sheds bytes
//! without shedding tokens in proportion. The table is finite, but it is also
//! **not monotonic**, so there is no width past which the price simply rises: the
//! first run that costs 2 is 82 spaces under cl100k and 80 under o200k, yet 83,
//! 87, 91, 95 and 128 are all back to 1, and only well beyond the table does a run
//! cost several — 400 spaces are 4 tokens and 2048 are 16, where stripping is worth
//! far more than the bytes suggest. A byte-count objective misprices in both
//! directions, and would select encoders that add tokens. Only a token estimate
//! settles it, and the figures above are measured rather than asserted — they are
//! pinned against the real tokenizers in [`estimator`](crate::estimator). The two
//! `compress` guarantees follow directly:
//!
//! * **Total on valid JSON within the configured limits** — no winner yields a
//!   passthrough artifact, never an error. JSON Lines that `crate::ndjson`
//!   recognises is treated the same way.
//!
//! A JSON Lines input goes through `select_records` instead of `select`: the record
//! encoder renders the records as one array, the gate prices that rendering against
//! the input as given, and the passthrough fallback is the input as given.
//! * **Do-no-harm** — the chosen rendering's estimated tokens never exceed the
//!   input's, or the result is passthrough.

use crate::compressor::{Candidate, CandidateVerdict, EncoderId};
use crate::estimator::TokenEstimator;
use crate::tape::Tape;

mod e1_minify;
mod e2_tabular;
mod e3_refs;
mod e5_grid;

// The pieces of E3's grammar the rendering decoder in `crate::decode` reads back.
#[allow(clippy::redundant_pub_crate)]
pub(crate) use e3_refs::{
    EXPLANATION as REFS_EXPLANATION, LEGEND_OPEN as REFS_LEGEND_OPEN, is_reference_shaped,
    reference_index,
};

/// The sealed set of encoders. See the module docs for why this is an enum and not
/// a public trait. Ids are frozen once released and must never be renumbered; they
/// identify the winning encoder out-of-band via `Stats.encoder` and the rendering's
/// sentinel tag, not on the wire — the compressor always records `encoder_id = 0`
/// (passthrough) in the archive header.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Encoder {
    /// No transformation; the input is emitted verbatim, with no sentinel line. id 0.
    Passthrough,
    /// Token-aware JSON minification. id 1.
    E1Minify,
    /// Shape-deduplicated tabular re-encoding. id 2.
    E2Tabular,
    /// A value dictionary in front of E5 or minified JSON: repeated string values
    /// move into a legend and are referenced as `"$i"` (see the `e3_refs` module).
    /// id 3. Enabled only in `Profile::Aggressive`.
    E3Refs,
    /// E2's tabular re-encoding applied to a JSON Lines input, rendered as the array
    /// of its records (see [`crate::ndjson`]). id 4.
    E4Jsonl,
    /// Tabular re-encoding with a union header, flattened sub-objects and constant
    /// columns (see the `e5_grid` module). id 5.
    E5Grid,
}

impl Encoder {
    /// The frozen id for this encoder; a released id never changes. In v0.0.2 the
    /// compressor writes only `encoder_id = 0` (passthrough) to the archive header;
    /// ids 1 to 5 identify the rendering out-of-band via `Stats.encoder` and the
    /// sentinel tag, never on the wire.
    pub(crate) const fn id(self) -> u8 {
        match self {
            Self::Passthrough => 0,
            Self::E1Minify => 1,
            Self::E2Tabular => 2,
            Self::E3Refs => 3,
            Self::E4Jsonl => 4,
            Self::E5Grid => 5,
        }
    }

    /// Whether this encoder is held to [`TokenEstimator::reencoding_margin`]. E1 is what
    /// the margin is measured from. E4 is not held to it because a JSON Lines input has no
    /// minified candidate to compare with.
    const fn is_reencoder(self) -> bool {
        matches!(self, Self::E2Tabular | Self::E3Refs | Self::E5Grid)
    }

    /// The sentinel tag opening this encoder's rendering: `min`, `tbl`, `refs`, `jsonl` or
    /// `grid`.
    /// `None` for [`Encoder::Passthrough`], whose rendering is the input itself with
    /// no sentinel line at all.
    const fn tag(self) -> Option<&'static str> {
        match self {
            Self::Passthrough => None,
            Self::E1Minify => Some("min"),
            Self::E2Tabular => Some("tbl"),
            Self::E3Refs => Some("refs"),
            Self::E4Jsonl => Some("jsonl"),
            Self::E5Grid => Some("grid"),
        }
    }
}

/// Fixed opening of every framed rendering's sentinel line, before the encoder tag.
///
/// Plain ASCII on purpose. The `v1` frame it replaces, `⟦tkfd:v1:<tag>⟧`, opened and
/// closed with two mathematical brackets that the `cl100k` and `o200k` tokenizers
/// split into three tokens each, so the frame alone cost 10 to 14 real tokens. This
/// line costs 5 to 7 (pinned per tag and tokenizer by
/// `the_sentinel_costs_what_the_docs_say_it_costs` in `estimator`). A JSON or JSON
/// Lines document can never open with `#`, so a rendering that opens with this text is
/// framed and one that does not is the input itself.
pub(crate) const SENTINEL_OPEN: &str = "#tkfd1 ";

/// Upper bound on the sentinel line's byte length (`#tkfd1 jsonl` plus its
/// newline is 13), used only as a capacity hint.
const SENTINEL_MAX_BYTES: usize = 16;

/// Write the sentinel line `#tkfd1 <tag>` plus a trailing newline into `out`.
fn write_sentinel(tag: &str, out: &mut String) {
    out.push_str(SENTINEL_OPEN);
    out.push_str(tag);
    out.push('\n');
}

/// Turn `body` into `enc`'s full rendering: the sentinel line followed by the body,
/// or the body alone for [`Encoder::Passthrough`], which has no tag and is never
/// framed — its rendering is the input, byte for byte.
fn framed(enc: Encoder, body: &str) -> String {
    let Some(tag) = enc.tag() else {
        return body.to_owned();
    };
    let mut out = String::with_capacity(body.len().saturating_add(SENTINEL_MAX_BYTES));
    write_sentinel(tag, &mut out);
    out.push_str(body);
    out
}

/// Render `input` under `enc`, or `None` when the encoder does not apply.
///
/// The returned string is the full rendering the model reads: the sentinel line
/// followed by the encoder body. [`Encoder::Passthrough`] always applies and
/// returns the input verbatim, with no sentinel line; the other encoders decline with
/// `None` when the input does not fit their shape — E1 when a span cannot be resolved,
/// E2 and E5 when no array qualifies, E3 when no repeated value pays for a legend
/// entry (when E5 declines the substituted document, E3 writes it as minified JSON
/// instead). E2 and E5 additionally propagate `None` from
/// several defensive guards inside their render walks (span resolution, index arithmetic, an
/// element that is not the object the qualifying condition promised); each is
/// unreachable by construction and exists so a violated invariant degrades to
/// passthrough instead of emitting a malformed body. Either way the contract for the
/// caller is the same: `None` means "use another encoder".
///
/// Rendering is not deciding: no encoder here measures its candidate against the
/// input, so a body returned by this function may well cost more than it saves.
/// [`select`] alone applies the token gate that keeps such a candidate from
/// winning. The `estimator` is read only by E3, to price its legend entries.
pub(crate) fn render(
    enc: Encoder,
    tape: &Tape,
    input: &str,
    estimator: &dyn TokenEstimator,
) -> Option<String> {
    match enc {
        Encoder::Passthrough => Some(framed(enc, input)),
        Encoder::E1Minify => e1_minify::render(tape, input).map(|body| framed(enc, &body)),
        // The same body grammar as E2; what differs is what `tape` and `input` are —
        // the array of a JSON Lines input's records, never the input itself — and
        // so what the body describes. Only [`select_records`] passes that pair.
        Encoder::E2Tabular | Encoder::E4Jsonl => {
            e2_tabular::render(tape, input).map(|body| framed(enc, &body))
        }
        Encoder::E3Refs => e3_refs::render(tape, input, estimator).map(|body| framed(enc, &body)),
        Encoder::E5Grid => e5_grid::render(tape, input).map(|body| framed(enc, &body)),
    }
}

/// The outcome of [`select`]: which encoder won, the rendering it produced, and the
/// token estimates that decided it.
pub(crate) struct Selection {
    /// The winning encoder ([`Encoder::Passthrough`] when nothing beat the input).
    pub encoder: Encoder,
    /// The full rendering, ready for model context: the sentinel line and the body
    /// for a winning encoder, the input byte for byte for passthrough.
    pub rendering: String,
    /// Estimated tokens of the original input.
    pub est_tokens_before: usize,
    /// Estimated tokens of `rendering`; equals `est_tokens_before` for passthrough,
    /// so `token_ratio` is exactly 1.0 there — and that is a measurement, not a
    /// convention, because the passthrough rendering is the input itself.
    pub est_tokens_after: usize,
    /// Whether at least one encoder produced a rendering that [`clears_margin`]
    /// refused, for either of the two reasons that function refuses for (the
    /// rendering was not a strict token win, or the win was under `min_saving_bps`), or
    /// that was under one of the estimator's two margins, `framing_margin` and
    /// `reencoding_margin`.
    ///
    /// `false` only when nothing reached the gate to be refused: `enabled` held no
    /// encoder that [`select`] tries as a candidate — it was empty, or held nothing
    /// but [`Encoder::Passthrough`], which `select` skips because it is the fallback
    /// — or every candidate it did try either declined to render (returned `None`)
    /// or had its rendering kept. Note that "the input was already minimal" is *not*
    /// one of the `false` cases: E1 renders such an input anyway, the framed
    /// rendering then fails the strict comparison, and the flag goes up. Set
    /// independently of the outcome — a candidate can be refused while a later one
    /// still wins. Each `false` case above is driven by
    /// `the_gate_flag_separates_a_refusal_from_nothing_to_refuse`.
    pub gate_rejected_candidate: bool,
    /// Every encoder in `enabled` that was tried, in order, with its verdict; see
    /// `Stats::candidates`. Passthrough entries of `enabled` are skipped here as they
    /// are in the loop.
    pub candidates: Vec<Candidate>,
}

/// Apply the candidate rule (see the module docs) and return the winning [`Selection`].
///
/// `enabled` lists the encoders to try; [`Encoder::Passthrough`] is always the
/// fallback and is skipped if present. Determinism is load-bearing: the same
/// inputs always yield the same selection, so the tie-break (fewer bytes, then the lower encoder
/// id) is part of the contract, not an implementation detail.
///
/// `min_saving_bps` raises the bar from "any strict token win" to "a win of at least
/// this fraction of the input estimate", so a caller can refuse decisions that sit
/// inside the estimator's known calibration error. At `0` any strict win clears it. The
/// estimator's `framing_margin` and `reencoding_margin` apply either way.
pub(crate) fn select(
    tape: &Tape,
    input: &str,
    estimator: &dyn TokenEstimator,
    enabled: &[Encoder],
    min_saving_bps: u32,
) -> Selection {
    select_from(tape, input, input, estimator, enabled, min_saving_bps)
}

/// [`select`] for a JSON Lines input: candidates render `array` — the records as one
/// JSON array, with `tape` its tape — while the gate prices them against `original`,
/// the input as given, and the passthrough fallback is `original` itself.
///
/// `enabled` should hold only [`Encoder::E4Jsonl`]: E1 and E2 describe the document
/// they render, and `array` is not the input.
pub(crate) fn select_records(
    tape: &Tape,
    array: &str,
    original: &str,
    estimator: &dyn TokenEstimator,
    enabled: &[Encoder],
    min_saving_bps: u32,
) -> Selection {
    select_from(tape, array, original, estimator, enabled, min_saving_bps)
}

/// The candidate rule over a rendering source (`tape` with the text it was parsed
/// from, `source`) that may differ from the text the gate prices (`original`).
fn select_from(
    tape: &Tape,
    source: &str,
    original: &str,
    estimator: &dyn TokenEstimator,
    enabled: &[Encoder],
    min_saving_bps: u32,
) -> Selection {
    let est_before = estimator.estimate(original);
    let framing_margin = estimator.framing_margin();
    // The best candidate of each kind so far. A re-encoder is judged against the minified
    // rendering, which may come later in `enabled`, so the kinds meet only at the end.
    let mut best_plain: Option<Kept> = None;
    let mut best_reencoded: Option<Kept> = None;
    // The document's cheapest estimate without a re-encoder.
    let mut minified = est_before;
    let mut gate_rejected_candidate = false;
    let mut candidates = Vec::with_capacity(enabled.len());

    for &enc in enabled {
        if matches!(enc, Encoder::Passthrough) {
            // Passthrough is the fallback, never a candidate that must beat the input.
            continue;
        }
        let Some(candidate) = render(enc, tape, source, estimator) else {
            // The encoder does not apply to this input.
            candidates.push(Candidate {
                encoder: EncoderId(enc.id()),
                verdict: CandidateVerdict::Declined,
                est_tokens: None,
                bytes: None,
            });
            continue;
        };
        let est = estimator.estimate(&candidate);
        if matches!(enc, Encoder::E1Minify) {
            minified = minified.min(est);
        }
        let mut entry = Candidate {
            encoder: EncoderId(enc.id()),
            verdict: CandidateVerdict::Lost,
            est_tokens: Some(est),
            bytes: Some(candidate.len()),
        };
        if !clears_margin(est, est_before, min_saving_bps)
            || !saves_at_least(est, est_before, framing_margin)
        {
            // do-no-harm: keep only a win that clears both margins. Record that a
            // candidate existed, so a passthrough result can say *why* it happened.
            gate_rejected_candidate = true;
            entry.verdict = if est < est_before {
                CandidateVerdict::UnderMargin
            } else {
                CandidateVerdict::NotAWin
            };
            candidates.push(entry);
            continue;
        }
        let best = if enc.is_reencoder() {
            &mut best_reencoded
        } else {
            &mut best_plain
        };
        let kept = Kept {
            encoder: enc,
            est,
            rendering: candidate,
            index: candidates.len(),
        };
        if best.as_ref().is_none_or(|b| kept.beats(b)) {
            *best = Some(kept);
        }
        candidates.push(entry);
    }

    let margin = estimator.reencoding_margin(minified);
    for candidate in &mut candidates {
        let (CandidateVerdict::Lost, Some(est)) = (candidate.verdict, candidate.est_tokens) else {
            continue;
        };
        let reencoder = enabled
            .iter()
            .any(|e| e.id() == candidate.encoder.0 && e.is_reencoder());
        if reencoder && !saves_at_least(est, minified, margin) {
            candidate.verdict = CandidateVerdict::UnderMargin;
            gate_rejected_candidate = true;
        }
    }
    // The cheapest re-encoder is the last to be refused, so if it is, all of them are.
    let best_reencoded = best_reencoded.filter(|b| saves_at_least(b.est, minified, margin));
    let best = match (best_plain, best_reencoded) {
        (Some(plain), Some(reencoded)) if reencoded.beats(&plain) => Some(reencoded),
        (None, reencoded) => reencoded,
        (plain, _) => plain,
    };

    match best {
        Some(kept) => {
            if let Some(winner) = candidates.get_mut(kept.index) {
                winner.verdict = CandidateVerdict::Won;
            }
            Selection {
                encoder: kept.encoder,
                rendering: kept.rendering,
                est_tokens_before: est_before,
                est_tokens_after: kept.est,
                gate_rejected_candidate,
                candidates,
            }
        }
        None => Selection {
            encoder: Encoder::Passthrough,
            rendering: framed(Encoder::Passthrough, original),
            est_tokens_before: est_before,
            est_tokens_after: est_before,
            gate_rejected_candidate,
            candidates,
        },
    }
}

/// A candidate that cleared the do-no-harm gate.
struct Kept {
    encoder: Encoder,
    est: usize,
    rendering: String,
    /// Its position in [`Selection::candidates`].
    index: usize,
}

impl Kept {
    /// Estimate, bytes and encoder id: what [`prefers`] compares.
    fn rank(&self) -> (usize, usize, u8) {
        (self.est, self.rendering.len(), self.encoder.id())
    }

    fn beats(&self, other: &Self) -> bool {
        prefers(self.rank(), other.rank())
    }
}

/// Whether `est` is at least `margin` tokens below `base`: the input for the framing
/// margin, the minified text for the re-encoding one. A zero margin asks nothing: the
/// best candidate then wins on its estimate alone.
const fn saves_at_least(est: usize, base: usize, margin: usize) -> bool {
    margin == 0 || (est < base && base - est >= margin)
}

/// The do-no-harm gate: whether a candidate's estimated saving is large enough to
/// keep it.
///
/// Two conditions, deliberately separate. The strict `<` is the v0.0.1 rule and is
/// kept unconditionally, so a zero margin can never silently relax the gate to `<=`.
/// The second condition then demands that the saving be at least `bps` basis points
/// of the input estimate.
///
/// The comparison is cross-multiplied rather than divided so it stays exact integer
/// arithmetic — a float ratio would reintroduce rounding into a decision that must be
/// bit-deterministic. The products are taken in `u128` because the gate must hold for
/// *any* [`TokenEstimator`], not only the shipped ones. Every estimator this crate
/// ships is bounded by the input's character count, so `est_before * 10_000` fits `u64`
/// comfortably under the 16 MiB ceiling — but the trait is public, and a caller's
/// estimator may return anything a `usize` holds. In `u64` both sides saturate at
/// `u64::MAX` once a factor passes ~1.8e19, and two saturated sides compare equal, so
/// the gate would answer `true` for *every* candidate — a 100% margin admitting a
/// 0.02% saving. `u128` cannot overflow here. `usize::MAX` is at most 2^64 − 1 on
/// every supported target, so the left product is under 2^78 (`BPS_SCALE` is 10 000)
/// and the right under 2^96 (`bps` is a `u32`, and callers below `compress` are not
/// obliged to have clamped it to `MAX_SAVING_BPS`). Both sit far inside `u128`, so
/// the multiplications are plain and the comparison stays exact.
const fn clears_margin(est_after: usize, est_before: usize, bps: u32) -> bool {
    if est_after >= est_before {
        return false;
    }
    let saved = (est_before - est_after) as u128;
    saved * BPS_SCALE >= (est_before as u128) * (bps as u128)
}

/// Basis-point scale: 10 000 bps = 100%.
const BPS_SCALE: u128 = 10_000;

/// Whether a candidate should replace the current best. Each is its estimate, its length
/// in bytes and its encoder id: fewer estimated tokens win, then fewer bytes, then the
/// lower id. The id decides what is left, which keeps selection deterministic across
/// runs and so preserves the provider's prompt cache.
const fn prefers(new: (usize, usize, u8), best: (usize, usize, u8)) -> bool {
    if new.0 != best.0 {
        return new.0 < best.0;
    }
    if new.1 != best.1 {
        return new.1 < best.1;
    }
    new.2 < best.2
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::{
        CandidateVerdict, Encoder, SENTINEL_OPEN, clears_margin, prefers, render, saves_at_least,
        select,
    };
    use crate::estimator::{ByteLenEstimator, HeuristicEstimator, TokenEstimator, ids};
    use crate::tape;

    /// The v0.0.1 candidate rule: any strict token win is kept.
    const NO_MARGIN: u32 = 0;

    fn tape_of(input: &str) -> tape::Tape {
        tape::parse(input, 512).unwrap()
    }

    /// A pretty-printed object with `n` numeric members, one per 4-space-indented
    /// line. Each indentation run is a whitespace token the heuristic charges, so a
    /// large `n` is what lets minification clear the sentinel's fixed overhead.
    fn pretty_object(n: usize) -> String {
        let mut s = String::from("{\n");
        for i in 0..n {
            s.push_str("    \"key");
            s.push_str(&i.to_string());
            s.push_str("\": ");
            s.push_str(&i.to_string());
            if i + 1 < n {
                s.push(',');
            }
            s.push('\n');
        }
        s.push('}');
        s
    }

    #[test]
    fn encoder_ids_are_frozen() {
        assert_eq!(Encoder::Passthrough.id(), 0);
        assert_eq!(Encoder::E1Minify.id(), 1);
        assert_eq!(Encoder::E2Tabular.id(), 2);
        assert_eq!(Encoder::E3Refs.id(), 3);
        assert_eq!(Encoder::E4Jsonl.id(), 4);
        assert_eq!(Encoder::E5Grid.id(), 5);
    }

    /// The body grammars of ids 1, 2 and 4 are frozen: a released id never changes
    /// meaning, so only the sentinel line in front of a body may change. The golden
    /// renderings in `tests/golden/` were written at commit `a21a26a` under the `v1`
    /// frame `⟦tkfd:v1:<tag>⟧`; behind that line, each body must still be exactly what
    /// the encoder renders today.
    #[test]
    fn the_bodies_of_ids_1_2_and_4_match_the_golden_renderings() {
        fn legacy_body<'a>(rendering: &'a str, tag: &str) -> &'a str {
            let line = format!("\u{27E6}tkfd:v1:{tag}\u{27E7}\n");
            rendering.strip_prefix(line.as_str()).expect("a v1 frame")
        }
        let cases: [(Encoder, &str, &str, &str); 3] = [
            (
                Encoder::E1Minify,
                "min",
                include_str!("../../tests/golden/minify.json"),
                include_str!("../../tests/golden/minify.json.rendering"),
            ),
            (
                Encoder::E2Tabular,
                "tbl",
                include_str!("../../tests/golden/table.json"),
                include_str!("../../tests/golden/table.json.rendering"),
            ),
            (
                Encoder::E2Tabular,
                "tbl",
                include_str!("../../tests/golden/unicode-table.json"),
                include_str!("../../tests/golden/unicode-table.json.rendering"),
            ),
        ];
        for (enc, tag, input, golden) in cases {
            let r = render(enc, &tape_of(input), input, &ByteLenEstimator).unwrap();
            let body = r.strip_prefix(&format!("#tkfd1 {tag}\n")).unwrap();
            assert_eq!(body, legacy_body(golden, tag), "{enc:?} body changed");
        }

        let input = include_str!("../../tests/golden/records.jsonl");
        let golden = include_str!("../../tests/golden/records.jsonl.rendering");
        let records = crate::ndjson::records(input, 512).unwrap();
        let r = render(
            Encoder::E4Jsonl,
            &records.tape,
            &records.array,
            &ByteLenEstimator,
        )
        .unwrap();
        let body = r.strip_prefix("#tkfd1 jsonl\n").unwrap();
        assert_eq!(body, legacy_body(golden, "jsonl"), "E4Jsonl body changed");
    }

    #[test]
    fn passthrough_rendering_is_the_input_unframed() {
        for input in ["{\"a\":1}", " [1, 2]\n", "\"#tkfd1 min\""] {
            let t = tape_of(input);
            let r = render(Encoder::Passthrough, &t, input, &ByteLenEstimator).unwrap();
            assert_eq!(r, input);
            assert!(!r.starts_with(SENTINEL_OPEN), "got {r:?}");
        }
    }

    #[test]
    fn minify_rendering_carries_the_min_sentinel() {
        let input = "{ \"a\" : 1 }";
        let t = tape_of(input);
        let r = render(Encoder::E1Minify, &t, input, &ByteLenEstimator).unwrap();
        assert_eq!(r, "#tkfd1 min\n{\"a\":1}");
    }

    #[test]
    fn select_passthrough_when_nothing_wins() {
        // Already minimal: E1 cannot beat it, and the sentinel only adds tokens.
        let input = "{\"a\":1}";
        let t = tape_of(input);
        let sel = select(
            &t,
            input,
            &ByteLenEstimator,
            &[Encoder::E1Minify, Encoder::E2Tabular],
            NO_MARGIN,
        );
        assert_eq!(sel.encoder, Encoder::Passthrough);
        assert_eq!(sel.est_tokens_after, sel.est_tokens_before);
        assert_eq!(sel.rendering, input);
    }

    #[test]
    fn select_do_no_harm_holds() {
        // Whatever wins, the reported after-count never exceeds the before-count, and
        // an accepted rendering satisfies the gate that admitted it — at every margin,
        // not just at zero.
        let inputs = [
            "{\"a\":1}",
            "{ \"a\" : 1 , \"b\" : [ 2 , 3 ] }",
            "[\n  1,\n  2,\n  3\n]",
            "\"plain string\"",
        ];
        for input in inputs {
            let t = tape_of(input);
            for bps in MARGIN_LADDER {
                let sel = select(&t, input, &HeuristicEstimator, &[Encoder::E1Minify], bps);
                assert!(
                    sel.est_tokens_after <= sel.est_tokens_before,
                    "harm on {input:?} at {bps} bps"
                );
                if sel.encoder != Encoder::Passthrough {
                    assert!(
                        clears_margin(sel.est_tokens_after, sel.est_tokens_before, bps),
                        "accepted a rendering that does not clear its own gate: \
                         {input:?} at {bps} bps"
                    );
                }
            }
        }
    }

    /// Margins swept by the gate tests: zero (the v0.0.1 rule), the heuristic's
    /// suggested margin, values either side of it, and the 100% extreme.
    const MARGIN_LADDER: [u32; 7] = [0, 100, 300, 600, 1200, 5000, 10_000];

    #[test]
    fn clears_margin_is_exact_at_the_boundary() {
        // 100 -> 94 saves exactly 600 bps of the input: accepted at 600, refused at 601.
        assert!(clears_margin(94, 100, 600));
        assert!(!clears_margin(94, 100, 601));
        // A zero margin is the strict v0.0.1 rule and never relaxes to `<=`.
        assert!(clears_margin(99, 100, NO_MARGIN));
        assert!(!clears_margin(100, 100, NO_MARGIN));
        assert!(!clears_margin(101, 100, NO_MARGIN));
        // A degenerate input is not a win at any margin.
        assert!(!clears_margin(0, 0, NO_MARGIN));
        // A 100% margin demands a rendering that costs nothing at all.
        assert!(clears_margin(0, 100, 10_000));
        assert!(!clears_margin(1, 100, 10_000));
    }

    /// A cost model whose counts are large enough that the gate's cross-multiplied
    /// products no longer fit `u64`. Nothing this crate ships can reach here — every
    /// shipped estimator is bounded by the input's character count, so ~1.7e7 at the
    /// 16 MiB ceiling — but [`TokenEstimator`] is the crate's public extension point,
    /// so a caller's model may return anything a `usize` holds.
    ///
    /// It answers by shape: the framed candidate always opens with the sentinel, the
    /// bare input never does.
    struct SaturatingEstimator {
        before: usize,
        saved: usize,
    }

    impl TokenEstimator for SaturatingEstimator {
        fn estimate(&self, text: &str) -> usize {
            if text.starts_with(SENTINEL_OPEN) {
                self.before - self.saved
            } else {
                self.before
            }
        }

        fn tokenizer_id(&self) -> u16 {
            ids::BYTE_LEN
        }
    }

    /// `before` and `saved` for the saturating tests: a saving of 2.5 bps — 0.025% —
    /// which every margin from 3 bps up must refuse.
    ///
    /// On a 64-bit target these reproduce the defect: `saved * 10_000` (~2.3e19) and
    /// `before * 10_000` (~9.2e22) both exceed `u64::MAX`, so the old saturating
    /// arithmetic compared `u64::MAX` with `u64::MAX`, found them equal, and admitted
    /// the candidate at *any* margin including 100%. On a 32-bit target no product
    /// saturates and the assertions below simply hold on their merits.
    fn saturating_pair() -> (usize, usize) {
        let before = usize::MAX / 2;
        (before, before / 4_000)
    }

    #[test]
    fn clears_margin_refuses_a_tiny_saving_at_counts_that_overflow_u64() {
        let (before, saved) = saturating_pair();
        let after = before - saved;
        // A 100% margin demands a rendering that costs nothing; 0.025% is not that.
        assert!(!clears_margin(after, before, 10_000));
        assert!(!clears_margin(after, before, 600));
        assert!(!clears_margin(after, before, 3));
        // ...and the gate is still a gate at this magnitude, not a blanket refusal:
        // 2.5 bps clears a 2 bps bar and the strict v0.0.1 rule.
        assert!(clears_margin(after, before, 2));
        assert!(clears_margin(after, before, NO_MARGIN));
    }

    #[test]
    fn a_saturating_estimator_cannot_bully_the_gate_into_accepting() {
        // The same defect seen through `select`, which is where it would have done
        // damage: an encoder chosen on a 0.025% claimed saving under a 100% margin.
        let input = pretty_object(30);
        let t = tape_of(&input);
        let (before, saved) = saturating_pair();
        let est = SaturatingEstimator { before, saved };

        let refused = select(&t, &input, &est, &[Encoder::E1Minify], 10_000);
        assert_eq!(
            refused.encoder,
            Encoder::Passthrough,
            "a 100% margin admitted a 0.025% saving"
        );
        assert_eq!(refused.est_tokens_after, refused.est_tokens_before);

        // Vacuity guard: with a bar the saving really does clear, the same estimator
        // and input select the encoder — so the assertion above is about the margin,
        // not about the encoder being unreachable at these counts.
        let kept = select(&t, &input, &est, &[Encoder::E1Minify], 2);
        assert_eq!(kept.encoder, Encoder::E1Minify);
        assert_eq!(kept.est_tokens_after, before - saved);
    }

    #[test]
    fn a_margin_refuses_a_win_the_v0_0_1_rule_would_keep() {
        // The mechanism has to actually bite, or every other margin test passes
        // vacuously. Take a real E1 win and ask for one basis point more than it
        // claims.
        let input = pretty_object(20);
        let t = tape_of(&input);
        let kept = select(
            &t,
            &input,
            &HeuristicEstimator,
            &[Encoder::E1Minify],
            NO_MARGIN,
        );
        assert_eq!(kept.encoder, Encoder::E1Minify, "expected a win to refuse");

        let saved = kept.est_tokens_before - kept.est_tokens_after;
        let claimed_bps = u32::try_from(saved * 10_000 / kept.est_tokens_before).unwrap();
        let refused = select(
            &t,
            &input,
            &HeuristicEstimator,
            &[Encoder::E1Minify],
            claimed_bps + 1,
        );
        assert_eq!(refused.encoder, Encoder::Passthrough);
        assert_eq!(refused.est_tokens_after, refused.est_tokens_before);
        assert_eq!(refused.rendering, input);
    }

    #[test]
    fn raising_the_margin_only_ever_removes_winners() {
        // Monotonicity: a higher bar can turn a winner into passthrough, never the
        // reverse. Without this, a margin could silently *enable* an encoder on some
        // input and the knob would not be the conservatism dial it is documented as.
        let inputs = [
            "{\"a\":1}".to_string(),
            pretty_object(2),
            pretty_object(20),
            pretty_object(60),
            "[\n  1,\n  2,\n  3\n]".to_string(),
        ];
        for input in inputs {
            let t = tape_of(&input);
            let mut still_winning = true;
            for bps in MARGIN_LADDER {
                let sel = select(
                    &t,
                    &input,
                    &HeuristicEstimator,
                    &[Encoder::E1Minify, Encoder::E2Tabular],
                    bps,
                );
                let won = sel.encoder != Encoder::Passthrough;
                assert!(
                    still_winning || !won,
                    "raising the margin to {bps} bps re-enabled an encoder on {input:?}"
                );
                still_winning = won;
            }
        }
    }

    #[test]
    fn select_minify_wins_on_pretty_printed_input() {
        // The input must be large enough that stripped indentation saves more tokens
        // than the sentinel line costs: the candidate is the *framed* rendering, so
        // E1 only wins when the whitespace savings clear that fixed overhead. A tiny
        // object correctly stays Passthrough (see `select_small_input_stays_passthrough`).
        let input = pretty_object(30);
        let t = tape_of(&input);
        let sel = select(
            &t,
            &input,
            &HeuristicEstimator,
            &[Encoder::E1Minify, Encoder::E2Tabular],
            NO_MARGIN,
        );
        assert_eq!(sel.encoder, Encoder::E1Minify);
        assert!(sel.est_tokens_after < sel.est_tokens_before);
        assert!(sel.rendering.starts_with("#tkfd1 min\n"));
    }

    #[test]
    fn select_small_input_stays_passthrough() {
        // A tiny pretty-printed object saves only a few indentation tokens — less
        // than the sentinel costs — so do-no-harm keeps it as Passthrough rather than
        // shipping a framed rendering that is a net token loss.
        let input = "{\n    \"alpha\": 1\n}";
        let t = tape_of(input);
        let sel = select(
            &t,
            input,
            &HeuristicEstimator,
            &[Encoder::E1Minify],
            NO_MARGIN,
        );
        assert_eq!(sel.encoder, Encoder::Passthrough);
        assert_eq!(sel.est_tokens_after, sel.est_tokens_before);
        assert_eq!(sel.rendering, input);
    }

    #[test]
    fn the_gate_flag_separates_a_refusal_from_nothing_to_refuse() {
        // A passthrough result has two very different causes, and only this flag tells
        // them apart. `min_saving_bps` cannot: it reports the bar, not whether anything
        // hit it, and it is the same number in both cases below.
        let input = pretty_object(30);
        let t = tape_of(&input);

        // (a) An encoder applied and won: nothing was refused.
        let won = select(
            &t,
            &input,
            &HeuristicEstimator,
            &[Encoder::E1Minify],
            NO_MARGIN,
        );
        assert_eq!(won.encoder, Encoder::E1Minify);
        assert!(!won.gate_rejected_candidate);

        // (b) The same encoder on the same input, refused by a margin it cannot clear.
        let refused = select(
            &t,
            &input,
            &HeuristicEstimator,
            &[Encoder::E1Minify],
            10_000,
        );
        assert_eq!(refused.encoder, Encoder::Passthrough);
        assert!(refused.gate_rejected_candidate);

        // (c) No encoder enabled at all: passthrough with nothing to refuse. This is
        // what stops the flag from being "passthrough" spelled differently.
        let nothing = select(&t, &input, &HeuristicEstimator, &[], 10_000);
        assert_eq!(nothing.encoder, Encoder::Passthrough);
        assert!(!nothing.gate_rejected_candidate);

        // (d) A candidate that loses the strict comparison, with no margin in play:
        // an already-minimal object gains only the sentinel, so E1 is refused at 0 bps.
        let tiny = "{\"a\":1}";
        let tiny_tape = tape_of(tiny);
        let lost = select(
            &tiny_tape,
            tiny,
            &HeuristicEstimator,
            &[Encoder::E1Minify],
            NO_MARGIN,
        );
        assert_eq!(lost.encoder, Encoder::Passthrough);
        assert!(lost.gate_rejected_candidate);

        // (e) `enabled` is non-empty but holds only the fallback, which `select`
        // skips rather than pricing against the input, so again nothing reached the
        // gate. Without this case the flag's documented `false` set would be
        // "`enabled` was empty", which is one case short.
        let only_fallback = select(
            &t,
            &input,
            &HeuristicEstimator,
            &[Encoder::Passthrough],
            10_000,
        );
        assert_eq!(only_fallback.encoder, Encoder::Passthrough);
        assert!(!only_fallback.gate_rejected_candidate);

        // (f) An encoder that declines to render this input: E2 needs an array of
        // uniform objects and gets a flat one, so no candidate reaches the gate.
        let declined = select(
            &t,
            &input,
            &HeuristicEstimator,
            &[Encoder::E2Tabular],
            10_000,
        );
        assert_eq!(declined.encoder, Encoder::Passthrough);
        assert!(!declined.gate_rejected_candidate);
    }

    #[test]
    fn select_is_deterministic() {
        let input = "{\n  \"x\": [1, 2, 3],\n  \"y\": \"value\"\n}";
        let t = tape_of(input);
        let a = select(
            &t,
            input,
            &HeuristicEstimator,
            &[Encoder::E1Minify],
            NO_MARGIN,
        );
        let b = select(
            &t,
            input,
            &HeuristicEstimator,
            &[Encoder::E1Minify],
            NO_MARGIN,
        );
        assert_eq!(a.encoder, b.encoder);
        assert_eq!(a.rendering, b.rendering);
        assert_eq!(a.est_tokens_after, b.est_tokens_after);
    }

    #[test]
    fn saves_at_least_is_exact_at_the_boundary() {
        assert!(saves_at_least(79, 100, 21));
        assert!(!saves_at_least(80, 100, 21));
        assert!(!saves_at_least(101, 100, 1));
        // A caller's estimator may return anything.
        assert!(!saves_at_least(0, 100, usize::MAX));
        assert!(!saves_at_least(usize::MAX, 100, usize::MAX));
        // No margin, no bar: the estimates alone decide, as without the method.
        assert!(saves_at_least(100, 100, 0));
        assert!(saves_at_least(101, 100, 0));
    }

    /// The heuristic's estimates with a chosen framing margin and no re-encoding margin.
    struct WithFraming(usize);

    impl TokenEstimator for WithFraming {
        fn estimate(&self, text: &str) -> usize {
            HeuristicEstimator.estimate(text)
        }

        fn tokenizer_id(&self) -> u16 {
            ids::HEURISTIC
        }

        fn framing_margin(&self) -> usize {
            self.0
        }
    }

    /// Every encoder is held to the framing margin, measured from the input: a saving of
    /// exactly the margin is kept, one token less is `UnderMargin`.
    #[test]
    fn every_encoder_is_held_to_the_framing_margin() {
        let pretty = pretty_object(30);
        let rows = "[\n  {\"id\": 1, \"name\": \"a\"},\n  {\"id\": 2, \"name\": \"b\"},\n  {\"id\": 3, \"name\": \"c\"}\n]";
        let repeated = format!(
            "[{}]",
            [r#""https://example.invalid/a/long/value""#; 8].join(",")
        );
        for (enc, input) in [
            (Encoder::E1Minify, pretty.as_str()),
            (Encoder::E2Tabular, rows),
            (Encoder::E3Refs, repeated.as_str()),
            (Encoder::E5Grid, rows),
        ] {
            let t = tape_of(input);
            let at = |margin| select(&t, input, &WithFraming(margin), &[enc], NO_MARGIN);
            let free = at(0);
            assert_eq!(free.encoder, enc);
            let saved = free.est_tokens_before - free.est_tokens_after;
            assert_eq!(at(saved).encoder, enc);
            let refused = at(saved + 1);
            assert_eq!(refused.encoder, Encoder::Passthrough, "{enc:?}");
            assert_eq!(refused.rendering, input);
            assert!(refused.gate_rejected_candidate);
            let verdict = refused.candidates.first().map(|c| c.verdict);
            assert_eq!(verdict, Some(CandidateVerdict::UnderMargin));
        }

        let lines = "{\"x_y\":8}\n{\"x_y\":3}\n{\"x_y\":3}\n{\"x_y\":9}\n";
        let records = crate::ndjson::records(lines, 512).unwrap();
        let at = |margin| {
            super::select_records(
                &records.tape,
                &records.array,
                lines,
                &WithFraming(margin),
                &[Encoder::E4Jsonl],
                NO_MARGIN,
            )
        };
        let free = at(0);
        let saved = free.est_tokens_before - free.est_tokens_after;
        assert_eq!(at(saved).encoder, Encoder::E4Jsonl);
        let verdict = at(saved + 1).candidates.first().map(|c| c.verdict);
        assert_eq!(verdict, Some(CandidateVerdict::UnderMargin));
    }

    /// A minified text the framing margin refuses is still what a table must beat.
    #[test]
    fn a_refused_minification_still_sets_the_bar_for_a_table() {
        struct Both;
        impl TokenEstimator for Both {
            fn estimate(&self, text: &str) -> usize {
                text.len()
            }
            fn tokenizer_id(&self) -> u16 {
                ids::BYTE_LEN
            }
            fn framing_margin(&self) -> usize {
                30
            }
            fn reencoding_margin(&self, _minified: usize) -> usize {
                30
            }
        }
        // 24 spaces go and an 11-byte sentinel line comes: E1 saves 13 bytes, which is
        // under the framing margin.
        let input = format!(
            "{}{{\"a\":1,\"b\":2}},{{\"a\":3,\"b\":4}},{{\"a\":5,\"b\":6}},{{\"a\":7,\"b\":8}}]",
            "[".to_owned() + &" ".repeat(24)
        );
        let enabled = [Encoder::E1Minify, Encoder::E5Grid];
        let sel = select(&tape_of(&input), &input, &Both, &enabled, NO_MARGIN);
        let est = |i: usize| sel.candidates.get(i).unwrap().est_tokens.unwrap();
        assert_eq!(input.len() - est(0), 13);
        assert!(
            input.len() - est(1) >= 30,
            "the grid clears the framing margin"
        );
        assert!(est(0) - est(1) < 30, "and not the re-encoding margin");
        assert_eq!(sel.encoder, Encoder::Passthrough);
        assert!(
            sel.candidates
                .iter()
                .all(|c| c.verdict == CandidateVerdict::UnderMargin)
        );
    }

    /// The heuristic with a chosen re-encoding margin.
    struct WithMargin(usize);

    impl TokenEstimator for WithMargin {
        fn estimate(&self, text: &str) -> usize {
            HeuristicEstimator.estimate(text)
        }

        fn tokenizer_id(&self) -> u16 {
            ids::HEURISTIC
        }

        fn reencoding_margin(&self, _minified: usize) -> usize {
            self.0
        }
    }

    /// The margin is measured from the minified text, not from the input: on a
    /// pretty-printed document E1 already saves the whitespace, and a table is credited
    /// only with what it saves beyond that.
    #[test]
    fn a_reencoder_is_held_to_the_margin_against_the_minified_text() {
        let row =
            |i: usize| format!("    {{\n      \"name\": \"n{i}\",\n      \"id\": {i}\n    }}");
        let rows: Vec<String> = (0..12).map(row).collect();
        let input = format!("{{\n  \"rows\": [\n{}\n  ]\n}}", rows.join(",\n"));
        let t = tape_of(&input);
        let est = |enc| {
            HeuristicEstimator.estimate(&render(enc, &t, &input, &HeuristicEstimator).unwrap())
        };
        let before = HeuristicEstimator.estimate(&input);
        let (min, table, grid) = (
            est(Encoder::E1Minify),
            est(Encoder::E2Tabular),
            est(Encoder::E5Grid),
        );
        assert!(
            grid < table && table < min && min < before,
            "{grid} {table} {min} {before}"
        );

        let orders = [
            [Encoder::E1Minify, Encoder::E2Tabular, Encoder::E5Grid],
            [Encoder::E5Grid, Encoder::E2Tabular, Encoder::E1Minify],
        ];
        for enabled in orders {
            let at = |margin| select(&t, &input, &WithMargin(margin), &enabled, NO_MARGIN);
            let refused = |margin| -> Vec<u8> {
                let mut ids: Vec<u8> = at(margin)
                    .candidates
                    .iter()
                    .filter(|c| c.verdict == CandidateVerdict::UnderMargin)
                    .map(|c| c.encoder.0)
                    .collect();
                ids.sort_unstable();
                ids
            };
            assert_eq!(at(0).encoder, Encoder::E5Grid);
            assert_eq!(refused(0), []);
            assert_eq!(at(min - grid).encoder, Encoder::E5Grid);
            assert_eq!(refused(min - grid), [2]);
            // One token more, and minification wins although both still beat the input.
            let sel = at(min - grid + 1);
            assert_eq!(sel.encoder, Encoder::E1Minify);
            assert_eq!(sel.est_tokens_after, min);
            assert!(sel.gate_rejected_candidate);
            assert_eq!(refused(min - grid + 1), [2, 5]);
        }

        // Without E1 on offer the input itself is what a table must beat.
        let alone = |margin| {
            select(
                &t,
                &input,
                &WithMargin(margin),
                &[Encoder::E5Grid],
                NO_MARGIN,
            )
            .encoder
        };
        assert_eq!(alone(before - grid), Encoder::E5Grid);
        assert_eq!(alone(before - grid + 1), Encoder::Passthrough);
    }

    /// With no margin a re-encoder still has to beat minification, not only the input.
    #[test]
    fn a_table_longer_than_the_minified_text_loses_without_a_margin() {
        let input = format!("[{}{{\"a\":1}},{{\"a\":2}}]", " ".repeat(40));
        let t = tape_of(&input);
        let len = |enc| render(enc, &t, &input, &ByteLenEstimator).unwrap().len();
        let (min, table) = (len(Encoder::E1Minify), len(Encoder::E2Tabular));
        assert!(min < table && table < input.len(), "{min} {table}");
        for enabled in [
            [Encoder::E1Minify, Encoder::E2Tabular],
            [Encoder::E2Tabular, Encoder::E1Minify],
        ] {
            let sel = select(&t, &input, &ByteLenEstimator, &enabled, NO_MARGIN);
            assert_eq!(sel.encoder, Encoder::E1Minify);
            assert_eq!(sel.est_tokens_after, min);
        }
    }

    /// Minification and the JSON Lines encoder are not re-encoders of a document.
    #[test]
    fn the_reencoding_margin_leaves_minify_and_json_lines_alone() {
        let input = pretty_object(30);
        let sel = select(
            &tape_of(&input),
            &input,
            &WithMargin(usize::MAX),
            &[Encoder::E1Minify],
            NO_MARGIN,
        );
        assert_eq!(sel.encoder, Encoder::E1Minify);

        let lines = "{\"x_y\":8}\n{\"x_y\":3}\n{\"x_y\":3}\n{\"x_y\":9}\n";
        let records = crate::ndjson::records(lines, 512).unwrap();
        let sel = super::select_records(
            &records.tape,
            &records.array,
            lines,
            &WithMargin(usize::MAX),
            &[Encoder::E4Jsonl],
            NO_MARGIN,
        );
        assert_eq!(sel.encoder, Encoder::E4Jsonl);
    }

    #[test]
    fn a_tie_goes_to_the_shorter_rendering_then_to_the_lower_encoder_id() {
        // A strictly smaller estimate wins whatever the rest; equal estimates resolve to
        // fewer bytes, then to the lower id; an equal rank never displaces the incumbent.
        assert!(prefers((5, 8, 5), (5, 9, 2)));
        assert!(!prefers((5, 9, 2), (5, 8, 5)));
        assert!(prefers((5, 9, 1), (5, 9, 2)));
        assert!(!prefers((5, 9, 2), (5, 9, 1)));
        assert!(prefers((4, 9, 2), (5, 1, 1)));
        assert!(!prefers((6, 1, 1), (5, 9, 2)));
        assert!(!prefers((5, 9, 1), (5, 9, 1)));
    }
}
