//! Value-tree equality: the rule behind "reversible".
//!
//! # The term
//!
//! Two JSON texts are **equal as value trees** when they spell the same document under
//! the rule below. It is the equality this crate's reversibility contract is stated in
//! (see the [crate docs](crate)), and [`value_tree_eq`] is the one implementation of it
//! the crate ships.
//!
//! **Significant** (a difference makes the two texts unequal):
//!
//! * **The shape**: the kind of every value (object, array, string, number, `true`,
//!   `false`, `null`) and how values nest.
//! * **Array element order.**
//! * **Object member order.** `{"a":1,"b":2}` and `{"b":2,"a":1}` are unequal. RFC 8259
//!   calls an object unordered; this rule does not, because the engine promises to keep
//!   the order.
//! * **Duplicate keys**, each one where it stands. `{"a":1,"a":2}` equals neither
//!   `{"a":2}` (last wins) nor `{"a":1}` (first wins) nor `{"a":2,"a":1}`.
//! * **The spelling of every number, byte for byte.** Numbers are never converted to a
//!   machine number, so `1.0` and `1`, `1e2` and `100`, `1E2` and `1e2`, `1e+2` and
//!   `1e2`, `-0` and `0` are all unequal, and a 100-digit integer equals only those 100
//!   digits. This is stricter than numeric equality on purpose: the engine promises the
//!   spelling.
//! * **The characters of every string and key**, after escapes are resolved.
//!
//! **Not significant** (canonicalized away):
//!
//! * **Whitespace between tokens**: space, tab, line feed and carriage return, the four
//!   bytes RFC 8259 allows there.
//! * **Escape style.** `"é"`, `"\u00e9"` and `"\u00E9"` are one string, `"\/"` equals
//!   `"/"`, and an escaped surrogate pair equals the character it encodes.
//!
//! **One exception, lone surrogates.** A `\uXXXX` escape of a UTF-16 surrogate that is
//! not part of a pair (a high surrogate not followed at once by an escaped low one, or a
//! low surrogate not preceded by a high one, pairing from the left) has no character to
//! resolve to. A string or key holding one is compared by its raw text between the
//! quotes, byte for byte, so its hex case and the style of its other escapes count:
//! `"\ud834"` and `"\uD834"` are unequal. Such a string never equals one without a lone
//! surrogate. The `min` encoder leaves these strings as written for this reason.
//!
//! On valid input the relation is an equivalence: reflexive, symmetric and transitive.
//!
//! # What counts as a JSON text
//!
//! Each side must be exactly one JSON text as RFC 8259 defines it: UTF-8, one value,
//! optional whitespace around it, nothing after it. In particular:
//!
//! * a byte-order mark is refused (RFC 8259 §8.1 lets a parser ignore one; this one
//!   does not, as [`tape::parse`](crate::tape::parse) does not);
//! * JSON Lines (two or more values) is refused at the second value, as trailing data;
//! * `NaN`, `Infinity`, comments, trailing commas, single quotes, leading zeros (`01`)
//!   and unescaped control characters (`U+0000` to `U+001F`) in a string are refused;
//! * empty input, or whitespace only, is refused.
//!
//! A text that is not one JSON text gives a [`ValueTreeError`], never `Ok(false)`: an
//! invalid text is not "a different document", it is not a document.
//!
//! # Limits and hostile input
//!
//! There is **no depth limit and no size limit** here. The comparison is iterative, with
//! no recursion, so no nesting depth can overflow the stack; its memory is a stack on the
//! heap of one byte per open container of each side (twice that at most, as the vector
//! grows), it copies neither input and it allocates nothing per string or number. Its
//! time is linear in the two lengths. It never panics. A caller that must bound the work
//! bounds the input it passes in; the engine's own limits (16 MiB and 512 levels by
//! default) are not applied, so a document the engine refuses as too deep can still be
//! compared.

use core::fmt;

/// Which of the two texts passed to [`value_tree_eq`] a [`ValueTreeError`] is about.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    /// The first argument.
    First,
    /// The second argument.
    Second,
}

