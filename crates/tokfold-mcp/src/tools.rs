//! The tool catalogue and its invocation path.
//!
//! Three tools, in a fixed order: `tokfold_compress`, `tokfold_decompress`, and
//! `tokfold_estimate`. Names carry the `tokfold_` prefix because a client that
//! aggregates several servers puts every tool in one namespace, where a bare
//! `compress` would collide.
//!
//! # Error routing
//!
//! Two different failures reach this module and they are routed differently, which
//! follows the engine's own invariant that **core errors, adapters pass through**:
//!
//! * A [`CompressError`] is never a caller-visible failure. Input that is not JSON,
//!   is too large, or nests too deeply is returned unchanged with
//!   `compressed: false` and a reason. Compression is an optimization, never a gate,
//!   and a proxy that dropped data on unparseable input would be worse than useless.
//! * A [`DecompressError`] is an integrity failure and is always surfaced. No
//!   partial output is ever emitted.
//!
//! # The archive lives in `structuredContent` only
//!
//! `tokfold_compress` puts the base64 archive in `structuredContent.archive` and
//! nowhere else; `content` carries the rendering alone. Reading only `content` is
//! spec-conformant and is what older clients do, so such a client ends up holding a
//! compressed rendering it can never recover the original from. The tool description
//! says so, because a client author reading the catalogue is the only one who can act
//! on it.
//!
//! Copying the archive into `content` as well is the obvious fix and is deliberately
//! not taken: it is a third echo of the payload. On the fixture that
//! `a_reply_outgrows_its_request_by_a_bounded_multiple_on_both_tool_paths` weighs, it
//! takes the compress path's reply from 205% of the request to 316% — half again as
//! large, on every call, to hand a field to clients that already have it. Nothing
//! stops it from being done, and it is worth being clear about that: the ratchet in
//! `tests/session.rs` bounds the compress path at 400% because it was set against the
//! large-call limit of about 3.3x rather than against the fixture, so a third echo
//! passes it and only an input whose rendering barely shrinks would trip it. That 3.3x
//! is a limit approached from above, not a ceiling: the reply's fixed envelope outweighs
//! the call's, so a small call measures more (`{"k":"z"}` answers a 121-byte framed call
//! with 570 bytes, 4.71x), and the ratchet's fixtures are kilobytes wide so that the
//! envelope cannot move them. The reason
//! not to do this is the cost and the wire-shape change — it is not a guard rail already
//! in place.
//!
//! The reverse happens too: a client can put `structuredContent` before the model. Claude
//! Code 2.1.357 does (measured 2026-12-24), so its model pays for the archive. Leaving the
//! archive out would not make the call worth it there, since the model has already written
//! the whole text as the argument, so the shape stays and [`INSTRUCTIONS`] says so.
//!
//! [`INSTRUCTIONS`]: crate::server::INSTRUCTIONS
//!
//! # No `outputSchema`
//!
//! The specification makes it optional. The catalogue can be put before a model in every
//! session, and a schema for these results, whose fields depend on the outcome, would cost
//! tokens there and tell a program nothing the README does not.
//!
//! A surfaced decompression failure is reported as a tool result with
//! `isError: true` rather than as a JSON-RPC error. In MCP a JSON-RPC error means the
//! *call itself* was malformed, and clients surface it as a transport fault the model
//! never sees — which is the wrong channel for "your archive is corrupt", a fact the
//! model can act on. What the caller needs either way is a **stable string code** to
//! branch on, and that is carried in `structuredContent.code`.

use tokfold_core::{
    Artifact, CompressError, Compressor, Config, DecompressError, EncoderId, Fidelity, Profile,
    Stats,
};

use crate::base64;
use crate::json::{Object, Value};
use crate::jsonrpc::{ErrorObject, echo};
use crate::protocol::error_code::INVALID_PARAMS;

/// Tool name for the compression call.
pub const COMPRESS: &str = "tokfold_compress";
/// Tool name for the recovery call.
pub const DECOMPRESS: &str = "tokfold_decompress";
/// Tool name for the dry-run measurement call.
pub const ESTIMATE: &str = "tokfold_estimate";

/// Every tool this server exposes, in the order `tools/list` reports them.
///
/// The order is fixed: the specification asks for a deterministic catalogue so the
/// listing can be cached, and a stable byte sequence is also what keeps a client's
/// prompt cache warm across restarts.
pub const NAMES: [&str; 3] = [COMPRESS, DECOMPRESS, ESTIMATE];

/// Argument keys `tokfold_compress` and `tokfold_estimate` accept.
const TEXT_ARGUMENTS: &[&str] = &["text", "profile"];
/// Argument keys `tokfold_decompress` accepts.
const ARCHIVE_ARGUMENTS: &[&str] = &["archive"];

/// What a tool produced.
pub struct Outcome {
    /// Text placed in the result's `content` block — what the model reads.
    pub text: String,
    /// Machine-readable result placed in `structuredContent`.
    pub structured: Value,
    /// Whether the call failed in a way the model should see and react to.
    pub is_error: bool,
    /// What `content` says instead of [`Outcome::text`] when the reply is wider than the
    /// message limit with `text` in it. Set only where `structured` holds all of `text`,
    /// so nothing is lost by the exchange.
    pub short_text: Option<&'static str>,
}

/// The `content` of a decompress reply whose original fits the message limit once and
/// not twice.
const ONE_COPY_NOTE: &str = "The original text is in `structuredContent.text` only: \
     with a second copy here the reply would be over the message limit.";

/// Renders the tool catalogue for `tools/list`.
#[must_use]
pub fn catalogue() -> Value {
    Value::Array(vec![compress_tool(), decompress_tool(), estimate_tool()])
}

fn compress_tool() -> Value {
    tool(
        COMPRESS,
        "Compress text",
        "Reversibly compress JSON-shaped text so it costs fewer tokens in a prompt. \
         Returns a rendering to embed and an archive that recovers the input exactly. \
         The archive is returned only in `structuredContent.archive`; the `content` \
         block carries the rendering alone, so a client that reads only `content` keeps \
         text it can never decompress. Input that is not JSON or JSON Lines comes \
         back unchanged with `compressed` false — the call never fails for that. A \
         reply larger than the message limit (32 MiB by default) is an error and \
         carries no text, so keep your own copy of a large input.",
        Object::new()
            .set("type", Value::string("object"))
            .set(
                "properties",
                Object::new()
                    .set("text", text_property())
                    .set("profile", profile_property())
                    .build(),
            )
            .set("required", Value::Array(vec![Value::string("text")]))
            .set("additionalProperties", Value::Bool(false))
            .build(),
    )
}

