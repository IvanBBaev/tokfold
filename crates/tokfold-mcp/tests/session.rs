//! End-to-end sessions driven through the real stdio transport.
//!
//! The unit tests in `server.rs` exercise `handle_line` directly, which is the right
//! place for protocol detail. What they cannot show is that a whole conversation
//! survives the transport: that framing holds across several messages, that a reply
//! never carries an embedded newline, that a notification produces no line at all, and
//! that one bad message does not desynchronise the ones after it. That is what a
//! client actually depends on, so it is tested here, over byte streams.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use tokfold_mcp::{MAX_MESSAGE_BYTES, Server, json, stdio, tools};

/// Runs a whole session and returns one entry per emitted line.
fn session(input: &str) -> Vec<json::Value> {
    let mut server = Server::new();
    let mut output = Vec::new();
    stdio::serve(input.as_bytes(), &mut output, &mut server)
        .expect("an in-memory session cannot fail on I/O");
    let text = String::from_utf8(output).expect("the transport emits UTF-8");
    text.lines()
        .map(|line| json::parse(line).expect("every emitted line is a JSON message"))
        .collect()
}

/// Runs a session against a server whose frame limit has been lowered to `max`.
///
/// The limit is a real setting an embedder can choose, not a test hook: nothing else in
/// the server reads it, so lowering it changes which answers are too large and nothing
/// about how any answer is computed. That is what makes it sound to reach the oversized
/// branch here with a few kilobytes instead of the 32 MiB the default would need — the
/// code under test is the same code, and the suite stays fast.
fn bounded_session(max: usize, input: &str) -> Vec<String> {
    let mut server = Server::new().with_max_message_bytes(max);
    let mut output = Vec::new();
    stdio::serve(input.as_bytes(), &mut output, &mut server)
        .expect("an in-memory session cannot fail on I/O");
    String::from_utf8(output)
        .expect("the transport emits UTF-8")
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The one field every client reads first.
fn id_of(message: &json::Value) -> Option<i64> {
    message.get("id").and_then(json::Value::as_i64)
}

fn result_of<'a>(message: &'a json::Value, path: &str) -> Option<&'a json::Value> {
    let mut current = message.get("result")?;
    for segment in path.split('.') {
        current = current.get(segment)?;
    }
    Some(current)
}

#[test]
fn a_legacy_client_initializes_lists_tools_and_compresses() {
    let replies = session(concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"legacy","version":"1"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tokfold_estimate","arguments":{"text":"{ \"a\" :  1 }"}}}"#,
        "\n",
    ));

    // Three requests, one notification: the notification is answered with silence, and
    // getting that wrong is a protocol violation no client would tolerate.
    assert_eq!(replies.len(), 3, "the notification must produce no line");
    assert_eq!(
        replies.iter().filter_map(id_of).collect::<Vec<_>>(),
        vec![1, 2, 3],
        "replies arrive in request order"
    );

    assert_eq!(
        result_of(&replies[0], "protocolVersion").and_then(json::Value::as_str),
        Some("2025-06-18"),
        "a supported requested revision is echoed back"
    );
    // Counting the entries would hold for any three tools, and the message that stood
    // here named three that are not their names -- the tools are `tokfold_compress`,
    // `tokfold_decompress` and `tokfold_estimate`. Both come off `tools::NAMES` now, so
    // neither the count nor the names can be restated wrongly here.
    let catalogue: Vec<&str> = result_of(&replies[1], "tools")
        .and_then(json::Value::as_array)
        .expect("tools/list answers with an array of tools")
        .iter()
        .map(|tool| {
            tool.get("name")
                .and_then(json::Value::as_str)
                .expect("every catalogue entry carries a name")
        })
        .collect();
    assert_eq!(
        catalogue,
        tools::NAMES,
        "the catalogue holds every tool in `tools::NAMES`, in that order"
    );
    assert_eq!(
        result_of(&replies[2], "isError").and_then(json::Value::as_bool),
        Some(false),
        "estimating well-formed JSON succeeds"
    );
}

