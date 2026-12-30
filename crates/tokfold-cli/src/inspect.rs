//! `tokfold inspect <ARCHIVE>`: the header fields of a recovery archive, read without
//! expanding it.
//!
//! The header is the one `crates/tokfold-core/FORMAT.md` lays out under "Archives":
//! magic, version, encoder id, tokenizer id, flags, the original length as unsigned
//! LEB128, and a SHA-256 of the original. Its widest spelling is [`HEADER_MAX`] bytes. The
//! file's first 20 bytes are read, which reach the end of the widest original length, and
//! when they hold a length that ends, the rest of the header up to the end of the
//! checksum ([`header_len`]): no payload byte. The file's length comes from its metadata,
//! which gives the payload's length without reading it.
//!
//! What it checks, and how it agrees with `expand`:
//!
//! * **The framing is read by tokfold-core's own reader**, [`Header::decode`], the
//!   function `tokfold expand` starts with. That reader looks at no byte past the
//!   checksum, and stops inside the first 20 bytes when the original length does not end
//!   there, so on the bytes read it answers what it answers on the whole file. A framing
//!   error is the error `expand` prints.
//! * **The rest is what `Compressor::decompress` checks next, in its order**: the encoder
//!   id, the tokenizer id and the flags must be `0`, and the payload must be as long as the
//!   original length. That order is not public API of tokfold-core, so it is written here
//!   from the code and pinned by `crates/tokfold-cli/tests/inspect.rs`, which compares this
//!   command's verdict with what `Compressor::decompress` returns on every truncation of an
//!   archive, on six values of each of its header bytes, on every combination of those four
//!   faults and on headers with a wide length field.
//! * **The checksum is not verified**: that needs the payload, and inspect reads none of
//!   it. Neither is the payload's content. A header without a fault therefore says only
//!   that `expand` gets as far as the checksum; `expand` can still refuse the archive
//!   there, with `integrity checksum mismatch`. And the checksum has no key, so even an
//!   archive `expand` accepts may have been rewritten by someone who recomputed it.
//!
//! The explanation of each fault (which field, and why) is this module's own reading of
//! the bytes against `FORMAT.md`. The offset and the message of a framing fault come from
//! the reader; those of a later fault are this module's, as
//! [`DecompressError::Corrupt`] words them.
//!
//! The archive is opened the way `report` opens its log: a path that is not a regular
//! file is refused before the open, the opened file is checked again, and a standard
//! output that is the file `ARCHIVE` names is refused before it is read (Unix only, like
//! that check everywhere). The head is read at offset `0`, on Unix without moving a file
//! offset it shares, as the stale-archive check of `compress` reads it
//! (`read_head_at_start`).
//! Nothing is written but the report. It prints the header's bytes in hexadecimal and
//! numbers, never a payload byte; the checksum it prints is a SHA-256 of the original.

use std::fmt::{self, Write as _};
use std::fs;
use std::io;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result, ensure};
use tokfold_core::DecompressError;
use tokfold_core::format::{Header, MAGIC};

use crate::InspectArgs;

/// The contract for `inspect`, appended to its `--help`.
pub const HELP: &str = "Reads the header of ARCHIVE, a recovery archive tokfold compress \
     --archive wrote: its length and its header, at most 52 bytes, the widest header the \
     format allows. No payload byte is read, nothing is expanded, and nothing is written but the \
     report. Standard input is read only when ARCHIVE names it, as /dev/stdin does; ARCHIVE \
     must be a regular file. On Unix an ARCHIVE that is also the file standard output is \
     redirected to is refused before it is read; with > the shell has emptied that file by \
     then.\n\n\
     The report gives each field with its byte offset, its bytes in hexadecimal and its \
     value, then every fault found and what tokfold expand says about the archive. The \
     framing is read by the same code expand uses; after it come the checks expand makes \
     next: encoder id, tokenizer id and flags must be 0, and the payload must be as long as \
     the original length.\n\n\
     Not checked: the SHA-256 of the payload against the checksum, and the payload itself. \
     An archive with no fault here can still be refused by expand with integrity checksum \
     mismatch. The checksum has no key: it finds damage, not tampering.\n\n\
     Exit codes: 0 no fault found; 3 a fault found, which tokfold expand refuses the \
     archive for (the report is printed first); 2 an ARCHIVE that is missing, not a \
     regular file, not readable or the file standard output is redirected to, or a report \
     that cannot be written.";

