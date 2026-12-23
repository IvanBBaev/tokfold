//! Token estimation for encoder selection.
//!
//! Encoder selection is a comparison, not a measurement: the candidate rule keeps a
//! rendering only when [`TokenEstimator::estimate`] rates it below the original.
//! Two properties of this layer are therefore load-bearing.
//!
//! * **Purity.** `estimate` is a pure function of its argument — no clock, no global
//!   state, no hashing with a per-process seed. A nondeterministic estimator selects
//!   a different encoder from run to run, which produces different output bytes for
//!   the same input bytes and silently invalidates the provider's prompt cache.
//!   Determinism here is what keeps that cache warm.
//! * **Objective.** The estimator must count *tokens*, not bytes. Selecting an
//!   encoder to minimize bytes optimizes the wrong quantity — see
//!   [`ByteLenEstimator`], which exists only as a reference point and is never the
//!   default.
//!
//! The chosen estimator's [`TokenEstimator::tokenizer_id`] is reported out-of-band in
//! [`Stats::tokenizer_id`](crate::Stats::tokenizer_id); it is **not** written to the
//! archive. In v0.0.2 the recovery archive is a passthrough blob whose header
//! `tokenizer_id` field (`format` field 4) is a literal `0` written regardless of which
//! estimator ran, and the decoder fails closed on any other value. This version
//! therefore does not use that field to name a cost model at all: **no** id from
//! [`ids`] can be inferred from an archive — [`ids::HEURISTIC`] included, even though
//! it happens to be `0`. [`Stats::tokenizer_id`](crate::Stats::tokenizer_id) is the
//! only record of which model selected the encoding.
//!
//! # Declared calibration error
//!
//! An estimator may also declare how far it is known to over-claim, via
//! [`TokenEstimator::over_claim_bps`]. The candidate rule then refuses a rendering
//! whose claimed saving does not clear that margin. The mechanism is what lets an
//! inexact cost model state its own error budget once instead of every caller
//! re-deriving it; see [`ConfigBuilder::min_saving_bps`](crate::ConfigBuilder::min_saving_bps)
//! to override it per configuration.

/// A cost model that rates text in tokens for encoder selection.
///
/// Implementations MUST be pure and deterministic: the candidate rule calls
/// `estimate` on every encoder's output, so a nondeterministic estimator yields
/// nondeterministic selection and defeats prompt caching. The trait is the
/// only public extension point in the crate; a caller may supply its own exact
/// tokenizer, but a stateful or seeded one violates the contract.
pub trait TokenEstimator: Send + Sync {
    /// Estimate the token count of `text`. Pure: equal input yields equal output.
    fn estimate(&self, text: &str) -> usize;

    /// Stable id reported out-of-band in
    /// [`Stats::tokenizer_id`](crate::Stats::tokenizer_id) — the record of which cost
    /// model selected the encoding.
    ///
    /// It is **not** written to the archive: the header's `tokenizer_id` (`format`
    /// field 4) is always `0` in v0.0.2. Ids are frozen in [`ids`]; a given estimator
    /// must always return the same one.
    fn tokenizer_id(&self) -> u16;

    /// This model's declared one-sided over-claim, in basis points of the input
    /// estimate. Default: `0`.
    ///
    /// The candidate rule keeps a rendering only when its *claimed* saving exceeds
    /// this margin, so an estimator that is known to rate its own output too cheaply
    /// can state that error budget once rather than leaving every caller to re-derive
    /// it. `0` means "no declared error": the gate then keeps any strict token win that
    /// [`framing_margin`](TokenEstimator::framing_margin) and
    /// [`reencoding_margin`](TokenEstimator::reencoding_margin) allow. An estimator that is exact for its target
    /// tokenizer should keep the default — its comparison is already sound.
    ///
    /// The value is empirical, never a proof. A margin shrinks the band of inputs
    /// where a mis-estimate can keep a token-losing rendering; with an inexact model
    /// it cannot close that band, because the calibration error is two-sided and a
    /// margin large enough to cover the worst over-claim also discards genuine wins.
    ///
    /// This is a *provided* method on purpose. [`TokenEstimator`] is the crate's only
    /// public extension point, so a required method would break every third-party
    /// implementor on upgrade.
    fn over_claim_bps(&self) -> u32 {
        0
    }

    /// How many tokens less than the input a rendering must be estimated at to be kept,
    /// whichever encoder wrote it. Default: `0`, no such bar.
    ///
    /// Every rendering but passthrough opens with a sentinel line, a fixed cost of a few
    /// tokens. On an input of a few dozen bytes it is most of what is compared, and an
    /// estimator that is off by a token or two can keep a rendering that costs more than
    /// the input. An inexact estimator can ask for a minimum saving here. An exact one
    /// should keep the default.
    ///
    /// A rendering refused for this alone gets the verdict
    /// [`UnderMargin`](crate::CandidateVerdict::UnderMargin). The bar applies in addition
    /// to [`over_claim_bps`](TokenEstimator::over_claim_bps) and
    /// [`ConfigBuilder::min_saving_bps`](crate::ConfigBuilder::min_saving_bps), whatever
    /// they are set to. Provided, not required, for the reason given there.
    fn framing_margin(&self) -> usize {
        0
    }

    /// How many tokens less than `minified` the rendering of a re-encoder must be
    /// estimated at to be kept. Default: `0`, no such bar.
    ///
    /// The re-encoders of a single document are the table (E2), the value dictionary
    /// (E3) and the grid (E5). `minified` is this estimator's count of the document
    /// without a re-encoder: the lower of its counts of the input and of the minified
    /// rendering. An inexact estimator can misprice what they remove or what they add,
    /// and can state that here. An exact one should keep the default.
    ///
    /// Minification and the JSON Lines encoder are held to
    /// [`framing_margin`](TokenEstimator::framing_margin) only. This one applies in
    /// addition to [`over_claim_bps`](TokenEstimator::over_claim_bps) and
    /// [`ConfigBuilder::min_saving_bps`](crate::ConfigBuilder::min_saving_bps), whatever
    /// they are set to. Provided, not required, for the reason given there.
    fn reencoding_margin(&self, minified: usize) -> usize {
        let _ = minified;
        0
    }
}

/// Frozen ids naming the cost model that drove selection, reported in
/// [`Stats::tokenizer_id`](crate::Stats::tokenizer_id).
///
/// They are the reserved value space of the header's `tokenizer_id` field: once
/// shipped, a value's meaning never changes. v0.0.2 does not yet use that field to
/// name a cost model — the compressor writes a literal `0` whatever the estimator is,
/// and `decompress` rejects every other value — so none of these ids can be read back
/// out of an archive, `HEURISTIC` included: its `0` and the header's `0` are unrelated
/// values that happen to coincide. They are meanings the field may carry in a later
/// version. Ids `0` and `1` are always available;
/// `2` and `3` name an implementation that ships only under feature `tiktoken`; `4` is
/// a reserved name with no implementation in v0.0.2.
pub mod ids {
    /// [`super::HeuristicEstimator`] — the default cost model.
    pub const HEURISTIC: u16 = 0;

    /// [`super::ByteLenEstimator`] — reference only, never the default.
    pub const BYTE_LEN: u16 = 1;

    /// The `cl100k_base` tokenizer (GPT-3.5 / GPT-4). Implemented by
    /// `Cl100kEstimator` under feature `tiktoken`; the id itself is always defined.
    pub const CL100K_BASE: u16 = 2;

    /// The `o200k_base` tokenizer (GPT-4o). Implemented by `O200kEstimator` under
    /// feature `tiktoken`; the id itself is always defined.
    pub const O200K_BASE: u16 = 3;

    /// Reserved: a Hugging Face tokenizer (feature `hf`). Not implemented in v0.0.2.
    ///
    /// Any future implementation MUST embed its vocabulary at compile time, never load
    /// `tokenizer.json` from disk or network, to preserve the crate's sans-io guarantee.
    pub const HUGGING_FACE: u16 = 4;
}

// --- Heuristic model constants (FORMAT-AFFECTING) ---------------------------
//
// These constants are part of the encoding contract, not tuning knobs. Encoder
// selection consults the heuristic, so changing any of them can change which
// encoder wins and therefore the rendering of a given input. E3 also prices its entries
// with the estimator, so which values its legend holds, and in what order, can change
// while E3 still wins. Recalibrating them is a
// format change: it ships in a release whose changelog says so, with the pinned
// estimates, golden renderings and `bench/ratio/expected.json` updated, never as a
// silent in-place edit. The archive does not depend on them, and neither does decoding
// a rendering, whose sentinel names its encoder. No encoder id changes unless what an
// encoder writes does.

/// ASCII letters per token. Common words of up to about this length are one token.
const LETTERS_PER_TOKEN: usize = 6;

/// ASCII digits per token. `cl100k` and `o200k` cut a number into groups of three.
const DIGITS_PER_TOKEN: usize = 3;

/// Units of punctuation per token, see [`punctuation_units`]. A run is charged as a
/// whole, rounded up, because a tokenizer merges `":"`, `","` or `[{` into one token.
const PUNCTUATION_UNITS_PER_TOKEN: usize = 3;

/// Units of one mark that a tokfold rendering adds at the start of a row, for an absent
/// value or for a reference. A tokenizer seldom merges one with the JSON around it:
/// `+["` and `*{"` are two tokens, and `~,~,~` is three.
const MARK_UNITS: usize = 2;