impl fmt::Display for Side {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::First => "first",
            Self::Second => "second",
        })
    }
}

/// Why [`value_tree_eq`] could not compare: one side is not a JSON text.
///
/// The offset is a byte offset into the text the [`Side`] names, as passed in.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ValueTreeError {
    /// The text is not valid UTF-8. Reported for a text that is not UTF-8 whatever
    /// else is wrong with it.
    #[error("the {side} text is not valid UTF-8 at byte {byte_offset}")]
    NotUtf8 {
        /// Which text.
        side: Side,
        /// Byte offset of the first invalid sequence
        /// ([`Utf8Error::valid_up_to`](core::str::Utf8Error::valid_up_to)).
        byte_offset: usize,
    },

    /// The text is UTF-8 and not one JSON text.
    #[error("the {side} text is not valid JSON at byte {byte_offset}: {reason}")]
    InvalidJson {
        /// Which text.
        side: Side,
        /// Byte offset of the first byte that breaks the grammar, or the text's length
        /// when it ended too early.
        byte_offset: usize,
        /// Which rule was broken.
        reason: &'static str,
    },
}

impl ValueTreeError {
    /// Which text the error is about.
    pub const fn side(&self) -> Side {
        match self {
            Self::NotUtf8 { side, .. } | Self::InvalidJson { side, .. } => *side,
        }
    }

    /// The byte offset into that text.
    pub const fn byte_offset(&self) -> usize {
        match self {
            Self::NotUtf8 { byte_offset, .. } | Self::InvalidJson { byte_offset, .. } => {
                *byte_offset
            }
        }
    }
}

/// Whether two JSON texts are equal as value trees (see the [module docs](self) for
/// the rule).
///
/// Returns `Ok(true)` when both are JSON texts and equal, `Ok(false)` when both are JSON
/// texts and differ.
///
/// Both texts are always read to the end, also after a difference is found, so
/// `Ok(false)` is never the answer for an invalid text, wherever the difference lies.
/// The first text is judged before the second: an error names [`Side::Second`] only
/// when the first text is a JSON text.
///
/// # Errors
///
/// A [`ValueTreeError`] when either text is not one JSON text; which one, and where,
/// is in the error.
pub fn value_tree_eq(first: &[u8], second: &[u8]) -> Result<bool, ValueTreeError> {
    let a = core::str::from_utf8(first).map_err(|e| ValueTreeError::NotUtf8 {
        side: Side::First,
        byte_offset: e.valid_up_to(),
    })?;
    let mut ta = Tokens::new(a.as_bytes());
    let b = match core::str::from_utf8(second) {
        Ok(b) => b,
        Err(e) => {
            ta.drain().map_err(|e| e.on(Side::First))?;
            return Err(ValueTreeError::NotUtf8 {
                side: Side::Second,
                byte_offset: e.valid_up_to(),
            });
        }
    };
    let mut tb = Tokens::new(b.as_bytes());
    loop {
        let x = ta.next_token().map_err(|e| e.on(Side::First))?;
        let y = match tb.next_token() {
            Ok(y) => y,
            Err(e) => {
                ta.drain().map_err(|e| e.on(Side::First))?;
                return Err(e.on(Side::Second));
            }
        };
        match (x, y) {
            (None, None) => return Ok(true),
            (Some(x), Some(y)) if same_token(x, y) => {}
            _ => {
                ta.drain().map_err(|e| e.on(Side::First))?;
                tb.drain().map_err(|e| e.on(Side::Second))?;
                return Ok(false);
            }
        }
    }
}

/// A grammar error before it is told which side it belongs to.
struct Fault {
    at: usize,
    reason: &'static str,
}

impl Fault {
    const fn on(self, side: Side) -> ValueTreeError {
        ValueTreeError::InvalidJson {
            side,
            byte_offset: self.at,
            reason: self.reason,
        }
    }
}