/// Offset of the version byte (`FORMAT.md`, "Archives").
const VERSION_AT: usize = 4;
/// Offset of the encoder id.
const ENCODER_AT: usize = 5;
/// Offset of the little-endian tokenizer id.
const TOKENIZER_AT: usize = 6;
/// Offset of the little-endian flags.
const FLAGS_AT: usize = 8;
/// Offset of the original length, unsigned LEB128.
const LENGTH_AT: usize = 10;
/// The most bytes the original length may take.
const LENGTH_MAX: usize = 10;
/// Width of the checksum, a SHA-256.
const CHECKSUM_LEN: usize = 32;
/// The widest header the layout admits, and so the most this command reads.
const HEADER_MAX: usize = LENGTH_AT + LENGTH_MAX + CHECKSUM_LEN;

/// The width of the label column.
const LABEL_WIDTH: usize = 18;

/// The `expand` exit code for an archive it refuses.
const EXIT_FAULT: u8 = 3;

/// Print the header of `args.archive`.
pub fn run(args: &InspectArgs) -> Result<ExitCode> {
    let path = &args.archive;
    // Before the read: `>>` would append the report to the archive.
    ensure!(
        !crate::stdout_is_the_input(Some(path)),
        "ARCHIVE {} is the file standard output is redirected to; \
         output may not be written into the archive it is read from",
        path.display()
    );
    let reading = || format!("reading {}", path.display());
    let meta = fs::metadata(path).with_context(reading)?;
    ensure!(meta.is_file(), "{} is not a regular file", path.display());
    let (len, head) = read_head(path).with_context(reading)?;
    let inspection = inspect(&head, len);
    let mut out = String::new();
    inspection.write_text(&mut out)?;
    crate::write_stdout(out.as_bytes())?;
    Ok(if inspection.faults.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_FAULT)
    })
}

/// The length of the file at `path` when it was opened, and its header: its first bytes
/// up to the end of the original length's widest spelling, then, when those say where the
/// checksum ends, up to there. That is at most [`HEADER_MAX`] bytes and no payload byte.
fn read_head(path: &Path) -> io::Result<(u64, Vec<u8>)> {
    let file = fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let len = meta.len();
    let available = |want: usize| want.min(usize::try_from(len).unwrap_or(usize::MAX));
    let mut head = vec![0; available(LENGTH_AT + LENGTH_MAX)];
    crate::read_head_at_start(&file, &mut head)?;
    let whole = available(header_len(&head).min(HEADER_MAX));
    if whole > head.len() {
        head = vec![0; whole];
        crate::read_head_at_start(&file, &mut head)?;
    }
    Ok((len, head))
}

/// How many bytes the header that starts with `first` takes: up to the end of its
/// checksum when `first` holds the magic, version 1 and an original length that ends,
/// and otherwise `first.len()`, because the reader stops inside `first` then.
fn header_len(first: &[u8]) -> usize {
    let field = length_field(first);
    let ends = field.last().is_some_and(|byte| byte & 0x80 == 0);
    if first.get(..MAGIC.len()) == Some(MAGIC.as_slice())
        && first.get(VERSION_AT) == Some(&1)
        && ends
    {
        LENGTH_AT + field.len() + CHECKSUM_LEN
    } else {
        first.len()
    }
}

/// One field of the header as found.
struct Row {
    /// The field's name.
    label: &'static str,
    /// Its offset from the first byte of the file.
    at: usize,
    /// Its bytes in hexadecimal, as far as the file holds them.
    hex: String,
    /// What they say.
    meaning: String,
}

/// A fault in the header.
struct Fault {
    /// The offset of the byte it is about, when it is about one.
    at: Option<usize>,
    /// What is wrong.
    text: String,
}

