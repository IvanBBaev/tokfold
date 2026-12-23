//! The public compression facade: [`Compressor`], its [`Config`] builder, and the
//! [`Artifact`] a `compress` call returns.
//!
//! This module is the only entry point a caller needs. It wires the frozen pieces
//! together — UTF-8 validation, the lexeme-preserving [`tape`] parser,
//! the sealed [`encoder`] candidate rule, and the
//! [`format`](mod@crate::format) archive framing — behind a small, sans-io, synchronous
//! surface.
//!
//! # Two outputs, two jobs
//!
//! [`compress`](Compressor::compress) produces two independent things:
//!
//! * [`Artifact::rendering`] — the text the model reads. When an encoder won it is
//!   token-reduced and sentinel-framed, with whitespace and escape style
//!   canonicalized, so it is deliberately *not* byte-identical to the input; when
//!   none did, it is the input itself, unframed.
//! * [`Artifact::archive`] — a `TKFD` recovery blob that reconstructs the exact
//!   original bytes on demand.
//!
//! Because only the passthrough encoder is byte-exact reversible (the E1/E2
//! renderings canonicalize and so cannot reproduce the original byte for byte), the
//! archive in v0.0.2 is always a passthrough recovery blob: its header records
//! `encoder_id = 0`, the default `tokenizer_id = 0` and no flags, and its payload is
//! the original bytes verbatim. Which encoder actually shaped the *rendering* is
//! reported separately in [`Stats::encoder`], alongside the configured estimator's
//! [`Stats::tokenizer_id`]. Because the payload is the original itself,
//! [`decompress`](Compressor::decompress) can reconstruct it byte-for-byte and verify
//! its `SHA-256` before returning anything.
//!
//! The `format` module's own test module keeps a minimal `passthrough_archive` /
//! `decode_full` pair that writes and reads this same layout independently of this
//! module — a test-only reference implementation that cross-checks the framing. Being
//! `#[cfg(test)]`, neither exists in the published crate or in rustdoc, and they mirror
//! the production path rather than the other way round.
//!
//! # Determinism
//!
//! The same input bytes under the same [`Config`] yield byte-identical `rendering` and
//! `archive` on every call of one build — the same bytes, not the same JSON value,
//! since the archive holds the input as written. Nothing here reads a clock, hashes with a per-process seed,
//! or iterates a `std` `HashMap`, so the provider's prompt cache stays warm. Across
//! targets it is not established: E2 counts shapes by an `FxHasher` value, which
//! differs between 32- and 64-bit targets, so an input whose key lists collide on one
//! target and not the other gets a different table there — and, where that changes
//! which encoder wins, a different [`Stats::encoder`]. The archive does not differ:
//! its header always records `encoder_id = 0`. See the determinism note in
//! [`encoder`](mod@crate::encoder)'s E2 module: every pull request and every push to
//! `main` measures one pinned colliding rendering on `x86_64` Linux (and,
//! reporting only, `aarch64` macOS and `x86_64` Windows); 32-bit targets, `sparc64` and
//! `wasm64` are measured nowhere.

use std::sync::Arc;

use crate::decode::{self, Decoded};
use crate::encoder::{self, Encoder};
use crate::error::{CompressError, DecodeError, DecompressError};
use crate::estimator::{HeuristicEstimator, TokenEstimator};
use crate::fidelity::Fidelity;
use crate::format::{self, Flags, Header};
// Header field offsets, used only to aim a `Corrupt` error at the offending field.
// These are `format`'s own constants, not a second copy of the arithmetic: a copy
// stays right until the frozen layout moves, and then both sides still compile
// while every offset an archive reports names the wrong field. The CLI makes the
// same call about `MAGIC` for the same reason.
use crate::format::{ENCODER_ID_OFFSET, FLAGS_OFFSET, ORIGINAL_LEN_OFFSET, TOKENIZER_ID_OFFSET};
use crate::ndjson::{self, Records};
use crate::tape::{self, Tape};

/// Default input ceiling: 16 MiB. Inputs larger than this are rejected with
/// [`CompressError::InputTooLarge`] before any work is done.
pub(crate) const DEFAULT_MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;

/// Default nesting ceiling. The iterative parser trips
/// [`CompressError::DepthExceeded`] rather than overflowing the stack.
pub(crate) const DEFAULT_MAX_DEPTH: usize = 512;

/// Ceiling for the candidate-rule margin: 10 000 bps = 100%.
///
/// The clamp exists so [`Stats::min_saving_bps`] reports a meaningful number — the
/// margin the pass actually applied, not an arbitrarily larger one a caller happened
/// to pass in. It does **not** restore compression, and it does not prevent
/// compression from being disabled.
///
/// A margin of 10 000 bps demands a saving equal to the whole input estimate, i.e. a
/// rendering the configured [`TokenEstimator`] rates at zero tokens. Every estimator
/// this crate ships rates a framed rendering above zero — it opens with the sentinel
/// line, which costs tokens under all four — so under any of them a value *at or
/// above* this ceiling turns the engine into passthrough for all inputs.
///
/// That is a property of those estimators, not of the arithmetic. [`TokenEstimator`]
/// is the crate's only public extension point, and a caller's model that rates a
/// framed rendering at zero clears a 100% bar exactly: the saving then equals the
/// whole input estimate and the gate's comparison holds with equality. Clamping is
/// what leaves even that reachable — a margin strictly above this ceiling would demand
/// a saving *larger* than the input estimate, which no estimator can report, so the
/// clamp turns an impossible bar into a merely unreachable one. It normalizes the
/// reported number; it does not restore compression.
const MAX_SAVING_BPS: u32 = 10_000;

/// Encoders offered under [`Profile::Conservative`]: minification only, the
/// lowest-risk transform.
const CONSERVATIVE_ENCODERS: &[Encoder] = &[Encoder::E1Minify];

/// Encoders offered under [`Profile::Balanced`].
const FULL_ENCODERS: &[Encoder] = &[Encoder::E1Minify, Encoder::E2Tabular, Encoder::E5Grid];

/// Encoders offered under [`Profile::Aggressive`]: the balanced set plus the E3
/// value dictionary, whose `"$i"` references a model must resolve through a legend.
/// It is kept out of `Balanced` because that indirection was measured to cost small
/// models answers (see the `e3_refs` module docs).
const AGGRESSIVE_ENCODERS: &[Encoder] = &[
    Encoder::E1Minify,
    Encoder::E2Tabular,
    Encoder::E3Refs,
    Encoder::E5Grid,
];

/// How aggressively [`compress`](Compressor::compress) is allowed to re-encode.
///
/// A profile only selects which encoders may *compete* for the rendering; the
/// candidate rule and the do-no-harm guarantee are unconditional, and archive
/// reversibility never depends on the profile.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Profile {
    /// Minification only — the smallest, safest change to the text. A JSON Lines
    /// input, which minification does not apply to, passes through.
    Conservative,
    /// Minification plus both tabular re-encodings (E2 and the E5 grid), and the
    /// tabular rendering of a JSON Lines input's records. The default.
    #[default]
    Balanced,
    /// Every shipped encoder: everything in [`Profile::Balanced`] plus the E3 value
    /// dictionary, which writes a repeated string value once in a legend and refers
    /// to it as `"$i"`. Cheaper on documents that repeat long values, and harder to
    /// read: a small model was measured answering some questions from the reference
    /// instead of the value. JSON Lines input is treated as under `Balanced`.
    Aggressive,
}

/// Immutable configuration for a [`Compressor`].
///
/// Build one with [`Config::builder`]; the fields are private so new knobs can be
/// added without breaking callers. Cheap to clone — the estimator is shared behind
/// an [`Arc`].
#[derive(Clone)]
pub struct Config {
    profile: Profile,
    max_input_bytes: usize,
    max_depth: usize,
    estimator: Arc<dyn TokenEstimator>,
    min_saving_bps: Option<u32>,
}

impl Config {
    /// Starts a [`ConfigBuilder`] seeded with the defaults.
    #[must_use]
    pub fn builder() -> ConfigBuilder {
        ConfigBuilder::new()
    }
}

impl Default for Config {
    fn default() -> Self {
        ConfigBuilder::new().build()
    }
}

/// Fluent builder for [`Config`].
///
/// Every setter takes and returns `self`, so calls chain;
/// [`build`](ConfigBuilder::build) finalizes. Defaults: [`Profile::Balanced`], a
/// 16 MiB input ceiling, a depth ceiling of 512, and the [`HeuristicEstimator`].
pub struct ConfigBuilder {
    profile: Profile,
    max_input_bytes: usize,
    max_depth: usize,
    estimator: Arc<dyn TokenEstimator>,
    min_saving_bps: Option<u32>,
}

impl ConfigBuilder {
    fn new() -> Self {
        Self {
            profile: Profile::default(),
            max_input_bytes: DEFAULT_MAX_INPUT_BYTES,
            max_depth: DEFAULT_MAX_DEPTH,
            estimator: Arc::new(HeuristicEstimator),
            min_saving_bps: None,
        }
    }

    /// Sets the encoding [`Profile`]. Default: [`Profile::Balanced`].
    #[must_use]
    pub fn profile(mut self, profile: Profile) -> Self {
        self.profile = profile;
        self
    }

    /// Sets the maximum accepted input length in bytes. Default: 16 MiB. Inputs
    /// above this yield [`CompressError::InputTooLarge`].
    ///
    /// The value is not capped here, but tape spans are `u32`, so an input longer
    /// than `u32::MAX` is rejected by the parser regardless — reporting `u32::MAX` as
    /// the `limit`, not the value set here. Setting this to 4 GiB or more therefore
    /// raises nothing past `u32::MAX`, one byte under 4 GiB.
    #[must_use]
    pub fn max_input_bytes(mut self, max_input_bytes: usize) -> Self {
        self.max_input_bytes = max_input_bytes;
        self
    }

    /// Sets the maximum accepted nesting depth. Default: 512. Deeper input yields
    /// [`CompressError::DepthExceeded`].
    #[must_use]
    pub fn max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Overrides the token cost model used by the candidate rule. Default:
    /// [`HeuristicEstimator`]. Must be pure and deterministic.
    #[must_use]
    pub fn estimator(mut self, estimator: Arc<dyn TokenEstimator>) -> Self {
        self.estimator = estimator;
        self
    }

    /// Sets the smallest estimated token saving a rendering must show to be kept,
    /// in basis points of the input estimate (10 000 bps = 100%).
    ///
    /// Unset, the effective margin is whatever the configured estimator declares via
    /// [`TokenEstimator::over_claim_bps`] — `0` for every estimator this crate ships
    /// in v0.0.2 (the heuristic, the byte-length reference, and the two exact
    /// tokenizers behind feature `tiktoken`, which override nothing and so inherit the
    /// trait's `0` default), i.e. "keep any strict token win". Setting it explicitly
    /// overrides the estimator's declaration in both directions. It does not replace the
    /// two bars an estimator sets in tokens, both of which the heuristic uses:
    /// [`TokenEstimator::framing_margin`] for every encoder, and
    /// [`TokenEstimator::reencoding_margin`] for the table, grid and value dictionary.
    ///
    /// Raise this when a mis-selection is expensive and the cost model is inexact:
    /// with the default [`HeuristicEstimator`] a claimed saving in the low single
    /// digits sits inside the model's error, so it may not be a real saving
    /// at all. [`HeuristicEstimator::MEASURED_OVER_CLAIM_BPS`] is a cautious value for it.
    /// The trade is real in both directions — the error is two-sided, so a large
    /// margin also discards genuine wins the model under-rates, and anything much
    /// above ~2300 bps retires E1 on large pretty-printed flat objects.
    ///
    /// Values above 10 000 are clamped to 10 000, a margin of 100%: it asks for a
    /// rendering the estimator rates at zero tokens. No framed rendering reaches that
    /// under any estimator this crate ships, so with those a value at or above the
    /// ceiling makes the pass return passthrough for all inputs. A caller's own
    /// estimator that rates a framed rendering at zero is the sole exception the gate's
    /// arithmetic admits — see this module's `MAX_SAVING_BPS`. The clamp keeps
    /// [`Stats::min_saving_bps`] honest; it does not make such a setting work.
    #[must_use]
    pub fn min_saving_bps(mut self, min_saving_bps: u32) -> Self {
        self.min_saving_bps = Some(min_saving_bps);
        self
    }