/// A string or key: its raw text between the quotes, and whether that text holds a
/// lone surrogate escape (and so is compared raw).
#[derive(Copy, Clone)]
struct Text<'a> {
    body: &'a [u8],
    raw: bool,
}

/// One token of a JSON text, in source order. Equal token sequences are equal value
/// trees and the reverse: member order and duplicates are significant, so the tree is
/// its pre-order walk.
#[derive(Copy, Clone)]
enum Token<'a> {
    Null,
    True,
    False,
    Number(&'a [u8]),
    String(Text<'a>),
    Key(Text<'a>),
    BeginObject,
    EndObject,
    BeginArray,
    EndArray,
}

fn same_token(a: Token<'_>, b: Token<'_>) -> bool {
    match (a, b) {
        (Token::Null, Token::Null)
        | (Token::True, Token::True)
        | (Token::False, Token::False)
        | (Token::BeginObject, Token::BeginObject)
        | (Token::EndObject, Token::EndObject)
        | (Token::BeginArray, Token::BeginArray)
        | (Token::EndArray, Token::EndArray) => true,
        (Token::Number(x), Token::Number(y)) => x == y,
        (Token::String(x), Token::String(y)) | (Token::Key(x), Token::Key(y)) => same_text(x, y),
        _ => false,
    }
}

fn same_text(a: Text<'_>, b: Text<'_>) -> bool {
    if a.raw != b.raw {
        return false;
    }
    if a.body == b.body {
        return true;
    }
    if a.raw {
        return false;
    }
    Unescaped::new(a.body).eq(Unescaped::new(b.body))
}

/// The open container a nesting level belongs to.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Open {
    Object,
    Array,
}

/// What the tokenizer expects at the next non-whitespace byte.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Expect {
    /// A value: the top level, after `:` or after `,` in an array.
    Value,
    /// A value or `]`: just after `[`.
    ValueOrEnd,
    /// A key or `}`: just after `{`.
    KeyOrEnd,
    /// A key: after `,` in an object.
    Key,
    /// `,` or the close of the innermost container.
    CommaOrEnd,
    /// Nothing but whitespace: the top-level value is complete.
    Done,
}

/// An iterative tokenizer that validates as it goes. Its only memory is one [`Open`]
/// per nesting level.
struct Tokens<'a> {
    s: &'a [u8],
    i: usize,
    stack: Vec<Open>,
    expect: Expect,
}

impl<'a> Tokens<'a> {
    const fn new(s: &'a [u8]) -> Self {
        Self {
            s,
            i: 0,
            stack: Vec::new(),
            expect: Expect::Value,
        }
    }

    /// Read to the end, keeping only the first error.
    fn drain(&mut self) -> Result<(), Fault> {
        while self.next_token()?.is_some() {}
        Ok(())
    }

    const fn fault(&self, at: usize, reason: &'static str) -> Fault {
        // The end of the text gets one reason wherever it comes, so a truncated text
        // reads the same at every position.
        if at >= self.s.len() {
            Fault {
                at: self.s.len(),
                reason: "unexpected end of input",
            }
        } else {
            Fault { at, reason }
        }
    }

    fn skip_ws(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.s.get(self.i) {
            self.i += 1;
        }
    }

    fn after_value(&mut self) {
        self.expect = if self.stack.is_empty() {
            Expect::Done
        } else {
            Expect::CommaOrEnd
        };
    }