#[test]
fn a_modern_client_discovers_then_calls_without_a_handshake() {
    let replies = session(concat!(
        r#"{"jsonrpc":"2.0","id":"a","method":"server/discover"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":"b","method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#,
        "\n",
    ));

    assert_eq!(replies.len(), 2);
    assert!(
        result_of(&replies[0], "supportedVersions")
            .and_then(json::Value::as_array)
            .is_some_and(|versions| versions.contains(&json::Value::string("2026-07-28"))),
        "discovery advertises the modern revision"
    );
    // The modern era is stateless: no `initialize` was sent, and the call still works.
    assert!(
        replies[1].get("result").is_some(),
        "a modern client needs no handshake: {}",
        replies[1]
    );
    assert_eq!(
        result_of(&replies[1], "resultType").and_then(json::Value::as_str),
        Some("complete"),
        "every modern result is typed"
    );
}

#[test]
fn a_round_trip_through_the_transport_restores_the_original_bytes() {
    let original =
        r#"{"rows":[{"id":1,"name":"ada","ok":true},{"id":2,"name":"grace","ok":false}]}"#;
    let compress = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"tokfold_compress","arguments":{{"text":{}}}}}}}"#,
        json::Value::string(original)
    );
    let replies = session(&format!("{compress}\n"));
    let archive = result_of(&replies[0], "structuredContent.archive")
        .and_then(json::Value::as_str)
        .expect("a compressed result carries its recovery archive");

    let decompress = format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"tokfold_decompress","arguments":{{"archive":{}}}}}}}"#,
        json::Value::string(archive)
    );
    let replies = session(&format!("{decompress}\n"));
    assert_eq!(
        result_of(&replies[0], "structuredContent.text").and_then(json::Value::as_str),
        Some(original),
        "the archive restores the input byte for byte"
    );
}

#[test]
fn a_bad_message_does_not_desynchronise_the_stream() {
    let replies = session(concat!(
        "not json at all\n",
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
        "\n",
    ));

    assert_eq!(
        replies.len(),
        2,
        "a parse failure is reported, not swallowed"
    );
    assert_eq!(
        replies[0]
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(json::Value::as_i64),
        Some(-32700),
        "unparseable input is a JSON-RPC parse error"
    );
    assert_eq!(
        replies[0].get("id"),
        None,
        "MCP narrows the JSON-RPC id to a string or a number, so an id that could not \
         be read is left out rather than sent as null"
    );
    assert_eq!(id_of(&replies[1]), Some(1), "the next request still works");
}

#[test]
fn every_reply_occupies_exactly_one_line() {
    // A newline inside a message would split it in two, and a line-reading client
    // would treat the halves as separate messages. The text that provokes it is the
    // obvious one: content that itself contains newlines.
    let text = "line one\nline two\r\nline three";
    let call = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"tokfold_compress","arguments":{{"text":{}}}}}}}"#,
        json::Value::string(text)
    );

    let mut server = Server::new();
    let mut output = Vec::new();
    stdio::serve(format!("{call}\n").as_bytes(), &mut output, &mut server).unwrap();

    let raw = String::from_utf8(output).unwrap();
    assert_eq!(
        raw.matches('\n').count(),
        1,
        "one reply, one terminator, no embedded newline: {raw:?}"
    );
    assert!(raw.ends_with('\n'), "every message is newline-terminated");
}

/// One request driven over the transport, with both framed lines measured.
struct Frame {
    request_bytes: usize,
    reply_bytes: usize,
    reply: json::Value,
}

impl Frame {
    /// Reply size as a percentage of request size, terminators counted on both sides.
    ///
    /// Kept in integer percent rather than a float ratio: what is asserted is a bound,
    /// not a value, and integers say it without a lossy cast.
    fn percent_of_request(&self) -> usize {
        self.reply_bytes * 100 / self.request_bytes
    }
}

/// Sends one framed request and measures the framed reply it produced.
fn measure(request: &str) -> Frame {
    let line = format!("{request}\n");
    let mut server = Server::new();
    let mut output = Vec::new();
    stdio::serve(line.as_bytes(), &mut output, &mut server)
        .expect("an in-memory session cannot fail on I/O");
    let text = String::from_utf8(output).expect("the transport emits UTF-8");
    Frame {
        request_bytes: line.len(),
        reply_bytes: text.len(),
        reply: json::parse(text.trim_end_matches('\n')).expect("the reply is one JSON message"),
    }
}