    /// Finalizes the configuration.
    #[must_use]
    pub fn build(self) -> Config {
        Config {
            profile: self.profile,
            max_input_bytes: self.max_input_bytes,
            max_depth: self.max_depth,
            estimator: self.estimator,
            min_saving_bps: self.min_saving_bps,
        }
    }
}

impl Default for ConfigBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// The frozen id of the encoder that produced a rendering.
///
/// Exposed in [`Stats`] so callers can attribute a result to an encoder without the
/// sealed [`Encoder`](crate::encoder) enum leaking into the public API.
///
/// The type is `#[non_exhaustive]`, so downstream crates cannot construct one — a
/// later version may add fields. Compare against the associated constants instead
/// ([`PASSTHROUGH`](Self::PASSTHROUGH), [`E1_MINIFY`](Self::E1_MINIFY),
/// [`E2_TABULAR`](Self::E2_TABULAR), [`E3_REFS`](Self::E3_REFS),
/// [`E4_JSONL`](Self::E4_JSONL),
/// [`E5_GRID`](Self::E5_GRID)); without them the derived `PartialEq` would be
/// unusable outside this crate, because there would be no way to build the
/// right-hand side. The wire id stays readable through the public field for ids a
/// given build does not name.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderId(
    /// The frozen id: `0` = passthrough, `1` = E1 minify, `2` = E2 tabular, `3` = E3 value
    /// dictionary, `4` = E4 JSON Lines, `5` = E5 grid. Reported
    /// out-of-band via [`Stats::encoder`]; v0.0.2's compressor always records
    /// `encoder_id = 0` in the archive header, since the archive is a passthrough blob.
    pub u8,
);

impl EncoderId {
    /// No encoder beat the input; the rendering is the original bytes (wire id `0`).
    pub const PASSTHROUGH: Self = Self(0);
    /// Whitespace minification (wire id `1`).
    pub const E1_MINIFY: Self = Self(1);
    /// Shape-deduplicated tabular re-encoding (wire id `2`).
    pub const E2_TABULAR: Self = Self(2);
    /// A value dictionary in front of the grid, or of minified JSON when no array fits
    /// a grid: repeated string values move into a legend and are written as `"$i"`
    /// references (wire id `3`). Offered only under [`Profile::Aggressive`].
    pub const E3_REFS: Self = Self(3);
    /// The tabular re-encoding applied to a JSON Lines input's records (wire id `4`).
    pub const E4_JSONL: Self = Self(4);
    /// The tabular re-encoding with a union header, flattened sub-objects and
    /// constant columns (wire id `5`).
    pub const E5_GRID: Self = Self(5);
}

/// What a compression pass achieved.
///
/// The `*_before` / `*_after` pairs describe the model-facing rendering; the ratios
/// are the headline numbers. A passthrough result reports both ratios as exactly
/// `1.0` — "couldn't compress" is a statistic, never an error.
///
/// On that path the `*_after` fields are *set* equal to their `*_before` counterparts
/// rather than measured. The passthrough rendering is the input itself, unframed, so
/// a measurement would give the same numbers: the `1.0` is exact, not a floor. (Before
/// the sentinel became `#tkfd1 <tag>`, a passthrough rendering carried an 18-byte
/// `raw` sentinel line these fields did not report.)
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct Stats {
    /// Byte length of the original input.
    pub bytes_before: usize,
    /// Byte length of the rendering. On the passthrough path this is *set* to
    /// `bytes_before` rather than measured, which is the rendering's length too —
    /// the rendering is the input there — and [`byte_ratio`](Stats::byte_ratio) is
    /// exactly `1.0`; see the type-level doc.
    pub bytes_after: usize,
    /// Estimated tokens of the original input, per the configured estimator.
    pub est_tokens_before: usize,
    /// Estimated tokens of the rendering. On the passthrough path this is *set* to
    /// `est_tokens_before` rather than measured, which is what the configured
    /// estimator charges for the rendering too, since the rendering is the input
    /// there; see the type-level doc.
    pub est_tokens_after: usize,
    /// Which encoder shaped the rendering.
    pub encoder: EncoderId,
    /// Id of the estimator that drove selection. Reported here only — the archive
    /// header's `tokenizer_id` (`format` field 4) is always `0` in v0.0.2.
    pub tokenizer_id: u16,
    /// The margin, in basis points of `est_tokens_before`, that this pass actually
    /// applied — the configured override if there was one, otherwise the estimator's
    /// declared [`over_claim_bps`](TokenEstimator::over_claim_bps), clamped to
    /// 10 000. Reported so a passthrough result is explainable after the fact: it
    /// says which bar was applied. It does *not* say whether anything hit that bar —
    /// [`gate_rejected_candidate`](Stats::gate_rejected_candidate) is the field that
    /// answers that.
    pub min_saving_bps: u32,
    /// Whether the do-no-harm gate refused at least one candidate rendering.
    ///
    /// `true` when some enabled encoder produced a rendering and the gate turned it
    /// down. The gate refuses for either of two reasons and this flag does not say
    /// which: the rendering was not a strict token win at all, or it was a win too
    /// small to clear [`min_saving_bps`](Stats::min_saving_bps), the estimator's
    /// [`framing_margin`](TokenEstimator::framing_margin) or its
    /// [`reencoding_margin`](TokenEstimator::reencoding_margin).
    ///
    /// `false` only when nothing was refused — every encoder the profile enabled
    /// either declined to render this input (E2 declines when no array qualifies) or
    /// produced a rendering the gate kept.
    ///
    /// Note what that does *not* say. An input the encoders cannot improve — an
    /// already-minified document, say — still reaches passthrough with this `true`:
    /// minification does render it, and the rendering then loses the strict
    /// comparison by the width of the sentinel line. Every profile enables E1 for a single
    /// document, and E1 declines only on a defensive path that valid JSON does not
    /// reach, so a passthrough artifact from [`compress`](Compressor::compress) of a
    /// single document reports `true` in practice. A JSON Lines input is the
    /// exception: its only candidate is the record encoder, which declines when no
    /// two records give E2 a table, and `Conservative` offers it no candidate at all,
    /// so a JSON Lines passthrough commonly reports `false`. What the flag separates
    /// in the field is the other case: a pass that
    /// *won* and still refused something, which says the winning encoder was not the
    /// only one that had a rendering to offer.
    ///
    /// It is a statistic about the pass, never an error.
    ///
    /// It is `true` exactly when some entry of [`candidates`](Stats::candidates) has the
    /// verdict [`NotAWin`](CandidateVerdict::NotAWin) or
    /// [`UnderMargin`](CandidateVerdict::UnderMargin); that list says which encoder
    /// was refused and for which of the two reasons.
    pub gate_rejected_candidate: bool,
    /// Fidelity of the reconstruction. Always [`Fidelity::Lossless`] in v0.0.2.
    pub fidelity: Fidelity,
    /// Every encoder the profile put forward for this input, in the order they were
    /// tried, and what became of each one.
    ///
    /// The order is the profile's: `Conservative` offers E1; `Balanced` E1, E2, E5;
    /// `Aggressive` E1, E2, E3, E5. A JSON Lines input is offered E4 alone under
    /// `Balanced` and `Aggressive`, and nothing under `Conservative`, so there the
    /// list is empty. Passthrough is the fallback and never appears.
    ///
    /// At most one entry is [`Won`](CandidateVerdict::Won), and one is exactly when
    /// [`encoder`](Stats::encoder) is not passthrough; its estimate is
    /// [`est_tokens_after`](Stats::est_tokens_after) and its length
    /// [`bytes_after`](Stats::bytes_after). Every estimate here was made by the
    /// estimator that drove selection, the one [`tokenizer_id`](Stats::tokenizer_id)
    /// names.
    pub candidates: Vec<Candidate>,
}

/// One encoder a pass put forward, and what the candidate rule made of it. See
/// [`Stats::candidates`].
///
/// `#[non_exhaustive]`, like [`Stats`]: only this crate builds one, and a later
/// version may add fields.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// The encoder.
    pub encoder: EncoderId,
    /// What became of its rendering.
    pub verdict: CandidateVerdict,
    /// Estimated tokens of its framed rendering — sentinel line included, as the gate
    /// priced it. `None` exactly when the verdict is
    /// [`Declined`](CandidateVerdict::Declined).
    pub est_tokens: Option<usize>,
    /// Byte length of its framed rendering. `None` exactly when the verdict is
    /// [`Declined`](CandidateVerdict::Declined).
    pub bytes: Option<usize>,
}

/// What the candidate rule made of one encoder's rendering. See [`Candidate`].
///
/// The two refusals are the two reasons the do-no-harm gate has; the gate compares
/// tokens only, so a refused rendering may well be shorter in bytes.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateVerdict {
    /// The encoder does not apply to this input and rendered nothing — E2 and E5 when
    /// no array qualifies, E3 when no repeated value pays for a legend entry, E4 when
    /// the records give E2 no table.
    Declined,
    /// Refused: the rendering was estimated at least as many tokens as the input.
    NotAWin,
    /// Refused: a strict win, but too small a one. It is smaller than
    /// [`Stats::min_saving_bps`] of the input estimate, or not below the input by the
    /// estimator's [`framing_margin`](TokenEstimator::framing_margin), or, for E2, E3 and
    /// E5, not below the minified text by its
    /// [`reencoding_margin`](TokenEstimator::reencoding_margin). The last two can happen
    /// at a `min_saving_bps` of 0.
    UnderMargin,
    /// Cleared the gate, and another candidate was preferred: a lower estimate, or an
    /// equal one with fewer bytes or, failing that, the lower encoder id.
    Lost,
    /// Cleared the gate and was preferred over every other candidate that did: the
    /// rendering this pass returned.
    Won,
}

impl Stats {
    /// `bytes_after / bytes_before`; `1.0` for passthrough (and for empty input).
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn byte_ratio(&self) -> f64 {
        if self.bytes_before == 0 {
            1.0
        } else {
            self.bytes_after as f64 / self.bytes_before as f64
        }
    }

    /// `est_tokens_after / est_tokens_before`; `1.0` for passthrough (and when the
    /// input estimates to zero tokens).
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn token_ratio(&self) -> f64 {
        if self.est_tokens_before == 0 {
            1.0
        } else {
            self.est_tokens_after as f64 / self.est_tokens_before as f64
        }
    }
}

/// The result of [`compress`](Compressor::compress): the model-facing rendering, the
/// recovery archive, and the [`Stats`] that describe the pass.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct Artifact {
    /// Text for model context. When an encoder won it is a sentinel line —
    /// `#tkfd1 <tag>` and a newline — followed by a token-reduced, canonicalized body,
    /// so not byte-identical to the input. On the passthrough path it is the input
    /// verbatim with no sentinel at all.
    ///
    /// The two cannot be confused: a JSON document or a JSON Lines record never opens
    /// with `#` (RFC 8259 allows only whitespace before a value, and `#` is not
    /// whitespace), so a rendering that opens with `#tkfd1 ` is framed and any other
    /// is the input itself. The frame is the **first line and only the first line**.
    /// The sentinel is written once, at the very start, and is never escaped out of
    /// the body, so a document that legitimately contains the sentinel's text carries
    /// it through: compressing a pretty-printed array holding the string
    /// `"#tkfd1 min"` yields a rendering whose sentinel line is `#tkfd1 min` and
    /// whose body holds that string too. A consumer that splits renderings apart must
    /// therefore cut at the first newline rather than search for the sentinel, and
    /// one that concatenates renderings must keep its own boundaries — scanning a
    /// concatenation for sentinels will find ones the body wrote.
    pub rendering: String,
    /// `TKFD` recovery blob that reconstructs the exact original via
    /// [`decompress`](Compressor::decompress).
    pub archive: Vec<u8>,
    /// What the pass achieved.
    pub stats: Stats,
}

/// The compression engine. Holds an immutable [`Config`]; every method is `&self`
/// and free of I/O, so one instance is safely shared across threads.
pub struct Compressor {
    config: Config,
}