fn decompress_tool() -> Value {
    tool(
        DECOMPRESS,
        "Restore compressed text",
        "Recover the exact original text from an archive returned by \
         `tokfold_compress`. A corrupt or truncated archive is reported as an error \
         with a stable `code`; no partial output is ever returned. An archive restores \
         bytes, and this tool returns them as a JSON string, so one produced elsewhere \
         over non-UTF-8 data is reported as an error rather than mangled. A text too \
         large to return in both places comes back in `structuredContent.text` only, \
         and the text block says so.",
        Object::new()
            .set("type", Value::string("object"))
            .set(
                "properties",
                Object::new()
                    .set(
                        "archive",
                        Object::new()
                            .set("type", Value::string("string"))
                            .set(
                                "description",
                                Value::string(
                                    "Base64 archive exactly as returned by `tokfold_compress` \
                                     in `structuredContent.archive`.",
                                ),
                            )
                            .build(),
                    )
                    .build(),
            )
            .set("required", Value::Array(vec![Value::string("archive")]))
            .set("additionalProperties", Value::Bool(false))
            .build(),
    )
}

fn estimate_tool() -> Value {
    tool(
        ESTIMATE,
        "Measure without compressing",
        "Report what compressing the text would save, without returning the \
         compressed payload. Use it to decide whether a compression call is worth \
         making; the answer costs no output tokens for the payload itself.",
        Object::new()
            .set("type", Value::string("object"))
            .set(
                "properties",
                Object::new()
                    .set("text", text_property())
                    .set("profile", profile_property())
                    .build(),
            )
            .set("required", Value::Array(vec![Value::string("text")]))
            .set("additionalProperties", Value::Bool(false))
            .build(),
    )
}

fn tool(name: &str, title: &str, description: &str, input_schema: Value) -> Value {
    Object::new()
        .set("name", Value::string(name))
        .set("title", Value::string(title))
        .set("description", Value::string(description))
        .set("inputSchema", input_schema)
        .build()
}

fn text_property() -> Value {
    Object::new()
        .set("type", Value::string("string"))
        .set(
            "description",
            Value::string("The text to process. JSON-shaped input compresses best."),
        )
        .build()
}

fn profile_property() -> Value {
    Object::new()
        .set("type", Value::string("string"))
        .set(
            "enum",
            Value::Array(vec![
                Value::string("conservative"),
                Value::string("balanced"),
                Value::string("aggressive"),
            ]),
        )
        .set(
            "description",
            Value::string(
                "`aggressive` also adds a legend of repeats. Default `balanced`. Reversible.",
            ),
        )
        .build()
}

/// Invokes a tool by name.
///
/// # Errors
///
/// Returns an [`ErrorObject`] only for a malformed *call* — an unknown tool name, or
/// `arguments` that is not an object. Arguments a tool cannot accept, like any failure
/// inside it, are reported through [`Outcome::is_error`] instead, so the model that
/// chose them can see why and correct them.
pub fn call(name: &str, arguments: Option<&Value>) -> Result<Outcome, ErrorObject> {
    let run: fn(Option<&Value>) -> Result<Outcome, String> = match name {
        COMPRESS => |arguments| run_compress(arguments, true),
        ESTIMATE => |arguments| run_compress(arguments, false),
        DECOMPRESS => run_decompress,
        // `name` is peer-supplied and unbounded up to the frame limit; `echo` caps how
        // much of it is quoted back. See [`crate::jsonrpc::echo`].
        _ => {
            return Err(ErrorObject::new(
                INVALID_PARAMS,
                format!("unknown tool: {}", echo(name)),
            ));
        }
    };
    Ok(run(object_arguments(arguments)?).unwrap_or_else(|message| invalid_arguments(&message)))
}

/// Runs the compression path, optionally withholding the payload.
///
/// `tokfold_estimate` is the same measurement as `tokfold_compress` with the
/// rendering and archive left out, so the two share one implementation. Splitting
/// them would let the numbers the estimate reports drift from what a later
/// compression actually does.
fn run_compress(arguments: Option<&Value>, with_payload: bool) -> Result<Outcome, String> {
    refuse_unknown(arguments, TEXT_ARGUMENTS)?;
    let text = required_str(arguments, "text")?;
    let profile = optional_profile(arguments)?;
    let compressor = Compressor::new(Config::builder().profile(profile).build());

    match compressor.compress(text.as_bytes()) {
        Ok(artifact) => Ok(compressed_outcome(&artifact, with_payload)),
        Err(error) => Ok(passthrough_outcome(text, &error, with_payload)),
    }
}

fn compressed_outcome(artifact: &Artifact, with_payload: bool) -> Outcome {
    let structured = Object::new()
        .set("compressed", Value::Bool(true))
        .set("stats", stats_value(&artifact.stats))
        .set_opt(
            "rendering",
            with_payload.then(|| Value::string(artifact.rendering.clone())),
        )
        .set_opt(
            "archive",
            with_payload.then(|| Value::string(base64::encode(&artifact.archive))),
        )
        .build();
    let text = if with_payload {
        artifact.rendering.clone()
    } else {
        summarize(&artifact.stats)
    };
    Outcome {
        text,
        structured,
        is_error: false,
        short_text: None,
    }
}

/// Builds the result for input core declined to compress.
///
/// The input comes back unchanged and the call still succeeds. That is the
/// pass-through invariant: compression is an optimization, so declining to compress
/// is a normal outcome, not a failure.
///
/// With `with_payload`, the input is echoed **twice** — once as `structured.rendering`
/// and once as the content text — so a declined call is the most expensive shape this
/// server produces: the reply is a little over twice the request. That is intended
/// rather than overlooked. The two fields have two audiences (a program reads
/// `structuredContent`, a model reads `content`), and dropping either one to save the
/// copy would mean a client that reads only its own half sees the input silently
/// vanish on exactly the path whose contract is that nothing is dropped.
///
/// The cost is bounded at both ends, not open-ended: core refuses input above 16 MiB,
/// the transport refuses a line above [`MAX_LINE_BYTES`], and the doubling here cannot
/// carry the answer past that same limit, because a reply too large to frame is replaced
/// by an error addressed to the call — see [`render_bounded`]. So the worst case is a
/// known multiple of a known ceiling, and past the ceiling it is a refusal rather than a
/// frame nothing can read.
///
/// The two ceilings overlap the wrong way round, and 169 inputs lie between them: the
/// doubling stops fitting above `16_777_047` bytes of `a` echoed under a one-digit id --
/// the widest that fixture frames under any id, since no id is narrower than one
/// character -- while core declines for size only from `16_777_217`. A declined shape
/// whose refusal reason is longer, and the reply quotes it, fits less still; and nothing
/// closes the gap from the other side, because the doubling alone puts `16_777_217` bytes
/// at `33_554_434`, two past the limit. So on this path — the one that echoes — the
/// `input_too_large` code this function can produce never reaches a client; the
/// refusal does. Only the `with_payload: false` caller, `tokfold_estimate`, can carry
/// it out. [`MAX_MESSAGE_BYTES`] carries the derivation.
///
/// [`MAX_MESSAGE_BYTES`]: crate::MAX_MESSAGE_BYTES
///
/// [`MAX_LINE_BYTES`]: crate::stdio::MAX_LINE_BYTES
/// [`render_bounded`]: crate::jsonrpc::render_bounded
fn passthrough_outcome(text: &str, error: &CompressError, with_payload: bool) -> Outcome {
    let reason = compress_error_reason(error);
    let structured = Object::new()
        .set("compressed", Value::Bool(false))
        .set("reason", Value::string(reason.clone()))
        .set("reasonCode", Value::string(compress_error_code(error)))
        .set_opt(
            "rendering",
            with_payload.then(|| Value::string(text.to_owned())),
        )
        .build();
    Outcome {
        text: if with_payload {
            text.to_owned()
        } else {
            format!("not compressed: {reason}")
        },
        structured,
        is_error: false,
        short_text: None,
    }
}

