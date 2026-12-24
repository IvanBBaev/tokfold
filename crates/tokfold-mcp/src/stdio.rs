//! The stdio transport: read a line, hand it to [`Server`], write the answer.
//!
//! This module is deliberately the only place in the crate that touches I/O, and it
//! holds no protocol knowledge at all. Everything it enforces is a transport rule:
//!
//! * Exactly one JSON-RPC message per line, and a message never contains a newline.
//! * One size limit in both directions: [`MAX_LINE_BYTES`] is what a message may be to
//!   be read *and* what an answer may be to be written, so this server never emits a
//!   frame it would refuse as input. The terminator is not counted on either side — a
//!   line on the wire is one byte more than its message, two under CRLF — and the read
//!   side once counted it, which refused a message of exactly the limit as exceeding
//!   it. Enforcing the write side is [`Server::handle_line`]'s job, not this module's —
//!   see [`MAX_LINE_BYTES`].
//! * **Nothing reaches stdout that is not an MCP message.** A stray `println!` in a
//!   stdio server corrupts the stream and the client sees a protocol fault rather
//!   than the log line someone meant to leave. Diagnostics go to stderr.
//! * The loop ends promptly when stdin reaches EOF, which is how a client shuts a
//!   stdio server down.
//! * Every answer is flushed before the next line is read — a client is blocked
//!   waiting for it, so a buffered reply is a hang. The mirror of that rule is a
//!   precondition on the client: since the loop is not reading while it writes, the
//!   client has to drain stdout as it writes stdin. See [`serve`].