    fn close(&mut self, token: Token<'a>) -> Token<'a> {
        self.stack.pop();
        self.i += 1;
        self.after_value();
        token
    }

    /// The next token, `Ok(None)` once the text has ended validly, or the first
    /// grammar error. After an error the caller stops.
    fn next_token(&mut self) -> Result<Option<Token<'a>>, Fault> {
        loop {
            self.skip_ws();
            let at = self.i;
            let byte = self.s.get(at).copied();
            match self.expect {
                Expect::Done => {
                    return match byte {
                        None => Ok(None),
                        Some(_) => Err(self.fault(at, "trailing data after the JSON value")),
                    };
                }
                Expect::CommaOrEnd => match (self.stack.last(), byte) {
                    (Some(Open::Object), Some(b',')) => {
                        self.i += 1;
                        self.expect = Expect::Key;
                    }
                    (Some(Open::Array), Some(b',')) => {
                        self.i += 1;
                        self.expect = Expect::Value;
                    }
                    (Some(Open::Object), Some(b'}')) => {
                        return Ok(Some(self.close(Token::EndObject)));
                    }
                    (Some(Open::Array), Some(b']')) => {
                        return Ok(Some(self.close(Token::EndArray)));
                    }
                    (Some(Open::Object), _) => return Err(self.fault(at, "expected ',' or '}'")),
                    (Some(Open::Array), _) => return Err(self.fault(at, "expected ',' or ']'")),
                    // `CommaOrEnd` is set only with a container open; treat the
                    // impossible case as a finished value rather than panic.
                    (None, _) => self.expect = Expect::Done,
                },
                Expect::KeyOrEnd | Expect::Key => {
                    if self.expect == Expect::KeyOrEnd && byte == Some(b'}') {
                        return Ok(Some(self.close(Token::EndObject)));
                    }
                    if byte != Some(b'"') {
                        return Err(self.fault(at, "expected a string key"));
                    }
                    let key = self.string()?;
                    self.skip_ws();
                    if self.s.get(self.i) != Some(&b':') {
                        return Err(self.fault(self.i, "expected ':' after a key"));
                    }
                    self.i += 1;
                    self.expect = Expect::Value;
                    return Ok(Some(Token::Key(key)));
                }
                Expect::Value | Expect::ValueOrEnd => {
                    if self.expect == Expect::ValueOrEnd && byte == Some(b']') {
                        return Ok(Some(self.close(Token::EndArray)));
                    }
                    return self.value(at, byte).map(Some);
                }
            }
        }
    }

    fn value(&mut self, at: usize, byte: Option<u8>) -> Result<Token<'a>, Fault> {
        let token = match byte {
            Some(b'{') => {
                self.stack.push(Open::Object);
                self.i += 1;
                self.expect = Expect::KeyOrEnd;
                return Ok(Token::BeginObject);
            }
            Some(b'[') => {
                self.stack.push(Open::Array);
                self.i += 1;
                self.expect = Expect::ValueOrEnd;
                return Ok(Token::BeginArray);
            }
            Some(b'"') => Token::String(self.string()?),
            Some(b't') => self.literal(b"true", Token::True)?,
            Some(b'f') => self.literal(b"false", Token::False)?,
            Some(b'n') => self.literal(b"null", Token::Null)?,
            Some(b'-' | b'0'..=b'9') => Token::Number(self.number()?),
            _ => return Err(self.fault(at, "expected a JSON value")),
        };
        self.after_value();
        Ok(token)
    }

    fn literal(&mut self, lit: &[u8], token: Token<'a>) -> Result<Token<'a>, Fault> {
        for (k, want) in lit.iter().enumerate() {
            if self.s.get(self.i + k) != Some(want) {
                return Err(self.fault(self.i + k, "invalid literal"));
            }
        }
        self.i += lit.len();
        Ok(token)
    }

    /// Scan a number from `self.i` and return its lexeme. Grammar of RFC 8259 §6.
    fn number(&mut self) -> Result<&'a [u8], Fault> {
        let start = self.i;
        let mut j = start;
        if self.s.get(j) == Some(&b'-') {
            j += 1;
        }
        match self.s.get(j) {
            Some(b'0') => {
                j += 1;
                if self.s.get(j).is_some_and(u8::is_ascii_digit) {
                    return Err(self.fault(j, "leading zero in a number"));
                }
            }
            Some(b'1'..=b'9') => j = self.digits(j),
            _ => return Err(self.fault(j, "expected a digit")),
        }
        if self.s.get(j) == Some(&b'.') {
            let k = self.digits(j + 1);
            if k == j + 1 {
                return Err(self.fault(k, "expected a digit after '.'"));
            }
            j = k;
        }
        if let Some(b'e' | b'E') = self.s.get(j) {
            j += 1;
            if let Some(b'+' | b'-') = self.s.get(j) {
                j += 1;
            }
            let k = self.digits(j);
            if k == j {
                return Err(self.fault(k, "expected a digit in the exponent"));
            }
            j = k;
        }
        self.i = j;
        Ok(self.s.get(start..j).unwrap_or_default())
    }

    fn digits(&self, mut j: usize) -> usize {
        while self.s.get(j).is_some_and(u8::is_ascii_digit) {
            j += 1;
        }
        j
    }

    /// Scan a string whose opening quote is at `self.i`, validate it, and classify it
    /// as raw when it holds a lone surrogate escape.
    fn string(&mut self) -> Result<Text<'a>, Fault> {
        let start = self.i + 1;
        let mut j = start;
        let mut raw = false;
        loop {
            match self.s.get(j) {
                None => return Err(self.fault(j, "unexpected end of input")),
                Some(b'"') => break,
                Some(b'\\') => match self.s.get(j + 1) {
                    Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => j += 2,
                    Some(b'u') => {
                        let Some(unit) = hex4(self.s, j + 2) else {
                            return Err(self.fault(j, "invalid \\u escape"));
                        };
                        if is_high(unit) && low_escape_at(self.s, j + 6).is_some() {
                            j += 12;
                        } else {
                            raw |= is_high(unit) || is_low(unit);
                            j += 6;
                        }
                    }
                    None => return Err(self.fault(j + 1, "unexpected end of input")),
                    Some(_) => return Err(self.fault(j, "invalid escape")),
                },
                Some(&c) if c < 0x20 => {
                    return Err(self.fault(j, "unescaped control character in a string"));
                }
                Some(_) => j += 1,
            }
        }
        self.i = j + 1;
        Ok(Text {
            body: self.s.get(start..j).unwrap_or_default(),
            raw,
        })
    }
}