fn run_decompress(arguments: Option<&Value>) -> Result<Outcome, String> {
    refuse_unknown(arguments, ARCHIVE_ARGUMENTS)?;
    let archive_text = required_str(arguments, "archive")?;
    let archive = match base64::decode(archive_text) {
        Ok(bytes) => bytes,
        Err(error) => {
            return Ok(failure("invalid_base64", &error.to_string()));
        }
    };
    if archive.is_empty() {
        // Zero bytes do fail the magic check, and the code stays `bad_magic` because
        // callers branch on it. The prose is what changes: "bad magic" sends a reader
        // hunting for corruption inside an argument that has no content, and the CLI
        // already names the size for the same input on `expand`.
        return Ok(failure("bad_magic", "the archive is empty (0 bytes)"));
    }
    let compressor = Compressor::new(Config::default());
    match compressor.decompress(&archive) {
        Ok(bytes) => Ok(String::from_utf8(bytes).map_or_else(
            // This server only ever compresses `&str`, so no archive it wrote lands
            // here, but the archive argument is caller-supplied: one built elsewhere
            // over bytes that are not UTF-8 decodes cleanly and cannot be returned as
            // `text`. `tokfold expand` restores the same archive at exit `0`, which is
            // this refusal's whole justification and is a claim about another binary, so
            // it is pinned by `expand_restores_an_archive_whose_bytes_are_not_utf8` in
            // `tokfold-cli`.
            |_| {
                failure(
                    "not_utf8",
                    "the archive restores bytes that are not valid UTF-8",
                )
            },
            |text| Outcome {
                structured: Object::new()
                    .set("text", Value::string(text.clone()))
                    .build(),
                text,
                is_error: false,
                short_text: Some(ONE_COPY_NOTE),
            },
        )),
        Err(error) => Ok(failure(decompress_error_code(&error), &error.to_string())),
    }
}

/// Builds the visible failure for arguments a tool cannot accept.
fn invalid_arguments(message: &str) -> Outcome {
    Outcome {
        text: format!("invalid arguments: {message}"),
        ..failure("invalid_arguments", message)
    }
}

/// Builds a visible decompression failure carrying a stable machine-readable code.
fn failure(code: &str, message: &str) -> Outcome {
    Outcome {
        text: format!("decompression failed: {message}"),
        structured: Object::new()
            .set("code", Value::string(code))
            .set("message", Value::string(message))
            .build(),
        is_error: true,
        short_text: None,
    }
}

/// Stable string codes for decompression failures.
///
/// These are part of the tool's contract: callers branch on them, so a rename is a
/// breaking change even though the enum they come from is `#[non_exhaustive]`.
fn decompress_error_code(error: &DecompressError) -> &'static str {
    match error {
        DecompressError::BadMagic => "bad_magic",
        DecompressError::UnsupportedVersion { .. } => "unsupported_version",
        DecompressError::Corrupt { .. } => "corrupt",
        DecompressError::ChecksumMismatch => "checksum_mismatch",
        DecompressError::ReservedBitsSet => "reserved_bits_set",
        _ => "unrecognized",
    }
}

/// Stable string codes for the reasons compression was declined.
fn compress_error_code(error: &CompressError) -> &'static str {
    match error {
        CompressError::InvalidJson { .. } => "invalid_json",
        CompressError::InputTooLarge { .. } => "input_too_large",
        CompressError::DepthExceeded { .. } => "depth_exceeded",
        CompressError::NotUtf8 { .. } => "not_utf8",
        _ => "unrecognized",
    }
}

fn compress_error_reason(error: &CompressError) -> String {
    error.to_string()
}

/// Renders [`Stats`] with camel-cased keys, matching MCP's JSON conventions.
///
/// This is the `stats` object of every tool reply, and `tokfold stats --json` prints
/// it as well, so the two surfaces share one schema: `bytesBefore`, `bytesAfter`,
/// `estTokensBefore`, `estTokensAfter`, `byteRatio`, `tokenRatio`, `encoder`,
/// `encoderId`, `tokenizerId`, `minSavingBps` and `fidelity`, in that order.
#[must_use]
pub fn stats_value(stats: &Stats) -> Value {
    Object::new()
        .set("bytesBefore", usize_value(stats.bytes_before))
        .set("bytesAfter", usize_value(stats.bytes_after))
        .set("estTokensBefore", usize_value(stats.est_tokens_before))
        .set("estTokensAfter", usize_value(stats.est_tokens_after))
        .set("byteRatio", Value::Float(stats.byte_ratio()))
        .set("tokenRatio", Value::Float(stats.token_ratio()))
        .set("encoder", Value::string(encoder_name(stats.encoder)))
        .set("encoderId", Value::Int(i64::from(stats.encoder.0)))
        .set("tokenizerId", Value::Int(i64::from(stats.tokenizer_id)))
        .set("minSavingBps", Value::Int(i64::from(stats.min_saving_bps)))
        .set("fidelity", fidelity_value(&stats.fidelity))
        .build()
}

/// Converts a count to a JSON integer, saturating rather than wrapping.
///
/// A `usize` above `i64::MAX` cannot occur for a buffer that fits in memory; the
/// saturation exists so the conversion needs no `unwrap`.
fn usize_value(value: usize) -> Value {
    Value::Int(i64::try_from(value).unwrap_or(i64::MAX))
}

/// Names the encoder that shaped a rendering: the `encoder` string of
/// [`stats_value`], and of each candidate `tokfold stats --json --explain` lists.
///
/// Written as comparisons rather than a `match`: [`EncoderId`] is `#[non_exhaustive]`,
/// so a downstream crate cannot name its variants in a pattern. An id this build does
/// not know is named `unknown` and still reports its number through `encoderId`.
#[must_use]
pub fn encoder_name(encoder: EncoderId) -> &'static str {
    if encoder == EncoderId::PASSTHROUGH {
        "passthrough"
    } else if encoder == EncoderId::E1_MINIFY {
        "minify"
    } else if encoder == EncoderId::E2_TABULAR {
        "tabular"
    } else if encoder == EncoderId::E3_REFS {
        "refs"
    } else if encoder == EncoderId::E4_JSONL {
        "jsonl"
    } else if encoder == EncoderId::E5_GRID {
        "grid"
    } else {
        "unknown"
    }
}