/// What `inspect` found in an archive.
struct Inspection {
    /// The file's length.
    file_len: u64,
    /// The fields, in their order in the file, as far as they were read.
    rows: Vec<Row>,
    /// Every fault found. The first is the one `expand` reports.
    faults: Vec<Fault>,
    /// What `expand` reports for this archive, when it refuses it for a fault found here.
    refusal: Option<String>,
    /// Whether the header was read to the end of its checksum.
    header_read: bool,
}

/// Inspect the archive whose first bytes are `head` and whose length is `file_len`.
///
/// `head` must be what [`read_head`] read: the file's first bytes, to the end of its header
/// when they say where that is.
fn inspect(head: &[u8], file_len: u64) -> Inspection {
    let mut inspection = Inspection {
        file_len,
        rows: Vec::new(),
        faults: Vec::new(),
        refusal: None,
        header_read: false,
    };
    if head.is_empty() {
        inspection.faults.push(Fault {
            at: None,
            text: "the file is empty".to_owned(),
        });
        // `cmd_expand` says this, before the archive reaches the reader.
        inspection.refusal = Some("the archive is empty (0 bytes)".to_owned());
        return inspection;
    }
    let magic = head.get(..MAGIC.len()).unwrap_or(head);
    inspection.rows.push(Row {
        label: "magic",
        at: 0,
        hex: hex_spaced(magic),
        meaning: if magic == MAGIC {
            "TKFD".to_owned()
        } else {
            "not TKFD".to_owned()
        },
    });
    match Header::decode(head) {
        Ok((header, payload_at)) => inspection.read_whole(head, &header, payload_at),
        Err(err) => inspection.read_partial(head, &err),
    }
    inspection
}

impl Inspection {
    /// The rows and faults of a header tokfold-core's reader read to its end.
    fn read_whole(&mut self, head: &[u8], header: &Header, payload_at: usize) {
        self.header_read = true;
        self.push_fixed_rows(head);
        let checksum_at = payload_at - CHECKSUM_LEN;
        self.rows.push(Row {
            label: "original length",
            at: LENGTH_AT,
            hex: hex_spaced(head.get(LENGTH_AT..checksum_at).unwrap_or_default()),
            meaning: bytes(header.original_len),
        });
        self.rows.push(Row {
            label: "checksum",
            at: checksum_at,
            hex: hex_joined(&header.checksum),
            meaning: "SHA-256 of the original, not verified".to_owned(),
        });
        let payload_len = self
            .file_len
            .saturating_sub(u64::try_from(payload_at).unwrap_or(u64::MAX));
        let passthrough = header.encoder_id == 0;
        self.rows.push(Row {
            label: "payload",
            at: payload_at,
            hex: String::new(),
            meaning: if !passthrough {
                format!(
                    "{}; not compared with the original length: this build knows the payload \
                     of encoder id 0 only",
                    bytes(payload_len)
                )
            } else if payload_len == header.original_len {
                format!("{}, the original length", bytes(payload_len))
            } else {
                bytes(payload_len)
            },
        });

        // The checks `Compressor::decompress` makes after `Header::decode`, in its order.
        if !passthrough {
            self.fault(
                ENCODER_AT,
                format!(
                    "encoder id {} ({}): this build expands encoder id 0 only, the one every \
                     archive so far was written with",
                    header.encoder_id,
                    crate::encoder_name(header.encoder_id)
                ),
            );
        }
        if header.tokenizer_id != 0 {
            self.fault(
                TOKENIZER_AT,
                format!(
                    "tokenizer id {}: a reader refuses any value but 0",
                    header.tokenizer_id
                ),
            );
        }
        let bits = header.flags.to_bits();
        if bits != 0 {
            self.fault(
                FLAGS_AT,
                format!(
                    "flags {bits:#06x} ({}): these bits have names in the code and no writer; \
                     a reader refuses any value but 0",
                    flag_names(bits)
                ),
            );
        }
        if passthrough && payload_len != header.original_len {
            self.fault(
                LENGTH_AT,
                format!(
                    "the payload holds {} and the original length says {}: the file was cut \
                     short or has bytes added",
                    bytes(payload_len),
                    header.original_len
                ),
            );
        }
        if let Some(first) = self.faults.first().and_then(|fault| fault.at) {
            self.refusal = Some(DecompressError::Corrupt { byte_offset: first }.to_string());
        }
    }