impl Compressor {
    /// Builds a compressor from a finished [`Config`].
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    /// Compresses `input`, returning the rendering, its recovery archive, and stats.
    ///
    /// The pipeline is: reject oversize input, validate UTF-8, parse to a tape, run
    /// the encoder candidate rule to build the rendering, then frame a `TKFD`
    /// recovery archive around the original bytes.
    ///
    /// An input the parser rejects as one document with
    /// [`CompressError::InvalidJson`] is then tried as JSON Lines — one JSON value per
    /// line, blank lines skipped, at least two records (the rule is in the
    /// `ndjson` module). A recognised input is rendered by the record encoder
    /// ([`EncoderId::E4_JSONL`]) under `Balanced` and `Aggressive`, or passed through;
    /// `Conservative` always passes it through. Its archive holds the original bytes,
    /// as every archive does. An input that is not JSON Lines either is refused with
    /// the whole-input error, offset unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`CompressError::InputTooLarge`] past the configured byte ceiling,
    /// [`CompressError::NotUtf8`] for non-UTF-8 bytes, and
    /// [`CompressError::InvalidJson`] / [`CompressError::DepthExceeded`] for input
    /// the parser rejects. Every variant is recoverable: forward the original bytes.
    ///
    /// The `limit` an `InputTooLarge` reports is not always the ceiling configured here.
    /// From 4 GiB up the parser rejects the input on its own — tape spans are `u32`, so
    /// the longest input it addresses is `u32::MAX` bytes — and reports `u32::MAX`.
    /// That is reachable only by setting [`ConfigBuilder::max_input_bytes`] to 4 GiB or
    /// more, which raises nothing.
    pub fn compress(&self, input: &[u8]) -> Result<Artifact, CompressError> {
        // 1. Size guard — before any allocation or parsing.
        if input.len() > self.config.max_input_bytes {
            return Err(CompressError::InputTooLarge {
                size: input.len(),
                limit: self.config.max_input_bytes,
            });
        }

        // 2. UTF-8 validation. Core never repairs input.
        let text = core::str::from_utf8(input).map_err(|err| CompressError::NotUtf8 {
            byte_offset: err.valid_up_to(),
        })?;

        // 3. Parse to a lexeme-preserving tape (propagates InvalidJson / DepthExceeded).
        //    An input rejected as one document is tried as JSON Lines before the
        //    rejection stands; if that fails too, the whole-input error is returned.
        let parsed = match tape::parse(text, self.config.max_depth) {
            Ok(tape) => Parsed::Document(tape),
            Err(err @ CompressError::InvalidJson { .. }) => {
                match ndjson::records(text, self.config.max_depth) {
                    Some(records) => Parsed::Records(records),
                    None => return Err(err),
                }
            }
            Err(err) => return Err(err),
        };

        // 4. Candidate rule: pick the encoder whose framed rendering is the strictest
        //    token win, or fall back to passthrough at ratio 1.0.
        let estimator: &dyn TokenEstimator = &*self.config.estimator;
        let enabled = enabled_encoders(self.config.profile);
        //    An explicit override wins over the estimator's declared error budget;
        //    clamped because a margin above 100% is unsatisfiable by construction.
        let min_saving_bps = self
            .config
            .min_saving_bps
            .unwrap_or_else(|| estimator.over_claim_bps())
            .min(MAX_SAVING_BPS);
        let selection = match &parsed {
            Parsed::Document(tape) => {
                encoder::select(tape, text, estimator, enabled, min_saving_bps)
            }
            Parsed::Records(records) => encoder::select_records(
                &records.tape,
                &records.array,
                text,
                estimator,
                record_encoders(self.config.profile),
                min_saving_bps,
            ),
        };

        // 5. Recovery archive: a passthrough TKFD blob wrapping the original bytes.
        //    Only passthrough is byte-exact reversible, so the archive header always
        //    records encoder 0, the default tokenizer id, and no flags. The selected
        //    rendering encoder is reported in `Stats`, not here.
        let Ok(original_len) = u64::try_from(input.len()) else {
            // Unreachable where usize <= 64 bits; treat an unrepresentable length as
            // over-limit rather than panic.
            return Err(CompressError::InputTooLarge {
                size: input.len(),
                limit: self.config.max_input_bytes,
            });
        };
        let header = Header::new(
            Encoder::Passthrough.id(),
            0,
            Flags::default(),
            original_len,
            format::sha256(input),
        );
        let mut archive = Vec::with_capacity(input.len().saturating_add(64));
        header.encode_into(&mut archive);
        archive.extend_from_slice(input);

        // 6. Stats. Passthrough reports the input size as its "after" — exact, since
        //    its rendering is the input — so both ratios are 1.0; a winning encoder
        //    reports the framed rendering length.
        let is_passthrough = matches!(selection.encoder, Encoder::Passthrough);
        let bytes_before = input.len();
        let bytes_after = if is_passthrough {
            bytes_before
        } else {
            selection.rendering.len()
        };
        let stats = Stats {
            bytes_before,
            bytes_after,
            est_tokens_before: selection.est_tokens_before,
            est_tokens_after: selection.est_tokens_after,
            encoder: EncoderId(selection.encoder.id()),
            tokenizer_id: estimator.tokenizer_id(),
            min_saving_bps,
            gate_rejected_candidate: selection.gate_rejected_candidate,
            fidelity: Fidelity::Lossless,
            candidates: selection.candidates,
        };

        Ok(Artifact {
            rendering: selection.rendering,
            archive,
            stats,
        })
    }

    /// Reconstructs the exact original bytes from a `TKFD` recovery `archive`.
    ///
    /// Fail-closed: the header is decoded, the metadata is checked against the only
    /// values v0.0.2 writes (passthrough encoder, default tokenizer id, no flags),
    /// the payload length is cross-checked against the header, and the reconstructed
    /// bytes are verified against the header's `SHA-256` — only then are they
    /// returned. Any mismatch is an error; partially recovered bytes are never
    /// returned.
    ///
    /// # Errors
    ///
    /// Returns a [`DecompressError`]: [`BadMagic`](DecompressError::BadMagic),
    /// [`UnsupportedVersion`](DecompressError::UnsupportedVersion),
    /// [`ReservedBitsSet`](DecompressError::ReservedBitsSet),
    /// [`Corrupt`](DecompressError::Corrupt) for malformed framing or unexpected
    /// metadata — including a header length that disagrees with the bytes that
    /// follow it, which is framing and not integrity — or
    /// [`ChecksumMismatch`](DecompressError::ChecksumMismatch) when a payload of the
    /// right length does not match the recorded digest.
    pub fn decompress(&self, archive: &[u8]) -> Result<Vec<u8>, DecompressError> {
        let (header, payload_start) = Header::decode(archive)?;

        // v0.0.2 only ever writes a passthrough recovery blob: encoder 0, the default
        // tokenizer id, no flags. Anything else in a version-1 archive could not have
        // been produced by this build, so fail closed. Gating these fixed fields also
        // makes every header byte load-bearing against single-bit corruption.
        if header.encoder_id != Encoder::Passthrough.id() {
            return Err(DecompressError::Corrupt {
                byte_offset: ENCODER_ID_OFFSET,
            });
        }
        if header.tokenizer_id != 0 {
            return Err(DecompressError::Corrupt {
                byte_offset: TOKENIZER_ID_OFFSET,
            });
        }
        if header.flags != Flags::default() {
            return Err(DecompressError::Corrupt {
                byte_offset: FLAGS_OFFSET,
            });
        }

        let Some(payload) = archive.get(payload_start..) else {
            return Err(DecompressError::Corrupt {
                byte_offset: payload_start,
            });
        };

        let Ok(expected_len) = usize::try_from(header.original_len) else {
            return Err(DecompressError::Corrupt {
                byte_offset: ORIGINAL_LEN_OFFSET,
            });
        };
        if payload.len() != expected_len {
            // Framing, not integrity: the header's length field disagrees with the
            // bytes that follow it, and no digest has been computed at this point.
            // Reporting `ChecksumMismatch` here — as this branch used to — told a
            // truncated-file caller that the *content* failed verification, and
            // threw away the one thing `Corrupt` carries that would have located
            // the disagreement.
            return Err(DecompressError::Corrupt {
                byte_offset: ORIGINAL_LEN_OFFSET,
            });
        }

        // Verify the reconstructed original against the header digest before returning.
        format::verify_checksum(&header.checksum, payload)?;
        Ok(payload.to_vec())
    }

    /// Read a rendering back into the JSON it describes, under this compressor's
    /// [`Config`] limits: the decoded JSON may be at most
    /// [`ConfigBuilder::max_input_bytes`] plus 2 bytes long (the brackets of a JSON
    /// Lines records array) and nest at most [`ConfigBuilder::max_depth`] levels (one
    /// more for a records array). See [`decode`](mod@crate::decode) for what it
    /// returns and promises; the archive, through [`Compressor::decompress`], is still
    /// the only byte-exact path back.
    ///
    /// # Errors
    ///
    /// A [`DecodeError`] saying why `rendering` is not a rendering this build reads
    /// back.
    pub fn decode(&self, rendering: &[u8]) -> Result<Decoded, DecodeError> {
        decode::decode_with(
            rendering,
            self.config.max_input_bytes,
            self.config.max_depth,
        )
    }
}

/// The encoders a profile may put forward as candidates. [`Encoder::Passthrough`] is
/// always the fallback and is never listed.
fn enabled_encoders(profile: Profile) -> &'static [Encoder] {
    match profile {
        Profile::Conservative => CONSERVATIVE_ENCODERS,
        Profile::Balanced => FULL_ENCODERS,
        Profile::Aggressive => AGGRESSIVE_ENCODERS,
    }
}

/// The encoders a profile may put forward for a JSON Lines input. The record encoder
/// is E2's tabular re-encoding, so it is offered exactly where E2 is; under
/// [`Profile::Conservative`] there is no candidate and a JSON Lines input passes
/// through.
fn record_encoders(profile: Profile) -> &'static [Encoder] {
    match profile {
        Profile::Conservative => &[],
        Profile::Balanced | Profile::Aggressive => &[Encoder::E4Jsonl],
    }
}