fn fidelity_value(fidelity: &Fidelity) -> Value {
    match fidelity {
        Fidelity::Lossless => Value::string("lossless"),
        Fidelity::Lossy { .. } => Value::string("lossy"),
        _ => Value::string("unknown"),
    }
}

/// One deterministic line describing a measurement, for the `content` block.
fn summarize(stats: &Stats) -> String {
    format!(
        "encoder={} bytes {}->{} tokens(est) {}->{}",
        encoder_name(stats.encoder),
        stats.bytes_before,
        stats.bytes_after,
        stats.est_tokens_before,
        stats.est_tokens_after,
    )
}

/// The message for a string parameter that is absent or of the wrong
/// type.
///
/// Both cases used to render as "`name` is required and must be a string". That is
/// the right sentence for a caller who omitted the key and the wrong one for a caller
/// who sent `"name": 7`: it tells them a key they can see in their own request is
/// missing, and says nothing about the type that is actually the problem. Naming
/// which of the two happened costs one match arm.
pub(crate) fn expected_string(key: &str, value: Option<&Value>) -> String {
    let detail = value.map_or_else(
        || "it was not supplied".to_owned(),
        |other| format!("{} was supplied", other.type_name()),
    );
    format!("`{key}` must be a string: {detail}")
}

/// `arguments` as given, once it is the object every tool's schema declares — or
/// absent, or `null`, which leave each required key to report itself as not supplied.
///
/// Anything else is refused by its own type. Left to [`required_str`], an array or a
/// string there was reported as "`text` must be a string: it was not supplied", which
/// blames a key the caller did not get wrong and says nothing about the shape they
/// did — the failure [`expected_string`] exists to avoid.
fn object_arguments(arguments: Option<&Value>) -> Result<Option<&Value>, ErrorObject> {
    match arguments {
        Some(value) if value.as_object().is_none() && !value.is_null() => Err(ErrorObject::new(
            INVALID_PARAMS,
            format!(
                "`arguments` must be an object: {} was supplied",
                value.type_name()
            ),
        )),
        _ => Ok(arguments),
    }
}

/// Refuses a key outside `known`, as `additionalProperties: false` in every tool's
/// schema says.
///
/// Ignoring it turned a misspelt `profile` into a call that succeeded under the default
/// profile. It is checked before any required key, so `{"txt": …}` is told about `txt`
/// rather than that `text` is missing. The key is the peer's text, so it goes through
/// [`echo`], and only the first unknown one is named.
fn refuse_unknown(arguments: Option<&Value>, known: &[&str]) -> Result<(), String> {
    let unknown = arguments.and_then(Value::as_object).and_then(|members| {
        members
            .iter()
            .find(|(key, _)| !known.contains(&key.as_str()))
    });
    match unknown {
        Some((key, _)) => Err(format!(
            "unknown argument: {} (accepted: {})",
            echo(key),
            known.join(", ")
        )),
        None => Ok(()),
    }
}

fn required_str<'a>(arguments: Option<&'a Value>, key: &str) -> Result<&'a str, String> {
    let value = arguments.and_then(|args| args.get(key));
    value
        .and_then(Value::as_str)
        .ok_or_else(|| expected_string(key, value))
}