/// Shortest whitespace run that always costs a token, and the same one *whatever its
/// length*. That matches the tokenizer only for short runs: the first run that really
/// costs two tokens is 82 characters in `cl100k` and 80 in `o200k` (pinned in the
/// tests), and a long run costs many, so a whitespace-bloated input is under-counted
/// without bound — see the **Accuracy** paragraph on [`HeuristicEstimator`].
const WHITESPACE_RUN_MIN_TOKENIZED: usize = 2;

/// Bytes per token charged to non-ASCII runs. Multi-byte UTF-8 fragments into
/// several BPE tokens, so each such byte is dearer than an ASCII letter.
const NON_ASCII_BYTES_PER_TOKEN: usize = 2;

/// [`HeuristicEstimator`]'s [`TokenEstimator::framing_margin`], in tokens.
const FRAMING_MARGIN_TOKENS: usize = 3;

/// Fixed part of [`HeuristicEstimator`]'s [`TokenEstimator::reencoding_margin`], in
/// tokens.
const REENCODING_MARGIN_TOKENS: usize = 3;

/// Proportional part of the same margin: one token in this many, 2%.
const REENCODING_MARGIN_DIVISOR: usize = 50;

/// The classes of character [`HeuristicEstimator`] splits text into. Consecutive
/// characters of one class are a run, and a run is charged as a whole.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Letters,
    Digits,
    Whitespace,
    /// Every other ASCII character: punctuation, symbols and controls.
    Punctuation,
    NonAscii,
}

impl Class {
    const fn of(c: char) -> Self {
        if c.is_ascii_alphabetic() {
            Self::Letters
        } else if c.is_ascii_digit() {
            Self::Digits
        } else if c.is_ascii_whitespace() {
            Self::Whitespace
        } else if c.is_ascii() {
            Self::Punctuation
        } else {
            Self::NonAscii
        }
    }

    /// What `c` adds to the size of a run of this class.
    const fn size(self, c: char) -> usize {
        match self {
            Self::Punctuation => punctuation_units(c),
            Self::NonAscii => c.len_utf8(),
            Self::Letters | Self::Digits | Self::Whitespace => 1,
        }
    }
}

/// The weight of one punctuation character, in units of a third of a token.
const fn punctuation_units(c: char) -> usize {
    match c {
        '+' | '*' | '~' | '#' | '$' => MARK_UNITS,
        _ => 1,
    }
}

/// The default cost model: a pure, dependency-free scanner approximating BPE.
///
/// It splits text the way `cl100k` and `o200k` do before they merge anything, into runs of
/// one class of character, and charges each run, rounded up to a whole token:
///
/// * **ASCII letters** — one token per 6.
/// * **ASCII digits** — one token per 3.
/// * **ASCII punctuation, symbols and controls** — one token per 3 characters of the run,
///   so `":"` and `","` are one token, as in both tokenizers. The marks `+`, `*`, `~`, `#`
///   and `$` count as two characters, because the ones a tokfold table adds do not merge
///   with the JSON next to them: `+["` is two tokens.
/// * **Whitespace** — one token for a run of two or more, of any length. A lone newline
///   is one token except after punctuation, and another lone character is free except
///   before a digit; the tokenizers merge those into the neighbour.
/// * **Non-ASCII** — one token per 2 bytes.
///
/// The constants above are FORMAT-AFFECTING (see their docs): they influence
/// encoder selection, so they are named and frozen rather than inlined.
///
/// **Accuracy.** This is a *relative* signal, not an absolute token count, and the
/// two must not be confused. On the JSON documents of `bench/ratio` it counts 4% more
/// than `cl100k` in total, and between 46% less and 24% more per document.
///
/// The sign is not fixed. The survey in
/// `the_heuristic_bias_is_two_sided_the_way_the_docs_say_it_is` covers six content
/// families at four sizes in both tokenizers. File paths sit at +71% to +74%, word-shaped
/// key/value objects at +19%, UUIDs at +5% to +8%, and prose and SHA-256 digests are
/// exact. Base64 blobs are under-counted by 53% to 62%, because a tokenizer finds few
/// merges in random letters. Text in some other scripts is over-counted. That survey has
/// no whitespace family, and whitespace is where the under-count is widest: every run of
/// two or more characters is one token here however long it is, so `[` followed by 5 000
/// spaces and `1]`, and `[` followed by 100 000 repetitions of `" \n\t"` and `1]`, both
/// estimate at 4 tokens, and minify, which would remove all of it, is refused for its
/// sentinel line. Ordinary pretty-printed indentation is far below the 82 characters at
/// which `cl100k` first spends a second token. `estimate` is therefore
/// neither an upper nor a lower bound on real tokens.
///
/// What the engine relies on is narrower: selection compares two estimates produced by
/// this same model, so much of that bias cancels. A rendering that wins can still cost
/// more real tokens than its input. Do not use `estimate` anywhere an
/// absolute token count matters — bill, budget or context-window arithmetic — use an
/// exact tokenizer for that.
///
/// **Purity.** `estimate` reads only its argument and uses only integer arithmetic,
/// so it is deterministic across processes — a precondition for prompt-cache-safe
/// output.
#[derive(Debug, Default, Clone, Copy)]
pub struct HeuristicEstimator;

impl HeuristicEstimator {
    /// A cautious value for
    /// [`ConfigBuilder::min_saving_bps`](crate::ConfigBuilder::min_saving_bps), in basis
    /// points: **600 bps = 6.00 percentage points**.
    ///
    /// It is the aggregate over-claim measured for the cost model of `0.0.2` and earlier.
    /// The current model over-claims less, and the value is kept because callers may
    /// already pass it. On the JSON documents of `bench/ratio` that the default profile
    /// compresses, the current model claims a 35.2% saving where `o200k` counts 33.7%, an
    /// over-claim of 1.5 points. The error is **two-sided**: per document it runs from
    /// 6.6 points too low to 8.0 points too high, so no margin is safe in every case.
    ///
    /// What the margin costs on canonical 4-space-indented JSON, measured with this
    /// estimator, the minify-only
    /// [`Profile::Conservative`](crate::Profile::Conservative) and no margin
    /// (`min_saving_bps(0)`), claimed saving by shape:
    ///
    /// | shape | claimed saving |
    /// |---|---|
    /// | flat object, 3 keys | 14.29% |
    /// | flat object, 200–5 000 keys | 23.8%–27.2% |
    /// | array of row objects, 10–2 000 rows | 38.5%–39.9% |
    /// | nested 2 levels | 22.73% |
    /// | nested 8–30 levels | 40.2%–44.7% |
    ///
    /// Every row clears the bar and keeps E1. An object of one or two keys takes
    /// passthrough at any margin: with one key the `#tkfd1 min` line costs what the
    /// whitespace saves, and with two the 2 tokens saved are under the
    /// [`framing_margin`](TokenEstimator::framing_margin).
    /// `a_600_bps_bar_keeps_minification_of_indented_json` pins the table. Under the
    /// default [`Profile::Balanced`](crate::Profile::Balanced) the array-of-rows shape goes
    /// to the E5 grid instead, and the margin is weighed against each candidate
    /// separately, which
    /// `the_default_profile_sends_the_row_array_to_the_grid_and_weighs_its_saving` pins.
    ///
    /// Not applied by default: [`TokenEstimator::over_claim_bps`] returns `0` for
    /// this estimator, whose [`framing_margin`](TokenEstimator::framing_margin) and
    /// [`reencoding_margin`](TokenEstimator::reencoding_margin) are small bars in tokens. Making it the default would change
    /// which encoder wins for a band of inputs and is therefore a format change, not a
    /// tuning tweak — see the FORMAT-AFFECTING note on the cost constants above.
    pub const MEASURED_OVER_CLAIM_BPS: u32 = 600;
}

impl TokenEstimator for HeuristicEstimator {
    fn estimate(&self, text: &str) -> usize {
        let mut total: usize = 0;
        let mut previous = None;
        let mut chars = text.chars().peekable();
        while let Some(first) = chars.next() {
            let class = Class::of(first);
            let mut size = class.size(first);
            while let Some(c) = chars.next_if(|c| Class::of(*c) == class) {
                size += class.size(c);
            }
            total += match class {
                Class::Letters => size.div_ceil(LETTERS_PER_TOKEN),
                Class::Digits => size.div_ceil(DIGITS_PER_TOKEN),
                Class::Punctuation => size.div_ceil(PUNCTUATION_UNITS_PER_TOKEN),
                Class::NonAscii => size.div_ceil(NON_ASCII_BYTES_PER_TOKEN),
                Class::Whitespace => usize::from(
                    size >= WHITESPACE_RUN_MIN_TOKENIZED
                        || if first == '\n' {
                            previous != Some(Class::Punctuation)
                        } else {
                            chars.peek().is_some_and(char::is_ascii_digit)
                        },
                ),
            };
            previous = Some(class);
        }
        total
    }

    fn tokenizer_id(&self) -> u16 {
        ids::HEURISTIC
    }

    /// 3 tokens.
    ///
    /// Objects of 20 to 60 bytes otherwise come back 1 to 3 real tokens dearer now and
    /// then: the whitespace that minification removes is estimated just above the
    /// sentinel line it adds. The margin makes that rarer; it does not rule it out.
    fn framing_margin(&self) -> usize {
        FRAMING_MARGIN_TOKENS
    }