    /// The rows and the fault of a header tokfold-core's reader stopped in.
    fn read_partial(&mut self, head: &[u8], err: &DecompressError) {
        self.refusal = Some(err.to_string());
        match err {
            DecompressError::BadMagic => {
                let text = if head.len() < MAGIC.len() {
                    format!(
                        "the file is {} long, shorter than the magic",
                        bytes(u64::try_from(head.len()).unwrap_or(u64::MAX))
                    )
                } else {
                    "the file does not start with TKFD: it is not a tokfold archive".to_owned()
                };
                self.fault(0, text);
            }
            DecompressError::UnsupportedVersion { found, supported } => {
                self.push_fixed_rows(head);
                self.fault(
                    VERSION_AT,
                    format!(
                        "version {found}: this build reads version {supported} only, and does \
                         not know how the fields after it are laid out"
                    ),
                );
            }
            DecompressError::ReservedBitsSet => {
                self.push_fixed_rows(head);
                let bits = le16(head, FLAGS_AT).unwrap_or_default();
                self.fault(
                    FLAGS_AT,
                    format!("flags {bits:#06x}: a reserved bit (3 to 15) is set"),
                );
            }
            DecompressError::Corrupt { byte_offset } => {
                self.push_fixed_rows(head);
                let text = self.corrupt_at(head, *byte_offset);
                self.fault(*byte_offset, text);
            }
            // A failure this build does not know: say what the reader said.
            other => self.faults.push(Fault {
                at: None,
                text: other.to_string(),
            }),
        }
    }

    /// The rows of the fixed fields from the version to the flags, each that the file
    /// holds in full. The reader has already stopped at a version other than 1.
    fn push_fixed_rows(&mut self, head: &[u8]) {
        let Some(&version) = head.get(VERSION_AT) else {
            return;
        };
        self.rows.push(Row {
            label: "version",
            at: VERSION_AT,
            hex: hex_spaced(&[version]),
            meaning: version.to_string(),
        });
        if version != 1 {
            return;
        }
        if let Some(&encoder) = head.get(ENCODER_AT) {
            self.rows.push(Row {
                label: "encoder id",
                at: ENCODER_AT,
                hex: hex_spaced(&[encoder]),
                meaning: format!("{encoder}, {}", crate::encoder_name(encoder)),
            });
        }
        if let Some(tokenizer) = le16(head, TOKENIZER_AT) {
            self.rows.push(Row {
                label: "tokenizer id",
                at: TOKENIZER_AT,
                hex: hex_spaced(head.get(TOKENIZER_AT..FLAGS_AT).unwrap_or_default()),
                meaning: format!("{tokenizer}, {}", crate::tokenizer_name(tokenizer)),
            });
        }
        if let Some(bits) = le16(head, FLAGS_AT) {
            self.rows.push(Row {
                label: "flags",
                at: FLAGS_AT,
                hex: hex_spaced(head.get(FLAGS_AT..LENGTH_AT).unwrap_or_default()),
                meaning: if bits == 0 {
                    "0".to_owned()
                } else {
                    format!("{bits:#06x}, {}", flag_names(bits))
                },
            });
        }
    }

