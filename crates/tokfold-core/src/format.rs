//! The `TKFD` archive header: encode, decode, integrity checksum.
//!
//! The archive is a fixed-order header followed by an encoder-specific payload:
//!
//! ```text
//! magic[4] | version:u8 | encoder_id:u8 | tokenizer_id:u16 | flags:u16
//!          | original_len:uleb128 | checksum[32] | payload…
//! ```
//!
//! Invariants this module upholds:
//!
//! * **All multi-byte integers are little-endian.** `original_len` is an unsigned
//!   `LEB128` varint (max 10 bytes). Four faults are rejected as
//!   [`DecompressError::Corrupt`], never silently normalized: a byte the archive ends
//!   before, an overlong spelling, a value too large for `u64`, and a field whose
//!   tenth byte keeps the continuation bit without overflowing. That fourth fault is
//!   neither an overflow nor a missing byte — ten `0x80` bytes carry no value bits at
//!   all — and it is the only one reported outside the field, one past it, which for
//!   `original_len` is byte 20. Only a tenth byte of `0x80` or `0x81` reaches 20,
//!   because overflow is checked before the continuation bit and the tenth byte's
//!   ceiling is `u64::MAX >> 63`, which is 1: ten `0xFF` bytes never clear the bit
//!   either, yet they are the third fault, reported at 19. `read_uleb128` derives
//!   every offset and `leb128_overflow_rejected` pins all 256 tenth bytes.
//! * **Encoding is deterministic and bit-stable.** The same [`Header`] produces the
//!   same bytes on every call and every build. Nondeterministic output would
//!   invalidate a provider's prompt cache.
//! * **The checksum is `SHA-256` of the *original* input**, not of the payload. It
//!   is verified against the reconstructed original after decoding, so a decoder
//!   never returns partially-recovered bytes. It detects **corruption, not
//!   tampering**: the digest is unkeyed and travels inside the archive it covers, so
//!   anyone able to modify the archive can recompute it to match. An integrity
//!   guarantee against a *modifying adversary* would require a keyed construction (a
//!   MAC); this format has none and claims none. What the checksum does guarantee is
//!   unchanged: an accidental bit flip, a truncated write or a mismatched payload is
//!   caught and fails closed.
//! * **Fail closed.** Bad magic, an unknown version, a set reserved bit, a
//!   malformed varint or a checksum mismatch each return an error rather than a
//!   best-effort guess.
//!
//! This module owns only the framing. Reconstructing the original from the payload
//! (and thus the final checksum verification via [`verify_checksum`]) belongs to the
//! decoder that knows the payload's encoder.

use crate::error::DecompressError;

/// Literal magic that opens every `TKFD` archive.
pub const MAGIC: [u8; 4] = *b"TKFD";

/// Format version this build writes. The decoder accepts every version ever
/// shipped; only version `1` exists.
pub const VERSION: u8 = 1;

/// Number of checksum bytes (`SHA-256` digest width).
const CHECKSUM_LEN: usize = 32;

// The four offsets below are `pub(crate)` on purpose. `compressor` aims its
// `Corrupt { byte_offset }` errors at individual header fields, and it used to do
// that from a second, hand-maintained copy of these expressions. Two copies of a
// frozen layout agree until the layout moves, and then nothing complains: both
// sides compile, and every offset an archive reports silently names the wrong
// field. This module owns the layout, so it owns the offsets too — the same
// reasoning the CLI already applies to [`MAGIC`], which it imports rather than
// spells.

/// Byte offset of the `version` field, derived from the frozen layout.
const VERSION_OFFSET: usize = MAGIC.len();
/// Byte offset of the `encoder_id` field.
pub(crate) const ENCODER_ID_OFFSET: usize = VERSION_OFFSET + 1;
/// Byte offset of the little-endian `tokenizer_id` field.
pub(crate) const TOKENIZER_ID_OFFSET: usize = ENCODER_ID_OFFSET + 1;
/// Byte offset of the little-endian `flags` field.
pub(crate) const FLAGS_OFFSET: usize = TOKENIZER_ID_OFFSET + 2;
/// Byte offset of the `original_len` varint.
pub(crate) const ORIGINAL_LEN_OFFSET: usize = FLAGS_OFFSET + 2;

/// Mask of `flags` bits 3..=15, all of which MUST be zero in this version.
const FLAGS_RESERVED_MASK: u16 = 0xFFF8;

/// Maximum bytes an unsigned `LEB128`-encoded `u64` may occupy.
const ULEB128_MAX_BYTES: usize = 10;

// `read_uleb128` shifts by `i * 7` for `i` up to `ULEB128_MAX_BYTES - 1` and guards
// the shift with `u64::MAX >> shift`, which itself panics once `shift` reaches 64.
// The guard is therefore only sound while this constant stays at 10; raising it to
// 11 would turn an 11-byte varint in a hostile archive into a debug-build panic in
// the one function whose whole job is to survive hostile archives. Nothing in the
// loop makes that dependency visible, so state it where the constant is defined.
const _: () = assert!(
    (ULEB128_MAX_BYTES - 1) * 7 < 64,
    "ULEB128_MAX_BYTES is too large: read_uleb128 would shift a u64 by 64 or more"
);