    /// 3 tokens plus 2% of `minified`.
    ///
    /// A table saves little over minified JSON in small documents and sparse records, and
    /// there the error of this model can exceed the saving. The margin was chosen on
    /// synthetic documents and checked on others generated afterwards. It makes a
    /// rendering that costs real tokens rarer; it does not rule one out.
    fn reencoding_margin(&self, minified: usize) -> usize {
        REENCODING_MARGIN_TOKENS.saturating_add(minified / REENCODING_MARGIN_DIVISOR)
    }
}

/// Byte-length estimator: reports `text.len()`. Reference implementation only.
///
/// This is **never** the default and must not be used for encoder selection. Byte
/// reduction is not token reduction: selecting an encoder to minimize
/// [`estimate`](TokenEstimator::estimate) here would optimize byte count while the
/// engine is paid to cut *tokens*. Whitespace stripping shrinks bytes without
/// touching many tokens, and a legend fold can add bytes while removing tokens — so
/// a byte-length objective would both over- and under-reward the wrong encoders.
/// It is retained as a deterministic baseline for tests and as a worked example of
/// the objective the engine deliberately does not optimize.
#[derive(Debug, Default, Clone, Copy)]
pub struct ByteLenEstimator;

impl TokenEstimator for ByteLenEstimator {
    fn estimate(&self, text: &str) -> usize {
        text.len()
    }

    fn tokenizer_id(&self) -> u16 {
        ids::BYTE_LEN
    }
}

/// Exact tokenizer-backed estimators, compiled only under feature `tiktoken`.
///
/// These count tokens with a real BPE model instead of approximating one, so the
/// do-no-harm gate they drive cannot greenlight a real-token loser for the model
/// family they cover — the gap the [heuristic estimator](super::HeuristicEstimator)
/// can leave. They are opt-in: each constructor loads megabytes of embedded BPE data,
/// which is why the heuristic, not these, is the default (see the crate feature note).
/// Adding one changes only which rendering is selected and the reported
/// [`TokenEstimator::tokenizer_id`]; the recovery archive is unaffected, since v0.0.2
/// writes a literal `0` into the header's `tokenizer_id` field regardless of the
/// selector. That `0` names no cost model — an archive produced with `Cl100kEstimator`
/// is header-identical to one produced with the heuristic.
#[cfg(feature = "tiktoken")]
mod exact {
    use super::{TokenEstimator, ids};
    use tiktoken_rs::CoreBPE;

    /// The embedded BPE tables of an exact tokenizer failed to build.
    ///
    /// Construction is the only fallible step; [`TokenEstimator::estimate`] cannot
    /// fail once an estimator exists.
    #[derive(Debug, thiserror::Error)]
    #[error("failed to load the {tokenizer} tokenizer: {message}")]
    pub struct TokenizerLoadError {
        tokenizer: &'static str,
        message: String,
    }

    /// Count the tokens of `text` as ordinary content.
    ///
    /// `encode_ordinary` treats the whole input as literal text: a substring that
    /// looks like a special token (`<|endoftext|>`) is counted as the bytes a
    /// provider actually sends in message content, never collapsed to a single
    /// special token.
    ///
    /// The tokenizer first splits text into pieces such as a word or a run of spaces, and
    /// merges each piece in time quadratic in its length; on a run of about 1.2 million
    /// spaces its regex engine panics. So a run longer than [`MAX_RUN`] is cut and its
    /// parts counted apart. Text without one is counted exactly; a cut can move the count
    /// by a token or so.
    fn count(bpe: &CoreBPE, text: &str) -> usize {
        let mut total = 0usize;
        let mut rest = text;
        while let Some((head, tail)) = rest.split_at_checked(run_limit(rest)) {
            total = total.saturating_add(bpe.encode_ordinary(head).len());
            if tail.is_empty() {
                break;
            }
            rest = tail;
        }
        total
    }

    /// The longest run of characters counted as one piece.
    pub(super) const MAX_RUN: usize = 1024;

    /// Where to cut `text`: after the first run of [`MAX_RUN`] characters that could be
    /// one piece, or at its end.
    ///
    /// The kinds of run are spaces, words and symbols. A character outside ASCII counts
    /// towards both of the last two, because the vocabularies differ on which it is.
    pub(super) fn run_limit(text: &str) -> usize {
        let (mut spaces, mut word, mut symbols) = (0usize, 0usize, 0usize);
        for (at, c) in text.char_indices() {
            let space = c.is_whitespace();
            let wide = !space && !c.is_ascii();
            let extend = |run: usize, extends: bool| if extends { run + 1 } else { 0 };
            spaces = extend(spaces, space);
            word = extend(word, wide || c.is_ascii_alphabetic());
            symbols = extend(
                symbols,
                wide || c.is_ascii_punctuation() || c.is_ascii_control(),
            );
            if spaces.max(word).max(symbols) >= MAX_RUN {
                return at + c.len_utf8();
            }
        }
        text.len()
    }

    /// Exact `cl100k_base` tokenizer (GPT-3.5 / GPT-4), [`ids::CL100K_BASE`].
    ///
    /// Ground truth for the GPT family rather than an approximation (but see `count` on
    /// runs over 1 024 characters), so unlike
    /// [`HeuristicEstimator`](super::HeuristicEstimator) the gate it drives cannot
    /// over- or under-count that family. Opt-in only, under feature `tiktoken`.
    pub struct Cl100kEstimator {
        bpe: CoreBPE,
    }

    impl Cl100kEstimator {
        /// Load the `cl100k_base` BPE tables and build the estimator.
        ///
        /// # Errors
        ///
        /// Returns [`TokenizerLoadError`] if the embedded tables fail to build.
        pub fn new() -> Result<Self, TokenizerLoadError> {
            let bpe = tiktoken_rs::cl100k_base().map_err(|e| TokenizerLoadError {
                tokenizer: "cl100k_base",
                message: e.to_string(),
            })?;
            Ok(Self { bpe })
        }
    }

    impl core::fmt::Debug for Cl100kEstimator {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.debug_struct("Cl100kEstimator").finish_non_exhaustive()
        }
    }

    impl TokenEstimator for Cl100kEstimator {
        fn estimate(&self, text: &str) -> usize {
            count(&self.bpe, text)
        }

        fn tokenizer_id(&self) -> u16 {
            ids::CL100K_BASE
        }
    }

    /// Exact `o200k_base` tokenizer (GPT-4o), [`ids::O200K_BASE`].
    ///
    /// The newer GPT-4o vocabulary; the corpus aggregates it as a robustness
    /// cross-check against [`Cl100kEstimator`]. Opt-in only, under feature `tiktoken`.
    pub struct O200kEstimator {
        bpe: CoreBPE,
    }

    impl O200kEstimator {
        /// Load the `o200k_base` BPE tables and build the estimator.
        ///
        /// # Errors
        ///
        /// Returns [`TokenizerLoadError`] if the embedded tables fail to build.
        pub fn new() -> Result<Self, TokenizerLoadError> {
            let bpe = tiktoken_rs::o200k_base().map_err(|e| TokenizerLoadError {
                tokenizer: "o200k_base",
                message: e.to_string(),
            })?;
            Ok(Self { bpe })
        }
    }

    impl core::fmt::Debug for O200kEstimator {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.debug_struct("O200kEstimator").finish_non_exhaustive()
        }
    }

    impl TokenEstimator for O200kEstimator {
        fn estimate(&self, text: &str) -> usize {
            count(&self.bpe, text)
        }

        fn tokenizer_id(&self) -> u16 {
            ids::O200K_BASE
        }
    }
}