    /// Explain `Corrupt { byte_offset: at }` for this head, the way `read_uleb128` and
    /// `Header::decode` in tokfold-core reach each offset; add the row of the original
    /// length when the fault is in it or past it.
    fn corrupt_at(&mut self, head: &[u8], at: usize) -> String {
        let ends_here = at >= head.len();
        match at {
            VERSION_AT if ends_here => return "the file ends before the version".to_owned(),
            VERSION_AT => return "version 0, which no build has written".to_owned(),
            ENCODER_AT => return "the file ends before the encoder id".to_owned(),
            TOKENIZER_AT => return "the file ends inside the tokenizer id".to_owned(),
            FLAGS_AT => return "the file ends inside the flags".to_owned(),
            _ => {}
        }
        // The original length: its bytes up to the first without the continuation bit,
        // at most ten of them, as far as the file holds them.
        let field = length_field(head);
        let field_end = LENGTH_AT + field.len();
        let complete = field.last().is_some_and(|byte| byte & 0x80 == 0);
        self.rows.push(Row {
            label: "original length",
            at: LENGTH_AT,
            hex: hex_spaced(field),
            meaning: match length_value(field) {
                Some(value) if complete && at >= field_end => bytes(value),
                _ => "not read: see the fault".to_owned(),
            },
        });
        if at < LENGTH_AT + LENGTH_MAX && !(complete && at >= field_end) {
            if ends_here {
                return format!(
                    "the file ends inside the original length, which asks for byte {at}"
                );
            }
            if head.get(at) == Some(&0) {
                return "the original length is spelt longer than it needs to be: its last \
                        byte is 00"
                    .to_owned();
            }
            return "the original length does not fit in 64 bits".to_owned();
        }
        if !complete && field.len() == LENGTH_MAX {
            return format!(
                "the original length asks for another byte after {LENGTH_MAX}, the most it \
                 may have"
            );
        }
        format!(
            "the file ends inside the checksum, which starts at byte {at}: it holds {} of its \
             {CHECKSUM_LEN} bytes",
            head.len().saturating_sub(at)
        )
    }

    /// Record a fault at byte `at`.
    fn fault(&mut self, at: usize, text: String) {
        self.faults.push(Fault { at: Some(at), text });
    }

    /// The aligned text report.
    fn write_text(&self, out: &mut String) -> fmt::Result {
        let label = |name: &str| format!("{name}:");
        writeln!(
            out,
            "{:<LABEL_WIDTH$}{}",
            label("file length"),
            bytes(self.file_len)
        )?;
        for row in &self.rows {
            let at = format!("at {}", row.at);
            let line = format!(
                "{:<LABEL_WIDTH$}{at:<7}{:<14} {}",
                label(row.label),
                row.hex,
                row.meaning
            );
            writeln!(out, "{}", line.trim_end())?;
        }
        for fault in &self.faults {
            match fault.at {
                Some(at) => writeln!(
                    out,
                    "{:<LABEL_WIDTH$}at {at}: {}",
                    label("fault"),
                    fault.text
                )?,
                None => writeln!(out, "{:<LABEL_WIDTH$}{}", label("fault"), fault.text)?,
            }
        }
        if self.header_read {
            writeln!(
                out,
                "{:<LABEL_WIDTH$}the payload against the checksum, and the payload itself; \
                 tokfold expand checks the first",
                label("not checked")
            )?;
        }
        match &self.refusal {
            Some(refusal) => writeln!(
                out,
                "{:<LABEL_WIDTH$}tokfold expand refuses this archive: {refusal}",
                label("verdict")
            ),
            None => writeln!(
                out,
                "{:<LABEL_WIDTH$}no fault found; tokfold expand can still refuse the archive \
                 if the payload does not match the checksum",
                label("verdict")
            ),
        }
    }
}

/// `n` bytes, in words.
fn bytes(n: u64) -> String {
    if n == 1 {
        "1 byte".to_owned()
    } else {
        format!("{n} bytes")
    }
}

/// The bytes of the original length in `head`: from [`LENGTH_AT`] up to and including the
/// first byte without the continuation bit, at most [`LENGTH_MAX`] of them, as far as
/// `head` holds them.
fn length_field(head: &[u8]) -> &[u8] {
    let rest = head.get(LENGTH_AT..).unwrap_or_default();
    let rest = rest.get(..LENGTH_MAX).unwrap_or(rest);
    let end = rest
        .iter()
        .position(|byte| byte & 0x80 == 0)
        .map_or(rest.len(), |last| last + 1);
    rest.get(..end).unwrap_or(rest)
}

/// The value LEB128 `field` spells, when it fits in 64 bits.
fn length_value(field: &[u8]) -> Option<u64> {
    let mut value: u128 = 0;
    for (i, byte) in field.iter().enumerate() {
        value |= u128::from(byte & 0x7f) << (7 * i);
    }
    u64::try_from(value).ok()
}