const fn is_high(unit: u16) -> bool {
    matches!(unit, 0xD800..=0xDBFF)
}

const fn is_low(unit: u16) -> bool {
    matches!(unit, 0xDC00..=0xDFFF)
}

/// The four hex digits at `at` as a code unit, or `None` if they are not four hex
/// digits.
fn hex4(s: &[u8], at: usize) -> Option<u16> {
    let mut v: u16 = 0;
    for k in 0..4 {
        let d = match *s.get(at + k)? {
            c @ b'0'..=b'9' => c - b'0',
            c @ b'a'..=b'f' => c - b'a' + 10,
            c @ b'A'..=b'F' => c - b'A' + 10,
            _ => return None,
        };
        v = (v << 4) | u16::from(d);
    }
    Some(v)
}

/// The low surrogate escaped as `\uXXXX` at `at`, if there is one.
fn low_escape_at(s: &[u8], at: usize) -> Option<u16> {
    if s.get(at) != Some(&b'\\') || s.get(at + 1) != Some(&b'u') {
        return None;
    }
    hex4(s, at + 2).filter(|&u| is_low(u))
}

/// The UTF-8 bytes of a validated string body with its escapes resolved. Used only
/// on bodies without a lone surrogate; one would come out as U+FFFD.
struct Unescaped<'a> {
    body: &'a [u8],
    i: usize,
    pending: [u8; 4],
    len: usize,
    pos: usize,
}

impl<'a> Unescaped<'a> {
    const fn new(body: &'a [u8]) -> Self {
        Self {
            body,
            i: 0,
            pending: [0; 4],
            len: 0,
            pos: 0,
        }
    }
}