use std::io::{self, BufRead, ErrorKind, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::jsonrpc::{ErrorObject, Id, Response, read_id, render_bounded};
use crate::protocol::error_code;
use crate::server::Server;

/// Largest line accepted, in bytes.
///
/// This is [`crate::MAX_MESSAGE_BYTES`] under the name the transport uses, not a second
/// number that happens to agree with it. The read limit and the emit limit have to be
/// the same value — a server whose output can exceed its own input limit cannot talk to
/// a peer of its own kind — and the surest way to keep two numbers equal is to have one.
/// [`crate::MAX_MESSAGE_BYTES`] carries the reasoning for the size.
///
/// # Both directions, enforced elsewhere
///
/// A reply can be several times the call it answers — a large `tokfold_compress` call
/// tends to 3.33x — so the write side needs enforcing and not merely documenting. (Not
/// every reply is bigger: a client that escapes its payload as `\uXXXX` is answered in
/// raw UTF-8, and [`crate::MAX_MESSAGE_BYTES`] records ratios down to 0.27x.) That happens in [`Server::handle_line`] rather than here:
/// the crate is sans-io, and a bound that lived in this module would protect only the
/// embedders that happen to use this module. What is left for the transport is to refuse
/// an oversized *message*, below. The name says "line" because a message arrives as one;
/// the newline that ends it is framing and is not charged against this number, on
/// either side.
///
/// # Bytes are only half the bound
///
/// This limit is about the size of the frame and nothing else. What a line *expands
/// into* once parsed is bounded separately, by [`crate::json::MAX_NODES`] — a line
/// comfortably inside this cap can still describe millions of values, and a `Value` is
/// an order of magnitude larger than the text that produced it. That matters here in
/// particular: an allocation failure aborts rather than unwinds, so it would walk
/// straight past the `catch_unwind` bulkhead this module puts around every line.
pub const MAX_LINE_BYTES: usize = crate::MAX_MESSAGE_BYTES;

/// Serves one client to EOF over the given streams.
///
/// # Frames are bounded in both directions
///
/// A message longer than [`MAX_LINE_BYTES`] is refused and skipped, and an answer that
/// would be longer is refused by [`Server::handle_line`] before it reaches this loop, so
/// nothing written here is a frame this same loop would reject on the way in. Both
/// comparisons are inclusive and both leave the newline out, which is what makes the
/// second sentence true to the byte: `tests` below pin a message of exactly the limit
/// as read and one byte more as refused. The one
/// way to break that is to hand in a server built with
/// [`Server::with_max_message_bytes`] set above [`MAX_LINE_BYTES`], which is a deliberate
/// act by the embedder and documented there.
///
/// # The client must read while it writes
///
/// This is one thread running a strict read → handle → write → flush loop: it never
/// reads the next line while it is writing the answer to the previous one. **A client
/// must therefore drain stdout concurrently with writing stdin.** Every mainstream MCP
/// client SDK already does — a stdio transport reads the server's output on its own
/// task — so this is a precondition of the transport rather than a live fault.
///
/// A client that instead writes a burst of requests and only then starts reading will
/// deadlock, and it takes no giant payload to get there: once the accumulated replies
/// fill the stdout pipe the server blocks in `write_all` and stops draining stdin, and
/// the client then blocks in its own write once the stdin pipe and this loop's 8 KiB
/// read buffer are full as well. Neither side moves until the client reads or closes
/// stdout. If it reads, the loop goes on where it stopped and every answer arrives in
/// order; if it closes, the session ends with `Ok`. The threshold is therefore
/// what those buffers hold together — the replies in one pipe plus the requests in the
/// other and in the reader — not one large message. Measured on macOS against
/// [`serve_stdio`] in a spawned process, with an unbuffered writer sending
/// `{"jsonrpc":"2.0","id":1,"method":"ping"}` (41 bytes framed, answered with 144):
/// 2,195 pipelined calls completed and 2,200 deadlocked, three runs each. A different
/// request or reply size, or a different platform's pipe capacity, moves the number.
///
/// Reading and writing concurrently here would mean a second thread or an async
/// runtime in a crate that is deliberately sans-io and dependency-free, so the loop is
/// left as it is and the precondition is stated instead.
///
/// # Errors
///
/// Returns an [`io::Error`] if reading stdin fails, and if writing a reply fails for
/// any reason other than the client having gone away. That one exception is narrow
/// and deliberate: a peer that closes the pipe while the server is answering is
/// shutting down, which is a normal end to a session and ends the loop with `Ok`.
/// Every other write failure — a full disk, an I/O fault on the redirect target — is
/// returned, because it means a reply was lost and the caller has to know.
pub fn serve<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    server: &mut Server,
) -> io::Result<()> {
    let mut buffer = Vec::new();
    loop {
        match read_line(&mut reader, &mut buffer)? {
            Line::Eof => return Ok(()),
            // Written as nested `if`s rather than a let-chain: chains are stable only
            // from 1.88 and this workspace floors at 1.85.
            Line::Text(line) => {
                if let Some(reply) = handle(server, &line) {
                    if !write_line(&mut writer, &reply)? {
                        return Ok(());
                    }
                }
            }
            Line::NotUtf8 => {
                let error = ErrorObject::new(error_code::PARSE_ERROR, "message is not valid UTF-8");
                if !write_error(&mut writer, error)? {
                    return Ok(());
                }
            }
            Line::TooLong => {
                // `INVALID_REQUEST` is an approximation, and not a good one: its own
                // definition is "valid JSON but not a valid JSON-RPC request object",
                // and an oversize line is never parsed, so it was never a request
                // object that turned out to be invalid. The near neighbour is
                // inconsistent with it too — the parser's node budget also abandons a
                // message part-way, and that surfaces as `PARSE_ERROR`. JSON-RPC has
                // no code for "too large", the `-32000` range is closed to this server, and
                // a private code outside it would mean nothing to a client. This one is
                // kept because `0.0.1` clients already see it, and the message names the
                // real limit, so a client is not left reading the code alone.
                let error = ErrorObject::new(
                    error_code::INVALID_REQUEST,
                    format!("message exceeds the {MAX_LINE_BYTES} byte limit"),
                );
                if !write_error(&mut writer, error)? {
                    return Ok(());
                }
            }
        }
    }
}