/// Value bits of a `LEB128` byte.
const LOW_SEVEN_BITS: u8 = 0x7F;

/// Continuation bit of a `LEB128` byte.
const CONTINUATION_BIT: u8 = 0x80;

/// Decoded `flags` field (bits 0..=2). Reserved bits 3..=15 are validated on
/// decode and are never represented here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Flags {
    /// Bit 0: a byte-exact sidecar accompanies the archive.
    ///
    /// Reserved in v0.0.2: nothing sets it. No encoder emits a sidecar, and the
    /// `tokfold` binary has no flag that asks for one — the bit exists so the
    /// opt-in byte-exact mode can claim wire space now instead of at a later
    /// version bump.
    ///
    /// [`Header::decode`] parses and preserves it, so it survives a header round
    /// trip — but that is not forward compatibility. The crate's only recovery API,
    /// [`Compressor::decompress`](crate::Compressor::decompress), rejects any
    /// non-default flags with [`DecompressError::Corrupt`] and returns no bytes, so
    /// an archive from a future build that sets this bit is hard-rejected by every
    /// reader released so far (v0.0.1 and v0.0.2). The reserved bit buys wire space, not compatibility:
    /// shipping the sidecar mode still requires a coordinated format change.
    pub has_sidecar: bool,
    /// Bit 1: reserved for a future segmented layout in which a size-limited
    /// consumer could drop trailing payload segments.
    ///
    /// Reserved in v0.0.2: nothing sets it, and it licenses nothing. Truncating an
    /// archive this version writes is never safe — the checksum covers the whole
    /// original, so a short payload fails the length cross-check before
    /// [`verify_checksum`] is even reached, and the module invariant above (a decoder
    /// never returns partially-recovered bytes) still holds unconditionally. Like
    /// [`has_sidecar`](Self::has_sidecar), the bit decodes but
    /// [`Compressor::decompress`](crate::Compressor::decompress) rejects any archive
    /// carrying it as [`DecompressError::Corrupt`].
    pub truncation_tolerated: bool,
    /// Bit 2: reserved for a future lossy codec, to mark an archive at least one of
    /// whose segments cannot be reconstructed byte-exactly.
    ///
    /// Reserved in v0.0.2: nothing sets it. No shipped encoder is lossy — every
    /// archive reconstructs its original exactly and every pass reports
    /// [`Fidelity::Lossless`](crate::Fidelity::Lossless), so the
    /// `Fidelity::Lossy` this bit would announce is unreachable. Like
    /// [`has_sidecar`](Self::has_sidecar), the bit decodes but
    /// [`Compressor::decompress`](crate::Compressor::decompress) rejects any archive
    /// carrying it as [`DecompressError::Corrupt`].
    pub segment_lossy: bool,
}

impl Flags {
    /// Packs the three flag bits into the on-wire `u16`. Reserved bits 3..=15 are
    /// zero by construction, so a round trip through [`Flags::from_bits`] is exact.
    #[must_use]
    pub fn to_bits(self) -> u16 {
        let mut bits = 0u16;
        if self.has_sidecar {
            bits |= 0b0001;
        }
        if self.truncation_tolerated {
            bits |= 0b0010;
        }
        if self.segment_lossy {
            bits |= 0b0100;
        }
        bits
    }

    /// Parses the on-wire `flags` field.
    ///
    /// Any reserved bit (3..=15) being set is a forward-compatibility hazard — a
    /// future flag this build cannot honour — and returns
    /// [`DecompressError::ReservedBitsSet`].
    pub fn from_bits(bits: u16) -> Result<Self, DecompressError> {
        if bits & FLAGS_RESERVED_MASK != 0 {
            return Err(DecompressError::ReservedBitsSet);
        }
        Ok(Self {
            has_sidecar: bits & 0b0001 != 0,
            truncation_tolerated: bits & 0b0010 != 0,
            segment_lossy: bits & 0b0100 != 0,
        })
    }
}

/// A decoded `TKFD` header. Fields are readable, but the struct is
/// `#[non_exhaustive]`: construct it through [`Header::new`] so future fields
/// cannot silently default to a wrong value.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    /// Which sealed encoder produced the payload (`0` = Passthrough).
    pub encoder_id: u8,
    /// The slot the wire format reserves for the tokenizer under which the
    /// encoder-selection candidate rule was evaluated. v0.0.2 always writes `0` here and
    /// reports the configured cost model out-of-band on [`crate::Stats`]; `decompress`
    /// rejects any other value as `Corrupt`.
    pub tokenizer_id: u16,
    /// Optional-feature flags (bits 0..=2).
    pub flags: Flags,
    /// Byte length of the original input, cross-checked after reconstruction.
    pub original_len: u64,
    /// `SHA-256` digest of the original input bytes.
    pub checksum: [u8; CHECKSUM_LEN],
}

impl Header {
    /// Builds a header for encoding. `version` and `magic` are not parameters —
    /// this build always writes [`VERSION`] and [`MAGIC`].
    #[must_use]
    pub const fn new(
        encoder_id: u8,
        tokenizer_id: u16,
        flags: Flags,
        original_len: u64,
        checksum: [u8; CHECKSUM_LEN],
    ) -> Self {
        Self {
            encoder_id,
            tokenizer_id,
            flags,
            original_len,
            checksum,
        }
    }