/// Exact GPT tokenizer estimators, available under feature `tiktoken`.
#[cfg(feature = "tiktoken")]
#[cfg_attr(docsrs, doc(cfg(feature = "tiktoken")))]
pub use exact::{Cl100kEstimator, O200kEstimator, TokenizerLoadError};

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{ByteLenEstimator, HeuristicEstimator, TokenEstimator, ids};
    use crate::{Compressor, Config, EncoderId, Profile};
    use std::sync::Arc;

    /// Canonical 4-space-indented JSON in the three shapes agent output actually
    /// takes: a flat object, an array of uniform row objects, and a deep nest.
    fn four_space_json(shape: &str, n: usize) -> String {
        match shape {
            "flat" => {
                let body: Vec<String> = (0..n)
                    .map(|i| format!("    \"key_{i}\": \"value_{i}\""))
                    .collect();
                format!("{{\n{}\n}}", body.join(",\n"))
            }
            "rows" => {
                let body: Vec<String> = (0..n)
                    .map(|i| {
                        format!(
                            "        {{\n            \"id\": {i},\n            \"name\": \"item {i}\",\n            \"ok\": true\n        }}"
                        )
                    })
                    .collect();
                format!("{{\n    \"rows\": [\n{}\n    ]\n}}", body.join(",\n"))
            }
            "nested" => {
                let mut out = String::new();
                for d in 0..n {
                    let pad = " ".repeat(4 * (d + 1));
                    out.push_str(&" ".repeat(4 * d));
                    out.push_str("{\n");
                    out.push_str(&pad);
                    out.push_str("\"level_");
                    out.push_str(&d.to_string());
                    out.push_str("\": \n");
                    out.push_str(&pad);
                }
                out.push_str("\"leaf\"");
                for d in (0..n).rev() {
                    out.push('\n');
                    out.push_str(&" ".repeat(4 * d));
                    out.push('}');
                }
                out
            }
            other => panic!("unknown shape {other}"),
        }
    }

    /// Claimed saving in percent, and the encoder that won, at a given profile and
    /// margin.
    fn claimed_at(profile: Profile, doc: &str, bps: u32) -> (f64, EncoderId) {
        let config = Config::builder()
            .profile(profile)
            .estimator(Arc::new(HeuristicEstimator))
            .min_saving_bps(bps)
            .build();
        let artifact = Compressor::new(config)
            .compress(doc.as_bytes())
            .expect("valid JSON must compress");
        (
            (1.0 - artifact.stats.token_ratio()) * 100.0,
            artifact.stats.encoder,
        )
    }

    /// `claimed_at` at the profile the `MEASURED_OVER_CLAIM_BPS` table was measured
    /// under. Every figure in that table is a Conservative figure.
    fn claimed(doc: &str, bps: u32) -> (f64, EncoderId) {
        claimed_at(Profile::Conservative, doc, bps)
    }

    /// Pins the table in the `MEASURED_OVER_CLAIM_BPS` doc, and its conclusion: the bar
    /// refuses none of these shapes.
    #[test]
    fn a_600_bps_bar_keeps_minification_of_indented_json() {
        /// A measured band, spelled the way the table spells it.
        fn spelled(values: &[f64]) -> String {
            let low = values.iter().copied().fold(f64::INFINITY, f64::min);
            let high = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            format!("{low:.1}%–{high:.1}%")
        }

        let bar = HeuristicEstimator::MEASURED_OVER_CLAIM_BPS;
        assert_eq!(bar, 600);

        // One key is too little: the sentinel costs what the whitespace saves. Two keys
        // save 2 tokens of 24, which is over 600 bps and under the framing margin.
        for n in [1, 2] {
            let (_, encoder) = claimed(&four_space_json("flat", n), 0);
            assert_eq!(encoder, EncoderId::PASSTHROUGH, "flat/{n}");
        }
        for (shape, n, row) in [("flat", 3usize, "14.29%"), ("nested", 2, "22.73%")] {
            let (saving, encoder) = claimed(&four_space_json(shape, n), bar);
            assert_eq!(format!("{saving:.2}%"), row, "{shape}/{n}");
            assert_eq!(encoder, EncoderId::E1_MINIFY, "{shape}/{n}");
        }
        for (shape, sizes, row) in [
            ("flat", [200usize, 1000, 5000], "23.8%–27.2%"),
            ("rows", [10, 200, 2000], "38.5%–39.9%"),
            ("nested", [8, 16, 30], "40.2%–44.7%"),
        ] {
            let savings = sizes.map(|n| {
                let doc = four_space_json(shape, n);
                assert_eq!(claimed(&doc, bar).1, EncoderId::E1_MINIFY, "{shape}/{n}");
                claimed(&doc, 0).0
            });
            assert_eq!(spelled(&savings), row, "the {shape} row of the table");
        }
    }

    /// Pins the one sentence in the `MEASURED_OVER_CLAIM_BPS` doc that is not about
    /// `Profile::Conservative`: under the default profile the array-of-rows shape
    /// goes to the E5 grid instead of E1, and the margin is weighed against E5's
    /// saving.
    ///
    /// A bar that tells the two encoders apart has to sit between their savings. E1
    /// claims the table's 38.5%–39.9% here and E5 claims 65.2%–71.7% (measured at 10, 200
    /// and 2 000 rows), so 5 000 bps (50.00 pp) is above everything E1 can claim on this
    /// shape and below everything E5 can. The gate
    /// runs per candidate, so at that bar E1 is refused under either profile:
    /// `Conservative`, which enables nothing else, falls back to passthrough, while
    /// `Balanced` keeps the shape on E5's saving alone. Both outcomes are asserted,
    /// so the test fails whichever saving the margin stops weighing.
    #[test]
    fn the_default_profile_sends_the_row_array_to_the_grid_and_weighs_its_saving() {
        // A bar above everything E1 claims on this shape and below everything E5
        // claims; 6.00 pp, the constant this module is about, is below both.
        const BETWEEN_THE_TWO_ENCODERS: u32 = 5000;

        for n in [10usize, 200, 2000] {
            let doc = four_space_json("rows", n);
            let (e1_saving, conservative) = claimed_at(Profile::Conservative, &doc, 0);
            let (e5_saving, balanced) = claimed_at(Profile::Balanced, &doc, 0);
            assert_eq!(
                conservative,
                EncoderId::E1_MINIFY,
                "{n} rows under Conservative"
            );
            assert_eq!(balanced, EncoderId::E5_GRID, "{n} rows under Balanced");
            assert!(
                (38.4..=40.0).contains(&e1_saving),
                "{n} rows: E1 left the band the table spells, 38.5%-39.9%: {e1_saving}"
            );
            assert!(
                (65.0..=72.0).contains(&e5_saving),
                "{n} rows: E5's saving moved out of 65.0%-72.0%: {e5_saving}"
            );
            assert!(
                e5_saving > e1_saving + 20.0,
                "{n} rows: the two savings must stay far enough apart for a bar to \
                 sit between them: E1 {e1_saving}, E5 {e5_saving}"
            );

            assert_eq!(
                claimed_at(Profile::Conservative, &doc, BETWEEN_THE_TWO_ENCODERS).1,
                EncoderId::PASSTHROUGH,
                "{n} rows: a 50.00 pp bar is above every saving E1 claims here"
            );
            assert_eq!(
                claimed_at(Profile::Balanced, &doc, BETWEEN_THE_TWO_ENCODERS).1,
                EncoderId::E5_GRID,
                "{n} rows: the margin weighed E1's saving, not the winning encoder's"
            );
        }
    }

    #[test]
    fn estimate_is_pure() {
        let estimator = HeuristicEstimator;
        let input = "{\"user\":\"alice\",\"count\":42,\"tags\":[\"a\",\"b\"]}";
        let first = estimator.estimate(input);
        let second = estimator.estimate(input);
        assert_eq!(first, second, "same input must yield the same estimate");
    }

    #[test]
    fn empty_string_costs_nothing() {
        assert_eq!(HeuristicEstimator.estimate(""), 0);
        assert_eq!(ByteLenEstimator.estimate(""), 0);
    }

    #[test]
    fn shipped_estimators_declare_no_margin() {
        // No estimator the crate ships asks a minimum saving as a share of the input; the
        // heuristic's bars are `framing_margin` and `reencoding_margin`. The two exact tokenizers behind feature `tiktoken` are covered by the
        // same fact without being constructed here (each ctor loads megabytes of BPE
        // data): they do not override `over_claim_bps`, so they inherit the trait's `0`.
        // `HeuristicEstimator::MEASURED_OVER_CLAIM_BPS` is offered to callers
        // and not applied; promoting it to the default is a format change.
        assert_eq!(HeuristicEstimator.over_claim_bps(), 0);
        assert_eq!(ByteLenEstimator.over_claim_bps(), 0);
        assert_eq!(HeuristicEstimator::MEASURED_OVER_CLAIM_BPS, 600);
    }

    #[test]
    fn only_the_heuristic_asks_a_framing_margin() {
        assert_eq!(HeuristicEstimator.framing_margin(), 3);
        assert_eq!(ByteLenEstimator.framing_margin(), 0);
    }

    #[test]
    fn the_heuristic_reencoding_margin_is_3_tokens_plus_2_percent() {
        let margins = [0, 49, 50, 1_000].map(|n| HeuristicEstimator.reencoding_margin(n));
        assert_eq!(margins, [3, 3, 4, 23]);
        assert!(HeuristicEstimator.reencoding_margin(usize::MAX) > usize::MAX / 51);
        assert_eq!(ByteLenEstimator.reencoding_margin(1_000), 0);
    }

    #[test]
    fn a_third_party_estimator_compiles_without_the_new_method() {
        // `TokenEstimator` is the crate's only public extension point, so
        // `over_claim_bps` must stay a *provided* method: an implementor written
        // against v0.0.1 has to keep compiling and inherit the zero default. This
        // test exists to fail at compile time if it is ever made required.
        struct Minimal;
        impl TokenEstimator for Minimal {
            fn estimate(&self, text: &str) -> usize {
                text.len()
            }
            fn tokenizer_id(&self) -> u16 {
                ids::BYTE_LEN
            }
        }
        assert_eq!(Minimal.over_claim_bps(), 0);
        assert_eq!(Minimal.framing_margin(), 0);
        assert_eq!(Minimal.reencoding_margin(1_000), 0);
    }

    #[test]
    fn concatenation_is_monotone() {
        let estimator = HeuristicEstimator;
        // Includes a pair whose boundary merges two alphanumeric runs
        // ("world" + "foo") to exercise run coalescing across the seam.
        let pairs = [
            ("hello world", "foo bar baz"),
            ("", "anything at all"),
            ("prefix", ""),
            ("    indented", "line\nwith breaks"),
            ("café", "über"),
        ];
        for (left, right) in pairs {
            let joined = format!("{left}{right}");
            let joined_est = estimator.estimate(&joined);
            assert!(
                joined_est >= estimator.estimate(left),
                "estimate({joined:?}) < estimate({left:?})"
            );
            assert!(
                joined_est >= estimator.estimate(right),
                "estimate({joined:?}) < estimate({right:?})"
            );
        }
    }

    #[test]
    fn byte_len_estimator_returns_byte_length() {
        let estimator = ByteLenEstimator;
        // "café" is five bytes (é is two) but four characters: len() is bytes.
        assert_eq!(estimator.estimate("café"), "café".len());
        assert_eq!(estimator.estimate("café"), 5);
        assert_eq!(estimator.estimate("plain ascii"), "plain ascii".len());
    }

    #[test]
    fn ascii_prose_lands_in_a_sane_band() {
        // Plain lowercase prose, minimal punctuation: fewer tokens than bytes, and
        // never fewer than one token per six bytes. The scanner is not an upper bound in
        // general: on base64 it under-counts real tokens by more than half. See
        // `the_heuristic_bias_is_two_sided_the_way_the_docs_say_it_is`.
        let prose = "the quick brown fox jumps over the lazy dog and then the dog runs \
             away into the deep dark forest";
        let len = prose.len();
        let est = HeuristicEstimator.estimate(prose);
        assert!(
            est >= len / 6,
            "estimate {est} implausibly low for {len} bytes"
        );
        assert!(
            est <= len / 2,
            "estimate {est} implausibly high for {len} bytes"
        );
    }

    /// Exact-value pins for every rule in [`HeuristicEstimator::estimate`].
    ///
    /// The cost constants are FORMAT-AFFECTING: they decide which encoder wins, so a
    /// silent recalibration is a format change. `ascii_prose_lands_in_a_sane_band` only bounds one
    /// string, so this table is what holds each constant.
    ///
    /// Each row is hand-computed from the documented model and names the rule it
    /// pins. A row that changes is a deliberate format decision, not a tuning tweak.
    #[test]
    fn estimate_pins_every_cost_rule_to_an_exact_value() {
        let e = HeuristicEstimator;
        let cases: &[(&str, usize, &str)] = &[
            ("", 0, "empty input costs nothing"),
            // Letters: ceil(len / 6).
            ("a", 1, "a one-letter run still costs a whole token"),
            ("abcdef", 1, "six letters are one token"),
            ("abcdefg", 2, "ceil(7/6) = 2"),
            // Digits: ceil(len / 3), and a run of their own.
            ("123", 1, "three digits are one token"),
            ("1234", 2, "ceil(4/3) = 2"),
            ("a1", 2, "a digit ends a run of letters"),
            ("1a", 2, "a letter ends a run of digits"),
            // Whitespace: from length 2 one token, whatever the length.
            ("a b", 2, "a single space between words is free"),
            ("a  b", 3, "a two-character run costs exactly one token"),
            ("a      b", 3, "and so does a longer one"),
            ("a  ", 2, "a trailing whitespace run is charged"),
            ("a 1", 3, "a space before a digit is a token"),
            ("a\t1", 3, "and so is a tab"),
            ("a\nb", 3, "a lone newline is a token"),
            ("a\n1", 3, "one token, not two, before a digit"),
            (",\n", 1, "a newline after punctuation belongs to it"),
            (",\n1", 2, "before a digit too"),
            (",\n\n", 2, "two newlines are a run"),
            // Punctuation: ceil(units / 3), a mark being two units.
            ("{}", 1, "a run of punctuation is charged as a whole"),
            ("\":\"", 1, "three characters are one token"),
            ("},{\"", 2, "ceil(4/3) = 2"),
            ("+\"", 1, "a mark is two units: ceil(3/3) = 1"),
            ("+[\"", 2, "ceil(4/3) = 2"),
            ("*{\"", 2, "`*` is a mark"),
            ("~,~,~", 3, "`~` is a mark: ceil(8/3) = 3"),
            ("#{\"", 2, "`#` is a mark"),
            ("$=[", 2, "`$` is a mark"),
            ("-=[", 1, "`-` is not"),
            (
                "\u{0}\u{0}",
                1,
                "every other ASCII character is punctuation, control characters included",
            ),
            ("\": \"", 2, "a space splits a run of punctuation"),
            ("  ,", 2, "a whitespace run before punctuation"),
            // Non-ASCII runs: ceil(bytes / 2), counted in bytes, not characters.
            (
                "\u{e9}\u{e9}\u{e9}",
                3,
                "three 2-byte characters are ceil(6/2); they are not letters",
            ),
            ("\u{20ac}", 2, "a 3-byte character is ceil(3/2) = 2, not 1"),
            (
                "\u{a0}",
                1,
                "U+00A0 is Unicode whitespace but not ASCII whitespace, so it is \
                 charged as non-ASCII bytes",
            ),
            ("a\u{e9}", 2, "a trailing non-ASCII run is charged"),
            ("\u{e9}a", 2, "a letter ends a non-ASCII run"),
            ("\u{e9} a", 2, "a whitespace character ends a non-ASCII run"),
            (
                "a  \u{e9}",
                3,
                "a non-ASCII character ends a whitespace run: 1 (a) + 1 (run) + ceil(2/2)",
            ),
        ];
        for (input, expected, why) in cases {
            assert_eq!(e.estimate(input), *expected, "estimate({input:?}): {why}");
        }
    }

    #[test]
    fn tokenizer_ids_are_stable() {
        assert_eq!(HeuristicEstimator.tokenizer_id(), 0);
        assert_eq!(ByteLenEstimator.tokenizer_id(), 1);

        assert_eq!(ids::HEURISTIC, 0);
        assert_eq!(ids::BYTE_LEN, 1);
        assert_eq!(ids::CL100K_BASE, 2);
        assert_eq!(ids::O200K_BASE, 3);
        assert_eq!(ids::HUGGING_FACE, 4);
    }

    #[test]
    #[allow(clippy::default_constructed_unit_structs)]
    fn heuristic_is_the_default() {
        // The default estimator is the heuristic (id 0), not byte length (id 1):
        // selecting encoders on bytes would optimize the wrong objective (R6). The
        // explicit `default()` call is what exercises the derived `Default`.
        assert_eq!(HeuristicEstimator::default().tokenizer_id(), ids::HEURISTIC);
    }
}

