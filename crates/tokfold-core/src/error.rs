//! Error taxonomy for the engine.
//!
//! Two rules govern this module:
//!
//! * **Compress errors are recoverable by design.** Every [`CompressError`] leaves
//!   the input untouched — core never consumes or rewrites the buffer it rejects —
//!   so the caller can forward the original bytes unmodified rather than fail. The
//!   tool must never eat an agent's tool output. What core promises is that the
//!   bytes are still there to forward; whether forwarding them then succeeds is the
//!   caller's I/O, and the CLI says so separately when it does not (the messages are
//!   quoted on `every_compress_error_prints_the_numbers_it_carries` below).
//! * **Decompress errors are contract violations.** They fail loudly and never
//!   return a best-effort guess.
//! * **Decode errors say why a text is not a rendering this crate can read back.**
//!   [`decode`](crate::decode()) reads what the model saw, not the archive, so a
//!   [`DecodeError`] is the answer for a text that was never a rendering, or was
//!   edited, truncated or built by hand; it never returns partially decoded JSON.
//!
//! Core performs no I/O, so no variant wraps [`std::io::Error`].

/// Failure while compressing an input buffer.
///
/// Every variant is recoverable: the input is left untouched, so the caller can
/// forward the original bytes.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CompressError {
    /// The input was not well-formed JSON.
    ///
    /// Also covers `NaN`/`Infinity` (which Python's `json.dumps` emits but JSON
    /// does not define), truncated documents and trailing garbage. Core never
    /// repairs input.
    #[error("invalid JSON at byte {byte_offset}: {msg}")]
    InvalidJson {
        /// Byte offset into the input where parsing failed.
        byte_offset: usize,
        /// Human-readable reason.
        msg: String,
    },

    /// The input exceeded a size limit — the configured one, or the format's
    /// structural ceiling.
    #[error("input {size} bytes exceeds limit {limit}")]
    InputTooLarge {
        /// Actual input length in bytes.
        size: usize,
        /// The limit that tripped, in bytes.
        ///
        /// Usually the configured
        /// [`ConfigBuilder::max_input_bytes`](crate::ConfigBuilder::max_input_bytes).
        /// The parser reports `u32::MAX` instead when the input cannot be addressed
        /// by the `u32` offsets a [`Span`](crate::tape::Span) holds — a structural
        /// ceiling no setter can raise, reachable by configuring `max_input_bytes`
        /// to 4 GiB or more or by calling [`tape::parse`](crate::tape::parse) directly. So
        /// this value is not always one the caller configured.
        limit: usize,
    },

    /// The input nested deeper than the configured limit.
    ///
    /// Raised by an explicit depth counter; the parser is iterative and cannot
    /// overflow the stack.
    #[error("nesting depth {depth} exceeds limit {limit}")]
    DepthExceeded {
        /// Depth reached when the limit tripped.
        depth: usize,
        /// Configured maximum depth.
        limit: usize,
    },

    /// The input was not valid UTF-8.
    #[error("input is not valid UTF-8 at byte {byte_offset}")]
    NotUtf8 {
        /// Byte offset of the first invalid sequence.
        ///
        /// This is [`Utf8Error::valid_up_to`], so everything before it did decode.
        /// It is the byte the caller has to look at, which the bare sentence this
        /// used to carry made them find for themselves -- on inputs where the
        /// answer is one byte somewhere in a megabyte of log capture.
        ///
        /// [`Utf8Error::valid_up_to`]: core::str::Utf8Error::valid_up_to
        byte_offset: usize,
    },
}