    /// Appends the encoded header to `out`. The payload, if any, is appended by the
    /// caller. Deterministic: identical headers always emit identical bytes.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(self.encoder_id);
        out.extend_from_slice(&self.tokenizer_id.to_le_bytes());
        out.extend_from_slice(&self.flags.to_bits().to_le_bytes());
        write_uleb128(self.original_len, out);
        out.extend_from_slice(&self.checksum);
    }

    /// Decodes the header prefix of `archive`, returning the header and the byte
    /// offset at which the payload begins.
    ///
    /// This validates framing only — magic, version, reserved flag bits and the
    /// varint. It does **not** verify the checksum, which requires the
    /// reconstructed original; the decoder calls [`verify_checksum`] after decoding
    /// the payload. Failures:
    ///
    /// * bytes do not start with [`MAGIC`] → [`DecompressError::BadMagic`];
    /// * `version` greater than [`VERSION`] → [`DecompressError::UnsupportedVersion`];
    /// * any other unshipped version, or a field truncated at its boundary →
    ///   [`DecompressError::Corrupt`];
    /// * a set reserved flag bit → [`DecompressError::ReservedBitsSet`];
    /// * a varint that is overlong, overflows `u64`, or spends all ten bytes with the
    ///   continuation bit still set → [`DecompressError::Corrupt`]. Only the third is
    ///   reported outside the field, at byte 20, and only a tenth byte of `0x80` or
    ///   `0x81` reaches it — overflow is checked first, so ten `0xFF` bytes are the
    ///   second fault, at 19; see `read_uleb128`.
    pub fn decode(archive: &[u8]) -> Result<(Self, usize), DecompressError> {
        if archive.get(0..MAGIC.len()) != Some(MAGIC.as_slice()) {
            return Err(DecompressError::BadMagic);
        }

        let Some(&version) = archive.get(VERSION_OFFSET) else {
            return Err(DecompressError::Corrupt {
                byte_offset: VERSION_OFFSET,
            });
        };
        if version > VERSION {
            return Err(DecompressError::UnsupportedVersion {
                found: u16::from(version),
                supported: u16::from(VERSION),
            });
        }
        if version != VERSION {
            // Only version 1 has ever shipped; a lower value is a malformed header.
            return Err(DecompressError::Corrupt {
                byte_offset: VERSION_OFFSET,
            });
        }

        let Some(&encoder_id) = archive.get(ENCODER_ID_OFFSET) else {
            return Err(DecompressError::Corrupt {
                byte_offset: ENCODER_ID_OFFSET,
            });
        };

        let tokenizer_id = match archive.get(TOKENIZER_ID_OFFSET..TOKENIZER_ID_OFFSET + 2) {
            Some(&[b0, b1]) => u16::from_le_bytes([b0, b1]),
            _ => {
                return Err(DecompressError::Corrupt {
                    byte_offset: TOKENIZER_ID_OFFSET,
                });
            }
        };

        let flag_bits = match archive.get(FLAGS_OFFSET..FLAGS_OFFSET + 2) {
            Some(&[b0, b1]) => u16::from_le_bytes([b0, b1]),
            _ => {
                return Err(DecompressError::Corrupt {
                    byte_offset: FLAGS_OFFSET,
                });
            }
        };
        let flags = Flags::from_bits(flag_bits)?;

        let (original_len, after_len) = read_uleb128(archive, ORIGINAL_LEN_OFFSET)?;

        let Some(checksum_end) = after_len.checked_add(CHECKSUM_LEN) else {
            return Err(DecompressError::Corrupt {
                byte_offset: after_len,
            });
        };
        let checksum = match archive.get(after_len..checksum_end) {
            Some(slice) => {
                let mut buf = [0u8; CHECKSUM_LEN];
                buf.copy_from_slice(slice);
                buf
            }
            None => {
                return Err(DecompressError::Corrupt {
                    byte_offset: after_len,
                });
            }
        };

        Ok((
            Self {
                encoder_id,
                tokenizer_id,
                flags,
                original_len,
                checksum,
            },
            checksum_end,
        ))
    }
}

/// Computes the `SHA-256` digest used as an archive's integrity checksum.
#[must_use]
pub fn sha256(input: &[u8]) -> [u8; CHECKSUM_LEN] {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    hasher.update(input);
    let digest = hasher.finalize();
    let mut out = [0u8; CHECKSUM_LEN];
    // `digest` is always exactly `CHECKSUM_LEN` bytes, so the lengths match.
    out.copy_from_slice(digest.as_slice());
    out
}

/// Verifies that `original` hashes to `expected`.
///
/// The decoder calls this against the *reconstructed* original, after decoding the
/// payload, before returning any bytes. A mismatch is
/// [`DecompressError::ChecksumMismatch`].
///
/// This is a corruption check, not an authenticity check: the digest is unkeyed and
/// stored in the archive it covers, so a modifying adversary can recompute it. See the
/// module docs.
pub fn verify_checksum(
    expected: &[u8; CHECKSUM_LEN],
    original: &[u8],
) -> Result<(), DecompressError> {
    if sha256(original) == *expected {
        Ok(())
    } else {
        Err(DecompressError::ChecksumMismatch)
    }
}