/// Renders a `tools/call` line for a text-taking tool.
fn call_line(tool: &str, text: &str) -> String {
    call_line_with_id(1, tool, text)
}

/// One renderer serves both helpers, so a test about the id's width cannot drift from
/// the shape every other test here measures.
fn call_line_with_id(id: u64, tool: &str, text: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{{"text":{}}}}}}}"#,
        json::Value::string(text)
    )
}

#[test]
fn a_reply_outgrows_its_request_by_a_bounded_multiple_on_both_tool_paths() {
    // Nothing else weighs a reply — `every_reply_occupies_exactly_one_line` counts
    // lines, not bytes — and the weight is what the transport is asymmetric about.
    //
    // A reply carries its payload more than once, by construction: once as `content` for
    // the model and once as `structuredContent` for the program, and the compress path
    // adds a base64 archive that inflates its bytes by a third. So for a large call the
    // reply tends to about 2x the call when the engine declines and to about 3.3x when it
    // compresses but the rendering barely shrinks -- at v0.0.1 the archive is always the
    // input behind a header, so it never shrinks at all. Those are limits approached from
    // above, not ceilings: the reply's fixed envelope outweighs the call's, so a small
    // call measures more (4.71x framed for `{"k":"z"}`, 3.13x for a one-byte
    // passthrough). The bounds below sit above those two large-call figures, on fixtures
    // wide enough that the envelope cannot lift them. They are a ratchet:
    // a change that adds a third echo of the payload, or that grows the archive beyond
    // the input and its header, trips here rather than in a client's memory.
    //
    // Kilobytes are deliberate. The envelope is a few hundred fixed bytes, so from this
    // size up the ratio of *these two fixtures* is flat in the input size — scaled from
    // 120 to 1,920 repetitions (16x), framed, the compress fixture measured 2.054x to
    // 2.075x and the passthrough one 2.022x to 2.001x — and a multi-megabyte case would
    // only make the suite slow to say the same thing. Below kilobytes it is not flat:
    // the envelope dominates, as the small-call figures above show.
    //
    // The second assertion is the one that matters beyond regression, and it is the
    // reason the frame limit applies to what is written as well as what is read. At the
    // ratio measured here, a request well inside `MAX_LINE_BYTES` already has an answer
    // that is not: the largest request whose reply still fits is a fraction of what the
    // reader itself admits. This pins that the multiplier is real rather than a claim
    // about hypothetical inputs — which is what makes the refusal pinned in
    // `a_reply_that_would_not_fit_the_frame_is_refused_by_id_rather_than_truncated`
    // reachable through a legal request instead of dead code.
    let rows: Vec<String> = (0..120)
        .map(|index| {
            format!(
                r#"{{"id":{index},"name":"user{index}","active":true,"score":{}}}"#,
                index * 7
            )
        })
        .collect();
    let compressible = format!(r#"{{"rows":[{}]}}"#, rows.join(","));
    // Not JSON, so core declines it and the tool echoes it back unchanged. No newlines
    // in it: they would be escaped identically on both sides and only add noise.
    let declined = "2026-08-12T00:00:00Z INFO request served in 12ms; ".repeat(120);
    // Both fixtures are ASCII, so the request is the payload plus a fixed envelope and
    // the multiple above is also the direction. That is a property of the fixtures, not
    // of the transport: a client that escapes non-ASCII as `\uXXXX` pays six bytes per
    // character on the way in and is answered in raw UTF-8, and its replies come back
    // smaller than its calls. This test bounds the large-call multiple, which is what the
    // frame limit is sized against; it does not pin that a reply always outgrows a
    // request.

    let compressed = measure(&call_line("tokfold_compress", &compressible));
    let passthrough = measure(&call_line("tokfold_compress", &declined));

    // Which path ran is asserted, not assumed: an input that quietly stopped
    // compressing would move both measurements onto the same path and the bounds would
    // still hold, measuring nothing.
    assert_eq!(
        result_of(&compressed.reply, "structuredContent.compressed"),
        Some(&json::Value::Bool(true)),
        "the compress path was not exercised: {}",
        compressed.reply
    );
    assert!(
        result_of(&compressed.reply, "structuredContent.archive").is_some(),
        "a compressed reply carries the base64 archive that dominates its size"
    );
    assert_eq!(
        result_of(&passthrough.reply, "structuredContent.compressed"),
        Some(&json::Value::Bool(false)),
        "the passthrough path was not exercised: {}",
        passthrough.reply
    );

    for (path, frame, bound) in [
        ("compress", &compressed, 400),
        ("passthrough", &passthrough, 250),
    ] {
        let observed = frame.percent_of_request();
        assert!(
            observed < bound,
            "the {path} path answered {} request bytes with {} reply bytes ({observed}% \
             of the request), above the {bound}% bound",
            frame.request_bytes,
            frame.reply_bytes
        );
        assert!(
            observed > 100,
            "the {path} path is expected to answer larger than it was asked; \
             {observed}% means the reply shape changed"
        );
        // At this multiplier, the largest request whose reply still fits the frame is a
        // fraction of what the frame itself admits as input.
        let largest_answerable_request = stdio::MAX_LINE_BYTES * 100 / observed;
        assert!(
            largest_answerable_request < stdio::MAX_LINE_BYTES,
            "the {path} reply no longer outgrows its request, so a readable request can \
             no longer produce an unwritable answer and this test is obsolete"
        );
    }
}

#[test]
fn the_documented_large_call_reply_limit_is_reached_by_the_fixture_the_docs_name() {
    // The ratchet in `a_reply_outgrows_its_request_by_a_bounded_multiple_on_both_tool_paths`
    // bounds two ordinary shapes loosely. This one pins the number the documentation gives
    // for a large call, with the fixture the documentation names.
    // That number is a limit approached from above, not a ceiling: the fixed envelope
    // lifts a small call's ratio (4.71x framed for `{"k":"z"}`, 3.49x at a 1,000-byte
    // value, 3.35x at 10,000), so the fixture has to be large for the figure to hold. The
    // previous attempt at that number was wrong in both directions: it published 3.2x as
    // the ceiling against the call — under the real large-call figure, so the frame limit
    // looked safer than it is — and 3.6x against the payload, where there is no bound of
    // that kind at all.
    //
    // Why this fixture and not a prettier one: the payload's share of the ratio is
    // 2 + 4/(3e), where e is how much the client's escaping inflated the call. Both copies of the payload in the reply are
    // escaped and so is the call, so escaping cancels out of the first term and divides
    // the second — every payload with something to escape measures *lower*. The maximum is
    // therefore at e = 1: a payload with no quote, no backslash and no control character,
    // and nothing for the engine to remove either, so the rendering does not shrink.
    // `{"k":"zzz…"}` is the shortest thing that is all three.
    //
    // The size is chosen so the fixed envelope — a few hundred bytes — cannot move the
    // integer percent (400,000 `z` measures 3.3338x). The same fixture, measured on the
    // message with the newline left out as the frame limit is, gives a largest call that
    // still fits of 10,066,270 bytes (a 10,066,159-byte payload), answered with
    // 33,554,431; one more `z` is refused. That boundary is not re-measured here because
    // a 33 MB reply in a unit test buys nothing the ratio does not already say.
    let frame = measure(&call_line(
        "tokfold_compress",
        &format!(r#"{{"k":"{}"}}"#, "z".repeat(400_000)),
    ));

    assert_eq!(
        result_of(&frame.reply, "structuredContent.compressed"),
        Some(&json::Value::Bool(true)),
        "the large-call limit belongs to the compress path; this fixture must reach it"
    );

    let observed = frame.percent_of_request();
    assert!(
        (330..=334).contains(&observed),
        "the escape-free large-call compress limit moved: {} request bytes answered with {} \
         reply bytes ({observed}%), outside the documented 333%. Either the reply stopped \
         carrying the payload twice plus a base64 archive, or the docs in \
         `crates/tokfold-mcp/README.md` and `src/lib.rs` now name a number this fixture \
         does not produce",
        frame.request_bytes,
        frame.reply_bytes
    );
}

#[test]
fn the_small_call_figure_the_docs_quote_carries_its_counting_convention() {
    // `4.71x for {"k":"z"}` is the one documented ratio whose value changes with how the
    // two lines are counted, and it is quoted in `src/lib.rs`, `src/tools.rs`,
    // `tests/contract.rs`, twice in `crates/tokfold-mcp/README.md` (the second referring
    // back to the first) and twice in this file. `grep -rn 4.71 crates/` re-derives that
    // list rather than a count here, which would rot as sites are added; when this test
    // was written every site but `tests/contract.rs` named its convention.
    //
    // Each of those sites names its convention: the README counts "each line's newline",
    // `src/lib.rs` says the same in words, and the comments here and in `src/tools.rs`
    // say "framed", which is what `measure` does. The frame limit counts a message the
    // other way, without its terminator, and the same exchange measured that way is 569
    // reply bytes over 120 request bytes -- 4.7417x, which `src/lib.rs` renders as 4.74x.
    // Framed it is 570 over 121, 4.7107x, rendered 4.71x. `percent_of_request` truncates
    // rather than rounds, so the two asserts below read 471 and 474 for those same two
    // measurements; the prose figure and the integer percent differ in the last place by
    // that truncation alone, not by measuring different things.
    //
    // Nothing pinned either number before this test. Both byte counts are asserted rather
    // than the ratio alone, so a reply envelope that gains a field says which half moved
    // instead of only that the quotient did.
    let frame = measure(&call_line("tokfold_compress", r#"{"k":"z"}"#));

    assert_eq!(
        (frame.request_bytes, frame.reply_bytes),
        (121, 570),
        "the framed small-call exchange moved; the 4.71x in this file, in \
         `tests/contract.rs` and in `crates/tokfold-mcp/README.md` is derived from these \
         two byte counts"
    );
    assert_eq!(
        frame.percent_of_request(),
        471,
        "4.71x is the framed figure, terminators counted on both sides"
    );
    assert_eq!(
        (frame.reply_bytes - 1) * 100 / (frame.request_bytes - 1),
        474,
        "and 474 is the same exchange counted the way the frame limit counts a message, \
         the 4.74x of `src/lib.rs` truncated; a site that quotes either must say which"
    );
}

#[test]
fn the_declined_reply_envelope_grows_by_one_byte_per_digit_of_the_request_id() {
    // The passthrough ceiling the docs quote -- 16_777_047 bytes of `a` answered with an
    // exactly 32 MiB reply -- is a property of two things the reply carries besides the
    // text: the request id, echoed back, and the parse error that declined the input.
    // `README.md` once stated the first as "each extra digit of the id takes one byte off
    // the ceiling", which its own parenthetical contradicted. A digit does cost one byte
    // of reply, but a byte of text costs two, so the ceiling falls by one byte for every
    // *two* extra digits, and consecutive id widths share a ceiling.
    //
    // This pins the equation and the step it implies on a tiny fixture. The 32 MiB
    // boundaries themselves were measured out of band, at each of these five id widths,
    // as `the_documented_large_call_reply_limit_is_reached_by_the_fixture_the_docs_name`
    // explains for the other large figure: a 32 MiB reply in a unit test buys nothing the
    // equation does not already say.
    let text = "aaaa";
    for (id, digits) in [(1u64, 1), (10, 2), (100, 3), (1000, 4), (10000, 5)] {
        assert_eq!(
            declined_envelope(id, text),
            337 + digits,
            "the envelope of a declined reply is 337 bytes plus the id's digits"
        );
        let ceiling = (MAX_MESSAGE_BYTES - (337 + digits)) / 2;
        let expected = match digits {
            1 => 16_777_047,
            2 | 3 => 16_777_046,
            _ => 16_777_045,
        };
        assert_eq!(
            ceiling, expected,
            "an id of {digits} digit(s) frames at most this many bytes of `a`"
        );
    }

    // And the envelope is not a function of escaping alone: this input needs no escaping
    // either, but the reason it is declined with is longer, so the figure above belongs
    // to its fixture and not to "escape-free text".
    assert!(
        declined_envelope(1, "[1,2") > declined_envelope(1, text),
        "a longer refusal reason makes a wider envelope"
    );
}

/// What a declined `tokfold_compress` reply costs beyond the two copies of `text` it
/// echoes: the framed message without its newline, which is how the frame limit counts
/// it, less `2 * text.len()`.
fn declined_envelope(id: u64, text: &str) -> usize {
    let frame = measure(&call_line_with_id(id, tools::COMPRESS, text));
    assert_eq!(
        result_of(&frame.reply, "structuredContent.compressed"),
        Some(&json::Value::Bool(false)),
        "the fixture must be declined, or this is not the envelope being measured"
    );
    frame.reply_bytes - 1 - 2 * text.len()
}

#[test]
fn a_reply_that_would_not_fit_the_frame_is_refused_by_id_rather_than_truncated() {
    // The other half of the measurement in
    // `a_reply_outgrows_its_request_by_a_bounded_multiple_on_both_tool_paths`. Because a
    // reply outgrows its request, there are requests this transport will read whose answers
    // it could not write, and
    // what happens then is a contract: the client gets a well-formed error carrying its
    // own id, on one line, small enough to pass back through the same reader. Anything
    // else is worse than a failure — a truncated frame desynchronises the stream, and
    // silence leaves the call to time out.
    //
    // Driven through `stdio::serve` rather than `handle_line` on purpose: the unit tests
    // pin the ladder, this pins that the frame the client actually reads off the wire is
    // the bounded one.
    let payload = "x".repeat(8192);
    let session = bounded_session(
        4096,
        &format!("{}\n", call_line("tokfold_compress", &payload)),
    );

    assert_eq!(session.len(), 1, "exactly one line comes back");
    let line = &session[0];
    assert!(
        line.len() <= 4096,
        "the refusal must itself fit the frame: {} bytes",
        line.len()
    );
    assert!(
        !line.contains(&payload),
        "an error that echoed the payload would be the same bug again"
    );

    let reply = json::parse(line).expect("the refusal is a JSON message");
    assert_eq!(
        id_of(&reply),
        Some(1),
        "the client's own id, or the call hangs"
    );
    assert!(reply.get("result").is_none(), "no partial result: {reply}");
    assert_eq!(
        reply
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(json::Value::as_i64),
        Some(-32602),
        "the arguments are what the client can make smaller"
    );
}

#[test]
fn a_reply_that_fits_is_delivered_untouched_by_the_frame_limit() {
    // The guard on
    // `a_reply_that_would_not_fit_the_frame_is_refused_by_id_rather_than_truncated`: a bound
    // that quietly rewrote ordinary replies would pass every assertion there and still be a
    // serious defect. A limit set exactly at
    // the length of the real answer must deliver that answer byte for byte — the same
    // bytes an unbounded server would have written.
    let line = call_line("tokfold_compress", r#"{"rows":[{"a":1},{"a":2},{"a":3}]}"#);
    let unrestricted = session(&format!("{line}\n"));
    assert_eq!(unrestricted.len(), 1);
    let expected = unrestricted[0].to_string();

    let exact = bounded_session(expected.len(), &format!("{line}\n"));
    assert_eq!(exact.len(), 1, "the answer still comes back");
    assert_eq!(
        exact[0], expected,
        "a reply at exactly the limit is the unmodified reply"
    );

    // One byte less is the first size that cannot be delivered, which is what makes the
    // comparison above a boundary rather than a coincidence.
    let short = bounded_session(expected.len() - 1, &format!("{line}\n"));
    assert!(
        json::parse(&short[0]).unwrap().get("error").is_some(),
        "one byte under the exact fit must refuse: {}",
        short[0]
    );
}

#[test]
fn an_original_that_fits_the_limit_once_and_not_twice_comes_back_once() {
    // A compress reply carries the rendering twice and the archive once; a decompress
    // reply carries the original twice when it can. An indented table renders far shorter
    // than it is written, so there is a limit that admits the first reply and not two
    // copies of the original. The `MAX_MESSAGE_BYTES` docs give the fixture that does it
    // at the default limit; this one has the same shape and a lowered limit.
    let rows = (0..200)
        .map(|id| {
            format!(
                "    {{\n      \"id\": {id},\n      \"state\": \"open\",\n      \"title\": \"ticket\"\n    }}"
            )
        })
        .collect::<Vec<_>>()
        .join(",\n");
    let original = format!("{{\n  \"issues\": [\n{rows}\n  ]\n}}");

    let compress = format!("{}\n", call_line("tokfold_compress", &original));
    let compressed = bounded_session(MAX_MESSAGE_BYTES, &compress).remove(0);
    let limit = compressed.len();
    let compressed = json::parse(&compressed).unwrap();
    let archive = result_of(&compressed, "structuredContent.archive")
        .and_then(json::Value::as_str)
        .expect("a compressed table carries its archive");
    let call = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tokfold_decompress","arguments":{"archive":"ARCHIVE"}}}"#
        .replace("ARCHIVE", archive);
    let decompress = format!("{call}\n");

    let text_of = |reply: &str| {
        let reply = json::parse(reply).unwrap();
        assert_eq!(
            result_of(&reply, "structuredContent.text").and_then(json::Value::as_str),
            Some(original.as_str()),
            "the original comes back whole"
        );
        assert_eq!(
            result_of(&reply, "isError"),
            Some(&json::Value::Bool(false))
        );
        let content = result_of(&reply, "content").and_then(json::Value::as_array);
        content.unwrap()[0]
            .get("text")
            .and_then(json::Value::as_str)
            .unwrap()
            .to_owned()
    };

    // Two copies down to the exact width of the reply that carries them.
    let twice = bounded_session(MAX_MESSAGE_BYTES, &decompress).remove(0);
    assert_eq!(text_of(&twice), original);
    assert!(
        limit < twice.len(),
        "the compress reply is the narrower one"
    );
    assert_eq!(bounded_session(twice.len(), &decompress)[0], twice);

    // One copy from a byte below that, the limit that admits the compress reply included.
    let once = bounded_session(twice.len() - 1, &decompress).remove(0);
    assert_eq!(
        text_of(&once),
        "The original text is in `structuredContent.text` only: with a second copy here \
         the reply would be over the message limit."
    );
    assert_eq!(bounded_session(limit, &decompress)[0], once);
    assert_eq!(bounded_session(once.len(), &decompress)[0], once);

    // A batch measures a member against the whole limit, not against the room it has
    // left: the second answer would fit there with one copy, and is refused.
    let batch = format!("[{call},{}]\n", call.replace(r#""id":2"#, r#""id":3"#));
    let answers = bounded_session(twice.len() + once.len() + 100, &batch).remove(0);
    let answers = json::parse(&answers).unwrap();
    let answers = answers.as_array().unwrap();
    assert_eq!(text_of(&answers[0].to_string()), original);
    assert_eq!(id_of(&answers[1]), Some(3));
    assert_eq!(error_code_of(&answers[1]), Some(-32602));
}

#[test]
fn an_original_that_does_not_fit_the_limit_even_once_is_refused() {
    // Quotes take two bytes each in a reply and one in the archive, which base64 widens by
    // a third: the call is narrower than an answer with a single copy.
    let original = format!("[{}]", vec![r#""""#; 2_000].join(","));
    let compress = format!("{}\n", call_line("tokfold_compress", &original));
    let compressed = json::parse(&bounded_session(MAX_MESSAGE_BYTES, &compress)[0]).unwrap();
    let archive = result_of(&compressed, "structuredContent.archive")
        .and_then(json::Value::as_str)
        .expect("accepted input carries an archive");
    let decompress = format!(
        "{}\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tokfold_decompress","arguments":{"archive":"ARCHIVE"}}}"#
            .replace("ARCHIVE", archive)
    );
    let twice = bounded_session(MAX_MESSAGE_BYTES, &decompress).remove(0);
    let once = bounded_session(twice.len() - 1, &decompress).remove(0);
    assert!(
        decompress.len() < once.len(),
        "the call itself must be readable, or the refusal below is about the request"
    );
    assert_eq!(bounded_session(once.len(), &decompress)[0], once);

    let refused = json::parse(&bounded_session(once.len() - 1, &decompress)[0]).unwrap();
    assert_eq!(id_of(&refused), Some(2), "{refused}");
    assert_eq!(error_code_of(&refused), Some(-32602), "{refused}");
}

/// The `error.code` of a reply, if it is a refusal.
fn error_code_of(reply: &json::Value) -> Option<i64> {
    reply.get("error")?.get("code")?.as_i64()
}

#[test]
fn an_unsupported_revision_is_refused_with_the_versions_that_exist() {
    let replies = session(concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2099-01-01","io.modelcontextprotocol/clientCapabilities":{}}}}"#,
        "\n",
    ));

    let error = replies[0]
        .get("error")
        .expect("an unknown revision is refused");
    assert_eq!(
        error.get("code").and_then(json::Value::as_i64),
        Some(-32022),
        "the spec reserves -32022 for this"
    );
    // A bare refusal leaves the client guessing; the data payload is what lets it
    // pick a revision and retry.
    assert_eq!(
        error
            .get("data")
            .and_then(|data| data.get("requested"))
            .and_then(json::Value::as_str),
        Some("2099-01-01")
    );
    assert!(
        error
            .get("data")
            .and_then(|data| data.get("supported"))
            .and_then(json::Value::as_array)
            .is_some_and(|supported| !supported.is_empty()),
        "the refusal names what the server does speak"
    );
}

#[test]
fn a_node_dense_line_is_refused_although_it_fits_the_frame() {
    // The byte cap and the node budget are two different bounds, and this line proves
    // it: 8,388,654 bytes, a quarter of `MAX_MESSAGE_BYTES`, and still refused — because
    // `[0,0,0,…]` spends two input bytes per value and would have expanded into
    // 134 MiB of tree. Uncapped, the same shape at the frame limit reaches half a
    // gigabyte at rest and about 1.5 GiB across the last `Vec` doubling, and an
    // allocation failure aborts the process rather than unwinding into the bulkhead.
    //
    // The line is the shape the `MAX_NODES` doc names, a well-formed `ping` whose
    // `_meta` holds the array, and not a bare one: a bare array carries no id, so it
    // cannot show that the refusal below costs the caller an id it did send. The
    // envelope is 6 values — the outer object, `"2.0"`, `"ping"`, the id, the `_meta`
    // object and the array — so the budget trips one zero past `MAX_NODES - 6`.
    const ENVELOPE: &str = r#"{"jsonrpc":"2.0","method":"ping","id":1,"_meta":{"x":["#;
    let count = json::MAX_NODES - 6 + 1;
    let mut dense = String::with_capacity(count * 2 + 64);
    dense.push_str(ENVELOPE);
    for index in 0..count {
        if index > 0 {
            dense.push(',');
        }
        dense.push('0');
    }
    dense.push_str("]}}");
    assert_eq!(dense.len(), 8_388_654);
    assert!(
        dense.len() < tokfold_mcp::MAX_MESSAGE_BYTES,
        "fits the frame"
    );

    let mut input = dense;
    input.push('\n');
    // A well-formed call after it: a refusal must not cost the client its session.
    input.push_str(r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#);
    input.push('\n');

    let replies = session(&input);
    assert_eq!(replies.len(), 2);

    let error = replies[0].get("error").expect("the dense line is refused");
    assert_eq!(
        error.get("code").and_then(json::Value::as_i64),
        Some(-32700),
        "a line the parser refuses is a parse error, whatever made it refuse"
    );
    // The id member is absent although the line spelled `"id":1`, exactly as for any
    // other unparseable line: the parse failed, so there is no tree to read one out of,
    // and guessing would address an answer to a call the client may not have made. One
    // rule for every parse failure, not a second one invented for this bound — the cost
    // is that this caller cannot tie the refusal to the call it is blocked on.
    assert_eq!(replies[0].get("id"), None);
    assert_eq!(id_of(&replies[0]), None);

    // The offset in the line an operator logs. The budget is spent entering the array's
    // last element, which begins after the envelope and two bytes for each of the
    // `MAX_NODES - 6` elements before it. Derived from the same two quantities the line
    // itself is built from, so it cannot drift away from the budget.
    let expected = format!(
        "invalid JSON at byte {}: too many values in one message",
        ENVELOPE.len() + 2 * (json::MAX_NODES - 6)
    );
    assert_eq!(
        error.get("message").and_then(json::Value::as_str),
        Some(expected.as_str()),
        "the refusal names the value that spent the last of the budget"
    );

    assert_eq!(
        id_of(&replies[1]),
        Some(7),
        "the session survives the refusal"
    );
}