impl Iterator for Unescaped<'_> {
    type Item = u8;

    fn next(&mut self) -> Option<u8> {
        if self.pos < self.len {
            let b = self.pending.get(self.pos).copied();
            self.pos += 1;
            return b;
        }
        let b = *self.body.get(self.i)?;
        if b != b'\\' {
            self.i += 1;
            return Some(b);
        }
        let simple = match self.body.get(self.i + 1).copied()? {
            b'b' => Some(0x08),
            b'f' => Some(0x0C),
            b'n' => Some(b'\n'),
            b'r' => Some(b'\r'),
            b't' => Some(b'\t'),
            b'u' => None,
            other => Some(other), // `"`, `\` and `/` stand for themselves
        };
        if let Some(c) = simple {
            self.i += 2;
            return Some(c);
        }
        let unit = hex4(self.body, self.i + 2)?;
        let scalar = match low_escape_at(self.body, self.i + 6) {
            Some(low) if is_high(unit) => {
                self.i += 12;
                0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(low) - 0xDC00)
            }
            _ => {
                self.i += 6;
                u32::from(unit)
            }
        };
        let c = char::from_u32(scalar).unwrap_or(char::REPLACEMENT_CHARACTER);
        self.len = c.encode_utf8(&mut self.pending).len();
        self.pos = 1;
        self.pending.first().copied()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;

    fn eq(a: &str, b: &str) -> bool {
        value_tree_eq(a.as_bytes(), b.as_bytes()).unwrap()
    }

    fn err(a: &[u8], b: &[u8]) -> ValueTreeError {
        value_tree_eq(a, b).unwrap_err()
    }

    fn invalid(side: Side, byte_offset: usize, reason: &'static str) -> ValueTreeError {
        ValueTreeError::InvalidJson {
            side,
            byte_offset,
            reason,
        }
    }

    #[test]
    fn number_spelling_is_significant_byte_for_byte() {
        for (a, b) in [
            ("1.0", "1"),
            ("1e2", "100"),
            ("1E2", "1e2"),
            ("1e+2", "1e2"),
            ("-0", "0"),
            ("0.10", "0.1"),
            ("[1.0]", "[1]"),
            ("{\"n\":1e2}", "{\"n\":100}"),
        ] {
            assert!(!eq(a, b), "{a} vs {b}");
            assert!(eq(a, a), "{a}");
        }
        let big = "1".repeat(100);
        assert!(eq(&big, &big));
        assert!(!eq(&big, &"1".repeat(99)));
    }

    #[test]
    fn duplicate_keys_are_significant_where_they_stand() {
        let dup = "{\"a\":1,\"a\":2}";
        assert!(eq(dup, "{ \"a\" : 1 , \"a\" : 2 }"));
        assert!(!eq(dup, "{\"a\":2}"), "last wins must not hold");
        assert!(!eq(dup, "{\"a\":1}"), "first wins must not hold");
        assert!(!eq(dup, "{\"a\":2,\"a\":1}"));
        assert!(!eq(
            "{\"o\":{\"a\":1,\"a\":2}}",
            "{\"o\":{\"a\":2,\"a\":1}}"
        ));
    }

    #[test]
    fn key_order_and_array_order_are_significant() {
        assert!(!eq("{\"a\":1,\"b\":2}", "{\"b\":2,\"a\":1}"));
        assert!(!eq("[1,2]", "[2,1]"));
        assert!(!eq("{\"a\":1}", "{\"a\":1,\"b\":2}"));
        assert!(!eq("[1]", "[1,1]"));
    }

    #[test]
    fn whitespace_and_escape_style_are_not() {
        assert!(eq("\t{\r\n\"a\" :[ 1 , 2 ] } ", "{\"a\":[1,2]}"));
        assert!(eq("\"é\"", "\"\\u00e9\""));
        assert!(eq("\"\\u00E9\"", "\"\\u00e9\""));
        assert!(eq("\"\\/\"", "\"/\""));
        assert!(eq("\"\\ud834\\udd1e\"", "\"\u{1d11e}\""));
        assert!(eq("{\"\\u0041\":1}", "{\"A\":1}"));
        assert!(eq("\"a\\nb\"", "\"a\\u000ab\""));
        assert!(!eq("\"\\n\"", "\"\\t\""));
        assert!(!eq("\"ab\"", "\"a\""));
        assert!(!eq("\"a\"", "\"ab\""));
    }

    #[test]
    fn a_lone_surrogate_makes_the_string_compare_raw() {
        assert!(eq("\"\\ud834\"", "\"\\ud834\""));
        assert!(!eq("\"\\ud834\"", "\"\\uD834\""));
        assert!(!eq("\"\\udc00\"", "\"\\uDC00\""));
        // The other escapes of such a string count as written.
        assert!(!eq("\"\\u0041\\ud834\"", "\"A\\ud834\""));
        // A high surrogate followed by a non-low escape is lone.
        assert!(!eq("\"\\ud834\\u0041\"", "\"\\uD834\\u0041\""));
        assert!(!eq("\"\\ud834\\u0041\"", "\"A\""));
        // Nor does it equal the replacement character a lossy decoder would put there,
        // in either order and either spelling.
        for text in ["\"\u{fffd}\"", "\"\\ufffd\""] {
            assert!(!eq(text, "\"\\ud834\""), "{text}");
            assert!(!eq("\"\\ud834\"", text), "{text}");
        }
        // A low surrogate before a high one does not pair.
        assert!(!eq("\"\\udc00\\ud834\"", "\"\\udc00\\uD834\""));
        // Pairs at the ends of the low range pair, so their case does not count.
        assert!(eq("\"\\ud834\\udc00\"", "\"\\uD834\\uDC00\""));
        assert!(eq("\"\\ud834\\udfff\"", "\"\\uD834\\uDFFF\""));
        assert!(eq("\"\\ud7ff\"", "\"\\uD7FF\""));
        assert!(eq("\"\\ue000\"", "\"\\uE000\""));
    }

    #[test]
    fn invalid_text_is_an_error_not_a_difference() {
        // Equal-looking invalid texts are not equal: they are errors.
        assert_eq!(
            err(b"{", b"{"),
            invalid(Side::First, 1, "unexpected end of input")
        );
        // The difference comes first, the error later: still an error.
        assert_eq!(
            err(b"[1]", b"[2"),
            invalid(Side::Second, 2, "unexpected end of input")
        );
        assert_eq!(
            err(b"[1,", b"[2]"),
            invalid(Side::First, 3, "unexpected end of input")
        );
        assert_eq!(
            err(b"[1] x", b"[2]"),
            invalid(Side::First, 4, "trailing data after the JSON value")
        );
        // The first text is judged before the second, whichever fails earlier.
        assert_eq!(err(b"[1, x]", b"x").side(), Side::First);
        assert_eq!(err(b"[1]", b"[1, x]").side(), Side::Second);
        assert_eq!(err(b"[1]", b"[1, x]").byte_offset(), 4);
    }

    #[test]
    fn every_refusal_names_its_offset_and_reason() {
        let cases: &[(&str, usize, &str)] = &[
            ("", 0, "unexpected end of input"),
            ("   ", 3, "unexpected end of input"),
            ("\u{feff}1", 0, "expected a JSON value"),
            ("1\n2", 2, "trailing data after the JSON value"),
            ("NaN", 0, "expected a JSON value"),
            ("Infinity", 0, "expected a JSON value"),
            ("01", 1, "leading zero in a number"),
            ("-", 1, "unexpected end of input"),
            ("-x", 1, "expected a digit"),
            ("1.", 2, "unexpected end of input"),
            ("1.e1", 2, "expected a digit after '.'"),
            ("1e", 2, "unexpected end of input"),
            ("1e+]", 3, "expected a digit in the exponent"),
            ("tru", 3, "unexpected end of input"),
            ("trux", 3, "invalid literal"),
            ("[1,]", 3, "expected a JSON value"),
            ("[1 2]", 3, "expected ',' or ']'"),
            ("{\"a\":1 \"b\":2}", 7, "expected ',' or '}'"),
            ("{\"a\":1,}", 7, "expected a string key"),
            ("{'a':1}", 1, "expected a string key"),
            ("{\"a\" 1}", 5, "expected ':' after a key"),
            ("\"abc", 4, "unexpected end of input"),
            ("\"a\\", 3, "unexpected end of input"),
            ("\"\\x\"", 1, "invalid escape"),
            ("\"\\u12g4\"", 1, "invalid \\u escape"),
            ("\"\\u12\"", 1, "invalid \\u escape"),
            ("\"a\u{1}\"", 2, "unescaped control character in a string"),
            ("/* c */ 1", 0, "expected a JSON value"),
        ];
        for &(text, at, reason) in cases {
            let want = invalid(Side::First, at, reason);
            assert_eq!(err(text.as_bytes(), b"1"), want, "first {text:?}");
            let want = invalid(Side::Second, at, reason);
            assert_eq!(err(b"1", text.as_bytes()), want, "second {text:?}");
        }
        // The engine's parser refuses a byte-order mark too, as the module docs say.
        assert!(crate::tape::parse("\u{feff}1", 512).is_err());
        // U+007F is not a control character JSON forbids.
        assert!(eq("\"\u{7f}\"", "\"\\u007f\""));
    }

    #[test]
    fn invalid_utf8_is_its_own_error_on_either_side() {
        assert_eq!(
            err(b"\"a\xff\"", b"1"),
            ValueTreeError::NotUtf8 {
                side: Side::First,
                byte_offset: 2
            }
        );
        assert_eq!(
            err(b"1", b"[\"\xc3\"]"),
            ValueTreeError::NotUtf8 {
                side: Side::Second,
                byte_offset: 2
            }
        );
        // An invalid first text still wins over a second that is not UTF-8.
        assert_eq!(
            err(b"[1", b"\xff"),
            invalid(Side::First, 2, "unexpected end of input")
        );
        // A text that is not UTF-8 is reported as such, whatever else is wrong.
        assert_eq!(
            err(b"x\xff", b"1"),
            ValueTreeError::NotUtf8 {
                side: Side::First,
                byte_offset: 1
            }
        );
    }

    #[test]
    fn error_messages_name_the_side_offset_and_reason() {
        assert_eq!(
            err(b"1", b"[1 2]").to_string(),
            "the second text is not valid JSON at byte 3: expected ',' or ']'"
        );
        assert_eq!(
            err(b"\xff", b"1").to_string(),
            "the first text is not valid UTF-8 at byte 0"
        );
    }

    /// Nesting 300 000 levels deep, far past the engine's 512, on the 2 MiB stack a test
    /// thread gets: the comparison keeps its levels on the heap, not the stack.
    #[test]
    fn deep_nesting_cannot_overflow_the_stack() {
        const DEPTH: usize = 300_000;
        let arrays = format!("{}{}", "[".repeat(DEPTH), "]".repeat(DEPTH));
        assert!(eq(&arrays, &arrays));
        let other = format!("{}1{}", "[".repeat(DEPTH), "]".repeat(DEPTH));
        assert!(!eq(&arrays, &other));
        let objects = format!("{}0{}", "{\"k\":".repeat(DEPTH), "}".repeat(DEPTH));
        assert!(eq(&objects, &objects));
        // Unclosed by one: an error at the end, after 300 000 levels.
        let open = &arrays[..arrays.len() - 1];
        assert_eq!(
            err(arrays.as_bytes(), open.as_bytes()),
            invalid(Side::Second, open.len(), "unexpected end of input")
        );
    }

    #[test]
    fn a_long_text_compares_and_a_late_difference_is_found() {
        let n = 200_000;
        let items: Vec<String> = (0..n)
            .map(|i| format!("{{\"id\":{i},\"v\":\"x\"}}"))
            .collect();
        let a = format!("[{}]", items.join(","));
        let b = format!("[\n  {}\n]", items.join(",\n  "));
        assert!(eq(&a, &b));
        let mut changed = items;
        changed[n - 1] = format!("{{\"id\":{},\"v\":\"y\"}}", n - 1);
        assert!(!eq(&a, &format!("[{}]", changed.join(","))));
    }
}