fn optional_profile(arguments: Option<&Value>) -> Result<Profile, String> {
    let Some(value) = arguments.and_then(|args| args.get("profile")) else {
        return Ok(Profile::default());
    };
    if value.is_null() {
        return Ok(Profile::default());
    }
    match value.as_str() {
        Some("conservative") => Ok(Profile::Conservative),
        Some("balanced") => Ok(Profile::Balanced),
        Some("aggressive") => Ok(Profile::Aggressive),
        _ => Err("`profile` must be one of: conservative, balanced, aggressive".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use tokfold_core::{CompressError, Compressor, Config, EncoderId, Profile};

    use super::{
        ARCHIVE_ARGUMENTS, COMPRESS, DECOMPRESS, ESTIMATE, NAMES, TEXT_ARGUMENTS, call, catalogue,
        compress_error_code, compress_error_reason, encoder_name, optional_profile,
    };
    use crate::base64;
    use crate::json::{Object, Value, parse};

    fn args(text: &str) -> Value {
        parse(text).unwrap()
    }

    /// Makes the real engine produce a compression failure.
    ///
    /// [`CompressError`] is `#[non_exhaustive]`, so this crate cannot build a variant —
    /// and should not want to. A hand-made value would pin the mapping to a shape core
    /// may have stopped producing; only an error the engine actually returned proves
    /// the arm is still live. The limits are pushed down instead of the input being
    /// pushed up, so provoking the 16 MiB ceiling costs a few bytes rather than 16 MiB.
    fn engine_error(config: Config, input: &[u8]) -> CompressError {
        Compressor::new(config)
            .compress(input)
            .expect_err("the engine was expected to decline this input")
    }

    #[test]
    fn the_catalogue_lists_every_tool_in_a_fixed_order() {
        let listed = catalogue();
        let items = listed.as_array().unwrap();
        assert_eq!(items.len(), NAMES.len());
        for (item, expected) in items.iter().zip(NAMES) {
            assert_eq!(item.get("name").and_then(Value::as_str), Some(expected));
        }
        // Rendering twice must produce identical bytes, or a cached listing goes stale
        // for no reason.
        assert_eq!(listed.to_string(), catalogue().to_string());
    }

    #[test]
    fn every_catalogue_entry_carries_the_fields_a_client_needs() {
        for item in catalogue().as_array().unwrap() {
            for field in ["name", "title", "description", "inputSchema"] {
                let text = item.get(field).and_then(Value::as_str);
                // `inputSchema` is an object, so only the three prose fields are
                // checked for content; an empty title or description is what a client
                // renders to the user, and blank is worse than missing.
                if field != "inputSchema" {
                    assert!(
                        text.is_some_and(|value| !value.trim().is_empty()),
                        "{field} is missing or blank in {item}"
                    );
                }
            }
            let schema = item.get("inputSchema").unwrap();
            assert_eq!(schema.get("type").and_then(Value::as_str), Some("object"));
            assert_eq!(
                schema.get("additionalProperties"),
                Some(&Value::Bool(false)),
                "an open schema lets a typo through as a silently ignored argument"
            );
            let properties = schema.get("properties").unwrap().as_object().unwrap();
            let required = schema.get("required").unwrap().as_array().unwrap();
            assert!(
                !required.is_empty(),
                "every tool takes at least one argument"
            );
            // The defect this catches: a schema that requires a key it never declares.
            // Strict client-side validators reject such a schema outright, so the tool
            // becomes uncallable without a single line of server code being wrong.
            for key in required {
                let key = key.as_str().unwrap();
                assert!(
                    properties.iter().any(|(name, _)| name == key),
                    "{key} is required but not declared in properties"
                );
            }
            for (name, property) in properties {
                assert_eq!(
                    property.get("type").and_then(Value::as_str),
                    Some("string"),
                    "{name} has no declared type"
                );
            }
        }
    }

    #[test]
    fn tool_names_are_prefixed_so_they_survive_aggregation() {
        for name in NAMES {
            assert!(name.starts_with("tokfold_"), "{name} is unprefixed");
        }
    }

    #[test]
    fn compress_returns_a_rendering_an_archive_and_stats() {
        let outcome = call(COMPRESS, Some(&args(r#"{"text":"{\"a\": 1}"}"#))).unwrap();
        assert!(!outcome.is_error);
        assert_eq!(
            outcome.structured.get("compressed"),
            Some(&Value::Bool(true))
        );
        assert!(outcome.structured.get("archive").is_some());
        assert!(outcome.structured.get("stats").is_some());
        // The content block is the rendering, because that is what gets embedded.
        assert_eq!(
            outcome.structured.get("rendering").and_then(Value::as_str),
            Some(outcome.text.as_str())
        );
    }

    #[test]
    fn compress_then_decompress_recovers_the_input_exactly() {
        let original = r#"{"users":[{"id":1,"name":"a"},{"id":2,"name":"b"}]}"#;
        let arguments = Object::new().set("text", Value::string(original)).build();
        let outcome = call(COMPRESS, Some(&arguments)).unwrap();
        let archive = outcome
            .structured
            .get("archive")
            .and_then(Value::as_str)
            .unwrap();

        let back = Object::new().set("archive", Value::string(archive)).build();
        let restored = call(DECOMPRESS, Some(&back)).unwrap();
        assert!(!restored.is_error);
        assert_eq!(restored.text, original);
    }

    /// JSON Lines reaches the record encoder through the tool, not only through the
    /// name table: the default profile renders it under `jsonl` and reports encoder
    /// id 4 by name, and `conservative`, which offers no record encoder, passes it
    /// through as accepted input rather than declining it as invalid JSON.
    #[test]
    fn json_lines_input_is_compressed_by_the_record_encoder() {
        let mut lines = String::new();
        for i in 0..20 {
            lines.push_str(r#"{\"id\":"#);
            lines.push_str(&i.to_string());
            lines.push_str(r#",\"name\":\"item"#);
            lines.push_str(&i.to_string());
            lines.push_str(r#"\",\"ok\":true}\n"#);
        }
        let stats_of = |profile: &str| {
            let arguments = args(&format!(r#"{{"text":"{lines}","profile":"{profile}"}}"#));
            let outcome = call(COMPRESS, Some(&arguments)).unwrap();
            assert!(!outcome.is_error, "{profile}");
            assert_eq!(
                outcome.structured.get("compressed"),
                Some(&Value::Bool(true)),
                "{profile}"
            );
            let stats = outcome.structured.get("stats").cloned().unwrap();
            let name = stats
                .get("encoder")
                .and_then(Value::as_str)
                .unwrap()
                .to_owned();
            (name, outcome.text)
        };
        let (name, text) = stats_of("balanced");
        assert_eq!(name, "jsonl");
        assert!(text.starts_with("#tkfd1 jsonl\n"), "{text}");
        let (name, text) = stats_of("conservative");
        assert_eq!(name, "passthrough");
        assert_eq!(text, lines.replace("\\n", "\n").replace("\\\"", "\""));
    }

    #[test]
    fn non_json_input_passes_through_instead_of_failing() {
        let outcome = call(COMPRESS, Some(&args(r#"{"text":"not json at all"}"#))).unwrap();
        assert!(!outcome.is_error, "pass-through must not be an error");
        assert_eq!(
            outcome.structured.get("compressed"),
            Some(&Value::Bool(false))
        );
        assert_eq!(outcome.text, "not json at all");
        assert_eq!(
            outcome.structured.get("reasonCode").and_then(Value::as_str),
            Some("invalid_json")
        );
    }

    #[test]
    fn every_encoder_id_this_build_names_maps_to_its_frozen_name() {
        // The name is written by a comparison chain rather than a `match`, so nothing
        // checks at compile time that each arm returns the name its id is frozen to.
        // The `"unknown"` arm cannot be driven from here: `EncoderId` is
        // `#[non_exhaustive]`, so this crate can build only the six named ids.
        assert_eq!(encoder_name(EncoderId::PASSTHROUGH), "passthrough");
        assert_eq!(encoder_name(EncoderId::E1_MINIFY), "minify");
        assert_eq!(encoder_name(EncoderId::E2_TABULAR), "tabular");
        assert_eq!(encoder_name(EncoderId::E3_REFS), "refs");
        assert_eq!(encoder_name(EncoderId::E4_JSONL), "jsonl");
        assert_eq!(encoder_name(EncoderId::E5_GRID), "grid");
    }

    /// Pins that `estimate` withholds the payload, not merely that two key names
    /// are absent: a third key, or the text block, would carry the input past a
    /// check on `archive` and `rendering` alone. So each document holds a marker
    /// and the whole reply is searched for it.
    ///
    /// One document per encoder. On a passthrough input there is no rendering to
    /// withhold in the first place, so a test that only ever reaches that path says
    /// nothing about the other three. What selects each encoder here is shape: the
    /// 30-byte document stays raw; the 246-byte indented one holds no array of
    /// objects, so only minification applies (246 -> 100 bytes); twelve uniform rows
    /// let E5 hoist the keys and the two constant cells (636 -> 107 bytes); and eleven
    /// like rows around one wide outlier, the only row carrying the marker, are the
    /// shape E2's dominant-shape table still prices below E5's header (317 -> 225
    /// bytes).
    #[test]
    fn estimate_reports_stats_without_the_payload() {
        const MARKER: &str = "payload-marker-9f3a";
        const INDENTED: &str = r#"{
  "note": "payload-marker-9f3a",
  "tree": {
    "a": {
      "b": {
        "c": [
          1,
          2,
          3
        ],
        "d": "x"
      }
    },
    "e": [
      [
        "p"
      ],
      [
        "q"
      ]
    ]
  }
}"#;
        assert!(
            INDENTED.contains(MARKER),
            "the fixture must carry the marker the reply is searched for"
        );
        let rows = (0..12)
            .map(|n| format!(r#"{{"kind":"alpha","note":"{MARKER}","n":{n}}}"#))
            .collect::<Vec<_>>()
            .join(",");
        let mut outlier = (0..11)
            .map(|n| format!(r#"{{"id":{n},"name":"n{n}"}}"#))
            .collect::<Vec<_>>();
        outlier.insert(
            5,
            format!(r#"{{"code":1,"label":"{MARKER}","ok":true,"kind":"x","zone":"eu"}}"#),
        );
        let outlier = outlier.join(",");
        let documents = [
            ("passthrough", format!(r#"{{"note":"{MARKER}"}}"#)),
            ("minify", INDENTED.to_owned()),
            ("grid", format!(r#"{{"rows":[{rows}]}}"#)),
            ("tabular", format!(r#"{{"rows":[{outlier}]}}"#)),
        ];
        for (expected, document) in documents {
            let arguments = Object::new().set("text", Value::string(document)).build();
            let outcome = call(ESTIMATE, Some(&arguments)).unwrap();
            assert!(!outcome.is_error);
            let stats = outcome.structured.get("stats").expect("stats is reported");
            assert_eq!(
                stats.get("encoder").and_then(Value::as_str),
                Some(expected),
                "the fixture must reach the encoder it was written for"
            );
            assert!(
                outcome.structured.get("archive").is_none(),
                "{expected}: estimate must not return a payload"
            );
            assert!(outcome.structured.get("rendering").is_none());
            let serialized = outcome.structured.to_string();
            assert!(
                !serialized.contains(MARKER),
                "{expected}: the payload reached structuredContent: {serialized}"
            );
            assert!(
                !outcome.text.contains(MARKER),
                "{expected}: the payload reached the content block: {}",
                outcome.text
            );
            assert!(outcome.text.contains("encoder="));
        }
    }

    #[test]
    fn estimate_and_compress_agree_on_the_numbers() {
        let arguments = args(r#"{"text":"{\"a\":[1,2,3],\"b\":\"x\"}"}"#);
        let estimated = call(ESTIMATE, Some(&arguments)).unwrap();
        let compressed = call(COMPRESS, Some(&arguments)).unwrap();
        assert_eq!(
            estimated.structured.get("stats"),
            compressed.structured.get("stats")
        );
    }

    #[test]
    fn a_corrupt_archive_is_a_visible_error_with_a_stable_code() {
        let arguments = args(r#"{"archive":"AAAAAAAAAAAAAAAA"}"#);
        let outcome = call(DECOMPRESS, Some(&arguments)).unwrap();
        assert!(outcome.is_error);
        assert_eq!(
            outcome.structured.get("code").and_then(Value::as_str),
            Some("bad_magic")
        );
    }

    #[test]
    fn an_empty_archive_keeps_the_bad_magic_code_and_says_it_is_empty() {
        // The code is contract and stays; the message is what the CLI says for the
        // same zero bytes on `expand`, so the two front ends do not describe one input
        // two ways.
        let arguments = args(r#"{"archive":""}"#);
        let outcome = call(DECOMPRESS, Some(&arguments)).unwrap();
        assert!(outcome.is_error);
        assert_eq!(
            outcome.structured.get("code").and_then(Value::as_str),
            Some("bad_magic")
        );
        assert_eq!(
            outcome.structured.get("message").and_then(Value::as_str),
            Some("the archive is empty (0 bytes)")
        );
    }

    #[test]
    fn a_malformed_archive_string_is_a_visible_error() {
        let arguments = args(r#"{"archive":"not base64!!"}"#);
        let outcome = call(DECOMPRESS, Some(&arguments)).unwrap();
        assert!(outcome.is_error);
        assert_eq!(
            outcome.structured.get("code").and_then(Value::as_str),
            Some("invalid_base64")
        );
    }

    #[test]
    fn a_flipped_bit_in_the_archive_never_yields_output() {
        let arguments = Object::new()
            .set("text", Value::string(r#"{"a":1}"#))
            .build();
        let archive = call(COMPRESS, Some(&arguments))
            .unwrap()
            .structured
            .get("archive")
            .and_then(Value::as_str)
            .unwrap()
            .to_owned();
        let bytes = base64::decode(&archive).unwrap();
        // Every bit, not one: a single flip in the checksum reaches one of the
        // decoder's refusals and says nothing about the others.
        for bit in 0..bytes.len() * 8 {
            let mut flipped = bytes.clone();
            if let Some(byte) = flipped.get_mut(bit / 8) {
                *byte ^= 1 << (bit % 8);
            }
            let tampered = Object::new()
                .set("archive", Value::string(base64::encode(&flipped)))
                .build();
            let outcome = call(DECOMPRESS, Some(&tampered)).unwrap();
            assert!(outcome.is_error, "bit {bit}: a tampered archive decoded");
            assert!(
                outcome.structured.get("text").is_none() && !outcome.text.contains(r#"{"a":1}"#),
                "bit {bit}: a refusal carried the document"
            );
        }
    }

    #[test]
    fn an_unknown_tool_is_a_call_error_not_a_tool_error() {
        assert!(call("nope", None).is_err());
    }

    /// The message of a call refused for its arguments, checked to be one the model sees.
    fn refused_arguments(tool: &str, arguments: Option<&Value>) -> String {
        let outcome = call(tool, arguments)
            .map_err(|error| error.message)
            .expect("bad arguments are a tool error, not a call error");
        assert!(outcome.is_error, "{tool}");
        let field = |key: &str| {
            outcome
                .structured
                .get(key)
                .and_then(Value::as_str)
                .unwrap()
                .to_owned()
        };
        assert_eq!(field("code"), "invalid_arguments", "{tool}");
        let message = field("message");
        assert_eq!(outcome.text, format!("invalid arguments: {message}"));
        message
    }

    #[test]
    fn missing_or_mistyped_arguments_are_visible_errors() {
        for (tool, arguments, message) in [
            (
                COMPRESS,
                "null",
                "`text` must be a string: it was not supplied",
            ),
            (
                COMPRESS,
                "{}",
                "`text` must be a string: it was not supplied",
            ),
            (
                COMPRESS,
                r#"{"text":5}"#,
                "`text` must be a string: a number was supplied",
            ),
            (
                DECOMPRESS,
                "{}",
                "`archive` must be a string: it was not supplied",
            ),
        ] {
            assert_eq!(refused_arguments(tool, Some(&args(arguments))), message);
        }
        refused_arguments(COMPRESS, None);
    }

    #[test]
    fn the_accepted_arguments_are_exactly_the_declared_properties() {
        let listed = catalogue();
        let accepted = [TEXT_ARGUMENTS, ARCHIVE_ARGUMENTS, TEXT_ARGUMENTS];
        for (item, accepted) in listed.as_array().unwrap().iter().zip(accepted) {
            let declared: Vec<&str> = item
                .get("inputSchema")
                .and_then(|schema| schema.get("properties"))
                .and_then(Value::as_object)
                .unwrap()
                .iter()
                .map(|(key, _)| key.as_str())
                .collect();
            assert_eq!(declared, accepted, "{item}");
        }
    }

    #[test]
    fn an_argument_the_schema_does_not_declare_is_refused_by_name() {
        for (tool, arguments, accepted) in [
            (COMPRESS, r#"{"text":"{}","profil":"x"}"#, "text, profile"),
            (ESTIMATE, r#"{"profil":"x"}"#, "text, profile"),
            (DECOMPRESS, r#"{"archive":"","profil":"x"}"#, "archive"),
        ] {
            assert_eq!(
                refused_arguments(tool, Some(&args(arguments))),
                format!("unknown argument: profil (accepted: {accepted})"),
                "{tool}"
            );
        }
        // `profile` belongs to the other two tools and not to this one.
        refused_arguments(
            DECOMPRESS,
            Some(&args(r#"{"archive":"","profile":"balanced"}"#)),
        );
    }

    #[test]
    fn a_wide_unknown_argument_is_not_echoed_whole() {
        let wide = "k".repeat(10_000);
        let arguments = Object::new().set(&wide, Value::Null).build();
        let message = refused_arguments(COMPRESS, Some(&arguments));
        assert!(message.len() < 250, "{}", message.len());
    }

    #[test]
    fn arguments_that_are_not_an_object_are_refused_by_their_own_type() {
        for (tool, arguments, supplied) in [
            (COMPRESS, "[]", "an array"),
            (ESTIMATE, r#""{}""#, "a string"),
            (DECOMPRESS, "7", "a number"),
            (COMPRESS, "true", "a boolean"),
        ] {
            let error = call(tool, Some(&args(arguments)))
                .map(drop)
                .expect_err("arguments that are not an object are refused");
            assert_eq!(
                error.code,
                crate::protocol::error_code::INVALID_PARAMS,
                "{tool} {arguments}"
            );
            assert_eq!(
                error.message,
                format!("`arguments` must be an object: {supplied} was supplied"),
                "{tool} {arguments}"
            );
        }
    }

    #[test]
    fn every_documented_profile_is_accepted_and_others_are_not() {
        // The profile list is read out of the advertised schema rather than repeated
        // here. A hardcoded list would keep passing after the enum and the handler
        // drifted apart — which is precisely the failure a client hits: it validates
        // against the advertised enum, sends a value that enum permits, and the
        // server rejects it.
        let listed = catalogue();
        let schema = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool.get("name").and_then(Value::as_str) == Some(COMPRESS))
            .and_then(|tool| tool.get("inputSchema"))
            .unwrap();
        let advertised = schema
            .get("properties")
            .and_then(|properties| properties.get("profile"))
            .and_then(|profile| profile.get("enum"))
            .and_then(Value::as_array)
            .unwrap();
        assert_eq!(advertised.len(), 3, "the advertised profile list changed");
        for profile in advertised {
            let profile = profile.as_str().unwrap();
            let arguments = Object::new()
                .set("text", Value::string(r#"{"a":1}"#))
                .set("profile", Value::string(profile))
                .build();
            assert!(
                call(COMPRESS, Some(&arguments)).is_ok_and(|outcome| !outcome.is_error),
                "{profile} is advertised but rejected"
            );
        }
        let bad = Object::new()
            .set("text", Value::string(r#"{"a":1}"#))
            .set("profile", Value::string("turbo"))
            .build();
        refused_arguments(COMPRESS, Some(&bad));
    }

    /// `every_documented_profile_is_accepted_and_others_are_not` proves each advertised
    /// string is accepted, not what it selects:
    /// mapping every string to one profile kept it green. The parser is checked
    /// directly for all three, because `aggressive` differs from `balanced` only on an
    /// input its value dictionary folds. The call is then checked end to end: a
    /// compact homogeneous array with a constant column is a grid win (E5 hoists the
    /// constant) and nothing a minifier can shorten, so the profiles that admit the
    /// table encoders and the one that does not name different encoders; and two long
    /// ids trading columns from row to row give E5 nothing to hoist, so only
    /// `aggressive` folds them into references.
    #[test]
    fn each_profile_string_selects_its_own_profile() {
        for (name, profile) in [
            ("conservative", Profile::Conservative),
            ("balanced", Profile::Balanced),
            ("aggressive", Profile::Aggressive),
        ] {
            let arguments = Object::new().set("profile", Value::string(name)).build();
            assert_eq!(
                optional_profile(Some(&arguments)).ok(),
                Some(profile),
                "{name}"
            );
        }
        let grid = r#"[{"id":0,"name":"item0","active":true},{"id":1,"name":"item1","active":true},{"id":2,"name":"item2","active":true},{"id":3,"name":"item3","active":true}]"#;
        let refs = r#"[{"id":1,"caller":"8a5055c9c61122780043563ef53438e3","group":"5137153cc611227c000bbd1bd8cd2005"},{"id":2,"caller":"5137153cc611227c000bbd1bd8cd2005","group":"8a5055c9c61122780043563ef53438e3"},{"id":3,"caller":"8a5055c9c61122780043563ef53438e3","group":"5137153cc611227c000bbd1bd8cd2005"},{"id":4,"caller":"5137153cc611227c000bbd1bd8cd2005","group":"8a5055c9c61122780043563ef53438e3"},{"id":5,"caller":"8a5055c9c61122780043563ef53438e3","group":"5137153cc611227c000bbd1bd8cd2005"},{"id":6,"caller":"5137153cc611227c000bbd1bd8cd2005","group":"8a5055c9c61122780043563ef53438e3"}]"#;
        let encoder = |text: &str, profile: &str| {
            let arguments = Object::new()
                .set("text", Value::string(text))
                .set("profile", Value::string(profile))
                .build();
            let outcome = call(ESTIMATE, Some(&arguments)).unwrap();
            outcome
                .structured
                .get("stats")
                .and_then(|stats| stats.get("encoder"))
                .and_then(Value::as_str)
                .unwrap()
                .to_owned()
        };
        assert_eq!(encoder(grid, "conservative"), "passthrough");
        assert_eq!(encoder(grid, "balanced"), "grid");
        assert_eq!(encoder(grid, "aggressive"), "grid");
        assert_eq!(encoder(refs, "balanced"), "grid");
        assert_eq!(encoder(refs, "aggressive"), "refs");
    }

    /// A client that serializes an unset option as `null` must get the same
    /// compression a client that omitted the key gets — not merely "no error" — and
    /// the fallback is the *default* profile, not an arbitrary one. The parser is
    /// checked directly because an output separates `balanced` from `aggressive` only
    /// on an input the value dictionary folds; the call is then checked on an input
    /// `conservative` compresses differently.
    #[test]
    fn an_absent_or_null_profile_falls_back_to_the_default() {
        for arguments in [None, Some(args("{}")), Some(args(r#"{"profile":null}"#))] {
            assert_eq!(
                optional_profile(arguments.as_ref()).ok(),
                Some(Profile::default()),
                "{arguments:?}"
            );
        }
        let text = r#"[{\"id\":0,\"name\":\"item0\"},{\"id\":1,\"name\":\"item1\"},{\"id\":2,\"name\":\"item2\"},{\"id\":3,\"name\":\"item3\"}]"#;
        let compress = |profile: &str| {
            call(
                COMPRESS,
                Some(&args(&format!(r#"{{"text":"{text}"{profile}}}"#))),
            )
            .unwrap()
            .structured
        };
        let absent = compress("");
        assert_eq!(absent, compress(r#","profile":null"#));
        assert_eq!(absent, compress(r#","profile":"balanced""#));
        assert_ne!(absent, compress(r#","profile":"conservative""#));
    }

    #[test]
    fn stats_expose_every_field_a_caller_needs() {
        let outcome = call(ESTIMATE, Some(&args(r#"{"text":"{\"a\":1}"}"#))).unwrap();
        let stats = outcome.structured.get("stats").unwrap();
        for field in [
            "bytesBefore",
            "bytesAfter",
            "estTokensBefore",
            "estTokensAfter",
            "byteRatio",
            "tokenRatio",
            "encoder",
            "encoderId",
            "tokenizerId",
            "minSavingBps",
            "fidelity",
        ] {
            assert!(stats.get(field).is_some(), "{field} missing from {stats}");
        }
        // Presence is not enough: a caller reading these branches on their JSON types,
        // and a count or ratio that arrived as a string would break it silently.
        assert_eq!(
            stats.get("bytesBefore").and_then(Value::as_i64),
            Some(i64::try_from(r#"{"a":1}"#.len()).unwrap())
        );
        assert!(matches!(stats.get("byteRatio"), Some(Value::Float(_))));
        assert!(matches!(stats.get("tokenRatio"), Some(Value::Float(_))));
        assert!(matches!(stats.get("encoderId"), Some(Value::Int(_))));
        assert!(matches!(stats.get("tokenizerId"), Some(Value::Int(_))));
        assert!(matches!(stats.get("minSavingBps"), Some(Value::Int(_))));
        assert_eq!(
            stats.get("fidelity").and_then(Value::as_str),
            Some("lossless")
        );
    }

    #[test]
    fn empty_text_is_handled_without_panicking() {
        // The empty string is not JSON, so it takes the passthrough path. "Not an
        // error" is the least of what has to hold: the input must come back
        // unchanged, and the payload keys must be *absent* rather than empty —
        // a client that saw `archive: ""` would hand that back to `decompress`
        // and get a corruption error for input that was never compressed.
        let outcome = call(COMPRESS, Some(&args(r#"{"text":""}"#))).unwrap();
        assert!(!outcome.is_error);
        assert_eq!(
            outcome.structured.get("compressed"),
            Some(&Value::Bool(false))
        );
        assert_eq!(outcome.text, "");
        assert_eq!(
            outcome.structured.get("rendering").and_then(Value::as_str),
            Some("")
        );
        assert!(outcome.structured.get("archive").is_none());
        assert!(outcome.structured.get("stats").is_none());
        // The decline is explained, so a caller can tell "empty input" from a real
        // refusal without parsing prose.
        assert_eq!(
            outcome.structured.get("reasonCode").and_then(Value::as_str),
            Some("invalid_json")
        );
    }

    #[test]
    fn every_reachable_compression_failure_maps_to_its_documented_wire_code() {
        // These strings are contract, not debug output: a caller branches on
        // `reasonCode` to decide what to do next. Lose an arm and its failure quietly
        // collapses into the generic `unrecognized` bucket — the client stops telling
        // "split this input, it is too big" apart from "this was never JSON, stop
        // retrying", and shows the user the wrong thing. Nothing else notices, because
        // the call still succeeds: pass-through is a success by design.
        assert_eq!(
            compress_error_code(&engine_error(Config::default(), b"not json at all")),
            "invalid_json"
        );
        assert_eq!(
            compress_error_code(&engine_error(
                Config::builder().max_input_bytes(1).build(),
                br#"{"a":1}"#
            )),
            "input_too_large"
        );
        assert_eq!(
            compress_error_code(&engine_error(
                Config::builder().max_depth(1).build(),
                br#"{"a":{"b":1}}"#
            )),
            "depth_exceeded"
        );
    }

    #[test]
    fn the_not_utf8_code_is_pinned_although_no_client_can_reach_it() {
        // Honest scope: this arm is unreachable *through this server* today, and the
        // test does not claim otherwise. `text` arrives as a parsed JSON string, so by
        // the time it reaches core it is a Rust `String` and `as_bytes` is valid UTF-8
        // by construction — and the two layers below rule out the ways it might not be:
        // the transport answers a non-UTF-8 line without parsing it, and the parser
        // rejects an unpaired surrogate escape rather than substituting a replacement
        // character. So the arm is pinned because the mapping is part of the published
        // contract and core may route new bytes here later, not because a client can
        // trigger it. Deleting it would be invisible to every end-to-end test.
        assert_eq!(
            compress_error_code(&engine_error(Config::default(), &[0xFF, 0xFE])),
            "not_utf8"
        );
    }

    #[test]
    fn an_archive_of_non_utf8_bytes_is_refused_as_not_utf8() {
        // Reachable, unlike the compress arm: a valid archive over bytes that are not
        // UTF-8, built the way any other producer of the format would build one.
        let real = Compressor::new(Config::default())
            .compress(br#"{"a":1}"#)
            .unwrap()
            .archive;
        let payload = [0xFF_u8, 0xFE];
        let mut archive = real.get(..10).unwrap().to_vec();
        archive.push(2);
        archive.extend_from_slice(&tokfold_core::format::sha256(&payload));
        archive.extend_from_slice(&payload);
        assert_eq!(
            Compressor::new(Config::default())
                .decompress(&archive)
                .unwrap(),
            payload
        );
        let arguments = Object::new()
            .set("archive", Value::string(base64::encode(&archive)))
            .build();
        let outcome = call(DECOMPRESS, Some(&arguments)).unwrap();
        assert!(outcome.is_error);
        assert_eq!(
            outcome.structured.get("code").and_then(Value::as_str),
            Some("not_utf8")
        );
        assert_eq!(
            outcome.structured.get("message").and_then(Value::as_str),
            Some("the archive restores bytes that are not valid UTF-8")
        );
    }

    #[test]
    fn a_declined_compression_is_explained_in_prose_specific_to_the_failure() {
        // `reason` is the sentence a model reads when its input came back
        // uncompressed. Blank it, or return one fixed string for every failure, and
        // every structural assertion still passes — the model simply never learns
        // whether to split the input, give up, or ignore the whole thing.
        let invalid_json = engine_error(Config::default(), b"not json at all");
        let too_large = engine_error(Config::builder().max_input_bytes(1).build(), br#"{"a":1}"#);

        for error in [&invalid_json, &too_large] {
            let reason = compress_error_reason(error);
            assert!(!reason.trim().is_empty(), "a blank reason explains nothing");
            assert!(
                reason.contains(' '),
                "a reason is a sentence for a human, not a second copy of the code: {reason}"
            );
        }

        // Two unrelated failures must read differently, or the reason carries nothing
        // the code did not already carry.
        assert_ne!(
            compress_error_reason(&invalid_json),
            compress_error_reason(&too_large)
        );
        assert_ne!(
            compress_error_reason(&invalid_json),
            compress_error_code(&invalid_json),
            "the reason must say more than the machine-readable code already says"
        );

        // And it describes this failure, not merely its category: the same variant
        // raised against a different limit has to report that limit, which is the part
        // that makes the sentence actionable.
        let other_limit = engine_error(Config::builder().max_input_bytes(2).build(), br#"{"a":1}"#);
        assert_ne!(
            compress_error_reason(&too_large),
            compress_error_reason(&other_limit),
            "the reason must carry the numbers that make it actionable"
        );
    }
}