/// The little-endian `u16` at `at` in `head`, when `head` holds both bytes.
fn le16(head: &[u8], at: usize) -> Option<u16> {
    match head.get(at..at + 2) {
        Some(&[low, high]) => Some(u16::from_le_bytes([low, high])),
        _ => None,
    }
}

/// The names the code gives the set bits of `bits`, and `reserved` for any bit from 3 up.
fn flag_names(bits: u16) -> String {
    let mut names = Vec::new();
    for (bit, name) in [
        (0b001, "has_sidecar"),
        (0b010, "truncation_tolerated"),
        (0b100, "segment_lossy"),
    ] {
        if bits & bit != 0 {
            names.push(name);
        }
    }
    if bits & !0b111 != 0 {
        names.push("reserved");
    }
    names.join(", ")
}

/// `bytes` in hexadecimal, a space between bytes.
fn hex_spaced(bytes: &[u8]) -> String {
    let mut out = String::new();
    for (i, byte) in bytes.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// `bytes` in hexadecimal, with nothing between them: the spelling `shasum` prints.
fn hex_joined(bytes: &[u8]) -> String {
    let mut out = String::new();
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;

    /// The layout offsets written here from `FORMAT.md` are the ones tokfold-core's
    /// writer uses: the header of an original of 7 bytes is 43 bytes long, its checksum
    /// starts at 11, and each fixed field is where this module looks for it.
    #[test]
    fn the_layout_here_is_the_writers() {
        let header = Header::new(
            0x05,
            0x0302,
            tokfold_core::format::Flags::default(),
            7,
            [9; 32],
        );
        let mut bytes = Vec::new();
        header.encode_into(&mut bytes);
        assert_eq!(bytes.len(), LENGTH_AT + 1 + CHECKSUM_LEN);
        assert_eq!(bytes.get(ENCODER_AT), Some(&0x05));
        assert_eq!(le16(&bytes, TOKENIZER_AT), Some(0x0302));
        assert_eq!(le16(&bytes, FLAGS_AT), Some(0));
        assert_eq!(length_field(&bytes), &[7]);
        let (decoded, payload_at) = Header::decode(&bytes).unwrap();
        assert_eq!(decoded, header);
        assert_eq!(payload_at, bytes.len());
    }

    /// The header length read first is the length `Header::decode` gives, so no payload
    /// byte is read; for a header it cannot read, nothing past the first 20 bytes.
    #[test]
    fn the_read_ends_where_the_header_ends() {
        for original_len in [0, 7, 127, 128, 1 << 21, u64::from(u32::MAX), u64::MAX] {
            let header = Header::new(
                0,
                0,
                tokfold_core::format::Flags::default(),
                original_len,
                [7; 32],
            );
            let mut bytes = Vec::new();
            header.encode_into(&mut bytes);
            let (_, payload_at) = Header::decode(&bytes).unwrap();
            bytes.extend_from_slice(b"payload bytes");
            let first = bytes.get(..LENGTH_AT + LENGTH_MAX).unwrap();
            assert_eq!(
                header_len(first),
                payload_at,
                "original length {original_len}"
            );
        }
        let mut version_two = Vec::new();
        Header::new(0, 0, tokfold_core::format::Flags::default(), 7, [7; 32])
            .encode_into(&mut version_two);
        version_two[VERSION_AT] = 2;
        assert_eq!(header_len(&version_two[..20]), 20);
        assert_eq!(header_len(&b"{\"k\":\"hello\",\"n\":[1,2]}"[..20]), 20);
    }

    /// The widest header `Header::new` can write is [`HEADER_MAX`] bytes.
    #[test]
    fn the_widest_header_is_header_max() {
        let header = Header::new(
            0,
            0,
            tokfold_core::format::Flags::default(),
            u64::MAX,
            [0; 32],
        );
        let mut bytes = Vec::new();
        header.encode_into(&mut bytes);
        assert_eq!(bytes.len(), HEADER_MAX);
        assert_eq!(length_value(length_field(&bytes)), Some(u64::MAX));
    }
}