/// Failure while decoding a `TKFD` archive.
///
/// Decoding is fail-closed: any of these means the caller receives an error, never
/// partially recovered bytes.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DecompressError {
    /// The buffer did not start with the `TKFD` magic.
    #[error("not a recognized payload (bad magic)")]
    BadMagic,

    /// The archive was written by a newer format version than this build supports.
    #[error("format version {found} > supported {supported}")]
    UnsupportedVersion {
        /// Version read from the header.
        found: u16,
        /// Highest version this build can decode.
        supported: u16,
    },

    /// The archive was structurally invalid.
    ///
    /// The word is "archive" rather than "payload" because every offset this
    /// reports lies in the header: the fixed fields at offsets 4, 5, 6 and 8 — each
    /// missing when the archive ends before it, or a
    /// version `0` (a higher version is `UnsupportedVersion` instead), and an encoder id, tokenizer id or flag word
    /// other than the one v0.0.1 writes (a flag bit this build names and never
    /// sets — bits 0 to 2 — is reported here, at 8; a bit in the reserved range 3
    /// to 15 is `ReservedBitsSet` instead); the ULEB128 length field, reported at
    /// the faulting byte (10 to 19) when a byte is missing, overlong or would
    /// overflow the `u64`, at 20 — one past the field — when the tenth byte is
    /// `0x80` or `0x81`, the only two values that keep the continuation bit without
    /// overflowing (overflow is checked first, so nine `0x80` bytes and a `0x82`
    /// say 19, not 20), and at 10 when a well-formed length disagrees with the
    /// payload that follows it; and a checksum the archive ends inside,
    /// reported at the offset the checksum should begin (11 to 20). The one site
    /// that would name a position in the payload region — `decompress` finding no
    /// bytes at `payload_start` — cannot fire, because `Header::decode` returns as
    /// `payload_start` the end of a checksum slice it has just required to exist.
    /// "Payload corrupted at byte 8" pointed a reader at the eighth byte of a
    /// payload that starts past the checksum.
    #[error("archive corrupted at byte {byte_offset}")]
    Corrupt {
        /// Byte offset at which decoding stopped, counted from the start of the
        /// archive — so every offset lands in the `TKFD` header, whose layout the
        /// CLI README documents.
        ///
        /// This is where the decoder *needed* a byte, which is not always a byte
        /// the archive has: an archive that ends early reports the offset it ran
        /// out at, so the value can equal `archive.len()` (it never exceeds it —
        /// pinned by `corrupt_offset_never_exceeds_the_archive_length`). Treat it
        /// as a position in the format, not as an index into the buffer — indexing
        /// an archive with it can panic.
        byte_offset: usize,
    },

    /// The reconstructed original did not match the checksum in the header.
    #[error("integrity checksum mismatch")]
    ChecksumMismatch,

    /// A header bit documented as reserved-must-be-zero was set.
    ///
    /// Rejecting these keeps forward-compatible flags from being silently ignored.
    #[error("reserved header bits are not zero")]
    ReservedBitsSet,
}