/// What step 3 of [`Compressor::compress`] recognised the input as.
enum Parsed {
    /// One JSON document.
    Document(Tape),
    /// A JSON Lines input; see [`crate::ndjson`].
    Records(Records),
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::float_cmp,
        clippy::indexing_slicing,
        clippy::format_push_string
    )]

    use super::*;

    fn compressor() -> Compressor {
        Compressor::new(Config::default())
    }

    /// A homogeneous array of `n` same-shape objects — the E2 tabular target. The
    /// keys repeat `n` times in the input but are hoisted once in the rendering, so a
    /// modest `n` is a clear token win.
    fn homogeneous_array(n: usize) -> String {
        let mut s = String::from("[");
        for i in 0..n {
            if i > 0 {
                s.push(',');
            }
            s.push_str(&format!(
                "{{\"id\":{i},\"name\":\"item{i}\",\"active\":true}}"
            ));
        }
        s.push(']');
        s
    }

    /// A pretty-printed object with `n` members — the E1 minify target. Each
    /// 4-space-indented line is a whitespace token the heuristic charges.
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

    /// `depth` nested arrays around a single scalar, e.g. `[[[1]]]` for `depth == 3`.
    fn nested_arrays(depth: usize) -> String {
        let mut s = String::new();
        for _ in 0..depth {
            s.push('[');
        }
        s.push('1');
        for _ in 0..depth {
            s.push(']');
        }
        s
    }

    /// A spread of valid JSON: scalars, minimal and pretty objects, a homogeneous
    /// array, protected content, nesting, and varied number lexemes.
    fn corpus() -> Vec<String> {
        vec![
            "{\"a\":1}".to_owned(),
            "42".to_owned(),
            "\"hello\"".to_owned(),
            "[1,2,3]".to_owned(),
            "null".to_owned(),
            "true".to_owned(),
            "{\"log\":\"error[E0308]: mismatched types\"}".to_owned(),
            "{\"x\":[1,2,{\"y\":3}],\"z\":{\"w\":[true,false,null]}}".to_owned(),
            "[1.0,1e3,-0.5,2.5e10]".to_owned(),
            pretty_object(30),
            homogeneous_array(12),
        ]
    }

    #[test]
    fn passthrough_is_not_an_error_and_reports_ratio_one() {
        let c = compressor();
        // Each of these is already minimal: no encoder can beat it, so the candidate
        // rule returns passthrough at ratio 1.0 rather than an error.
        for input in ["{\"a\":1}", "42", "\"hi\"", "[1,2,3]", "null", "true"] {
            let art = c.compress(input.as_bytes()).unwrap();
            assert_eq!(
                art.stats.encoder,
                EncoderId(0),
                "expected passthrough for {input:?}"
            );
            assert_eq!(art.stats.byte_ratio(), 1.0, "byte_ratio for {input:?}");
            assert_eq!(art.stats.token_ratio(), 1.0, "token_ratio for {input:?}");
            // `fidelity` is set to `Lossless` unconditionally in v0.0.2, so asserting
            // the tag alone is true by construction and catches nothing. Assert what
            // the tag *claims* instead: the archive gives the input back byte for byte.
            assert!(matches!(art.stats.fidelity, Fidelity::Lossless));
            assert_eq!(
                c.decompress(&art.archive).unwrap(),
                input.as_bytes(),
                "Lossless was reported but the archive did not reproduce {input:?}"
            );
        }
    }

    #[test]
    fn do_no_harm_across_the_corpus() {
        let c = compressor();
        for input in corpus() {
            let art = c.compress(input.as_bytes()).unwrap();
            assert!(
                art.stats.est_tokens_after <= art.stats.est_tokens_before,
                "harm on {input:?}: {} > {}",
                art.stats.est_tokens_after,
                art.stats.est_tokens_before
            );
            assert!(art.stats.token_ratio() <= 1.0, "ratio > 1 on {input:?}");
        }
    }

    #[test]
    fn compress_then_decompress_reconstructs_every_sample() {
        let c = compressor();
        for input in corpus() {
            let art = c.compress(input.as_bytes()).unwrap();
            let restored = c.decompress(&art.archive).unwrap();
            assert_eq!(restored, input.as_bytes(), "roundtrip failed for {input:?}");
        }
    }

    /// The recovery archive is estimator-independent: the header hardcodes
    /// `tokenizer_id = 0` and copies the original bytes (see `compress`), so swapping
    /// the configured [`TokenEstimator`] — the *only* thing the opt-in `tiktoken`
    /// feature does — leaves the `TKFD` archive byte-identical even though the two
    /// estimators report different ids in [`Stats`]. This is a regression lock on the
    /// "non-format-affecting" contract, not a claim that the two estimators pick
    /// different encoders on this corpus (they need not): its value is that a future
    /// refactor leaking the estimator id into the archive would break it. The differing
    /// reported id (heuristic `0` vs cl100k `2`) is asserted below so archive-equality
    /// is a genuine invariant, not a config compared with itself.
    #[cfg(feature = "tiktoken")]
    #[test]
    fn estimator_choice_does_not_change_recovery_archive() {
        use crate::estimator::Cl100kEstimator;

        let heuristic = Compressor::new(Config::default());
        let exact = Compressor::new(
            Config::builder()
                .estimator(Arc::new(Cl100kEstimator::new().unwrap()))
                .build(),
        );
        for input in corpus() {
            let bytes = input.as_bytes();
            let a = heuristic.compress(bytes).unwrap();
            let b = exact.compress(bytes).unwrap();
            // The two configs really are different estimators: the reported id differs
            // (heuristic 0 vs cl100k 2). Without this the archive-equality assertion
            // would be vacuous — a config trivially matches itself.
            assert_eq!(a.stats.tokenizer_id, 0, "heuristic id for {input:?}");
            assert_eq!(b.stats.tokenizer_id, 2, "cl100k id for {input:?}");
            assert_eq!(
                a.archive, b.archive,
                "recovery archive diverged by estimator for {input:?}"
            );
            // Both archives must still reconstruct the exact original, and each must be
            // decodable by either compressor (recovery ignores the estimator entirely).
            assert_eq!(heuristic.decompress(&b.archive).unwrap(), bytes);
            assert_eq!(exact.decompress(&a.archive).unwrap(), bytes);
        }
    }

    /// The configured estimator genuinely drives *encoder selection*, not merely
    /// the reported id. On inputs sitting near the do-no-harm threshold, swapping
    /// the default heuristic for an exact `tiktoken` tokenizer changes which
    /// encoder wins — in both directions — which is the end-to-end payoff of the
    /// opt-in feature and the claim that
    /// `estimator_choice_does_not_change_recovery_archive` deliberately does *not*
    /// make. Two realistic shapes, verified against the exact `cl100k_base` /
    /// `o200k_base` tables (frozen vocabularies, as stable as the `"hello world"`
    /// anchor test):
    ///
    /// * **False positive** — a short list of one-key objects. The heuristic over-counts it
    ///   and picks the E5 grid; both exact tokenizers see that hoisting one short,
    ///   already-cheap key is not a token win and pass through. The exact gate
    ///   *suppresses* a transform the heuristic wrongly rated as helpful.
    /// * **False negative** — two rows with a constant column. The heuristic estimates
    ///   the grid at exactly the input and passes through; both exact tokenizers count it
    ///   one token cheaper. The exact gate *enables* a real win the heuristic missed.
    ///
    /// Whichever encoder wins, every estimator still honors do-no-harm
    /// (`token_ratio <= 1.0`) and every archive still reconstructs byte-for-byte
    /// under any config, because recovery ignores the estimator entirely.
    #[cfg(feature = "tiktoken")]
    #[test]
    fn exact_estimator_changes_encoder_selection_in_both_directions() {
        use crate::estimator::{Cl100kEstimator, O200kEstimator};

        let heuristic = Compressor::new(Config::default());
        let cl100k = Compressor::new(
            Config::builder()
                .estimator(Arc::new(Cl100kEstimator::new().unwrap()))
                .build(),
        );
        let o200k = Compressor::new(
            Config::builder()
                .estimator(Arc::new(O200kEstimator::new().unwrap()))
                .build(),
        );

        // False positive: heuristic picks E5 (id 5); both exact tokenizers pass
        // through (id 0). Selection diverges by estimator.
        let pos_input = "[{\"n\":9},{\"n\":0},{\"n\":9},{\"n\":3},{\"n\":8},{\"n\":5},{\"n\":6}]";
        let pos_heur = heuristic.compress(pos_input.as_bytes()).unwrap();
        let pos_cl = cl100k.compress(pos_input.as_bytes()).unwrap();
        let pos_o2 = o200k.compress(pos_input.as_bytes()).unwrap();
        assert_eq!(
            pos_heur.stats.encoder,
            EncoderId::E5_GRID,
            "heuristic should pick the grid on the small array"
        );
        assert_eq!(
            pos_cl.stats.encoder,
            EncoderId(0),
            "cl100k should suppress it back to passthrough"
        );
        assert_eq!(
            pos_o2.stats.encoder,
            EncoderId(0),
            "o200k should suppress it back to passthrough"
        );
        assert_ne!(
            pos_heur.stats.encoder, pos_cl.stats.encoder,
            "the exact gate must change the winning encoder"
        );

        // False negative: heuristic passes through (id 0); both exact tokenizers pick
        // the grid (id 5). Selection diverges the other way.
        let neg_input = r#"[{"b":9,"x_y":"x"},{"b":0,"x_y":"x"}]"#;
        let encoder = |c: &Compressor| c.compress(neg_input.as_bytes()).unwrap().stats.encoder;
        assert_eq!(encoder(&heuristic), EncoderId::PASSTHROUGH);
        assert_eq!(encoder(&cl100k), EncoderId::E5_GRID);
        assert_eq!(encoder(&o200k), EncoderId::E5_GRID);
        let neg_heur = heuristic.compress(neg_input.as_bytes()).unwrap();
        let neg_cl = cl100k.compress(neg_input.as_bytes()).unwrap();
        let neg_o2 = o200k.compress(neg_input.as_bytes()).unwrap();
        assert_ne!(
            neg_heur.stats.encoder, neg_cl.stats.encoder,
            "the exact gate must change the winning encoder"
        );

        // Invariants that hold irrespective of which encoder won: do-no-harm under
        // each estimator, and byte-exact recovery from every archive decoded by
        // any config (recovery never consults the estimator).
        for (input, artifacts) in [
            (pos_input, [&pos_heur, &pos_cl, &pos_o2]),
            (neg_input, [&neg_heur, &neg_cl, &neg_o2]),
        ] {
            for artifact in artifacts {
                assert!(
                    artifact.stats.token_ratio() <= 1.0,
                    "do-no-harm violated for {input:?}"
                );
                for engine in [&heuristic, &cl100k, &o200k] {
                    assert_eq!(
                        engine.decompress(&artifact.archive).unwrap(),
                        input.as_bytes(),
                        "recovery must be byte-exact and estimator-independent for {input:?}"
                    );
                }
            }
        }

        // The reported id attributes each outcome to the estimator that produced it.
        assert_eq!(pos_heur.stats.tokenizer_id, 0);
        assert_eq!(pos_cl.stats.tokenizer_id, 2);
        assert_eq!(pos_o2.stats.tokenizer_id, 3);
    }

    #[test]
    fn a_compressible_input_selects_an_encoder_and_still_reconstructs() {
        let c = compressor();
        // A homogeneous array is already whitespace-free, so E1 cannot win; E2 must
        // hoist its repeated keys. Either way a real encoder wins, and the archive
        // still recovers the exact original.
        let input = homogeneous_array(12);
        let art = c.compress(input.as_bytes()).unwrap();
        assert_ne!(
            art.stats.encoder,
            EncoderId(0),
            "expected a real encoder to win, got passthrough"
        );
        assert!(
            art.stats.token_ratio() < 1.0,
            "expected a token win, ratio {}",
            art.stats.token_ratio()
        );
        assert_eq!(c.decompress(&art.archive).unwrap(), input.as_bytes());
    }

    /// The frame is the first line and nothing else, and the body is free to contain
    /// the sentinel's own text.
    ///
    /// A consumer that looks for the sentinel anywhere but at the start would split
    /// this rendering in the wrong place, and nothing in the format stops a document
    /// from carrying that text: there is no escaping pass over the body. Pinned here so
    /// that the rule [`Artifact::rendering`] states stays a fact rather than a
    /// description of what happened to be true.
    #[test]
    fn a_body_may_contain_the_sentinel_the_frame_is_written_with() {
        let c = compressor();
        let items = vec!["\n    \"#tkfd1 min\""; 20].join(",");
        let input = format!("[{items}\n]");
        let art = c.compress(input.as_bytes()).unwrap();
        assert_eq!(art.stats.encoder, EncoderId::E1_MINIFY, "{}", art.rendering);

        let (frame, body) = art
            .rendering
            .split_once('\n')
            .expect("a rendering is a sentinel line and a body");
        assert_eq!(frame, "#tkfd1 min");
        assert!(
            body.contains("\"#tkfd1 min\""),
            "the body must carry the document's own sentinel text: {body:?}"
        );
        assert_eq!(
            art.rendering.matches("#tkfd1 min").count(),
            21,
            "one sentinel from the frame and twenty from the document: {}",
            art.rendering
        );
        assert_eq!(c.decompress(&art.archive).unwrap(), input.as_bytes());
    }

    #[test]
    fn minification_wins_on_pretty_printed_input() {
        let c = compressor();
        let input = pretty_object(30);
        let art = c.compress(input.as_bytes()).unwrap();
        assert_eq!(art.stats.encoder, EncoderId(1), "expected E1 minify to win");
        assert!(art.rendering.starts_with("#tkfd1 min\n"));
        assert_eq!(c.decompress(&art.archive).unwrap(), input.as_bytes());
    }

    #[test]
    fn oversized_input_is_rejected() {
        let cfg = Config::builder().max_input_bytes(4).build();
        let c = Compressor::new(cfg);
        let err = c.compress(b"{\"a\":1}").unwrap_err(); // 7 bytes
        assert!(matches!(
            err,
            CompressError::InputTooLarge { size: 7, limit: 4 }
        ));
    }

    #[test]
    fn non_utf8_input_is_rejected() {
        let c = compressor();
        // 0xFF is never a valid UTF-8 lead byte.
        let err = c.compress(&[0xFF, 0xFE, 0x00]).unwrap_err();
        assert!(matches!(err, CompressError::NotUtf8 { .. }));
    }

    #[test]
    fn too_deeply_nested_input_is_rejected() {
        let cfg = Config::builder().max_depth(3).build();
        let c = Compressor::new(cfg);
        // Eight nested arrays are comfortably past the depth-3 ceiling.
        let input = nested_arrays(8);
        let err = c.compress(input.as_bytes()).unwrap_err();
        assert!(
            matches!(err, CompressError::DepthExceeded { limit: 3, .. }),
            "got {err:?}"
        );
    }

    #[test]
    fn invalid_json_is_rejected() {
        let c = compressor();
        let err = c.compress(b"{\"a\":").unwrap_err();
        assert!(
            matches!(err, CompressError::InvalidJson { .. }),
            "got {err:?}"
        );
    }

    #[test]
    fn compression_is_deterministic() {
        let input = homogeneous_array(12);
        let a = compressor().compress(input.as_bytes()).unwrap();
        let b = compressor().compress(input.as_bytes()).unwrap();
        assert_eq!(a.archive, b.archive, "archive bytes are not deterministic");
        assert_eq!(a.rendering, b.rendering, "rendering is not deterministic");
        assert_eq!(a.stats.encoder, b.stats.encoder);
        assert_eq!(a.stats.est_tokens_after, b.stats.est_tokens_after);
    }

    /// Every single-bit flip, through the public entry point.
    ///
    /// `format`'s `any_single_bit_flip_is_rejected` drives a test-only decoder, so it
    /// proves the format admits no silent flip, not that `decompress` rejects one.
    #[test]
    fn decompress_rejects_every_single_bit_flip() {
        let c = compressor();
        let input = homogeneous_array(6);
        let archive = c.compress(input.as_bytes()).unwrap().archive;
        assert_eq!(c.decompress(&archive).unwrap(), input.as_bytes());
        for byte in 0..archive.len() {
            for bit in 0..8 {
                let mut flipped = archive.clone();
                flipped[byte] ^= 1 << bit;
                assert!(
                    c.decompress(&flipped).is_err(),
                    "flip at byte {byte} bit {bit} was accepted"
                );
            }
        }
    }

    #[test]
    fn decompress_fails_closed_on_corruption() {
        let c = compressor();
        let input = homogeneous_array(6);
        let art = c.compress(input.as_bytes()).unwrap();
        assert_eq!(c.decompress(&art.archive).unwrap(), input.as_bytes());

        // A flipped payload/checksum bit must not decode.
        let mut flipped = art.archive.clone();
        if let Some(last) = flipped.last_mut() {
            *last ^= 0x01;
        }
        assert!(c.decompress(&flipped).is_err(), "flipped bit accepted");

        // A truncated archive must not decode.
        let truncated = &art.archive[..art.archive.len() - 1];
        assert!(
            c.decompress(truncated).is_err(),
            "truncated archive accepted"
        );

        // Bad magic must not decode.
        assert!(matches!(
            c.decompress(b"NOPExxxxxxxx"),
            Err(DecompressError::BadMagic)
        ));
    }

    #[test]
    fn conservative_profile_keeps_the_tabular_encoder_out() {
        // A homogeneous array is E2's target, but Conservative does not enable E2, so
        // it stays passthrough (the array is already whitespace-free, so E1 can't win).
        let cfg = Config::builder().profile(Profile::Conservative).build();
        let c = Compressor::new(cfg);
        let input = homogeneous_array(12);
        let art = c.compress(input.as_bytes()).unwrap();
        assert_eq!(art.stats.encoder, EncoderId(0));
        // Balanced (default) does enable E2 and compresses the same input.
        let balanced = compressor().compress(input.as_bytes()).unwrap();
        assert_ne!(balanced.stats.encoder, EncoderId(0));
    }

    #[test]
    fn config_defaults_match_the_spec() {
        let cfg = Config::default();
        assert_eq!(cfg.profile, Profile::Balanced);
        assert_eq!(cfg.max_input_bytes, 16 * 1024 * 1024);
        assert_eq!(cfg.max_depth, 512);
        assert_eq!(cfg.estimator.tokenizer_id(), 0); // HeuristicEstimator
    }

    /// The estimator is a *selection* input, not an archive input. Swapping the cost
    /// model can change which encoder wins the candidate rule, but the archive is a
    /// passthrough recovery blob over the original bytes either way — so it stays
    /// byte-identical, and either compressor reconstructs the other's archive exactly.
    #[test]
    fn a_different_estimator_never_changes_the_archive() {
        let heuristic = compressor();
        let byte_len = Compressor::new(
            Config::builder()
                .estimator(Arc::new(crate::estimator::ByteLenEstimator))
                .build(),
        );

        for input in corpus() {
            let h = heuristic.compress(input.as_bytes()).unwrap();
            let b = byte_len.compress(input.as_bytes()).unwrap();

            assert_eq!(
                h.archive, b.archive,
                "archive diverged under a different estimator for {input:?}"
            );

            // The configured cost model is reported out of band on `Stats`; the header
            // records 0 whichever estimator drove selection.
            assert_eq!(h.stats.tokenizer_id, 0, "heuristic id for {input:?}");
            assert_eq!(b.stats.tokenizer_id, 1, "byte-len id for {input:?}");

            // Neither archive is bound to the compressor that produced it.
            assert_eq!(
                heuristic.decompress(&b.archive).unwrap(),
                input.as_bytes(),
                "heuristic could not expand the byte-len archive for {input:?}"
            );
            assert_eq!(
                byte_len.decompress(&h.archive).unwrap(),
                input.as_bytes(),
                "byte-len could not expand the heuristic archive for {input:?}"
            );
        }
    }

    /// `Compressor` is sans-io and shareable: callers are expected to hold one behind
    /// an `Arc` and compress from several threads. This fails to compile if either type
    /// loses the bound — for instance if the boxed estimator stopped requiring it.
    #[test]
    fn compressor_and_config_are_send_and_sync() {
        const fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Compressor>();
        assert_send_sync::<Config>();
    }

    /// The profile -> candidate-set map is part of the selection contract, so pin it
    /// directly instead of inferring it from one lucky input: swapping
    /// `Aggressive` onto the conservative set was previously invisible, because no
    /// test ever built an `Aggressive` compressor.
    #[test]
    fn enabled_encoders_are_frozen_per_profile() {
        assert_eq!(
            enabled_encoders(Profile::Conservative),
            [Encoder::E1Minify].as_slice()
        );
        assert_eq!(
            enabled_encoders(Profile::Balanced),
            [Encoder::E1Minify, Encoder::E2Tabular, Encoder::E5Grid].as_slice()
        );
        assert_eq!(
            enabled_encoders(Profile::Aggressive),
            [
                Encoder::E1Minify,
                Encoder::E2Tabular,
                Encoder::E3Refs,
                Encoder::E5Grid
            ]
            .as_slice()
        );
    }

    /// The order of the candidate slice is pinned above; this proves the pin is a
    /// determinism guard and not a behavioural claim. `prefers` breaks an estimate
    /// tie on fewer bytes and then the lower id, so reversing the slice must select the same
    /// encoder and emit the same bytes.
    #[test]
    fn selection_does_not_depend_on_candidate_order() {
        for input in corpus() {
            let parsed = tape::parse(&input, DEFAULT_MAX_DEPTH).unwrap();
            let estimator = HeuristicEstimator;
            let forward = encoder::select(
                &parsed,
                &input,
                &estimator,
                &[Encoder::E1Minify, Encoder::E2Tabular, Encoder::E5Grid],
                0,
            );
            let reversed = encoder::select(
                &parsed,
                &input,
                &estimator,
                &[Encoder::E5Grid, Encoder::E2Tabular, Encoder::E1Minify],
                0,
            );
            assert_eq!(forward.encoder, reversed.encoder, "on {input:?}");
            assert_eq!(forward.rendering, reversed.rendering, "on {input:?}");
            let aggressive = [
                Encoder::E1Minify,
                Encoder::E2Tabular,
                Encoder::E3Refs,
                Encoder::E5Grid,
            ];
            let mut backwards = aggressive;
            backwards.reverse();
            let forward = encoder::select(&parsed, &input, &estimator, &aggressive, 0);
            let reversed = encoder::select(&parsed, &input, &estimator, &backwards, 0);
            assert_eq!(forward.encoder, reversed.encoder, "on {input:?}");
            assert_eq!(forward.rendering, reversed.rendering, "on {input:?}");
        }
    }

    /// Aggressive must actually compress what Balanced compresses — the assertion the
    /// profile map above cannot make on its own. Without a repeated string value E3
    /// declines, so the two profiles agree byte for byte.
    #[test]
    fn aggressive_matches_balanced_without_a_repeated_value() {
        let input = homogeneous_array(12);
        let cfg = Config::builder().profile(Profile::Aggressive).build();
        let aggressive = Compressor::new(cfg).compress(input.as_bytes()).unwrap();
        let balanced = compressor().compress(input.as_bytes()).unwrap();
        assert_eq!(aggressive.stats.encoder, EncoderId::E5_GRID);
        assert_eq!(aggressive.rendering, balanced.rendering);
        assert_eq!(aggressive.archive, balanced.archive);
    }

    /// On repeated long values Aggressive selects the E3 value dictionary and Balanced
    /// does not offer it; the archive is the same passthrough blob under both.
    #[test]
    fn aggressive_selects_the_value_dictionary_on_repeated_values() {
        let a = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
        let b = "8899aabbccddeeff0011223344556677";
        let rows: Vec<String> = (0..12)
            .map(|i| {
                let (x, y) = if i % 3 == 0 { (a, b) } else { (b, a) };
                format!(r#"{{"n":{i},"caller":"{x}","assignee":"{y}"}}"#)
            })
            .collect();
        let input = format!("[{}]", rows.join(","));
        let cfg = Config::builder().profile(Profile::Aggressive).build();
        let aggressive = Compressor::new(cfg).compress(input.as_bytes()).unwrap();
        let balanced = compressor().compress(input.as_bytes()).unwrap();
        assert_eq!(aggressive.stats.encoder, EncoderId::E3_REFS);
        assert_eq!(balanced.stats.encoder, EncoderId::E5_GRID);
        assert!(
            aggressive.stats.est_tokens_after < balanced.stats.est_tokens_after,
            "{} vs {}",
            aggressive.stats.est_tokens_after,
            balanced.stats.est_tokens_after
        );
        let rendering = &aggressive.rendering;
        assert!(
            rendering.starts_with(
                "#tkfd1 refs\n#refs a value \"$N\" is a reference: replace it with entry N (from 0) of $= before reading the data\n$=["
            ),
            "{rendering}"
        );
        assert_eq!(aggressive.archive, balanced.archive);
        assert_eq!(
            compressor().decompress(&aggressive.archive).unwrap(),
            input.as_bytes()
        );
    }

    /// `Config::builder()` is documented as "seeded with the defaults", so a
    /// freshly built config must behave exactly like `Config::default()` — and the
    /// seed must be the *documented* values, not merely self-consistent ones.
    ///
    /// The suite builds configs both ways all over the place but never states that
    /// the two paths agree, and it never observes the shipped ceilings at all: only
    /// deliberately shrunk ones (`max_input_bytes(4)`, `max_depth(3)`) are probed,
    /// so the real 16 MiB / 512 defaults were unpinned.
    #[test]
    fn builder_seed_is_the_documented_default_config() {
        let built = Compressor::new(Config::builder().build());
        let defaulted = Compressor::new(Config::default());
        for input in corpus() {
            let a = built.compress(input.as_bytes()).unwrap();
            let b = defaulted.compress(input.as_bytes()).unwrap();
            assert_eq!(a.stats.encoder, b.stats.encoder, "encoder on {input:?}");
            assert_eq!(a.rendering, b.rendering, "rendering on {input:?}");
            assert_eq!(a.archive, b.archive, "archive on {input:?}");
        }

        // Seeded profile is Balanced, so the tabular encoders compete; Conservative
        // would pick E1. On this homogeneous array the E5 grid is the cheapest.
        let table = homogeneous_array(12);
        assert_eq!(
            built.compress(table.as_bytes()).unwrap().stats.encoder,
            EncoderId::E5_GRID,
            "the default profile must offer the grid encoder"
        );

        // Seeded byte ceiling is 16 MiB; the error reports the limit it applied.
        let over = vec![b' '; (16 * 1024 * 1024) + 1];
        let err = built.compress(&over).unwrap_err();
        assert!(
            matches!(
                err,
                CompressError::InputTooLarge {
                    size: 16_777_217,
                    limit: 16_777_216
                }
            ),
            "got {err:?}"
        );

        // Seeded depth ceiling is 512: 512 levels parse, 513 do not.
        assert!(
            built.compress(nested_arrays(512).as_bytes()).is_ok(),
            "512 nested levels must be within the default ceiling"
        );
        let deep = built.compress(nested_arrays(513).as_bytes()).unwrap_err();
        assert!(
            matches!(
                deep,
                CompressError::DepthExceeded {
                    depth: 513,
                    limit: 512
                }
            ),
            "got {deep:?}"
        );
    }

    /// `ConfigBuilder` implements `Default` and is re-exported from the crate root,
    /// so `ConfigBuilder::default()` is a public entry point — but nothing in the
    /// crate, the tests, or the docs ever calls it, and a mutation-testing tool
    /// never mutates a function named `new` or `default`. That left the whole
    /// `Default` path unmeasured: it could have drifted from `Config::builder()`
    /// without a single test noticing.
    ///
    /// Comparing the two builders field by field (rather than through compression
    /// output) pins every seeded knob, including the two that behaviour alone barely
    /// distinguishes: the estimator and the unset saving margin.
    #[test]
    fn the_default_builder_is_the_same_seed_as_config_builder() {
        let defaulted = ConfigBuilder::default().build();
        let seeded = Config::default();

        assert_eq!(defaulted.profile, seeded.profile);
        assert_eq!(defaulted.max_input_bytes, seeded.max_input_bytes);
        assert_eq!(defaulted.max_depth, seeded.max_depth);
        assert_eq!(
            defaulted.estimator.tokenizer_id(),
            seeded.estimator.tokenizer_id()
        );
        assert_eq!(defaulted.min_saving_bps, seeded.min_saving_bps);

        // Anchored to the documented values too, so the pair cannot drift together.
        assert_eq!(defaulted.profile, Profile::Balanced);
        assert_eq!(defaulted.max_input_bytes, 16 * 1024 * 1024);
        assert_eq!(defaulted.max_depth, 512);
        assert_eq!(defaulted.estimator.tokenizer_id(), 0); // HeuristicEstimator
        assert_eq!(defaulted.min_saving_bps, None);
    }

    /// The associated constants are the only way a downstream crate can name an
    /// encoder (`EncoderId` is `#[non_exhaustive]`), so their numeric values are
    /// public API. The rest of the suite compares against `EncoderId(0)` / `(1)`
    /// literals, which leaves the constants themselves unpinned.
    #[test]
    fn encoder_id_constants_are_the_wire_ids() {
        assert_eq!(EncoderId::PASSTHROUGH.0, 0);
        assert_eq!(EncoderId::E1_MINIFY.0, 1);
        assert_eq!(EncoderId::E2_TABULAR.0, 2);
        assert_eq!(EncoderId::E3_REFS.0, 3);
        assert_eq!(EncoderId::E4_JSONL.0, 4);
        assert_eq!(EncoderId::E5_GRID.0, 5);

        let c = compressor();
        assert_eq!(
            c.compress(b"42").unwrap().stats.encoder,
            EncoderId::PASSTHROUGH
        );
        assert_eq!(
            c.compress(pretty_object(30).as_bytes())
                .unwrap()
                .stats
                .encoder,
            EncoderId::E1_MINIFY
        );
        assert_eq!(
            c.compress(homogeneous_array(12).as_bytes())
                .unwrap()
                .stats
                .encoder,
            EncoderId::E5_GRID
        );
        // Two alternating shapes: E2 hoists each shape once, while the grid's
        // union header pays a `~` for every absent column on every row.
        let two_shapes = "[{\"id\":0,\"name\":\"n0\"},{\"code\":1,\"label\":\"l1\",\"ok\":true},{\"id\":2,\"name\":\"n2\"},{\"code\":3,\"label\":\"l3\",\"ok\":true},{\"id\":4,\"name\":\"n4\"},{\"id\":5,\"name\":\"n5\"},{\"id\":6,\"name\":\"n6\"}]";
        assert_eq!(
            c.compress(two_shapes.as_bytes()).unwrap().stats.encoder,
            EncoderId::E2_TABULAR
        );
    }

    #[test]
    fn the_applied_margin_is_reported_and_clamped_at_one_hundred_percent() {
        let input = pretty_object(30);
        let stats = |bps: u32| {
            Compressor::new(Config::builder().min_saving_bps(bps).build())
                .compress(input.as_bytes())
                .unwrap()
                .stats
        };
        // Below the ceiling the configured margin is reported verbatim.
        assert_eq!(stats(600).min_saving_bps, 600);
        // Above it the margin is clamped, so `Stats` reports the margin actually
        // applied rather than the caller's larger number. Clamping does not restore
        // compression: under this estimator 10 000 bps is unsatisfiable, so the pass
        // still falls back to passthrough — asserted immediately below. The one
        // estimator shape that *can* clear the ceiling is pinned separately, in
        // `a_zero_rating_estimator_reaches_the_clamped_ceiling`.
        assert_eq!(MAX_SAVING_BPS, 10_000);
        assert_eq!(stats(50_000).min_saving_bps, MAX_SAVING_BPS);
        assert_eq!(stats(50_000).encoder, EncoderId::PASSTHROUGH);
        // Unset, the reported margin is the estimator's declaration — 0 in v0.0.2,
        // which is what keeps E1's win on this input.
        let default_stats = compressor().compress(input.as_bytes()).unwrap().stats;
        assert_eq!(default_stats.min_saving_bps, 0);
        assert_eq!(default_stats.encoder, EncoderId::E1_MINIFY);
    }

    /// The one exception to "at or above the ceiling is passthrough for all inputs".
    ///
    /// That claim holds for every estimator this crate ships, because each rates the
    /// sentinel line above zero, so a framed rendering can never estimate to nothing.
    /// [`TokenEstimator`] is public, though, and a model rating a framed rendering at
    /// zero saves the whole input estimate — which clears a 100% bar with equality,
    /// not by exceeding it. Without this test the corrected wording on `MAX_SAVING_BPS`
    /// would be an unverified claim about a path nothing exercises.
    #[test]
    fn a_zero_rating_estimator_reaches_the_clamped_ceiling() {
        /// Rates by shape: the framed candidate always opens with the sentinel, the
        /// bare input never does. A cache-aware model treating an already-cached
        /// prefix as free is the realistic version of this.
        #[derive(Debug)]
        struct ZeroRatesFramed;
        impl TokenEstimator for ZeroRatesFramed {
            fn estimate(&self, text: &str) -> usize {
                if text.starts_with("#tkfd1 ") {
                    0
                } else {
                    text.len()
                }
            }
            fn tokenizer_id(&self) -> u16 {
                4243
            }
        }

        let input = pretty_object(30);
        let with = |bps: u32| {
            Compressor::new(
                Config::builder()
                    .estimator(Arc::new(ZeroRatesFramed))
                    .min_saving_bps(bps)
                    .build(),
            )
            .compress(input.as_bytes())
            .unwrap()
            .stats
        };

        // A caller asking for 500% gets the clamp, and the clamped bar is cleared: the
        // saving equals the whole input estimate. Unclamped, 50 000 bps would demand a
        // saving larger than the input estimate and no estimator could ever reach it,
        // so the clamp is what leaves this reachable at all.
        let clamped = with(50_000);
        assert_eq!(clamped.min_saving_bps, MAX_SAVING_BPS);
        assert_eq!(clamped.encoder, EncoderId::E1_MINIFY);
        assert_eq!(clamped.est_tokens_after, 0);

        // The ceiling asked for directly behaves the same — the estimator admits it,
        // not the clamp.
        assert_eq!(with(10_000).encoder, EncoderId::E1_MINIFY);

        // Vacuity guard: the shipped default rates the sentinel above zero, so the same
        // input at the same margin is passthrough. That contrast is the whole claim.
        let shipped = Compressor::new(Config::builder().min_saving_bps(10_000).build())
            .compress(input.as_bytes())
            .unwrap()
            .stats;
        assert_eq!(shipped.encoder, EncoderId::PASSTHROUGH);
        assert!(shipped.est_tokens_after > 0);
    }

    /// `min_saving_bps` reports the bar that was applied; this flag reports whether
    /// anything hit it. The bar reads the same either way, so neither field
    /// substitutes for the other.
    #[test]
    fn stats_report_whether_the_gate_actually_refused_something() {
        let input = pretty_object(30);

        // Refused: E1 has a ~11% win here, and a 100% bar turns it down.
        let refused = Compressor::new(Config::builder().min_saving_bps(10_000).build())
            .compress(input.as_bytes())
            .unwrap()
            .stats;
        assert_eq!(refused.encoder, EncoderId::PASSTHROUGH);
        assert!(refused.gate_rejected_candidate);

        // Won: same input, no bar. Nothing was refused, so the flag stays down even
        // though the pass ran every enabled encoder.
        let won = compressor().compress(input.as_bytes()).unwrap().stats;
        assert_eq!(won.encoder, EncoderId::E1_MINIFY);
        assert!(!won.gate_rejected_candidate);
    }

    /// The flag's `false` case is narrower than it reads, and the field's own doc got
    /// it wrong first time round: it claimed that an input with no whitespace to strip
    /// and no array to tabularize reaches passthrough with the flag down. It does not.
    /// E1 renders such an input anyway, the framed rendering then loses the strict
    /// comparison by the width of the sentinel, and that refusal is precisely what the
    /// flag records — at a margin of zero, with nothing configured. Pinned here so the
    /// doc cannot drift back to the comfortable version.
    #[test]
    fn an_already_minimal_document_still_reports_a_refused_candidate() {
        for input in ["{\"a\":1}", "[1,2,3]", "{}", "\"s\"", "1"] {
            let stats = compressor().compress(input.as_bytes()).unwrap().stats;
            assert_eq!(stats.encoder, EncoderId::PASSTHROUGH, "{input:?}");
            assert_eq!(stats.min_saving_bps, 0, "{input:?}");
            assert!(
                stats.gate_rejected_candidate,
                "nothing to compress in {input:?}, but a candidate was still refused"
            );
        }
    }

    /// A custom estimator must be the one actually consulted, must have its declared
    /// over-claim adopted as the default margin, and must be named in `Stats`. None
    /// of the three was covered: no test in the workspace built a `Config` with a
    /// non-default estimator.
    #[test]
    fn the_configured_estimator_drives_and_labels_selection() {
        /// The shipped heuristic, but declaring a 90% error budget.
        #[derive(Debug)]
        struct CautiousHeuristic;
        impl TokenEstimator for CautiousHeuristic {
            fn estimate(&self, text: &str) -> usize {
                HeuristicEstimator.estimate(text)
            }
            fn tokenizer_id(&self) -> u16 {
                4242
            }
            fn over_claim_bps(&self) -> u32 {
                9_000
            }
        }

        let input = pretty_object(30);
        let cfg = Config::builder()
            .estimator(Arc::new(CautiousHeuristic))
            .build();
        let stats = Compressor::new(cfg)
            .compress(input.as_bytes())
            .unwrap()
            .stats;
        assert_eq!(
            stats.tokenizer_id, 4242,
            "Stats must report the configured estimator, not the default"
        );
        assert_eq!(
            stats.min_saving_bps, 9_000,
            "an unset margin must fall back to the estimator's declared over-claim"
        );
        assert_eq!(
            stats.encoder,
            EncoderId::PASSTHROUGH,
            "a 90% bar must refuse E1's ~11% win on this input"
        );
    }

    /// The size guard is `>`, so an input of exactly `max_input_bytes` is accepted.
    /// `oversized_input_is_rejected` only probes 7 bytes against a limit of 4, which
    /// leaves the boundary itself untested in both directions.
    #[test]
    fn input_of_exactly_the_ceiling_is_accepted() {
        let input = b"{\"a\":1}"; // 7 bytes
        let at_limit = Config::builder().max_input_bytes(input.len()).build();
        assert!(
            Compressor::new(at_limit).compress(input).is_ok(),
            "an input of exactly max_input_bytes must be accepted"
        );
        let below = Config::builder().max_input_bytes(input.len() - 1).build();
        assert!(matches!(
            Compressor::new(below).compress(input),
            Err(CompressError::InputTooLarge { size: 7, limit: 6 })
        ));
    }

    /// `decompress` gates each fixed header field separately and aims a `Corrupt` at
    /// the field it rejected. The suite proved the *rejection* but never the offset,
    /// so all three field offsets could be shifted silently.
    #[test]
    fn decompress_names_the_header_field_it_rejected() {
        // Frozen TKFD layout: magic[0..4] | version[4] | encoder_id[5] |
        // tokenizer_id[6..8] | flags[8..10] | original_len varint | checksum[32].
        assert_eq!(ENCODER_ID_OFFSET, 5);
        assert_eq!(TOKENIZER_ID_OFFSET, 6);
        assert_eq!(FLAGS_OFFSET, 8);
        // `ORIGINAL_LEN_OFFSET` aims the `Corrupt` for an `original_len` that does not
        // fit a `usize`. That conversion cannot fail where `usize` is 64 bits, so the
        // branch is unreachable on every target this workspace builds for and no test
        // can exercise it. Pinning the constant is a layout guard only — it is NOT
        // behavioural coverage of that branch.
        assert_eq!(ORIGINAL_LEN_OFFSET, 10);

        let c = compressor();
        let art = c.compress(b"{\"a\":1}").unwrap();
        let corrupt_at = |index: usize, value: u8| {
            let mut a = art.archive.clone();
            a[index] = value;
            c.decompress(&a)
        };
        assert!(
            matches!(
                corrupt_at(ENCODER_ID_OFFSET, 1),
                Err(DecompressError::Corrupt { byte_offset: 5 })
            ),
            "encoder_id"
        );
        assert!(
            matches!(
                corrupt_at(TOKENIZER_ID_OFFSET, 1),
                Err(DecompressError::Corrupt { byte_offset: 6 })
            ),
            "tokenizer_id, low byte"
        );
        assert!(
            matches!(
                corrupt_at(TOKENIZER_ID_OFFSET + 1, 1),
                Err(DecompressError::Corrupt { byte_offset: 6 })
            ),
            "tokenizer_id, high byte: the offset names the field, not the byte"
        );
        // Bit 0 of `flags` is a defined flag (`has_sidecar`), so the header decodes
        // and is then refused by the metadata gate rather than as a reserved bit.
        assert!(
            matches!(
                corrupt_at(FLAGS_OFFSET, 0b0001),
                Err(DecompressError::Corrupt { byte_offset: 8 })
            ),
            "flags"
        );
    }

    /// `Corrupt.byte_offset` can equal `archive.len()` but never exceed it: each
    /// decode site reports either a byte it read, the first byte it found missing
    /// (which, read in order, is exactly the length), or the end of a slice it has
    /// just required to exist. Driven over every truncation of a real archive, three
    /// byte values at every position, and the ten-`0x80` length field that reports
    /// byte 20 on a 20-byte file.
    #[test]
    fn corrupt_offset_never_exceeds_the_archive_length() {
        let c = compressor();
        let art = c.compress(b"{\"k\":\"hello\"}").unwrap();
        let mut cases: Vec<Vec<u8>> = (0..=art.archive.len())
            .map(|n| art.archive[..n].to_vec())
            .collect();
        for index in 0..art.archive.len() {
            for value in [0x00, 0x80, 0xFF] {
                let mut a = art.archive.clone();
                a[index] = value;
                cases.push(a);
            }
        }
        let mut ten = b"TKFD\x01\x00\x00\x00\x00\x00".to_vec();
        ten.extend_from_slice(&[0x80; 10]);
        cases.push(ten.clone());

        let mut at_end = 0;
        for archive in &cases {
            if let Err(DecompressError::Corrupt { byte_offset }) = c.decompress(archive) {
                assert!(
                    byte_offset <= archive.len(),
                    "offset {byte_offset} past a {}-byte archive",
                    archive.len()
                );
                if byte_offset == archive.len() {
                    at_end += 1;
                }
            }
        }
        // The bound is reached, so "equal" is not vacuous.
        assert!(at_end > 0);
        assert!(matches!(
            c.decompress(&ten),
            Err(DecompressError::Corrupt { byte_offset: 20 })
        ));
    }

    /// A payload whose length disagrees with the header is **framing**, and the two
    /// failures have to stay distinguishable.
    ///
    /// This test previously pinned the opposite — `ChecksumMismatch` — and its own
    /// comment argued that a length disagreement "is an integrity failure, not
    /// framing corruption". That is backwards, and the code agreed with it: the
    /// branch returns before any digest is computed, so it reported that content
    /// failed verification that was never verified, and threw away the `byte_offset`
    /// that would have said which field disagreed. A user truncating a file mid-copy
    /// was told their data was corrupt rather than their file was short.
    ///
    /// Both directions are pinned here, because only one of them can be reached by
    /// accident: a short or long archive is framing, while a payload of exactly the
    /// right length that hashes differently is the genuine integrity case and must
    /// still be `ChecksumMismatch`. Collapsing either into the other loses the
    /// distinction that makes the diagnostic worth reading.
    /// `decompress_fails_closed_on_corruption` only asserts `is_err()`, so nothing
    /// else holds the variant in place.
    #[test]
    fn a_payload_length_mismatch_is_framing_and_a_bad_digest_is_integrity() {
        let c = compressor();
        let art = c.compress(homogeneous_array(6).as_bytes()).unwrap();

        let truncated = &art.archive[..art.archive.len() - 1];
        assert!(
            matches!(
                c.decompress(truncated),
                Err(DecompressError::Corrupt {
                    byte_offset: ORIGINAL_LEN_OFFSET
                })
            ),
            "a short payload is framing, and the offset names the length field: {:?}",
            c.decompress(truncated)
        );

        let mut overlong = art.archive.clone();
        overlong.push(0x00);
        assert!(
            matches!(
                c.decompress(&overlong),
                Err(DecompressError::Corrupt {
                    byte_offset: ORIGINAL_LEN_OFFSET
                })
            ),
            "a long payload is framing too: {:?}",
            c.decompress(&overlong)
        );

        // Flip one byte of the payload without changing its length. The length gate
        // passes, the digest does not, and this is the only path that may say so.
        let mut flipped = art.archive.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 0xFF;
        assert!(
            matches!(
                c.decompress(&flipped),
                Err(DecompressError::ChecksumMismatch)
            ),
            "a right-length payload that hashes differently is integrity: {:?}",
            c.decompress(&flipped)
        );
    }

    /// Pins the category claim `fuzz/README.md` and the `decompress` fuzz target
    /// both rest on: every rejection a reader can return is reachable from bytes a
    /// fuzzer could emit, so the target's second half — editing an archive
    /// `compress` really wrote — buys an accepted archive and no rejection the first
    /// half cannot reach.
    ///
    /// Nothing here calls `compress`. That is the whole point: every other test in
    /// this crate that reaches `ChecksumMismatch` starts from an archive `compress`
    /// wrote and then edits it, which is the second half, and the sentence those two
    /// documents state is about the first. A mismatching digest is the cheap
    /// direction — a zeroed checksum field over a payload of the recorded length
    /// reaches it — while an *accepted* archive is what asks the fuzzer for a correct
    /// SHA-256 of its own payload. The last assertion hands the same framing exactly
    /// that, and gets the payload back, so which direction the digest costs is
    /// measured here rather than argued in the two documents.
    ///
    /// The `match` is exhaustive on purpose. `DecompressError` is
    /// `#[non_exhaustive]`, which binds other crates and not this one, so a sixth
    /// variant stops this test compiling until it is given a fixture here — or until
    /// the prose in those two files is narrowed to the variants that do have one.
    #[test]
    fn every_decompress_rejection_is_reachable_from_hand_built_bytes() {
        fn label(err: &DecompressError) -> &'static str {
            match err {
                DecompressError::BadMagic => "BadMagic",
                DecompressError::UnsupportedVersion { .. } => "UnsupportedVersion",
                DecompressError::Corrupt { .. } => "Corrupt",
                DecompressError::ChecksumMismatch => "ChecksumMismatch",
                DecompressError::ReservedBitsSet => "ReservedBitsSet",
            }
        }

        /// A header as `format` lays it out, followed by a payload of the length it
        /// records — assembled from the two public pieces, never from `compress`.
        fn hand_built(payload: &[u8], checksum: [u8; 32]) -> Vec<u8> {
            let mut bytes = Vec::new();
            let len = u64::try_from(payload.len()).unwrap();
            Header::new(0, 0, Flags::default(), len, checksum).encode_into(&mut bytes);
            bytes.extend_from_slice(payload);
            bytes
        }

        // Framing this build accepts, over a digest it cannot: the only thing wrong
        // with these bytes is the checksum.
        const PAYLOAD: &[u8] = br#"{"a":1}"#;
        let bad_digest = hand_built(PAYLOAD, [0u8; 32]);

        let version = format::MAGIC.len();
        let mut version_zero = bad_digest.clone();
        version_zero[version] = 0;
        let mut version_two = bad_digest.clone();
        version_two[version] = 2;
        let mut reserved = bad_digest.clone();
        reserved[FLAGS_OFFSET] |= 0b0000_1000;

        let fixtures = [
            ("BadMagic", b"XXXX and then some bytes".to_vec()),
            ("UnsupportedVersion", version_two),
            ("Corrupt", version_zero),
            ("ChecksumMismatch", bad_digest),
            ("ReservedBitsSet", reserved),
        ];

        let mut reached = Vec::new();
        for (expected, bytes) in &fixtures {
            let err = compressor()
                .decompress(bytes)
                .expect_err("hand-built bytes must be refused");
            assert_eq!(
                label(&err),
                *expected,
                "the fixture written for {expected} reached {err:?}"
            );
            reached.push(label(&err));
        }
        reached.sort_unstable();
        reached.dedup();
        assert_eq!(
            reached.len(),
            fixtures.len(),
            "two fixtures reached the same variant, so one variant has none: {reached:?}"
        );

        // The same framing over the digest it records is *accepted*. That is what
        // makes the mismatch the cheap direction and pins which way the digest
        // costs: `Ok` is the outcome that asks for a correct SHA-256 of the payload,
        // and a wrong one is free.
        let accepted = compressor()
            .decompress(&hand_built(PAYLOAD, format::sha256(PAYLOAD)))
            .expect("hand-built framing over the recorded digest must be accepted");
        assert_eq!(accepted.as_slice(), PAYLOAD);
    }

    /// A *well-formed* ten-byte length field is not a varint fault: nine continuation
    /// bytes and a `0x01` decode to 2^63, and what refuses the archive is the length
    /// gate in `decompress`, at `ORIGINAL_LEN_OFFSET`. The rustdoc on
    /// `DecompressError::Corrupt` and the CLI README's section on
    /// `archive corrupted at byte N` both state that offset, and until this test
    /// nothing asserted it. `leb128_overflow_rejected` in `format.rs`
    /// builds the very same field, but it stops at `Header::decode`, which succeeds
    /// and so never reaches the gate; and
    /// `a_payload_length_mismatch_is_framing_and_a_bad_digest_is_integrity` reaches
    /// the same offset by truncating and by appending, neither of which widens the
    /// length field at all. It was one of several published offsets no test held;
    /// `format.rs` and the CLI's `expand_names_the_corrupt_offsets_the_readme_quotes`
    /// hold the others.
    #[test]
    fn a_well_formed_ten_byte_length_is_refused_at_the_length_field() {
        let c = compressor();
        // Deliberately smaller than the framing test's fixture: under 128 bytes the
        // ULEB128 length is a single byte, which is what makes the splice below a
        // one-for-ten replacement with a known payload start. The assertion holds
        // that property rather than trusting the arithmetic.
        let art = c.compress(homogeneous_array(2).as_bytes()).unwrap();
        assert!(
            art.archive[ORIGINAL_LEN_OFFSET] < 0x80,
            "fixture's length field is not a single byte"
        );

        // Nine continuation bytes and a `0x01`: 2^63, the smallest value that needs a
        // tenth byte, and more payload than any archive could carry.
        let mut widened = art.archive[..ORIGINAL_LEN_OFFSET].to_vec();
        widened.extend_from_slice(&[0x80u8; 9]);
        widened.push(0x01);
        widened.extend_from_slice(&art.archive[ORIGINAL_LEN_OFFSET + 1..]);
        assert_eq!(widened.len(), art.archive.len() + 9);

        // The point of the fixture: the varint layer is content with these ten bytes,
        // so the refusal below cannot be coming from it. Were the tenth byte `0x02`
        // this would be `Corrupt` at 19 instead, and the test would prove nothing
        // that `leb128_overflow_rejected` does not already prove.
        let (header, _) = Header::decode(&widened).unwrap();
        assert_eq!(header.original_len, 1u64 << 63);

        assert!(
            matches!(
                c.decompress(&widened),
                Err(DecompressError::Corrupt {
                    byte_offset: ORIGINAL_LEN_OFFSET
                })
            ),
            "a ten-byte length that decodes is framing at the length field, not a \
             varint fault at the tenth byte: {:?}",
            c.decompress(&widened)
        );
    }

    /// `Stats` is never built with a zero denominator by `compress` (empty input is
    /// invalid JSON), so the ratio guards and their orientation were unreachable from
    /// the public path and completely untested. Build `Stats` directly.
    #[test]
    fn ratios_are_after_over_before_and_report_no_change_on_a_zero_denominator() {
        let mk = |bytes_before, bytes_after, est_before, est_after| Stats {
            bytes_before,
            bytes_after,
            est_tokens_before: est_before,
            est_tokens_after: est_after,
            encoder: EncoderId::PASSTHROUGH,
            tokenizer_id: 0,
            min_saving_bps: 0,
            gate_rejected_candidate: false,
            fidelity: Fidelity::Lossless,
            candidates: Vec::new(),
        };
        // Orientation: after / before, so a real saving reads below 1.
        assert_eq!(mk(100, 25, 80, 20).byte_ratio(), 0.25);
        assert_eq!(mk(100, 25, 80, 20).token_ratio(), 0.25);
        // A zero denominator reports "no change" — never 0.0, which would read as a
        // 100% saving, and never NaN.
        assert_eq!(mk(0, 0, 0, 0).byte_ratio(), 1.0);
        assert_eq!(mk(0, 0, 0, 0).token_ratio(), 1.0);
    }

    /// The passthrough rendering is the input itself — no sentinel line — so the
    /// `1.0` ratios `Stats` reports on passthrough are exact, not a convention.
    ///
    /// Until the frame fix, passthrough was rendered behind an 18-byte
    /// `⟦tkfd:v1:raw⟧` line that cost 10 estimated tokens (11 when the input opened
    /// with exactly one whitespace character) which `Stats` did not report. Both
    /// inputs that measured those two costs are kept here: each must now cost nothing.
    #[test]
    fn a_passthrough_rendering_is_the_input_and_costs_what_the_stats_report() {
        let c = compressor();
        let est = HeuristicEstimator;
        for input in ["{\"a\":1}", " {\"a\":1}"] {
            let art = c.compress(input.as_bytes()).unwrap();
            assert_eq!(art.stats.encoder, EncoderId::PASSTHROUGH, "{input:?}");
            assert_eq!(art.rendering, input, "{input:?}");
            // What Stats says: nothing changed.
            assert_eq!(art.stats.est_tokens_after, art.stats.est_tokens_before);
            assert_eq!(art.stats.token_ratio(), 1.0);
            assert_eq!(art.stats.byte_ratio(), 1.0);
            // What the model is actually charged: the same.
            assert_eq!(art.rendering.len(), art.stats.bytes_after, "{input:?}");
            assert_eq!(
                est.estimate(&art.rendering),
                art.stats.est_tokens_after,
                "{input:?}"
            );
        }
    }

    /// Four objects pretty-printed one per line: E1, E2 and E5 all clear the gate. E2 and
    /// E5 are estimated alike, and E5 is the shorter of the two.
    const PRETTY_ROWS: &str = "[\n  {\"id\": 1, \"name\": \"a\"},\n  {\"id\": 2, \"name\": \"b\"},\n  {\"id\": 3, \"name\": \"c\"},\n  {\"id\": 4, \"name\": \"d\"}\n]";

    /// Four JSON Lines records that E4 renders as a table.
    const FOUR_RECORDS: &str = "{\"x_y\":8}\n{\"x_y\":3}\n{\"x_y\":3}\n{\"x_y\":9}\n";

    fn stats_under(profile: Profile, min_saving_bps: Option<u32>, input: &str) -> Stats {
        let mut builder = Config::builder().profile(profile);
        if let Some(bps) = min_saving_bps {
            builder = builder.min_saving_bps(bps);
        }
        Compressor::new(builder.build())
            .compress(input.as_bytes())
            .unwrap()
            .stats
    }

    /// `(encoder id, verdict, estimate, bytes)` per candidate, for comparing whole lists.
    fn rows(stats: &Stats) -> Vec<(u8, CandidateVerdict, Option<usize>, Option<usize>)> {
        stats
            .candidates
            .iter()
            .map(|c| (c.encoder.0, c.verdict, c.est_tokens, c.bytes))
            .collect()
    }

    /// One fixture per verdict, with the heuristic estimates and framed byte lengths
    /// pinned — the numbers `stats --explain` prints.
    #[test]
    fn the_candidates_name_every_verdict_the_rule_reaches() {
        use CandidateVerdict::{Declined, Lost, NotAWin, UnderMargin, Won};

        // Already minimal: E1 renders and loses by its sentinel line; no array, so
        // E2 and E5 decline.
        let minimal = stats_under(Profile::Balanced, None, "{\"a\":1}");
        assert_eq!(minimal.encoder, EncoderId::PASSTHROUGH);
        assert_eq!(
            rows(&minimal),
            [
                (1, NotAWin, Some(10), Some(18)),
                (2, Declined, None, None),
                (5, Declined, None, None),
            ]
        );

        // All three clear the gate. E2 and E5 tie on the estimate, and the shorter wins.
        let won = stats_under(Profile::Balanced, None, PRETTY_ROWS);
        assert_eq!(won.est_tokens_before, 54);
        assert_eq!(won.encoder, EncoderId::E5_GRID);
        assert_eq!(
            rows(&won),
            [
                (1, Lost, Some(41), Some(92)),
                (2, Lost, Some(32), Some(64)),
                (5, Won, Some(32), Some(53)),
            ]
        );
        assert_eq!((won.est_tokens_after, won.bytes_after), (32, 53));

        // A 100% margin refuses all three strict wins for the second reason.
        let margin = stats_under(Profile::Balanced, Some(10_000), PRETTY_ROWS);
        assert_eq!(margin.encoder, EncoderId::PASSTHROUGH);
        assert_eq!(
            rows(&margin),
            [
                (1, UnderMargin, Some(41), Some(92)),
                (2, UnderMargin, Some(32), Some(64)),
                (5, UnderMargin, Some(32), Some(53)),
            ]
        );

        // Aggressive tries E3 in id order between E2 and E5; with no repeated string
        // value it declines.
        let aggressive = stats_under(Profile::Aggressive, None, PRETTY_ROWS);
        assert_eq!(
            rows(&aggressive),
            [
                (1, Lost, Some(41), Some(92)),
                (2, Lost, Some(32), Some(64)),
                (3, Declined, None, None),
                (5, Won, Some(32), Some(53)),
            ]
        );

        // JSON Lines: E4 alone, and nothing at all under Conservative.
        assert_eq!(
            rows(&stats_under(Profile::Balanced, None, FOUR_RECORDS)),
            [(4, Won, Some(24), Some(44))]
        );
        assert_eq!(
            rows(&stats_under(Profile::Conservative, None, FOUR_RECORDS)),
            []
        );
    }

    /// Six one-key rows. The grid is estimated at 28 tokens against 30, and costs 28 `o200k`
    /// tokens against 26.
    const SIX_ROWS: &str = r#"[{"n":1},{"n":2},{"n":4},{"n":7},{"n":4},{"n":8}]"#;

    /// Both table renderings of a small list are strict wins by the estimate, and both
    /// are under the heuristic's re-encoding margin at a minimum saving of 0.
    #[test]
    fn a_small_table_is_refused_under_the_reencoding_margin() {
        use CandidateVerdict::{NotAWin, UnderMargin};
        for bps in [None, Some(0)] {
            let stats = stats_under(Profile::Balanced, bps, SIX_ROWS);
            assert_eq!(stats.encoder, EncoderId::PASSTHROUGH);
            assert_eq!(stats.est_tokens_before, 30);
            assert_eq!(stats.min_saving_bps, 0);
            assert!(stats.gate_rejected_candidate);
            assert_eq!(
                rows(&stats),
                [
                    (1, NotAWin, Some(35), Some(60)),
                    (2, UnderMargin, Some(28), Some(50)),
                    (5, UnderMargin, Some(28), Some(37)),
                ]
            );
        }
    }

    /// What `Stats::candidates` promises about the rest of `Stats`, read back over the
    /// corpus, the fixtures above, every profile and three margins.
    #[test]
    fn the_candidates_agree_with_the_rest_of_the_stats() {
        let mut inputs = corpus();
        inputs.push(PRETTY_ROWS.to_owned());
        inputs.push(FOUR_RECORDS.to_owned());
        inputs.push(SIX_ROWS.to_owned());
        for input in &inputs {
            let records = input == FOUR_RECORDS;
            for profile in [
                Profile::Conservative,
                Profile::Balanced,
                Profile::Aggressive,
            ] {
                for bps in [None, Some(0), Some(10_000)] {
                    let stats = stats_under(profile, bps, input);
                    let at = || format!("{profile:?} {bps:?} {input:?}");
                    let offered = if records {
                        record_encoders(profile)
                    } else {
                        enabled_encoders(profile)
                    };
                    let tried: Vec<u8> = stats.candidates.iter().map(|c| c.encoder.0).collect();
                    let expected: Vec<u8> = offered.iter().map(|e| e.id()).collect();
                    assert_eq!(tried, expected, "order, {}", at());

                    let won: Vec<&Candidate> = stats
                        .candidates
                        .iter()
                        .filter(|c| c.verdict == CandidateVerdict::Won)
                        .collect();
                    if stats.encoder == EncoderId::PASSTHROUGH {
                        assert!(won.is_empty(), "{}", at());
                    } else {
                        assert_eq!(won.len(), 1, "{}", at());
                        assert_eq!(won[0].encoder, stats.encoder, "{}", at());
                        assert_eq!(won[0].est_tokens, Some(stats.est_tokens_after), "{}", at());
                        assert_eq!(won[0].bytes, Some(stats.bytes_after), "{}", at());
                    }

                    let refused = stats.candidates.iter().any(|c| {
                        matches!(
                            c.verdict,
                            CandidateVerdict::NotAWin | CandidateVerdict::UnderMargin
                        )
                    });
                    assert_eq!(refused, stats.gate_rejected_candidate, "{}", at());

                    for c in &stats.candidates {
                        let declined = c.verdict == CandidateVerdict::Declined;
                        assert_eq!(c.est_tokens.is_none(), declined, "{}", at());
                        assert_eq!(c.bytes.is_none(), declined, "{}", at());
                        let Some(est) = c.est_tokens else { continue };
                        match c.verdict {
                            CandidateVerdict::NotAWin => {
                                assert!(est >= stats.est_tokens_before, "{}", at());
                            }
                            CandidateVerdict::UnderMargin => {
                                assert!(est < stats.est_tokens_before, "{}", at());
                                let minified = stats
                                    .candidates
                                    .iter()
                                    .find(|c| c.encoder == EncoderId::E1_MINIFY)
                                    .and_then(|c| c.est_tokens)
                                    .map_or(stats.est_tokens_before, |e| {
                                        e.min(stats.est_tokens_before)
                                    });
                                let framing = HeuristicEstimator.framing_margin();
                                let margin = HeuristicEstimator.reencoding_margin(minified);
                                let reencoder = matches!(c.encoder.0, 2 | 3 | 5);
                                assert!(
                                    stats.min_saving_bps > 0
                                        || est + framing > stats.est_tokens_before
                                        || (reencoder && est + margin > minified),
                                    "{}",
                                    at()
                                );
                            }
                            CandidateVerdict::Lost => {
                                let winner = won.first().expect("a loser implies a winner");
                                let rank = |c: &Candidate| (c.est_tokens, c.bytes, c.encoder.0);
                                assert!(rank(winner) < rank(c), "{}", at());
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
}