/// Appends `value` as an unsigned `LEB128` varint. Emits the minimal (canonical)
/// encoding, so decode is a bijection over well-formed input.
fn write_uleb128(mut value: u64, out: &mut Vec<u8>) {
    loop {
        // `value & 0x7F` is at most 127 and always fits in a `u8`; the fallback is
        // unreachable and only present because the conversion is typed as fallible.
        let low = u8::try_from(value & u64::from(LOW_SEVEN_BITS)).unwrap_or(0);
        value >>= 7;
        if value == 0 {
            out.push(low);
            return;
        }
        out.push(low | CONTINUATION_BIT);
    }
}

/// Reads an unsigned `LEB128` varint starting at `start`, returning the value and
/// the offset just past it.
///
/// Rejects, all as [`DecompressError::Corrupt`]:
///
/// * a varint that runs off the end of `archive`, reported at the offset it could
///   not read;
/// * an overlong encoding (a trailing zero group that a canonical encoder omits),
///   reported at that terminating zero byte;
/// * a value that does not fit in `u64`, reported at the byte whose value bits
///   would be shifted off the top;
/// * a field that does not terminate within [`ULEB128_MAX_BYTES`] bytes, reported
///   one past the field. This one is not an overflow and not a missing byte: ten
///   `0x80` bytes carry no value bits at all, so nothing about them overflows, and
///   the error is raised after the loop without reading the offset it names. Only a
///   tenth byte of `0x80` or `0x81` reaches it, because the check above runs first
///   and at the tenth byte admits a payload of 0 or 1 alone — ten `0xFF` bytes do
///   not terminate within ten bytes either, and that check reports them inside the
///   field.
fn read_uleb128(archive: &[u8], start: usize) -> Result<(u64, usize), DecompressError> {
    let mut result: u64 = 0;
    for i in 0..ULEB128_MAX_BYTES {
        let offset = start.saturating_add(i);
        let Some(&byte) = archive.get(offset) else {
            return Err(DecompressError::Corrupt {
                byte_offset: offset,
            });
        };
        let shift = match u32::try_from(i) {
            Ok(step) => step.saturating_mul(7),
            Err(_) => {
                return Err(DecompressError::Corrupt {
                    byte_offset: offset,
                });
            }
        };
        let payload = u64::from(byte & LOW_SEVEN_BITS);
        // `payload << shift` must not drop bits off the top of the `u64`.
        if payload > (u64::MAX >> shift) {
            return Err(DecompressError::Corrupt {
                byte_offset: offset,
            });
        }
        result |= payload << shift;
        if byte & CONTINUATION_BIT == 0 {
            // A terminating zero byte after the first position encodes a value that
            // fits in fewer bytes — a non-canonical (overlong) encoding.
            if i > 0 && byte == 0 {
                return Err(DecompressError::Corrupt {
                    byte_offset: offset,
                });
            }
            return Ok((result, offset.saturating_add(1)));
        }
    }
    // Continuation bit still set after the maximum number of bytes.
    Err(DecompressError::Corrupt {
        byte_offset: start.saturating_add(ULEB128_MAX_BYTES),
    })
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::needless_range_loop
    )]

    use super::*;

    /// Compile-time proof that a `LEB128` byte's two bit fields never overlap.
    ///
    /// `write_uleb128` frames a group as `low | CONTINUATION_BIT`, where `low` is
    /// `value & LOW_SEVEN_BITS` and therefore never sets bit 7. Over that whole
    /// domain `|` and `^` produce the identical byte, so no test — this suite's or
    /// anyone's — can distinguish the two operators there.
    const _: () = {
        let mut low = 0u8;
        while low <= LOW_SEVEN_BITS {
            assert!(low & CONTINUATION_BIT == 0);
            assert!(low | CONTINUATION_BIT == low ^ CONTINUATION_BIT);
            low += 1;
        }
    };

    fn checksum_ramp() -> [u8; CHECKSUM_LEN] {
        let mut c = [0u8; CHECKSUM_LEN];
        for (i, b) in c.iter_mut().enumerate() {
            *b = u8::try_from(i).unwrap();
        }
        c
    }

    /// Header bytes only (no payload), for corrupting fixed fields in place.
    fn header_bytes() -> Vec<u8> {
        let mut out = Vec::new();
        Header::new(0, 0, Flags::default(), 0, [0u8; CHECKSUM_LEN]).encode_into(&mut out);
        out
    }

    /// A complete Passthrough archive whose payload is the original bytes.
    fn passthrough_archive(original: &[u8]) -> Vec<u8> {
        let header = Header::new(
            0,
            0,
            Flags::default(),
            u64::try_from(original.len()).unwrap(),
            sha256(original),
        );
        let mut out = Vec::new();
        header.encode_into(&mut out);
        out.extend_from_slice(original);
        out
    }

    /// Assembles an archive with an arbitrary raw `original_len` field, for
    /// exercising the varint decoder directly.
    fn archive_with_len_bytes(len_bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(0);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(len_bytes);
        out.extend_from_slice(&[0u8; CHECKSUM_LEN]);
        out
    }

    /// The v0.0.2 fail-closed reader for a Passthrough archive: it accepts only the
    /// exact canonical header this build writes, then verifies the reconstructed
    /// original. Used by the single-bit-flip test.
    fn decode_full(archive: &[u8]) -> Result<Vec<u8>, DecompressError> {
        let (header, offset) = Header::decode(archive)?;
        // Passthrough is the only encoder framing this module can reconstruct, and
        // v0.0.2 writes no flags and the default tokenizer id. Anything else could
        // not have been produced by this build, so fail closed.
        if header.encoder_id != 0 {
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
        let Some(payload) = archive.get(offset..) else {
            return Err(DecompressError::Corrupt {
                byte_offset: offset,
            });
        };
        let expected_len =
            usize::try_from(header.original_len).map_err(|_| DecompressError::Corrupt {
                byte_offset: ORIGINAL_LEN_OFFSET,
            })?;
        if payload.len() != expected_len {
            return Err(DecompressError::ChecksumMismatch);
        }
        verify_checksum(&header.checksum, payload)?;
        Ok(payload.to_vec())
    }

    #[test]
    fn roundtrip_all_fields() {
        let checksum = checksum_ramp();
        let flags = Flags {
            has_sidecar: true,
            truncation_tolerated: true,
            segment_lossy: true,
        };
        let header = Header::new(2, 0xBEEF, flags, 300_000, checksum);

        let mut buf = Vec::new();
        header.encode_into(&mut buf);
        let (decoded, payload_start) = Header::decode(&buf).unwrap();

        assert_eq!(decoded, header);
        assert_eq!(payload_start, buf.len());
        assert_eq!(decoded.encoder_id, 2);
        assert_eq!(decoded.tokenizer_id, 0xBEEF);
        assert_eq!(decoded.flags, flags);
        assert_eq!(decoded.original_len, 300_000);
        assert_eq!(decoded.checksum, checksum);
    }

    #[test]
    fn encoding_is_bit_stable() {
        let header = Header::new(1, 7, Flags::default(), 42, checksum_ramp());
        let mut a = Vec::new();
        let mut b = Vec::new();
        header.encode_into(&mut a);
        header.encode_into(&mut b);
        assert_eq!(a, b);
    }

    #[test]
    fn decode_returns_payload_offset() {
        let original = b"payload-bytes-here";
        let archive = passthrough_archive(original);
        let (header, offset) = Header::decode(&archive).unwrap();
        assert_eq!(header.original_len, u64::try_from(original.len()).unwrap());
        assert_eq!(&archive[offset..], original);
    }

    #[test]
    fn roundtrip_varint_boundaries() {
        for &len in &[
            0u64,
            1,
            127,
            128,
            16_383,
            16_384,
            2_097_151,
            2_097_152,
            u64::from(u32::MAX),
            u64::MAX,
        ] {
            let header = Header::new(1, 0, Flags::default(), len, [0u8; CHECKSUM_LEN]);
            let mut buf = Vec::new();
            header.encode_into(&mut buf);
            let (decoded, _) = Header::decode(&buf).unwrap();
            assert_eq!(decoded.original_len, len, "len {len} did not round-trip");
        }
    }

    /// The header's byte count, which the crate docs state as "a header of 43 to 46
    /// bytes — 47 once the original is 2^28 bytes or larger" and the crate README
    /// restates in its own words. It is not a constant and no constant in this module
    /// states it: the layout is ten fixed bytes, then the `original_len` varint, then
    /// the 32-byte checksum, so a header is `42 + varint` wide and the varint's width
    /// is the only variable. Measured at every boundary it has, and paired with
    /// `decode`'s payload offset, which must be the same number.
    ///
    /// Two ceilings are easy to confuse, and both are reachable. [`ULEB128_MAX_BYTES`]
    /// allows ten bytes of varint, hence a 52-byte header, for an arbitrary `u64`;
    /// `original_len` is an input length and `compress` rejects an input longer than
    /// `u32::MAX`, so no archive *`compress`* writes carries more than five varint
    /// bytes. 47 is therefore the ceiling of the compress path, and 46 its ceiling
    /// under the default `max_input_bytes` of 16 MiB, which is why the docs name 47 as
    /// needing a raised one. Neither number is a property of the format or of this
    /// module's API: [`Header::new`] takes a `u64`, so a caller writes 48 bytes at
    /// 2^35 and 52 at 2^63, and [`Header::decode`] reads those back with a payload
    /// offset to match -- the rows below the band are what tokfold emits, the rows
    /// above it are what a caller can hand it. Nothing round-trips up there:
    /// `a_well_formed_ten_byte_length_is_refused_at_the_length_field` in `compressor`
    /// pins that refusal, at the length field rather than in the varint.
    #[test]
    fn header_byte_count_at_every_varint_boundary() {
        for (original_len, expected) in [
            (0u64, 43usize),
            (127, 43),
            (128, 44),
            (16_383, 44),
            (16_384, 45),
            (2_097_151, 45),
            (2_097_152, 46),
            (16 * 1024 * 1024, 46),    // the default `max_input_bytes`
            (268_435_455, 46),         // 2^28 - 1
            (268_435_456, 47),         // 2^28, the first length needing a raised limit
            (u64::from(u32::MAX), 47), // the longest input the parser addresses
            // Above the compress path's band, and reachable only by a caller
            // building a header by hand, because `Header::new` takes a `u64`. Each
            // row is the first length of its width, seven bits above the one before.
            (1 << 35, 48),
            (1 << 42, 49),
            (1 << 49, 50),
            (1 << 56, 51),
            (1 << 63, 52),
            (u64::MAX, 52),
        ] {
            let header = Header::new(1, 0, Flags::default(), original_len, [0u8; CHECKSUM_LEN]);
            let mut buf = Vec::new();
            header.encode_into(&mut buf);
            assert_eq!(
                buf.len(),
                expected,
                "header width for original_len {original_len}"
            );
            let (_, payload_offset) = Header::decode(&buf).unwrap();
            assert_eq!(
                payload_offset, expected,
                "payload offset for original_len {original_len}"
            );
        }
    }

    /// The framing a `LEB128` byte carries, inspected byte by byte.
    ///
    /// `roundtrip_varint_boundaries` only proves the encoder and the decoder agree,
    /// which any pair of mutually consistent framings would satisfy. Pin the wire
    /// shape itself: every byte but the last sets the continuation bit, the last
    /// clears it, the seven payload bits of each group survive the framing
    /// untouched, and the encoding is the minimal one.
    #[test]
    fn uleb128_byte_framing_is_canonical() {
        for &value in &[
            0u64,
            1,
            0x7F,
            0x80,
            0xFF,
            300,
            16_383,
            16_384,
            0x1234_5678,
            u64::from(u32::MAX),
            u64::MAX - 1,
            u64::MAX,
        ] {
            let mut buf = Vec::new();
            write_uleb128(value, &mut buf);
            assert!(!buf.is_empty(), "{value} encoded to nothing");
            assert!(
                buf.len() <= ULEB128_MAX_BYTES,
                "{value} took {} bytes",
                buf.len()
            );

            let (last, lead) = buf.split_last().unwrap();
            for (i, byte) in lead.iter().enumerate() {
                assert_eq!(
                    byte & CONTINUATION_BIT,
                    CONTINUATION_BIT,
                    "byte {i} of {value} does not continue"
                );
            }
            assert_eq!(
                last & CONTINUATION_BIT,
                0,
                "the final byte of {value} still continues"
            );

            // The payload bits pass through the framing unchanged.
            let mut rebuilt: u64 = 0;
            for (i, byte) in buf.iter().enumerate() {
                rebuilt |= u64::from(byte & LOW_SEVEN_BITS) << (7 * i);
            }
            assert_eq!(rebuilt, value, "payload bits altered for {value}");

            // Minimal encoding: no trailing all-zero group.
            assert!(
                buf.len() == 1 || *last != 0,
                "overlong encoding for {value}: {buf:?}"
            );

            // And the module's own reader accepts exactly these bytes.
            assert_eq!(read_uleb128(&buf, 0).unwrap(), (value, buf.len()));
        }
    }

    #[test]
    fn bad_magic_rejected() {
        let mut corrupted = header_bytes();
        corrupted[0] ^= 0xFF;
        assert!(matches!(
            Header::decode(&corrupted),
            Err(DecompressError::BadMagic)
        ));
        assert!(matches!(
            Header::decode(b""),
            Err(DecompressError::BadMagic)
        ));
        assert!(matches!(
            Header::decode(b"TKF"),
            Err(DecompressError::BadMagic)
        ));
        assert!(matches!(
            Header::decode(b"XXXX"),
            Err(DecompressError::BadMagic)
        ));
    }

    #[test]
    fn version_too_new_rejected() {
        let mut two = header_bytes();
        two[VERSION_OFFSET] = 2;
        assert!(matches!(
            Header::decode(&two),
            Err(DecompressError::UnsupportedVersion {
                found: 2,
                supported: 1
            })
        ));

        let mut max = header_bytes();
        max[VERSION_OFFSET] = 255;
        assert!(matches!(
            Header::decode(&max),
            Err(DecompressError::UnsupportedVersion {
                found: 255,
                supported: 1
            })
        ));
    }

    /// Offset 4 covers two faults, and the CLI README and the `Corrupt` rustdoc both
    /// name it: a version byte `0`, and no version byte at all. A version byte above
    /// `1` is not one of them: it is `UnsupportedVersion`.
    #[test]
    fn version_zero_rejected() {
        let mut zero = header_bytes();
        zero[VERSION_OFFSET] = 0;
        assert!(matches!(
            Header::decode(&zero),
            Err(DecompressError::Corrupt {
                byte_offset: VERSION_OFFSET
            })
        ));

        assert!(matches!(
            Header::decode(&MAGIC),
            Err(DecompressError::Corrupt {
                byte_offset: VERSION_OFFSET
            })
        ));
    }

    #[test]
    fn reserved_bits_rejected() {
        // Bit 3 lives in the low flags byte.
        let mut bit3 = header_bytes();
        bit3[FLAGS_OFFSET] |= 0b0000_1000;
        assert!(matches!(
            Header::decode(&bit3),
            Err(DecompressError::ReservedBitsSet)
        ));

        // Bit 15 lives in the high flags byte.
        let mut bit15 = header_bytes();
        bit15[FLAGS_OFFSET + 1] |= 0b1000_0000;
        assert!(matches!(
            Header::decode(&bit15),
            Err(DecompressError::ReservedBitsSet)
        ));

        // Bits 0..=2 are defined flags and must decode, not be rejected.
        let mut defined = header_bytes();
        defined[FLAGS_OFFSET] |= 0b0000_0111;
        let (header, _) = Header::decode(&defined).unwrap();
        assert!(header.flags.has_sidecar);
        assert!(header.flags.truncation_tolerated);
        assert!(header.flags.segment_lossy);
    }

    #[test]
    fn truncation_rejected_at_every_header_boundary() {
        let full = {
            let mut out = Vec::new();
            Header::new(1, 0x1234, Flags::default(), 0, [7u8; CHECKSUM_LEN]).encode_into(&mut out);
            out
        };
        // A header with a one-byte length field; a wide one is covered by
        // `truncation_behind_a_wide_length_field_is_reported_where_the_field_ends`.
        // What each prefix is reported at, which is the start of the field it ends
        // inside: under four bytes there is no magic to recognize; a two-byte field
        // cut after its first byte is still reported at its first; the one-byte
        // length is 10; and a checksum cut anywhere is reported where it begins, 11.
        // `is_err()` alone let every one of these move without a test noticing.
        let expected = |len: usize| match len {
            0..=3 => None,
            4 | 5 => Some(len),
            6 | 7 => Some(TOKENIZER_ID_OFFSET),
            8 | 9 => Some(FLAGS_OFFSET),
            10 => Some(ORIGINAL_LEN_OFFSET),
            _ => Some(ORIGINAL_LEN_OFFSET + 1),
        };
        for len in 0..full.len() {
            let got = match Header::decode(&full[..len]) {
                Err(DecompressError::BadMagic) => None,
                Err(DecompressError::Corrupt { byte_offset }) => Some(byte_offset),
                other => {
                    assert!(other.is_err(), "prefix of length {len} decoded: {other:?}");
                    Some(usize::MAX)
                }
            };
            assert_eq!(got, expected(len), "prefix of length {len}");
        }
        let (_, offset) = Header::decode(&full).unwrap();
        assert_eq!(offset, full.len());
    }

    #[test]
    fn truncation_behind_a_wide_length_field_is_reported_where_the_field_ends() {
        // The checksum begins after the length field, however wide that is: behind a
        // ten-byte length it begins at 20, so 20 is also the report for a checksum
        // cut short -- one past the length field, without being a varint fault.
        let mut ten_byte_len = vec![0x80u8; ULEB128_MAX_BYTES - 1];
        ten_byte_len.push(0x01);
        let long = archive_with_len_bytes(&ten_byte_len);
        assert!(matches!(
            Header::decode(&long[..ORIGINAL_LEN_OFFSET + ULEB128_MAX_BYTES + 5]),
            Err(DecompressError::Corrupt { byte_offset: 20 })
        ));

        // A length field that runs out mid-varint is reported at the byte it lacks.
        assert!(matches!(
            Header::decode(&long[..ORIGINAL_LEN_OFFSET + 2]),
            Err(DecompressError::Corrupt { byte_offset: 12 })
        ));
    }

    #[test]
    fn overlong_leb128_rejected() {
        // Value 0 and value 1 written in two bytes instead of one.
        for len_bytes in [[0x80u8, 0x00], [0x81, 0x00]] {
            // Reported at the terminating zero, the field's second byte.
            let archive = archive_with_len_bytes(&len_bytes);
            assert!(matches!(
                Header::decode(&archive),
                Err(DecompressError::Corrupt { byte_offset: 11 })
            ));
        }
    }

    /// Which byte a ten-byte length field is reported at follows the order of the
    /// checks in `read_uleb128`. Three of them can fire while a byte is being read,
    /// in this order — the byte is missing, its value bits overflow the `u64`, it
    /// terminates an overlong encoding — and each names the byte it fired on, so each
    /// lands inside the field. (The `u32` conversion of the shift, which runs between
    /// the first two, has a failure arm that cannot fire within ten bytes.) The
    /// remaining check is not per-byte at all: it is raised after the loop has spent
    /// all ten bytes with the continuation bit still set, and it is the only *varint* fault that can fall outside the field.
    /// (A checksum cut short behind a ten-byte length is reported at 20 as well, where
    /// the checksum begins;
    /// `truncation_behind_a_wide_length_field_is_reported_where_the_field_ends`
    /// holds that.) The field starts at 10, so its tenth byte is 19 and "one past the
    /// field" is 20. Each offset named below is what `tokfold expand` prints for the
    /// same bytes spliced into a real archive, but only four of them are held there:
    /// the CLI test `expand_names_the_corrupt_offsets_the_readme_quotes` drives a tenth
    /// byte of `0x82`, `0x81` and `0x80`, and a field of ten `0xFF`. The sweep over
    /// every tenth byte is a library-level claim only.
    #[test]
    fn leb128_overflow_rejected() {
        const TENTH: usize = ORIGINAL_LEN_OFFSET + ULEB128_MAX_BYTES - 1;
        const ONE_PAST: usize = ORIGINAL_LEN_OFFSET + ULEB128_MAX_BYTES;
        assert_eq!((TENTH, ONE_PAST), (19, 20));

        let corrupt_at = |len_bytes: &[u8]| match Header::decode(&archive_with_len_bytes(len_bytes))
        {
            Err(DecompressError::Corrupt { byte_offset }) => Some(byte_offset),
            _ => None,
        };
        let nine_then = |tenth: u8| {
            let mut field = vec![0x80u8; ULEB128_MAX_BYTES - 1];
            field.push(tenth);
            field
        };

        // Tenth byte carries value bits above bit 63: overflow, reported at that byte.
        assert_eq!(corrupt_at(&nine_then(0x02)), Some(TENTH));

        // Ten bytes that never clear the continuation bit and never overflow: the loop
        // spends all ten and the error is raised after it, at one past the field. No
        // eleventh byte is read, and in these fixtures byte 20 is present (the first
        // checksum byte) -- the offset is the width the field reached, not a byte the
        // archive was missing.
        assert_eq!(corrupt_at(&nine_then(0x81)), Some(ONE_PAST));
        assert_eq!(corrupt_at(&nine_then(0x80)), Some(ONE_PAST));

        // The continuation bit is set *and* the byte overflows: overflow is checked
        // first, so this is the tenth byte, not one past it. `0x80` and `0x81` are the
        // only tenth bytes that reach 20; all-`0xFF` is this case too.
        assert_eq!(corrupt_at(&nine_then(0x82)), Some(TENTH));
        assert_eq!(corrupt_at(&[0xFFu8; ULEB128_MAX_BYTES]), Some(TENTH));

        // A terminating zero after nine continuation bytes is overlong, at that byte.
        assert_eq!(corrupt_at(&nine_then(0x00)), Some(TENTH));

        // A well-formed ten-byte length is not a varint fault at all: 2^63 decodes,
        // and disagreeing with the payload is `decompress`'s complaint, at 10. That
        // complaint is out of reach here -- this test stops at `Header::decode` --
        // so `a_well_formed_ten_byte_length_is_refused_at_the_length_field` in
        // `compressor.rs` is what holds the 10 in place.
        let (header, _) = Header::decode(&archive_with_len_bytes(&nine_then(0x01))).unwrap();
        assert_eq!(header.original_len, 1u64 << 63);

        // The category this test is named for -- a ten-byte field that never clears the
        // continuation bit -- has 128 members, and the order of the two checks decides
        // which of them land outside the field. Sweep every tenth byte, so the rule is
        // pinned by its whole membership and not by the seven examples above. Whatever
        // the first nine bytes are, they cannot overflow: at `i == 8` the shift is 56
        // and the ceiling `u64::MAX >> 56` is 255, above any seven-bit payload. The
        // tenth byte therefore decides alone, and the sweep runs over two different
        // leading bytes to hold that.
        for lead in [0x80u8, 0xFF] {
            for tenth in 0u8..=u8::MAX {
                let mut field = vec![lead; ULEB128_MAX_BYTES - 1];
                field.push(tenth);
                let expected = match tenth {
                    // Clears the bit and adds bit 63 canonically: a value, not a fault.
                    0x01 => None,
                    // Keeps the bit with a payload of 0 or 1, the only two the tenth
                    // byte's ceiling admits, so the loop spends all ten bytes.
                    0x80 | 0x81 => Some(ONE_PAST),
                    // Everything else overflows at the tenth byte, or terminates the
                    // field overlong with a zero, and names the byte it fired on.
                    _ => Some(TENTH),
                };
                assert_eq!(
                    corrupt_at(&field),
                    expected,
                    "lead {lead:#04x}, tenth byte {tenth:#04x}"
                );
            }
        }
    }

    #[test]
    fn checksum_matches_and_mismatches() {
        let data = b"the original bytes";
        let digest = sha256(data);
        assert!(verify_checksum(&digest, data).is_ok());
        assert!(matches!(
            verify_checksum(&digest, b"the original byteS"),
            Err(DecompressError::ChecksumMismatch)
        ));
    }

    #[test]
    fn sha256_known_answer() {
        // NIST FIPS 180-2 test vector for "abc".
        let expected = [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
            0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
            0xf2, 0x00, 0x15, 0xad,
        ];
        assert_eq!(sha256(b"abc"), expected);
    }

    #[test]
    fn empty_original_roundtrips_through_full_decode() {
        let archive = passthrough_archive(b"");
        assert_eq!(decode_full(&archive).unwrap(), Vec::<u8>::new());
    }

    /// Drives [`decode_full`], a test-only copy of the reader, so this holds the
    /// format; `compressor`'s `decompress_rejects_every_single_bit_flip` holds the
    /// public `decompress`.
    #[test]
    fn any_single_bit_flip_is_rejected() {
        let original = b"hello world";
        let archive = passthrough_archive(original);
        assert_eq!(decode_full(&archive).unwrap(), original);

        for (byte_idx, _) in archive.iter().enumerate() {
            for bit in 0u32..8 {
                let mut flipped = archive.clone();
                flipped[byte_idx] ^= 1u8.wrapping_shl(bit);
                assert!(
                    decode_full(&flipped).is_err(),
                    "flip at byte {byte_idx} bit {bit} was not rejected"
                );
            }
        }
    }
}