#[cfg(all(test, feature = "tiktoken"))]
mod tiktoken_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::exact::{MAX_RUN, run_limit};
    use super::{Cl100kEstimator, HeuristicEstimator, O200kEstimator, TokenEstimator, ids};

    /// The sentinel's real cost, pinned per tag and tokenizer.
    ///
    /// `SENTINEL_OPEN` in `encoder` states the cost of the `#tkfd1 <tag>` line a
    /// framed rendering opens with: 5 to 7 real tokens. Passthrough has no sentinel —
    /// its rendering is the input — so there is no passthrough overhead left to price.
    /// (Until the frame fix the passthrough rendering carried an 18-byte
    /// `⟦tkfd:v1:raw⟧` line, priced here at 10 estimated, 11 `cl100k` and 13 `o200k`
    /// tokens; the CHANGELOG keeps those figures as history.)
    ///
    /// The cost is measured the way the docs state it: as the *delta* a prepended
    /// sentinel adds to a real body, not as the line's count in isolation. The two
    /// differ exactly when the body opens with a newline — the shape every top-level
    /// table body has (`\n#<N>[...]`) — because the sentinel's own newline merges with
    /// it: both exact tokenizers and the heuristic then charge one token less. Bodies opening with `{`, `[`, `"` and a digit are the other case.
    #[test]
    fn the_sentinel_costs_what_the_docs_say_it_costs() {
        let cl100k = Cl100kEstimator::new().unwrap();
        let o200k = O200kEstimator::new().unwrap();
        let bodies = [
            "{\"a\":1}",
            "[{\"id\":0,\"name\":\"item0\"},{\"id\":1,\"name\":\"item1\"}]",
            "\"plain string with words in it\"",
            "[1,2,3,4,5,6,7,8,9,10]",
            "1234567890",
            "{\"issues\":\n#2[\"id\"]\n+[1]\n+[2]\n}",
        ];
        let table_body = "\n#2[\"id\"]\n+[1]\n+[2]";
        // (tag, heuristic, cl100k, o200k) before a body that does not open with a
        // newline, then the same before `table_body`.
        let expected = [
            ("min", (5, 6, 6), (4, 5, 5)),
            ("tbl", (5, 6, 6), (4, 5, 5)),
            ("jsonl", (5, 7, 7), (4, 6, 6)),
            ("grid", (5, 6, 6), (4, 5, 5)),
            ("refs", (5, 6, 6), (4, 5, 5)),
        ];

        for (tag, plain, table) in expected {
            let sentinel = format!("#tkfd1 {tag}\n");
            // `#tkfd1 `, the tag and the newline: 11 for the three-letter tags, 12
            // for `grid` and `refs`, 13 for `jsonl`.
            assert_eq!(sentinel.len(), 8 + tag.len(), "the {tag} sentinel's length");
            let cases = bodies
                .iter()
                .map(|body| (*body, plain))
                .chain([(table_body, table)]);
            for (body, (heur, cl, o2)) in cases {
                let framed = format!("{sentinel}{body}");
                assert_eq!(
                    HeuristicEstimator.estimate(&framed) - HeuristicEstimator.estimate(body),
                    heur,
                    "heuristic cost of the {tag} sentinel before {body:?}"
                );
                assert_eq!(
                    cl100k.estimate(&framed) - cl100k.estimate(body),
                    cl,
                    "cl100k cost of the {tag} sentinel before {body:?}"
                );
                assert_eq!(
                    o200k.estimate(&framed) - o200k.estimate(body),
                    o2,
                    "o200k cost of the {tag} sentinel before {body:?}"
                );
            }
        }
    }

    /// The E3 explanation line's real cost, as `EXPLANATION` in `encoder::e3_refs`
    /// states it: 31 estimated, 29 `cl100k` and 29 `o200k` tokens, measured as the
    /// delta it adds between the `refs` sentinel line and a legend. The literal is the
    /// constant's text; `e3_refs`'s own tests hold every rendering to that constant.
    #[test]
    fn the_refs_explanation_costs_what_its_docs_say() {
        let cl100k = Cl100kEstimator::new().unwrap();
        let o200k = O200kEstimator::new().unwrap();
        let explanation = "#refs a value \"$N\" is a reference: replace it with entry N (from 0) of $= before reading the data\n";
        for legend in [
            "$=[\"abc\"]\n[1]",
            "$=[\"abc\"]\n{\"a\":1}",
            "$=[\"0f1e2d3c4b5a69788796a5b4c3d2e1f0\",\"x\"]\n\n#2[\"id\"]",
        ] {
            let without = format!("#tkfd1 refs\n{legend}");
            let with = format!("#tkfd1 refs\n{explanation}{legend}");
            let delta = |e: &dyn TokenEstimator| e.estimate(&with) - e.estimate(&without);
            assert_eq!(
                delta(&HeuristicEstimator),
                31,
                "heuristic, before {legend:?}"
            );
            assert_eq!(delta(&cl100k), 29, "cl100k, before {legend:?}");
            assert_eq!(delta(&o200k), 29, "o200k, before {legend:?}");
        }
    }

    /// What the heuristic charges for the punctuation that JSON repeats and for the marks a
    /// table adds, next to the exact counts its weights were chosen to follow. The last two
    /// texts are one document and its grid, which costs more.
    #[test]
    fn json_punctuation_and_row_boundaries_are_priced_like_the_tokenizers() {
        let cl100k = Cl100kEstimator::new().unwrap();
        let o200k = O200kEstimator::new().unwrap();
        let rows = r#"[{"id":1,"name":"cache"},{"id":2,"name":"queue"}]"#;
        let grid = "#tkfd1 grid\n\n#2[id,name]\n+1,\"cache\"\n+2,\"queue\"\n";
        for (text, heuristic, real) in [
            ("\":\"", 1, 1),
            ("\",\"", 1, 1),
            ("\"},{\"", 2, 1),
            ("\": \"", 2, 2),
            ("\": 1", 3, 3),
            ("\"\n+", 2, 2),
            ("+[\"", 2, 2),
            ("*{\"", 2, 2),
            ("}\n*{\"", 3, 3),
            ("~,~,~", 3, 3),
            (rows, 18, 19),
            (grid, 22, 21),
        ] {
            assert_eq!(HeuristicEstimator.estimate(text), heuristic, "{text:?}");
            assert_eq!(cl100k.estimate(text), real, "cl100k {text:?}");
            assert_eq!(o200k.estimate(text), real, "o200k {text:?}");
        }
        // An exact count needs no such margin.
        assert_eq!((cl100k.framing_margin(), o200k.framing_margin()), (0, 0));
        assert_eq!(cl100k.reencoding_margin(1_000), 0);
        assert_eq!(o200k.reencoding_margin(1_000), 0);
    }

    /// What minification is actually worth per construct, pinned per tokenizer.
    ///
    /// `e1_minify`'s "why this is a candidate, not a guarantee" section is the
    /// reasoning a reader uses to decide whether the encoder is worth enabling, and
    /// it used to say cl100k/o200k tokenize "a post-key `": "` as a single token, so
    /// stripping them can leave the token count flat". Measured, `": "` is *two*
    /// tokens under both, so stripping it pays one token per key — the section
    /// asserted the opposite of the truth, in the direction that understates the
    /// encoder. Nothing held that prose to a tokenizer, so this does.
    ///
    /// The indentation half is pinned with it, and pinned at its edges. The first
    /// version of this test sampled only 2, 4, 8, 16 and 32 spaces to defend the
    /// claim that a run costs one token "whatever its length" — every one of those
    /// widths really is one token, so the test passed while the universally
    /// quantified sentence it existed to defend was false. Indentation is a lookup
    /// table, not a rule: it is finite (82 spaces already cost 2 under cl100k, 80
    /// under o200k) and it is **not monotonic** (128 spaces cost 1 while 84 cost 2).
    /// A test that never crosses the edge of a table cannot see the edge, so this
    /// one crosses it deliberately, and surveys the whole table so that a tokenizer
    /// upgrade moving the boundary is a failure rather than a silent doc rot.
    #[test]
    fn minification_is_priced_the_way_the_e1_docs_say_it_is() {
        let cl100k = Cl100kEstimator::new().unwrap();
        let o200k = O200kEstimator::new().unwrap();

        // The widths real documents indent at are one token however many bytes they
        // are, so a line sheds bytes without shedding tokens in proportion.
        for spaces in [2usize, 4, 8, 16, 32, 128] {
            let run = " ".repeat(spaces);
            assert_eq!(cl100k.estimate(&run), 1, "cl100k: {spaces} spaces");
            assert_eq!(o200k.estimate(&run), 1, "o200k: {spaces} spaces");
            let line = format!("\n{run}");
            assert_eq!(
                cl100k.estimate(&line),
                2,
                "cl100k: newline + {spaces} spaces"
            );
            assert_eq!(o200k.estimate(&line), 2, "o200k: newline + {spaces} spaces");
        }

        // But the table runs out, at a different width per tokenizer, and it is not
        // monotonic — 128 spaces are cheaper than 84. Neither fact survives being
        // stated as "whatever its length".
        assert_eq!(
            cl100k.estimate(&" ".repeat(80)),
            1,
            "cl100k still pays 1 at 80"
        );
        assert_eq!(cl100k.estimate(&" ".repeat(82)), 2, "cl100k pays 2 from 82");
        assert_eq!(o200k.estimate(&" ".repeat(80)), 2, "o200k pays 2 from 80");
        for est in [&cl100k as &dyn TokenEstimator, &o200k] {
            assert_eq!(est.estimate(&" ".repeat(84)), 2, "84 spaces cost more");
            assert_eq!(est.estimate(&" ".repeat(128)), 1, "yet 128 cost one");
            // The whole of the non-monotonic tail, because `encoder`'s module docs
            // name these five widths one by one to say that "past the table" is not
            // a threshold. Stating that and pinning only its endpoints is how the
            // monotonic phrasing survived in that file after this test was written.
            for width in [83usize, 87, 91, 95, 128] {
                assert_eq!(
                    est.estimate(&" ".repeat(width)),
                    1,
                    "{width} spaces are past the first 2-token width and still cost 1"
                );
            }
            assert_eq!(est.estimate(&" ".repeat(400)), 4, "400 spaces");
            // `Config`'s default `max_depth` is 512, so both of these are reachable
            // by a real document, and stripping such a run is worth far more than
            // the two tokens the shallow case suggests.
            assert_eq!(est.estimate(&" ".repeat(512)), 4, "512 spaces");
            assert_eq!(est.estimate(&" ".repeat(2048)), 16, "2048 spaces");
        }

        // The survey `e1_minify` quotes, so its figures cannot drift from the crate.
        for (name, est, singles) in [
            ("cl100k", &cl100k as &dyn TokenEstimator, 86usize),
            ("o200k", &o200k, 84),
        ] {
            let one_token: Vec<usize> = (1..=400)
                .filter(|n| est.estimate(&" ".repeat(*n)) == 1)
                .collect();
            assert_eq!(one_token.len(), singles, "{name}: single-token run lengths");
            // `encoder`'s module docs name "the first run that costs 2" and list the
            // widths past it that are "back to 1". Membership alone would not hold
            // either: a single-token width appearing below 82, or a sixth one in the
            // tail, would pass every per-width assertion above.
            let first_dearer = (1..=400)
                .find(|n| est.estimate(&" ".repeat(*n)) != 1)
                .expect("some run costs more than one token");
            assert_eq!(
                first_dearer,
                if name == "cl100k" { 82 } else { 80 },
                "{name}: first run that costs 2"
            );
            let tail: Vec<usize> = one_token
                .iter()
                .copied()
                .filter(|n| *n > first_dearer)
                .collect();
            assert_eq!(
                tail,
                [83, 87, 91, 95, 128],
                "{name}: the non-monotonic tail"
            );
            assert_eq!(
                one_token.last().copied(),
                Some(128),
                "{name}: longest single-token run"
            );
        }

        // The post-key separator: two tokens spaced, one token tight.
        for est in [&cl100k as &dyn TokenEstimator, &o200k] {
            assert_eq!(est.estimate("\": \""), 2, "a spaced post-key separator");
            assert_eq!(est.estimate("\":\""), 1, "a tight post-key separator");
        }

        // And in context, where BPE could have merged across the boundary: exactly
        // one token per key, with nothing else changed between the two spellings.
        let spaced = "{\n  \"a\": 1,\n  \"bb\": 2,\n  \"ccc\": 3\n}";
        let tight = "{\n  \"a\":1,\n  \"bb\":2,\n  \"ccc\":3\n}";
        for est in [&cl100k as &dyn TokenEstimator, &o200k] {
            assert_eq!(
                est.estimate(spaced) - est.estimate(tight),
                3,
                "three keys must save three tokens, one each"
            );
        }
    }

    #[test]
    fn exact_tokenizer_ids_are_stable() {
        let cl100k = Cl100kEstimator::new().expect("cl100k_base tables load");
        let o200k = O200kEstimator::new().expect("o200k_base tables load");
        assert_eq!(cl100k.tokenizer_id(), ids::CL100K_BASE);
        assert_eq!(o200k.tokenizer_id(), ids::O200K_BASE);
        assert_eq!(cl100k.tokenizer_id(), 2);
        assert_eq!(o200k.tokenizer_id(), 3);
    }

    #[test]
    fn empty_string_costs_nothing() {
        assert_eq!(Cl100kEstimator::new().unwrap().estimate(""), 0);
        assert_eq!(O200kEstimator::new().unwrap().estimate(""), 0);
    }

    #[test]
    fn cl100k_matches_known_bpe_count() {
        // "hello world" is a fixed two-token sequence in cl100k_base (`hello`,
        // ` world`). This anchors the wrapper to ground truth: a wrong method or a
        // silent tokenizer swap would move it off 2.
        assert_eq!(Cl100kEstimator::new().unwrap().estimate("hello world"), 2);
    }

    #[test]
    fn o200k_matches_known_bpe_count() {
        // The o200k_base twin of the cl100k anchor above: "hello world" is `hello` +
        // ` world`, two tokens. This pins the wrapper to ground truth — a broken encode
        // path or a silent heuristic fallback (the heuristic scores "hello world" as 4)
        // would move it off 2. It does NOT by itself catch an o200k that loaded cl100k's
        // tables (cl100k also returns 2 here); that swap is caught by
        // `o200k_and_cl100k_are_distinct_tokenizers`. Together the two tests cover both
        // mis-wirings.
        assert_eq!(O200kEstimator::new().unwrap().estimate("hello world"), 2);
    }

    #[test]
    fn o200k_and_cl100k_are_distinct_tokenizers() {
        // The two exact estimators must not be one table behind two names. Rather than
        // bet on a single hand-picked string (o200k's larger, more multilingual vocab
        // diverges from cl100k in ways that are easy to guess wrong), scan a diverse
        // battery and require divergence on at least one — enough to prove
        // `O200kEstimator` is not a relabeled `Cl100kEstimator`.
        let cl100k = Cl100kEstimator::new().unwrap();
        let o200k = O200kEstimator::new().unwrap();
        let battery = [
            "你好世界，这是一段中文测试文本",
            "🎉🎊✨🥳 emoji then prose",
            "supercalifragilisticexpialidocious antidisestablishmentarianism",
            "def foo(x):\n    return x + 1  # inline comment",
            "Ĉ Ĝ Ĥ Ĵ Ŝ Ŭ Esperanto diacritics",
        ];
        let diverges = battery
            .iter()
            .any(|s| cl100k.estimate(s) != o200k.estimate(s));
        assert!(
            diverges,
            "o200k and cl100k produced identical counts across the whole battery — \
             they appear to be the same tokenizer"
        );
    }

    #[test]
    fn exact_estimators_debug_as_a_named_opaque_struct() {
        // `CoreBPE` implements no `Debug`, so these are the crate's only hand-written
        // `Debug` impls — every other type derives one. Both halves of what they print
        // are load-bearing and pinned here: the type name, without which the estimator
        // is unidentifiable in a `{:?}` dump of a config or an error, and the `{ .. }`
        // elision that stands in for the megabyte-scale merge table.
        let cl100k = Cl100kEstimator::new().unwrap();
        let o200k = O200kEstimator::new().unwrap();
        assert_eq!(format!("{cl100k:?}"), "Cl100kEstimator { .. }");
        assert_eq!(format!("{o200k:?}"), "O200kEstimator { .. }");
    }

    #[test]
    fn a_long_run_is_counted_in_parts_without_a_panic() {
        let o200k = O200kEstimator::new().unwrap();
        // Uncut, each took minutes or panicked.
        for unit in [" ", "a", "=", "\u{e9}", "e\u{301}"] {
            let text = unit.repeat(1_300_000);
            let tokens = o200k.estimate(&text);
            assert!(tokens > 0 && tokens <= text.len(), "{unit:?}: {tokens}");
        }
        // Many short runs are never cut.
        let words = "word ".repeat(2_000);
        assert_eq!(o200k.estimate(&words), 2_001);
        assert_eq!(o200k.estimate(""), 0);
    }

    #[test]
    fn a_run_is_cut_after_exactly_the_limit() {
        assert_eq!(MAX_RUN, 1024);
        // Each unit is characters of one kind, or of two that are counted together.
        for unit in [
            " ", "\u{3000}", "a", "=", "\u{1}", "\u{e9}", "a\u{e9}", "=\u{e9}", "=\u{1}", "=\n",
        ] {
            let run: String = unit.chars().cycle().take(MAX_RUN).collect();
            let short: String = unit.chars().cycle().take(MAX_RUN - 1).collect();
            assert_eq!(run_limit(&format!("{run}{unit}")), run.len(), "{unit:?}");
            assert_eq!(run_limit(&run), run.len(), "{unit:?}");
            // One character fewer, then one of no kind: the count starts again.
            let twice = format!("{short}1{short}");
            assert_eq!(run_limit(&twice), twice.len(), "{unit:?}");
            let later = format!("{short}1{run}{unit}");
            assert_eq!(run_limit(&later), short.len() + 1 + run.len(), "{unit:?}");
        }
        // These are not counted together, and digits, in pieces of three, are not counted.
        for unit in ["a=", "a ", "= ", "a\u{3000}", "=\u{3000}", "\u{e9} ", "1"] {
            let text = unit.repeat(MAX_RUN);
            assert_eq!(run_limit(&text), text.len(), "{unit:?}");
        }
        assert_eq!(run_limit(""), 0);
    }

    #[test]
    fn exact_estimate_is_pure() {
        let cl100k = Cl100kEstimator::new().unwrap();
        let input = "{\"user\":\"alice\",\"count\":42,\"tags\":[\"a\",\"b\"]}";
        assert_eq!(cl100k.estimate(input), cl100k.estimate(input));
    }

    #[test]
    fn the_heuristic_is_close_on_dense_json() {
        let json = "{\"user\":\"alice\",\"count\":42,\"tags\":[\"a\",\"b\"],\"ok\":true}";
        let exact = Cl100kEstimator::new().unwrap().estimate(json);
        assert_eq!((HeuristicEstimator.estimate(json), exact), (21, 19));
    }

    /// The tab-layout comparison E2's module docs rest on, pinned.
    ///
    /// Two claims live in that paragraph and only one of them was ever true. The
    /// structural half — a BPE tokenizer merges `,"` and `":"` but never a `\t"`
    /// boundary, so a tab-separated row can never be the cheaper spelling — holds.
    /// The magnitude half did not: the paragraph claimed a tab layout spent *most* of
    /// the key-dedup saving straight back at the tokenizer, and nothing measured it.
    /// It is wrong for the typical table. A third of the shapes surveyed here give
    /// back nothing whatever, the median gives back a fifth, and "most" is reached
    /// only on tables whose every value is a string, from three fields wide. The
    /// figures the module docs now quote are computed here, so a tokenizer upgrade
    /// that moves them fails a test instead of rotting a sentence.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn the_tab_layout_is_priced_the_way_the_e2_docs_say_it_is() {
        /// Build (keys repeated on every element, E2's `+[…]` rows, hypothetical
        /// tab-separated rows) for one value family and table size. The header is
        /// identical in the last two, so the only difference measured is the row
        /// separator.
        fn build(family: usize, fields: usize, rows: usize) -> (String, String, String) {
            let key = |j: usize| format!("\"field{j}\"");
            let val = |i: usize, j: usize| match family {
                0 => match j % 3 {
                    0 => format!("{}", i * 10 + j),
                    1 => format!("\"value{i}_{j}\""),
                    _ => String::from("true"),
                },
                1 => match j % 3 {
                    0 => format!("{i}"),
                    1 => format!("\"item{i}\""),
                    _ => String::from("true"),
                },
                2 => format!("\"{}\"", char::from(b'a' + u8::try_from(i % 26).unwrap())),
                3 => format!("{}", i * 1_000_003 + j),
                4 => format!("\"2026-09-0{}T12:{:02}:00Z\"", (i % 9) + 1, j % 60),
                _ => format!("\"{}\"", "x".repeat(1 + (i + j) % 12)),
            };

            let mut repeated = String::from("[");
            for i in 0..rows {
                if i > 0 {
                    repeated.push(',');
                }
                repeated.push('{');
                for j in 0..fields {
                    if j > 0 {
                        repeated.push(',');
                    }
                    repeated.push_str(&key(j));
                    repeated.push(':');
                    repeated.push_str(&val(i, j));
                }
                repeated.push('}');
            }
            repeated.push(']');

            let header: Vec<String> = (0..fields).map(key).collect();
            let mut tabular = format!("\n#{rows}[{}]\n", header.join(","));
            let mut tabbed = tabular.clone();
            for i in 0..rows {
                let vs: Vec<String> = (0..fields).map(|j| val(i, j)).collect();
                tabular.push_str("+[");
                tabular.push_str(&vs.join(","));
                tabular.push_str("]\n");
                tabbed.push('+');
                tabbed.push_str(&vs.join("\t"));
                tabbed.push('\n');
            }
            (repeated, tabular, tabbed)
        }

        let cl100k = Cl100kEstimator::new().unwrap();
        let o200k = O200kEstimator::new().unwrap();

        // The structural half, stated as the module docs state it.
        for est in [&cl100k as &dyn TokenEstimator, &o200k] {
            assert_eq!(est.estimate(",\""), 1, "`,\"` merges into one token");
            assert_eq!(est.estimate("\":\""), 1, "`\":\"` merges into one token");
            assert_eq!(est.estimate("\t\""), 2, "`\\t\"` is never merged");
        }

        // Percentage of E2's key-dedup saving that a tab layout would hand back, over
        // six value families, six widths, four heights and both tokenizers.
        // (give-back, family, fields, rows), one per tokenizer.
        let mut surveyed: Vec<(i64, usize, usize, usize)> = Vec::new();
        for family in 0..6 {
            for fields in [2usize, 3, 5, 8, 12, 20] {
                for rows in [4usize, 8, 25, 100] {
                    let (base, tabular, tabbed) = build(family, fields, rows);
                    for est in [&cl100k as &dyn TokenEstimator, &o200k] {
                        let b = i64::try_from(est.estimate(&base)).unwrap();
                        let e = i64::try_from(est.estimate(&tabular)).unwrap();
                        let t = i64::try_from(est.estimate(&tabbed)).unwrap();
                        let saved = b - e;
                        assert!(saved > 0, "E2 must save on family{family} {fields}x{rows}");
                        surveyed.push(((saved - (b - t)) * 100 / saved, family, fields, rows));
                    }
                }
            }
        }
        let mut given_back: Vec<i64> = surveyed.iter().map(|s| s.0).collect();
        given_back.sort_unstable();

        let cases = given_back.len();
        let median = given_back.get(cases / 2).copied().unwrap();
        let worst = given_back.last().copied().unwrap();
        let free = given_back.iter().filter(|v| **v == 0).count();
        let most = given_back.iter().filter(|v| **v > 50).count();
        assert_eq!(
            given_back.first().copied().unwrap(),
            0,
            "a tab layout must never come out cheaper than E2's own row spelling"
        );
        assert_eq!(cases, 288, "the survey size the module docs quote");
        assert_eq!(
            free, 96,
            "shapes on which a tab layout costs exactly the same"
        );
        assert_eq!(median, 20, "median give-back, in percent of the saving");
        assert_eq!(most, 90, "shapes on which a tab really does give back most");
        assert_eq!(worst, 86, "worst give-back, in percent of the saving");

        // The docs say which shapes give back more than half, too: tables whose every
        // value is a string -- families 2, 4 and 5 in `build` -- at three fields or
        // more. The count alone let that description say "wide rows of long string
        // values" about date strings three fields wide.
        let over_half: Vec<_> = surveyed.iter().filter(|s| s.0 > 50).collect();
        assert!(
            over_half
                .iter()
                .all(|s| matches!(s.1, 2 | 4 | 5) && s.2 >= 3),
            "a shape the E2 docs do not describe gives back more than half: {over_half:?}"
        );
        // And which widths, family by family: dates and short runs from three fields
        // up, one-letter strings only from five. Asserting only that *some* shape three
        // fields wide got there let a status note credit it to the one-letter tables.
        let widths = |family: usize| {
            let mut w: Vec<usize> = over_half
                .iter()
                .filter(|s| s.1 == family)
                .map(|s| s.2)
                .collect();
            w.sort_unstable();
            w.dedup();
            w
        };
        assert_eq!(widths(2), [5, 8, 12, 20], "one-letter strings");
        assert_eq!(widths(4), [3, 5, 8, 12, 20], "dates");
        assert_eq!(widths(5), [3, 5, 8, 12, 20], "short runs of one letter");

        // The docs also say *where* the peak is — twenty date-like fields, which is
        // family 4 at 20 fields in `build` — and a number pinned without its place
        // lets the place rot. Every case that reaches the peak must be that shape.
        let at_peak: Vec<_> = surveyed.iter().filter(|s| s.0 == worst).collect();
        assert!(
            at_peak.iter().all(|s| s.1 == 4 && s.2 == 20),
            "the peak give-back is not where the E2 docs put it: {at_peak:?}"
        );
    }

    /// One document of each content family, sized by `n`. The families are chosen
    /// to be ordinary agent tool output, not adversarial: prose, structured
    /// key/value rows, file paths, digests, UUIDs, base64.
    fn survey_document(family: usize, n: usize) -> String {
        let hex = |i: usize, w: usize| -> String {
            (0..w)
                .map(|j| {
                    char::from_digit(u32::try_from((i * 7 + j * 11) % 16).unwrap(), 16).unwrap()
                })
                .collect()
        };
        let join = |v: Vec<String>| v.join(",");
        match family {
            0 => format!(
                "{{\"text\":\"{}\"}}",
                "the quick brown fox jumps over the lazy dog and then runs away ".repeat(n)
            ),
            1 => format!(
                "{{{}}}",
                join(
                    (0..n * 4)
                        .map(|i| format!("\"field_name_{i}\":\"reasonable value {i}\""))
                        .collect()
                )
            ),
            2 => format!(
                "[{}]",
                join(
                    (0..n * 4)
                        .map(|i| format!("\"/usr/local/lib/node_modules/pkg{i}/dist/index.js\""))
                        .collect()
                )
            ),
            3 => format!(
                "{{{}}}",
                join(
                    (0..n)
                        .map(|i| format!("\"d{i}\":\"{}\"", hex(i, 64)))
                        .collect()
                )
            ),
            4 => format!(
                "[{}]",
                join(
                    (0..n * 2)
                        .map(|i| {
                            format!(
                                "\"{}-{}-4{}-a{}-{}\"",
                                hex(i, 8),
                                hex(i + 1, 4),
                                hex(i + 2, 3),
                                hex(i + 3, 3),
                                hex(i + 4, 12)
                            )
                        })
                        .collect()
                )
            ),
            _ => format!(
                "{{{}}}",
                join(
                    (0..n)
                        .map(|i| format!(
                            "\"b{i}\":\"{}\"",
                            "aGVsbG8gd29ybGQgdGhpcyBpcyBiYXNlNjQ=".repeat(2)
                        ))
                        .collect()
                )
            ),
        }
    }

    /// The direction of the heuristic's absolute error, pinned.
    ///
    /// The scanner is neither an upper nor a lower bound: it charges six letters a token
    /// whatever they spell, and a tokenizer has few merges for random ones. The figures
    /// the docs of [`HeuristicEstimator`] quote are computed here.
    #[test]
    fn the_heuristic_bias_is_two_sided_the_way_the_docs_say_it_is() {
        let cl100k = Cl100kEstimator::new().unwrap();
        let o200k = O200kEstimator::new().unwrap();

        // Signed relative error of the heuristic against each exact tokenizer, in
        // percent, kept per family so the docs can quote a per-family band.
        let mut per_family: Vec<Vec<i64>> = vec![Vec::new(); 6];
        for (family, bucket) in per_family.iter_mut().enumerate() {
            for n in [1usize, 2, 4, 8] {
                let s = survey_document(family, n);
                let h = i64::try_from(HeuristicEstimator.estimate(&s)).unwrap();
                for est in [&cl100k as &dyn TokenEstimator, &o200k] {
                    let e = i64::try_from(est.estimate(&s)).unwrap();
                    assert!(e > 0, "family{family} n={n} tokenized to nothing");
                    bucket.push((h - e) * 100 / e);
                }
            }
        }

        let all: Vec<i64> = per_family.iter().flatten().copied().collect();
        assert_eq!(all.len(), 48, "the survey size the module docs quote");
        assert_eq!(
            all.iter().filter(|v| **v < 0).count(),
            8,
            "one family of six under-counts real tokens"
        );
        let under: Vec<i64> = all.iter().copied().filter(|v| *v < 0).collect();
        assert_eq!(
            (
                -under.iter().copied().min().unwrap(),
                -under.iter().copied().max().unwrap()
            ),
            (62, 53),
            "the 53%-to-62% under-count band the docs quote"
        );

        // Per-family bands, in the order the module docs list them.
        let bands: [(&str, i64, i64); 6] = [
            ("prose", 0, 0),
            ("word-shaped key/value", 19, 19),
            ("file paths", 71, 74),
            ("SHA-256 digests", 0, 0),
            ("UUIDs", 5, 8),
            ("base64 blobs", -62, -53),
        ];
        for (bucket, (name, lo, hi)) in per_family.iter().zip(bands) {
            assert_eq!(
                (
                    bucket.iter().copied().min().unwrap(),
                    bucket.iter().copied().max().unwrap()
                ),
                (lo, hi),
                "{name}: the band the module docs quote"
            );
        }
    }
}