/// Failure while decoding a rendering back into JSON with [`decode`](crate::decode()).
///
/// Byte offsets name different texts, and each variant says which: offsets into the
/// rendering as given ([`NotUtf8`](Self::NotUtf8), [`NotARendering`](Self::NotARendering),
/// [`Malformed`](Self::Malformed)) or into the JSON the decoder rebuilt
/// ([`InvalidJson`](Self::InvalidJson)).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DecodeError {
    /// The rendering was not valid UTF-8. Every rendering this crate writes is.
    #[error("rendering is not valid UTF-8 at byte {byte_offset}")]
    NotUtf8 {
        /// Byte offset of the first invalid sequence
        /// ([`Utf8Error::valid_up_to`](core::str::Utf8Error::valid_up_to)).
        byte_offset: usize,
    },

    /// The text opens with neither sentinel line, so it would have to be a
    /// passthrough rendering — the input itself — and it is neither one JSON
    /// document nor JSON Lines.
    #[error(
        "not a tokfold rendering: no sentinel line, and not JSON or JSON Lines \
         (invalid JSON at byte {byte_offset}: {msg})"
    )]
    NotARendering {
        /// Byte offset into the rendering where the whole-text JSON parse failed.
        byte_offset: usize,
        /// The parser's reason at that offset.
        msg: String,
    },

    /// The sentinel line names a tag this build does not decode.
    #[error("unknown rendering tag {tag:?}")]
    UnknownTag {
        /// The tag as written, cut to its first 40 characters.
        tag: String,
    },

    /// The body breaks its encoder's grammar.
    #[error("malformed rendering at byte {byte_offset}: {reason}")]
    Malformed {
        /// Byte offset into the rendering of the line, cell or path where the grammar
        /// was broken, or the rendering's length when the text ended too early. For a
        /// legacy `raw` frame's body it is where parsing that body as one JSON
        /// document failed, as for [`NotARendering`](Self::NotARendering).
        byte_offset: usize,
        /// Which rule was broken.
        reason: &'static str,
    },

    /// A `refs` rendering holds a reference `"$N"` with no entry `N` in its legend,
    /// or a single-`$` value that is not a reference (`"$01"`), which the encoder
    /// would have escaped.
    #[error("reference {lexeme} names no entry of a legend with {entries} entries")]
    BadReference {
        /// The reference lexeme, quotes included, cut to its first 32 bytes.
        lexeme: String,
        /// How many entries the legend holds.
        entries: usize,
    },

    /// The rebuilt text is not valid JSON. Each grammar copies its values verbatim
    /// and checks only the structure around them, so a value edited into something
    /// that is not JSON is caught here, after the rebuild.
    #[error("decoded text is not valid JSON at byte {byte_offset}: {msg}")]
    InvalidJson {
        /// Byte offset into the decoded text, not into the rendering.
        byte_offset: usize,
        /// The parser's reason at that offset.
        msg: String,
    },

    /// The rebuilt JSON nests deeper than the configured limit.
    #[error("decoded nesting depth {depth} exceeds limit {limit}")]
    DepthExceeded {
        /// Depth reached when the limit tripped.
        depth: usize,
        /// The limit: [`ConfigBuilder::max_depth`](crate::ConfigBuilder::max_depth),
        /// plus one for a JSON Lines rendering, whose records sit inside one array.
        limit: usize,
    },

    /// The rebuilt JSON would be longer than the limit. Decoding stops at the limit,
    /// so a rendering that expands without bound is refused before it is built.
    #[error("decoded output exceeds limit {limit} bytes")]
    OutputTooLarge {
        /// The limit in bytes:
        /// [`ConfigBuilder::max_input_bytes`](crate::ConfigBuilder::max_input_bytes)
        /// plus 2, the most a JSON Lines input's records array is longer than the
        /// input (its brackets); or `u32::MAX` when the text cannot be addressed by
        /// the parser's `u32` offsets.
        limit: usize,
    },

    /// A passthrough body — the whole text when it opens with no sentinel line, or
    /// what follows a legacy `⟦tkfd:v1:raw⟧` frame line — is longer than the limit
    /// [`OutputTooLarge`](Self::OutputTooLarge) names. It is refused on its own
    /// length, before it is parsed, so this says nothing about what it would decode
    /// to, or whether it would decode at all. A JSON document passed through decodes
    /// to itself, so for one the bound is the output's; a JSON Lines body is held to
    /// it too, although the records array it would rebuild can be shorter (its empty
    /// and whitespace-only lines drop out). No passthrough rendering
    /// [`Compressor::compress`](crate::Compressor::compress) writes reaches it: that
    /// refuses an input longer than
    /// [`ConfigBuilder::max_input_bytes`](crate::ConfigBuilder::max_input_bytes).
    #[error("passthrough body is {len} bytes, over the {limit}-byte limit")]
    PassthroughTooLarge {
        /// The length of the body in bytes.
        len: usize,
        /// The limit in bytes, the same as [`OutputTooLarge`](Self::OutputTooLarge)'s.
        limit: usize,
    },
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use crate::{Compressor, Config};

    fn rejected(config: Config, input: &[u8]) -> String {
        Compressor::new(config)
            .compress(input)
            .unwrap_err()
            .to_string()
    }

    /// The whole line, numbers included, for every compression failure.
    ///
    /// The CLI prints these after `passing input through uncompressed:` from a
    /// `compress` that passed its input through, inside `the input was rejected (…) and
    /// passing it through failed` or `… and not passed through` from one that could
    /// not, and after `cannot compute stats:` from `stats`, and the MCP server returns
    /// them as the reason a call was declined, so the number in each is what a reader
    /// acts on. Tests elsewhere match the variant; a variant can keep its fields while
    /// its message drops or swaps them. Each input is one the engine really rejects — a
    /// hand-built value would only prove the format string.
    #[test]
    fn every_compress_error_prints_the_numbers_it_carries() {
        let limited = |bytes: usize, depth: usize| {
            Config::builder()
                .max_input_bytes(bytes)
                .max_depth(depth)
                .build()
        };
        assert_eq!(
            rejected(limited(4, 512), b"[1,2,3]"),
            "input 7 bytes exceeds limit 4"
        );
        assert_eq!(
            rejected(limited(1 << 24, 2), b"[[[1]]]"),
            "nesting depth 3 exceeds limit 2"
        );
        // The default limit, where the CLI README says 512 is accepted and 513 is not:
        // the depth reported is the first level past the limit, not how deep the input
        // goes.
        assert_eq!(
            rejected(Config::default(), "[".repeat(600).as_bytes()),
            "nesting depth 513 exceeds limit 512"
        );
        assert_eq!(
            rejected(Config::default(), b"[\"a\xff\"]"),
            "input is not valid UTF-8 at byte 3"
        );
        assert_eq!(
            rejected(Config::default(), b"[1,]"),
            "invalid JSON at byte 3: expected a JSON value"
        );
    }

    /// The same for decoding: one real archive, one header byte changed per case.
    #[test]
    fn every_decompress_error_prints_the_numbers_it_carries() {
        let compressor = Compressor::new(Config::default());
        let archive = compressor.compress(b"{\"a\": 1}").unwrap().archive;
        let with = |offset: usize, value: u8| {
            let mut bytes = archive.clone();
            bytes[offset] = value;
            compressor.decompress(&bytes).unwrap_err().to_string()
        };
        assert_eq!(with(0, b'X'), "not a recognized payload (bad magic)");
        assert_eq!(with(4, 2), "format version 2 > supported 1");
        assert_eq!(with(5, 9), "archive corrupted at byte 5");
        assert_eq!(with(8, 0x08), "reserved header bits are not zero");
        let last = archive.len() - 1;
        assert_eq!(with(last, archive[last] ^ 1), "integrity checksum mismatch");
    }
}