/// Serves a client on the process's own stdin and stdout.
///
/// On Unix both streams are duplicates of descriptors 0 and 1 rather than the standard
/// handles. `io::stdin()` and `io::stdout()` treat `EBADF` as end of input and as a
/// successful write, which is how they tolerate a closed descriptor, and it made an
/// unusable stream look like a normal session: a stdin open but not readable ended the
/// session at once with `Ok`, and a stdout open but not writable dropped every reply
/// and still ended with `Ok`. Through the duplicates both are the `io::Error` the
/// kernel returns. Elsewhere the standard handles are used.
///
/// # Errors
///
/// Whatever [`serve`] returns: a read failure on stdin, or a write failure on stdout
/// that is not the client going away. On Unix, also a failure to duplicate either
/// descriptor.
pub fn serve_stdio(server: &mut Server) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::fs::File;
        use std::io::{BufReader, BufWriter};
        use std::os::fd::AsFd as _;
        let input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
        let output = File::from(io::stdout().as_fd().try_clone_to_owned()?);
        // Buffered so each reply leaves in one write; `write_line` flushes per line.
        serve(BufReader::new(input), BufWriter::new(output), server)
    }
    #[cfg(not(unix))]
    {
        let stdin = io::stdin();
        let stdout = io::stdout();
        serve(stdin.lock(), stdout.lock(), server)
    }
}

/// Runs one request through the server, containing a panic rather than dying.
///
/// A panic in one request must not take the process down with it: the client would
/// see a closed pipe and lose every in-flight call, including ones that had nothing
/// to do with the bad input. The workspace deliberately leaves unwinding enabled so
/// this bulkhead can exist. `AssertUnwindSafe` is sound here because [`Server`]'s only
/// state is a handshake flag and the negotiated revision, with no interior mutability,
/// and both are written after every fallible step — a panic cannot leave the pair
/// half-applied.
///
/// The rescue frame goes through [`render_bounded`] like every other answer. Its message
/// is a fixed string, but the id it echoes came off the client's line and can be nearly
/// as large as the line itself, so "an error is obviously small" is not true here.
fn handle(server: &mut Server, line: &str) -> Option<String> {
    catch_unwind(AssertUnwindSafe(|| server.handle_line(line))).unwrap_or_else(|_| {
        Some(render_bounded(
            Response::error(
                recover_id(line),
                ErrorObject::new(error_code::INTERNAL_ERROR, "internal server error"),
            ),
            server.max_message_bytes(),
        ))
    })
}

/// Best-effort recovery of a request id from a line whose handling panicked.
///
/// An error carrying no id is unmatched: it gives the client no way to tie the failure
/// to the call it is blocked on, so a single panic becomes a hang rather than a failed
/// request. Re-parsing costs nothing on a path that is already exceptional.
///
/// Which shapes may be echoed is [`read_id`]'s rule, not a second copy of it — a rule
/// stated twice is a rule that can drift. What this adds is the parse and its own
/// `catch_unwind`, because parsing is one of the things that could have panicked in
/// the first place.
fn recover_id(line: &str) -> Option<Id> {
    catch_unwind(|| read_id(&crate::json::parse(line).ok()?)).unwrap_or(None)
}

/// One line of input, or the reason there is none.
enum Line {
    /// A complete line, with its terminator stripped.
    Text(String),
    /// The stream ended.
    Eof,
    /// The line was not valid UTF-8.
    NotUtf8,
    /// The message exceeded [`MAX_LINE_BYTES`] and was discarded.
    TooLong,
}

/// Reads one newline-terminated line whose message is bounded by [`MAX_LINE_BYTES`].
///
/// The bound is on the message, not the line: the terminator and a CR before it are
/// framing, stripped here, and not charged. That is the same comparison
/// [`crate::jsonrpc::render_bounded`] makes on the way out — inclusive, newline
/// excluded — and the two have to agree or a message of exactly the limit is legal in
/// one direction and refused in the other. It once was: the read cap charged the
/// newline, so the largest message this accepted was one byte under what the same
/// server would emit.
fn read_line<R: BufRead>(reader: &mut R, buffer: &mut Vec<u8>) -> io::Result<Line> {
    buffer.clear();
    // Reading through `take` is what makes the bound real: `read_until` on its own
    // would allocate as far as the client cares to write before anyone could object.
    // The cap leaves room for the framing — a CR and the LF — so a message of exactly
    // the limit is read whole under either line ending; anything past it is judged on
    // the stripped length below.
    let framing = 2;
    let limit = u64::try_from(MAX_LINE_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(framing);
    let read = Read::by_ref(reader).take(limit).read_until(b'\n', buffer)?;
    if read == 0 {
        return Ok(Line::Eof);
    }

    let terminated = buffer.last() == Some(&b'\n');
    let mut bytes = std::mem::take(buffer);
    if terminated {
        bytes.pop();
        // A client on Windows line endings sends CRLF; the CR is framing, not content.
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    }

    if bytes.len() > MAX_LINE_BYTES {
        // A terminated line was consumed whole, terminator included. An unterminated one
        // either hit the cap or is a final line one or two bytes over the limit (the cap
        // leaves room for framing an unterminated line does not have); whatever is left
        // of it has to be thrown away so the next read starts on a message boundary, and
        // at the end of the stream that is nothing.
        if !terminated {
            skip_to_newline(reader)?;
        }
        return Ok(Line::TooLong);
    }
    Ok(String::from_utf8(bytes).map_or(Line::NotUtf8, Line::Text))
}

/// Discards input up to and including the next newline, in bounded steps.
fn skip_to_newline<R: BufRead>(reader: &mut R) -> io::Result<()> {
    loop {
        let (found, consumed) = {
            let available = match reader.fill_buf() {
                Ok(available) => available,
                // `read_until` retries this on the ordinary path, so it is no more the
                // end of a session here.
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            if available.is_empty() {
                return Ok(());
            }
            available
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or((false, available.len()), |index| {
                    (true, index.saturating_add(1))
                })
        };
        reader.consume(consumed);
        if found {
            return Ok(());
        }
    }
}

/// Writes one framed message. Returns `false` once the client has stopped listening.
fn write_line<W: Write>(writer: &mut W, line: &str) -> io::Result<bool> {
    debug_assert!(
        !line.contains('\n'),
        "a framed message must not contain a newline"
    );
    match writer.write_all(line.as_bytes()).and_then(|()| {
        writer.write_all(b"\n")?;
        writer.flush()
    }) {
        Ok(()) => Ok(true),
        // A closed pipe means the client is gone. That ends the session; it is not a
        // failure worth reporting up, and writing a diagnostic about it would be noise
        // during a normal shutdown.
        Err(error) if is_disconnect(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Writes a transport-level error, which by construction has no id to echo.
///
/// Both callers failed before the line was ever a message — it was not UTF-8, or it
/// was discarded for exceeding the cap — so here there is genuinely nothing to recover
/// an id from, and omitting one is the honest answer.
///
/// It is not the only place that omits one, and reading it as the only place would
/// hide a defect rather than expose it. Since `"id": null` was dropped from error
/// responses, a parse failure, an empty batch, and a panic on a line whose id cannot be
/// re-read all answer without an id too. What separates honest from broken is not which
/// function wrote the frame: it is whether the id was there to be read.
fn write_error<W: Write>(writer: &mut W, error: ErrorObject) -> io::Result<bool> {
    let line = Response::error(None, error).into_value().to_string();
    write_line(writer, &line)
}

fn is_disconnect(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof
    )
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use std::collections::VecDeque;
    use std::io::{self, Cursor, Write};
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread;

    use super::{Line, MAX_LINE_BYTES, read_line, recover_id, serve};
    use crate::jsonrpc::Id;
    use crate::server::Server;

    /// Drives a whole session and returns everything written to stdout.
    fn session(input: &str) -> String {
        let mut output = Vec::new();
        let mut server = Server::new();
        serve(
            Cursor::new(input.as_bytes().to_vec()),
            &mut output,
            &mut server,
        )
        .unwrap();
        String::from_utf8(output).unwrap()
    }

    fn lines(output: &str) -> Vec<&str> {
        output.lines().collect()
    }

    /// Fails the read numbered `at` with `kind`, once.
    struct FailsOnce {
        inner: Cursor<Vec<u8>>,
        kind: io::ErrorKind,
        reads: usize,
        at: usize,
    }

    impl io::Read for FailsOnce {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.reads += 1;
            if self.reads == self.at {
                return Err(self.kind.into());
            }
            self.inner.read(buffer)
        }
    }

    /// Serves an oversized line and a `ping`, failing one read inside the skip.
    fn session_failing_in_the_skip(kind: io::ErrorKind) -> (io::Result<()>, String) {
        const CHUNK: usize = 1 << 20;
        let mut input = vec![b'a'; MAX_LINE_BYTES + 3 * CHUNK];
        input.extend_from_slice(b"\n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n");
        let reader = FailsOnce {
            inner: Cursor::new(input),
            kind,
            reads: 0,
            // Past the limit, so the read belongs to the skip.
            at: MAX_LINE_BYTES / CHUNK + 2,
        };
        let mut output = Vec::new();
        let served = serve(
            io::BufReader::with_capacity(CHUNK, reader),
            &mut output,
            &mut Server::new(),
        );
        (served, String::from_utf8(output).unwrap())
    }

    #[test]
    fn an_interrupted_read_inside_an_oversized_line_does_not_end_the_session() {
        let (served, output) = session_failing_in_the_skip(io::ErrorKind::Interrupted);
        served.unwrap();
        assert_eq!(lines(&output).len(), 2, "{output}");
        assert!(output.contains(r#""id":1"#), "{output}");
    }

    #[test]
    fn any_other_read_error_inside_an_oversized_line_ends_the_session() {
        let (served, output) = session_failing_in_the_skip(io::ErrorKind::ConnectionReset);
        assert_eq!(served.unwrap_err().kind(), io::ErrorKind::ConnectionReset);
        assert_eq!(output, "");
    }

    #[test]
    fn an_empty_stream_produces_no_output() {
        assert_eq!(session(""), "");
    }

    #[test]
    fn the_loop_ends_at_eof_without_a_terminating_newline() {
        // A client that exits without flushing a final newline must not hang the
        // server, and its last message must still be answered.
        let output = session(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#);
        assert_eq!(lines(&output).len(), 1);
        assert!(
            output.contains(r#""id":1"#),
            "the last message went unanswered"
        );
        assert!(output.ends_with('\n'), "the reply must still be framed");
    }

    #[test]
    fn one_reply_is_written_per_request() {
        let output = session(concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"server/discover"}"#,
            "\n",
        ));
        assert_eq!(lines(&output).len(), 3);
        assert!(output.ends_with('\n'), "the last message must be framed");
    }

    #[test]
    fn notifications_and_blank_lines_produce_nothing() {
        let output = session(concat!(
            "\n",
            "   \n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
        ));
        assert_eq!(output, "");
    }

    #[test]
    fn every_written_line_is_one_complete_json_message() {
        let output = session(concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tokfold_compress","arguments":{"text":"{\"a\":\"line\\nbreak\"}"}}}"#,
            "\n",
        ));
        // One request, one reply: without the count, an output with no lines at all
        // passes the loop below.
        assert_eq!(lines(&output).len(), 1, "{output}");
        for line in lines(&output) {
            // A rendering containing a newline would break framing if it were not
            // escaped on the way out; this is the regression that would cause it.
            assert!(crate::json::parse(line).is_ok(), "not one message: {line}");
        }
    }

    #[test]
    fn crlf_line_endings_produce_the_same_bytes_as_lf() {
        // Two independent mechanisms accept a `\r`: the reader trims it, and the
        // parser treats it as whitespace. So this cannot isolate either one — what it
        // does pin is the property that matters, that a client on CRLF gets an answer
        // byte-identical to a client on LF rather than a subtly different one.
        let crlf = session("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\r\n");
        let lf = session("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n");
        assert_eq!(crlf, lf);
        assert_eq!(lines(&crlf).len(), 1);
        assert!(crate::json::parse(lines(&crlf)[0]).is_ok());
    }

    #[test]
    fn malformed_input_is_answered_and_the_session_continues() {
        let output = session(concat!(
            "{not json\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
            "\n",
        ));
        let written = lines(&output);
        assert_eq!(written.len(), 2, "a bad line must not end the session");
        assert!(written[0].contains("-32700"));
        assert!(written[1].contains(r#""id":2"#));
    }

    #[test]
    fn invalid_utf8_is_answered_and_the_session_continues() {
        let mut input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\xFF\"}\n".to_vec();
        input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n");
        let mut output = Vec::new();
        let mut server = Server::new();
        serve(Cursor::new(input), &mut output, &mut server).unwrap();
        let text = String::from_utf8(output).unwrap();
        let written = lines(&text);
        assert_eq!(written.len(), 2);
        assert!(written[0].contains("-32700"));
        assert!(written[1].contains(r#""id":2"#));
    }

    #[test]
    fn an_oversized_line_is_rejected_and_the_stream_resynchronizes() {
        // The whole point of the cap is that the next message still parses: a server
        // that gave up here would be trivially wedged by one bad write.
        let mut input = String::with_capacity(MAX_LINE_BYTES + 128);
        input.push('"');
        input.push_str(&"a".repeat(MAX_LINE_BYTES + 16));
        input.push_str("\"\n");
        input.push_str(r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#);
        input.push('\n');

        let output = session(&input);
        let written = lines(&output);
        assert_eq!(written.len(), 2);
        assert!(written[0].contains("-32600"));
        assert!(
            written[1].contains(r#""id":2"#),
            "the stream did not resynchronize"
        );
    }

    #[test]
    fn the_read_bound_is_the_message_and_the_newline_is_not_charged_against_it() {
        // Both directions claim one number. The write side is inclusive and appends its
        // newline afterwards, so this side has to be inclusive on the stripped message or
        // a reply of exactly the limit is a frame the same server refuses as input — and
        // it was: the cap used to charge the terminator, so the largest message that
        // could be read was one byte under the largest that could be written, while the
        // refusal named the larger number as the one exceeded.
        fn read(line: &[u8]) -> Option<usize> {
            let mut reader = Cursor::new(line.to_vec());
            let mut buffer = Vec::new();
            match read_line(&mut reader, &mut buffer).unwrap() {
                Line::Text(text) => Some(text.len()),
                Line::TooLong => None,
                Line::Eof | Line::NotUtf8 => panic!("neither outcome is under test"),
            }
        }
        fn message(len: usize, ending: &str) -> Vec<u8> {
            let mut line = vec![b'a'; len];
            line.extend_from_slice(ending.as_bytes());
            line
        }

        for ending in ["\n", "\r\n"] {
            assert_eq!(
                read(&message(MAX_LINE_BYTES, ending)),
                Some(MAX_LINE_BYTES),
                "a message of exactly the limit is legal, ending {ending:?}"
            );
            assert_eq!(
                read(&message(MAX_LINE_BYTES + 1, ending)),
                None,
                "one byte over is refused, ending {ending:?}"
            );
        }
        // An unterminated final message is judged by the same rule.
        assert_eq!(read(&message(MAX_LINE_BYTES, "")), Some(MAX_LINE_BYTES));
        assert_eq!(read(&message(MAX_LINE_BYTES + 1, "")), None);

        // The refusal names the number that was exceeded, and it is this number: the
        // assertions above are what make the text true rather than off by one.
        let mut input = message(MAX_LINE_BYTES + 1, "\n");
        input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n");
        let mut output = Vec::new();
        let mut server = Server::new();
        serve(Cursor::new(input), &mut output, &mut server).unwrap();
        let output = String::from_utf8(output).unwrap();
        let written = lines(&output);
        assert_eq!(written.len(), 2);
        assert!(
            written[0].contains(&format!("message exceeds the {MAX_LINE_BYTES} byte limit")),
            "{}",
            written[0]
        );
        assert!(
            written[1].contains(r#""id":2"#),
            "the stream did not resynchronize"
        );
    }

    /// A writer that always fails with the given kind, counting the attempts.
    struct FailingWriter {
        kind: io::ErrorKind,
        attempts: usize,
    }

    impl FailingWriter {
        const fn new(kind: io::ErrorKind) -> Self {
            Self { kind, attempts: 0 }
        }
    }

    impl Write for FailingWriter {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            self.attempts += 1;
            Err(io::Error::from(self.kind))
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::from(self.kind))
        }
    }

    /// Two answerable requests, so a loop that failed to stop would write twice.
    const TWO_REQUESTS: &str = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
        "\n",
    );

    #[test]
    fn a_client_that_disconnects_ends_the_session_cleanly() {
        // A client closing the pipe mid-answer is a normal shutdown, not a fault —
        // and the session must actually END. The attempt count is the load-bearing
        // assertion: returning `Ok` while continuing to write into a dead pipe would
        // satisfy a bare `is_ok()` check and still be wrong.
        let mut pipe = FailingWriter::new(io::ErrorKind::BrokenPipe);
        let mut server = Server::new();
        let result = serve(
            Cursor::new(TWO_REQUESTS.as_bytes().to_vec()),
            &mut pipe,
            &mut server,
        );
        assert!(result.is_ok(), "a broken pipe must not surface as an error");
        assert_eq!(
            pipe.attempts, 1,
            "the loop kept writing after the disconnect"
        );
    }

    #[derive(Default)]
    struct PipeState {
        bytes: VecDeque<u8>,
        /// A writer found the pipe full and waits for a reader.
        blocked: bool,
        /// Either end is gone.
        closed: bool,
    }

    type Pipe = Arc<(Mutex<PipeState>, Condvar)>;

    /// One end of an in-memory pipe that holds `CAPACITY` bytes. Unlike a pipe of the
    /// system, it can say that its writer is blocked, so a test need not guess by time.
    struct PipeEnd(Pipe);

    /// Waits until the writer is blocked or an end is gone; `true` if it is blocked.
    fn writer_blocks(pipe: &Pipe) -> bool {
        let (state, changed) = &**pipe;
        let state = changed
            .wait_while(state.lock().unwrap(), |s| !s.blocked && !s.closed)
            .unwrap();
        state.blocked
    }

    impl PipeEnd {
        const CAPACITY: usize = 512;

        fn pair() -> (Self, Self) {
            let shared = Arc::default();
            (Self(Arc::clone(&shared)), Self(shared))
        }
    }

    impl io::Read for PipeEnd {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let (state, changed) = &*self.0;
            let mut state = changed
                .wait_while(state.lock().unwrap(), |s| s.bytes.is_empty() && !s.closed)
                .unwrap();
            let read = state.bytes.read(buffer)?;
            drop(state);
            changed.notify_all();
            Ok(read)
        }
    }

    impl Write for PipeEnd {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let (state, changed) = &*self.0;
            let mut state = state.lock().unwrap();
            while state.bytes.len() == Self::CAPACITY && !state.closed {
                state.blocked = true;
                changed.notify_all();
                state = changed.wait(state).unwrap();
            }
            state.blocked = false;
            if state.closed {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let written = bytes.len().min(Self::CAPACITY - state.bytes.len());
            state.bytes.extend(&bytes[..written]);
            drop(state);
            changed.notify_all();
            Ok(written)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for PipeEnd {
        fn drop(&mut self) {
            let (state, changed) = &*self.0;
            if let Ok(mut state) = state.lock() {
                state.closed = true;
            }
            changed.notify_all();
        }
    }

    #[test]
    fn a_client_that_reads_late_gets_every_answer_in_order() {
        // The client writes and does not read, so both pipes fill and both sides wait.
        // Nothing is read before that point, so the answers checked below are the ones a
        // session delivers after it was stuck.
        const CALLS: usize = 200;
        let (stdin, mut client_writes) = PipeEnd::pair();
        let requests = Arc::clone(&stdin.0);
        let (client_reads, stdout) = PipeEnd::pair();
        let server = thread::spawn(move || {
            serve(
                io::BufReader::with_capacity(64, stdin),
                io::BufWriter::new(stdout),
                &mut Server::new(),
            )
        });
        let client = thread::spawn(move || {
            for id in 0..CALLS {
                writeln!(
                    client_writes,
                    r#"{{"jsonrpc":"2.0","id":{id},"method":"ping"}}"#
                )?;
            }
            // Returning drops `client_writes`: the client closes stdin.
            io::Result::Ok(())
        });

        assert!(writer_blocks(&client_reads.0), "the server never blocked");
        assert!(writer_blocks(&requests), "the client never blocked");

        let output = io::read_to_string(client_reads).unwrap();
        client.join().unwrap().unwrap();
        server.join().unwrap().unwrap();
        let answers = lines(&output);
        assert_eq!(answers.len(), CALLS);
        for (id, answer) in answers.iter().enumerate() {
            assert!(answer.contains(&format!(r#""id":{id},"#)), "{id}: {answer}");
        }
    }

    #[test]
    fn a_write_failure_that_is_not_a_disconnect_is_reported() {
        // The mirror of the case above, and the reason the disconnect check has to be
        // narrow: a full disk or a revoked handle is a real fault, and swallowing it
        // would make the server exit 0 having answered nothing.
        let mut pipe = FailingWriter::new(io::ErrorKind::PermissionDenied);
        let mut server = Server::new();
        let error = serve(
            Cursor::new(TWO_REQUESTS.as_bytes().to_vec()),
            &mut pipe,
            &mut server,
        )
        .expect_err("a permission failure must surface");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    /// A reader that fails partway, standing in for a severed stdin.
    struct FailingReader;

    impl io::Read for FailingReader {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::ConnectionReset))
        }
    }

    impl io::BufRead for FailingReader {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            Err(io::Error::from(io::ErrorKind::ConnectionReset))
        }
        fn consume(&mut self, _: usize) {}
    }

    #[test]
    fn a_read_failure_is_reported_rather_than_swallowed() {
        // A severed stdin is not EOF: reporting it as a clean end of session would
        // make the process exit 0 on what is actually a lost connection.
        let mut server = Server::new();
        let error =
            serve(FailingReader, Vec::new(), &mut server).expect_err("a read failure must surface");
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
    }

    #[test]
    fn a_legacy_session_runs_end_to_end_over_the_transport() {
        let output = session(concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tokfold_estimate","arguments":{"text":"{\"a\":1}"}}}"#,
            "\n",
        ));
        let written = lines(&output);
        assert_eq!(written.len(), 3, "the notification must not be answered");
        assert!(written[0].contains("2025-06-18"));
        assert!(written[1].contains("tokfold_compress"));
        assert!(written[2].contains("estTokensBefore"));
    }

    #[test]
    fn a_recovered_id_keeps_the_shape_the_client_sent() {
        // `recover_id` runs on the one path nothing else in this suite can reach: a line
        // whose handling panicked. There is no way to provoke that deliberately — the
        // bulkhead exists precisely for the panics nobody enumerated — so the function is
        // exercised directly rather than left as the only untested code in the file.
        //
        // What it has to get right is the id's *shape*, not just its presence. JSON-RPC
        // matches an answer to a call by comparing the id with `===`-style equality, so a
        // numeric 7 recovered as the string "7" leaves the client blocked on a request it
        // will never see answered — the exact hang the recovery exists to prevent.
        assert_eq!(
            recover_id(r#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#),
            Some(Id::Int(7)),
            "a numeric id comes back numeric"
        );
        assert_eq!(
            recover_id(r#"{"jsonrpc":"2.0","id":"abc","method":"tools/list"}"#),
            Some(Id::Str("abc".to_owned())),
            "a string id comes back as a string"
        );

        // Everything else yields no id, which makes the reply a notification-shaped
        // error rather than one addressed to the wrong call. Guessing would be worse
        // than admitting the id is unrecoverable.
        for unrecoverable in [
            r#"{"jsonrpc":"2.0","id":null,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":1.5,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":{"nested":1},"method":"tools/list"}"#,
            "not json at all",
            "",
        ] {
            assert_eq!(
                recover_id(unrecoverable),
                None,
                "{unrecoverable:?} carries no usable id"
            );
        }

        // Recovery re-parses a line that has already proved it can break something, so
        // it must survive input that defeats the parser itself.
        let too_deep = format!("{{\"id\":1,\"x\":{}{}}}", "[".repeat(600), "]".repeat(600));
        assert_eq!(
            recover_id(&too_deep),
            None,
            "a line the parser refuses yields no id instead of panicking again"
        );
    }
}
