//! E2 — shape-deduplicated tabular re-encoding: the core compression bet.
//!
//! # What it does
//!
//! Finds arrays whose elements are all JSON objects sharing a key set, hoists the
//! shared keys **once** as a header, and emits each element as a compact row of
//! values. Keys that would otherwise repeat on every element are stated a single
//! time, which is where most of this engine's measured saving on repetitive tool
//! output comes from. No specific savings figure is claimed here: the corpus that
//! would make one reproducible is not published, and per `README.md` an
//! unreproducible number must not ship.
//!
//! Only the *outermost* qualifying array on any path is tabularized: an
//! array-of-objects nested inside a row cell stays compact JSON, so a row never
//! contains a nested table. Everything that is not a tabularized array is emitted
//! as structural-minified JSON (insignificant whitespace removed) with every
//! string, number and literal copied **verbatim** from its source span. Verbatim
//! copying is what makes the transform trivially reversible.
//!
//! # Relation to `never_compress`
//!
//! E2 does **not** consult [`never_compress`](crate::never_compress); E1 is the only
//! encoder that reads that table. What keeps protected content faithful here is
//! structural rather than table-driven: every value lexeme is copied byte-for-byte
//! from its source span, and rows are emitted in source order with no line dedup, no
//! near-duplicate clustering and no reordering — so a protected *value* (a compiler
//! error, an HTTP status, a panic trace) is neither rewritten nor moved relative to
//! the other values.
//!
//! The one repetition E2 does remove is the dominant key set: it is hoisted once into
//! the table header instead of being repeated on every plain row. A protected string
//! occurring among those hoisted *keys* is therefore written once, at the header,
//! rather than at each element's position; deviating rows are self-describing and
//! still spell out their own keys. Whether the verbatim-with-position rule ought to
//! forbid that is an open, format-affecting question recorded in
//! [`never_compress`](crate::never_compress) and deliberately not settled here.
//!
//! # Body grammar (what [`render`] returns; the caller adds the `tbl` sentinel)
//!
//! The body is structural-minified JSON, except every tabularized array is written,
//! at its exact value position, as a NEWLINE-INTRODUCED table block. A literal
//! newline (`U+000A`) never occurs inside minified JSON — JSON forbids raw control
//! bytes in strings — so a newline unambiguously marks a block/row boundary. Within
//! a block the fields are separated by JSON's own punctuation (`,` and `:`), not a
//! tab: a real BPE tokenizer (cl100k/o200k) merges `,"` and `":"` into single tokens
//! but never merges a `\t"` boundary, so a tab cannot be the cheaper spelling at a
//! boundary where the next value opens with a quote. That argument covers a row of
//! strings, not every row, so the rest is measurement. How much dearer a tab is
//! deserves saying exactly, because the intuition overshoots and this paragraph used
//! to overshoot with it — it claimed a tab spent *most* of the key-dedup saving
//! straight back at the tokenizer. It does not, for the ordinary table. Over the 288
//! shapes surveyed by `the_tab_layout_is_priced_the_way_the_e2_docs_say_it_is` in
//! [`estimator`](crate::estimator) — six value families, two to twenty fields, four
//! to a hundred rows, both tokenizers — a tab layout is never the cheaper spelling
//! (the survey asserts a minimum give-back of exactly `0`; whether any table at all
//! could invert it is unmeasured), the median give-back is 20% of the saving, and on
//! 96 of them it is nothing at all. It exceeds half on 90, and those are tables whose
//! every value is a string — dates and short runs of one letter at each surveyed
//! width from three fields up, one-letter strings from five — not only wide ones; no
//! table with a number or a boolean in its rows gets there. The survey's assertions
//! pin those widths family by family and say nothing about the four row counts, so
//! neither does this paragraph. The peak is 86%, at twenty date-like fields. So the
//! tab layout is a steady loss but usually a modest one, and the case for JSON
//! punctuation is that it is free rather than that a tab would be ruinous. Emitting
//! each row as minified JSON reuses the punctuation the tokenizer already prices
//! cheaply.
//!
//! A table block replacing an `N`-element array is:
//!
//! ```text
//! \n
//! #<N>[<key_0>,<key_1>,…,<key_{H-1}>]\n   header: element count, then the H hoisted keys as a JSON array
//! <row>\n                                 exactly N rows follow
//! …
//! ```
//!
//! Keys are raw JSON string lexemes (quotes included), so `[<key_0>,…]` is itself a
//! minified JSON array. After the `N`-th row the surrounding minified JSON resumes
//! immediately: the count `N` terminates the block, there is no end marker.
//!
//! Each row is one of:
//!
//! * **plain** — `+[<v_0>,<v_1>,…,<v_{H-1}>]`. The element's keys equal the header
//!   keys in order, so only the `H` values are written, as a minified JSON array in
//!   header order; the decoder pairs them back with the header keys.
//! * **deviating** — `*{<k_0>:<v_0>,…,<k_{m-1}>:<v_{m-1}>}`. The element is still an
//!   object but its ordered key list differs (missing, extra, reordered or duplicated
//!   keys); it is written self-describingly as a minified JSON object in source order.
//!   The object is self-delimiting, so no pair count precedes it.
//!
//! Each `<v>` is a minified-JSON value (verbatim scalars; compact `{…}` / `[…]` for
//! nested containers). A row body is thus valid minified JSON prefixed by its one
//! marker byte; it can hold no raw newline, so the block is reconstructed by
//! splitting on newlines and scanning each row's top-level JSON elements.
//!
//! # Reversibility
//!
//! Every value survives exactly once; only syntax changed. From the body alone a
//! reader reconstructs the original array — read the header keys, then for each row
//! pair keys with cells (plain) or read the listed pairs (deviating). Object key
//! order, duplicate keys and number lexemes are preserved; strings are byte-verbatim.
//!
//! # Determinism
//!
//! Shapes are interned in a `BTreeMap<u64, ShapeId>` keyed by a hash of the
//! ordered key list; the header is the most frequent *hash*, ties broken by first
//! appearance, and its keys are those of the first element that produced it. The
//! lookup compares only the hash, never the keys, so two key lists that collide are
//! counted as one shape. That is not hypothetical: `FxHasher` is a polynomial hash
//! built for speed, not collision resistance, and a generalized-birthday search
//! finds colliding pairs of two-key lists in under a minute on a laptop. On such an
//! input the header can be a shape that occurs once while every other row deviates
//! from it — the output still round-trips, because rows are matched against the
//! header by exact key text, but the table is not the one "most frequent shape"
//! describes. `a_shape_hash_collision_merges_two_shapes_into_one_count` pins one.
//!
//! `std::collections::HashMap` is avoided on purpose: its per-process random seed
//! would make iteration order — and thus output — vary between runs and silently
//! kill the provider's prompt cache. Selection and emission iterate `Vec`s in source
//! order; a map is never iterated to produce output, so identical input yields
//! byte-identical output from one build. Across targets that is not established:
//! `FxHasher` computes a different value on a 32-bit target — where its state is a
//! 32-bit `usize` and the upper half of the `u64` is always zero, so by the birthday
//! bound (derived, not measured) one array of about 77 000 distinct shapes has an
//! even chance of an accidental collision — and through a different multiply on
//! `sparc64` and `wasm64`,
//! so an input whose key lists collide on one target and not on another is rendered
//! differently by the two. What is unmeasured is exactly what
//! `a_shape_hash_collision_merges_two_shapes_into_one_count` is gated against —
//! 32-bit targets, `sparc64` and `wasm64`. That test asserts its rendered bytes
//! literally, so every pull request and every push to `main` measures it on
//! `x86_64-unknown-linux-gnu` (the three `required: true` legs — `main` is not
//! protected, so none of them blocks a merge today) and on `aarch64-apple-darwin`;
//! `x86_64-pc-windows-msvc` has a leg too, reporting only.
//!
//! # When it declines (returns `None`)
//!
//! The expected case is that no array qualifies: an array needs ≥ 2 elements, all
//! objects, with a shared shape — the dominant shape hash must occur ≥ 2 times and
//! its key list be non-empty. Scalar arrays and single-element arrays never qualify.
//! That is a count of hashes, not of key lists: two elements whose different key
//! lists collide qualify, with the first one's keys as the header (see the
//! determinism note).
//!
//! `None` is not limited to that case, though. The render walk also returns it from
//! its defensive guards, which are: a node index out of bounds (the walk and each of
//! its helpers read the node slice through `get`), an index step that would overflow,
//! a missing plan for an array the walk just found in `plans`, a span that does not
//! resolve to source text, an element that is not the object the qualifying condition
//! promised, a member position whose node is not a `Key`, a `Key` where `value_end`
//! was asked where a value ends, and the final fail-safe for a walk that emitted no
//! table. They exist so a violated invariant degrades to passthrough rather than
//! emitting a malformed `tbl` body.
//!
//! How unreachable each one is differs, and "unreachable by construction" — which
//! this paragraph used to say of all of them at once — is exact for only one: the
//! plan lookup re-reads the key `contains_key` has just accepted, from a map nothing
//! mutates in between. For the rest the claim is narrower than it sounds. It holds
//! for a tape and the input it was parsed from — the only pairing this crate passes —
//! and even there it is a derivation from the matched container pairs the parser
//! emits, not a measurement over inputs. It is also all the claim can be, because
//! [`render`] takes tape and input separately and nothing ties them: handed a tape
//! and an unrelated shorter input, the walk does reach the span guard, as
//! `the_span_guard_is_reachable_with_a_tape_from_another_input` drives. The helpers
//! below take a plain `&[Node]` rather than a [`Tape`](crate::tape::Tape), and
//! `value_end_fails_closed_on_a_key_in_value_position` reaches two more of them
//! through a synthetic node sequence.
//!
//! Whether the tabular form is actually shorter than the input is decided afterwards
//! by [`select`](super::select) under the token estimator, exactly as for E1.

use core::hash::Hasher;

use std::collections::BTreeMap;

use rustc_hash::{FxHashMap, FxHasher};

use crate::tape::{Node, NodeKind, Span, Tape};

/// Table block/row boundary. A newline cannot occur inside minified JSON, which is
/// what makes the block boundaries unambiguous. Fields within a row are separated by
/// JSON's own `,`/`:` punctuation rather than a tab, which did not tokenize dearer on
/// any of the 288 shapes the module docs' survey covers, and was cheaper there by a
/// modest margin (that paragraph gives the measured spread and the survey's scope).
const BLOCK: char = '\n';
/// Row-position markers: header, plain row, deviating row.
const HEADER: char = '#';
const PLAIN: char = '+';
const DEVIATED: char = '*';

/// Render the tape as E2 tabular output, or `None` when E2 does not apply.
// `pub(crate)` is the contract the sealed-encoder design specifies for this entry
// point; it is stated explicitly rather than inferred from the private module.
#[allow(clippy::redundant_pub_crate)]
pub(crate) fn render(tape: &Tape, input: &str) -> Option<String> {
    let nodes = tape.nodes();
    let plans = analyze(nodes, input);
    if plans.is_empty() {
        // No array shares a key set: nothing to tabularize. Degrade to passthrough
        // (via the caller) rather than pay for a `tbl` sentinel on a body that does no
        // tabular work at all — such a body is a plain structural minification, which
        // is E1's job. (It is not even E1's output: E1 also canonicalizes escapes,
        // whereas the walk below copies every lexeme verbatim.)
        return None;
    }

    let mut out = String::with_capacity(input.len());
    let mut frames: Vec<RenderFrame> = Vec::new();
    let mut emitted_table = false;
    let mut i = 0usize;

    while i < nodes.len() {
        let node = *nodes.get(i)?;
        match node.kind {
            // A tabularized array: emit its separator like any value, splice in the
            // table block, and skip the whole array subtree.
            NodeKind::ArrayStart { .. } if plans.contains_key(&i) => {
                let plan = plans.get(&i)?;
                open_value(&mut frames, &mut out);
                emit_table(nodes, input, &mut out, i, plan)?;
                emitted_table = true;
                i = plan.end_index.checked_add(1)?;
                continue;
            }
            NodeKind::Null | NodeKind::Bool(_) | NodeKind::Number | NodeKind::String => {
                open_value(&mut frames, &mut out);
                out.push_str(span_str(input, node.span)?);
            }
            NodeKind::Key => {
                open_key(&mut frames, &mut out);
                out.push_str(span_str(input, node.span)?);
                out.push(':');
            }
            NodeKind::ObjectStart { .. } => {
                open_value(&mut frames, &mut out);
                out.push('{');
                frames.push(RenderFrame::object());
            }
            NodeKind::ObjectEnd => {
                out.push('}');
                frames.pop();
            }
            NodeKind::ArrayStart { .. } => {
                open_value(&mut frames, &mut out);
                out.push('[');
                frames.push(RenderFrame::array());
            }
            NodeKind::ArrayEnd => {
                out.push(']');
                frames.pop();
            }
        }
        i = i.checked_add(1)?;
    }

    // Unreachable-by-construction guard: `emitted_table` is always true here. `plans`
    // is non-empty, and the lowest-index plan can never sit inside a subtree this walk
    // skips, because a containing array always has the smaller `ArrayStart` index — so
    // at least one plan is always reached. Nor can a resolution failure fall through to
    // this line: every `?` in the loop returns `None` from `render` on the spot. The
    // `else` is kept only as a fail-safe — if the walk ever did stop short, degrading
    // to passthrough beats emitting a `tbl` body with no table in it.
    if emitted_table { Some(out) } else { None }
}

// ---------------------------------------------------------------------------
// Analysis: decide which arrays become tables and pick each one's header.
// ---------------------------------------------------------------------------

/// The plan for one tabularized array: where it ends and which keys to hoist.
struct TablePlan {
    /// Index of the array's `ArrayEnd` node, used to skip its subtree.
    end_index: usize,
    /// The hoisted keys (raw string lexeme spans) in header order.
    header_keys: Vec<Span>,
}

/// Interned id of a distinct element shape within one array.
#[derive(Copy, Clone)]
struct ShapeId(usize);

/// Accumulated data for one distinct shape hash: how often it occurs and the first
/// element's ordered key spans (the header candidate if this hash wins). Two key
/// lists that collide share one accumulator — see the module determinism note.
struct ShapeAcc {
    count: u32,
    header_keys: Vec<Span>,
}

/// One open container during analysis.
struct AnalyzeFrame {
    is_array: bool,
    start_index: usize,
    /// Ordered key spans (objects only).
    keys: Vec<Span>,
    /// Whether every element seen so far is an object (arrays only).
    all_objects: bool,
    /// Element count (arrays only).
    elem_count: u32,
    /// Shape interning by ordered-key-list hash (arrays only). Keyed by `u64` on
    /// purpose: see the module determinism note.
    shape_ids: BTreeMap<u64, ShapeId>,
    /// Per-shape accumulators in first-appearance order (arrays only).
    shapes: Vec<ShapeAcc>,
}

impl AnalyzeFrame {
    fn object(start_index: usize) -> Self {
        Self {
            is_array: false,
            start_index,
            keys: Vec::new(),
            all_objects: true,
            elem_count: 0,
            shape_ids: BTreeMap::new(),
            shapes: Vec::new(),
        }
    }

    fn array(start_index: usize) -> Self {
        Self {
            is_array: true,
            start_index,
            keys: Vec::new(),
            all_objects: true,
            elem_count: 0,
            shape_ids: BTreeMap::new(),
            shapes: Vec::new(),
        }
    }

    /// Record one element object's shape, interning by the hash of its key list.
    fn intern(&mut self, hash: u64, keys: &[Span]) {
        if let Some(&id) = self.shape_ids.get(&hash) {
            if let Some(acc) = self.shapes.get_mut(id.0) {
                acc.count = acc.count.saturating_add(1);
            }
        } else {
            let id = ShapeId(self.shapes.len());
            self.shape_ids.insert(hash, id);
            self.shapes.push(ShapeAcc {
                count: 1,
                header_keys: keys.to_vec(),
            });
        }
    }
}

/// Walk the tape once and return a plan for every qualifying array, keyed by the
/// array's `ArrayStart` node index.
fn analyze(nodes: &[Node], input: &str) -> FxHashMap<usize, TablePlan> {
    let mut plans: FxHashMap<usize, TablePlan> = FxHashMap::default();
    let mut stack: Vec<AnalyzeFrame> = Vec::new();

    for (i, node) in nodes.iter().enumerate() {
        match node.kind {
            NodeKind::ObjectStart { .. } => stack.push(AnalyzeFrame::object(i)),
            NodeKind::ArrayStart { .. } => stack.push(AnalyzeFrame::array(i)),
            NodeKind::Key => {
                if let Some(top) = stack.last_mut() {
                    top.keys.push(node.span);
                }
            }
            NodeKind::Null | NodeKind::Bool(_) | NodeKind::Number | NodeKind::String => {
                // A scalar directly inside an array is a non-object element.
                if let Some(top) = stack.last_mut() {
                    if top.is_array {
                        top.elem_count = top.elem_count.saturating_add(1);
                        top.all_objects = false;
                    }
                }
            }
            NodeKind::ObjectEnd => {
                let Some(done) = stack.pop() else { continue };
                // If this object is an array element, record its shape.
                if let Some(parent) = stack.last_mut() {
                    if parent.is_array {
                        parent.elem_count = parent.elem_count.saturating_add(1);
                        let hash = shape_hash(&done.keys, input);
                        parent.intern(hash, &done.keys);
                    }
                }
            }
            NodeKind::ArrayEnd => {
                let Some(done) = stack.pop() else { continue };
                if let Some(plan) = finish_array(&done, i) {
                    plans.insert(done.start_index, plan);
                }
                // A nested array is itself a non-object element of its parent.
                if let Some(parent) = stack.last_mut() {
                    if parent.is_array {
                        parent.elem_count = parent.elem_count.saturating_add(1);
                        parent.all_objects = false;
                    }
                }
            }
        }
    }

    plans
}

/// Decide whether a closed array qualifies and, if so, build its plan.
fn finish_array(frame: &AnalyzeFrame, end_index: usize) -> Option<TablePlan> {
    if !frame.is_array || !frame.all_objects || frame.elem_count < 2 {
        return None;
    }

    // Dominant shape = highest count, ties broken by first appearance (the `>` keeps
    // the earlier `Vec` entry on equal counts). Iterating the `Vec`, never the map,
    // keeps this deterministic.
    let mut best: Option<&ShapeAcc> = None;
    for shape in &frame.shapes {
        if best.is_none_or(|current| shape.count > current.count) {
            best = Some(shape);
        }
    }
    let best = best?;

    // Require sharing (≥ 2 elements of one shape hash — not necessarily of one key
    // list, see the module determinism note) and something to hoist.
    if best.count < 2 || best.header_keys.is_empty() {
        return None;
    }

    Some(TablePlan {
        end_index,
        header_keys: best.header_keys.clone(),
    })
}

/// Hash the ordered key list into the shape key. A trailing sentinel byte after each
/// key keeps `["ab","c"]` distinct from `["a","bc"]`.
fn shape_hash(keys: &[Span], input: &str) -> u64 {
    let mut hasher = FxHasher::default();
    for span in keys {
        if let Some(text) = span_str(input, *span) {
            hasher.write(text.as_bytes());
        }
        hasher.write_u8(0xff);
    }
    hasher.finish()
}

// ---------------------------------------------------------------------------
// Table emission.
// ---------------------------------------------------------------------------

/// Emit the newline-introduced table block for the array at `arr_start`.
fn emit_table(
    nodes: &[Node],
    input: &str,
    out: &mut String,
    arr_start: usize,
    plan: &TablePlan,
) -> Option<()> {
    let elems = elements(nodes, arr_start, plan.end_index)?;

    out.push(BLOCK);
    out.push(HEADER);
    push_usize(out, elems.len());
    out.push('[');
    for (i, key) in plan.header_keys.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(span_str(input, *key)?);
    }
    out.push(']');
    out.push(BLOCK);

    for (elem_start, elem_end) in elems {
        emit_row(nodes, input, out, elem_start, elem_end, &plan.header_keys)?;
    }
    Some(())
}

/// Emit one element as a plain or deviating row, terminated by a newline.
fn emit_row(
    nodes: &[Node],
    input: &str,
    out: &mut String,
    elem_start: usize,
    elem_end: usize,
    header: &[Span],
) -> Option<()> {
    // The qualifying condition guarantees every element is an object; bail to
    // passthrough rather than misrender if that ever fails to hold.
    if !matches!(nodes.get(elem_start)?.kind, NodeKind::ObjectStart { .. }) {
        return None;
    }
    let members = object_members(nodes, elem_start, elem_end)?;

    if members_match_header(&members, header, input) {
        out.push(PLAIN);
        out.push('[');
        for (i, (_, val_lo, val_hi)) in members.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            emit_compact(nodes, input, out, *val_lo, *val_hi)?;
        }
        out.push(']');
    } else {
        // The element is written as its own minified JSON object. The object is
        // self-delimiting, so — unlike the tab layout — no leading pair count is
        // needed; `{ … }` states its own extent.
        out.push(DEVIATED);
        out.push('{');
        for (i, (key, val_lo, val_hi)) in members.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(span_str(input, *key)?);
            out.push(':');
            emit_compact(nodes, input, out, *val_lo, *val_hi)?;
        }
        out.push('}');
    }

    out.push(BLOCK);
    Some(())
}

/// Whether the element's ordered keys equal the header keys, lexeme for lexeme.
/// Exact comparison (not the hash) decides plain vs deviating, so a hash collision
/// can only cost compression, never correctness.
fn members_match_header(members: &[(Span, usize, usize)], header: &[Span], input: &str) -> bool {
    if members.len() != header.len() {
        return false;
    }
    for (member, hspan) in members.iter().zip(header) {
        let (kspan, _, _) = *member;
        match (span_str(input, kspan), span_str(input, *hspan)) {
            (Some(a), Some(b)) if a == b => {}
            _ => return false,
        }
    }
    true
}

/// The direct children of an array `[arr_start, arr_end)` as `(start, end)` node
/// index pairs, one per element.
fn elements(nodes: &[Node], arr_start: usize, arr_end: usize) -> Option<Vec<(usize, usize)>> {
    let mut list: Vec<(usize, usize)> = Vec::new();
    let mut v = arr_start.checked_add(1)?;
    while v < arr_end {
        let end = value_end(nodes, v)?;
        list.push((v, end));
        v = end.checked_add(1)?;
    }
    Some(list)
}

/// The members of an object `[obj_start, obj_end)` as `(key_span, value_start,
/// value_end)` triples, in source order (duplicate keys preserved).
fn object_members(
    nodes: &[Node],
    obj_start: usize,
    obj_end: usize,
) -> Option<Vec<(Span, usize, usize)>> {
    let mut list: Vec<(Span, usize, usize)> = Vec::new();
    let mut j = obj_start.checked_add(1)?;
    while j < obj_end {
        let key = nodes.get(j)?;
        if !matches!(key.kind, NodeKind::Key) {
            return None;
        }
        let value_start = j.checked_add(1)?;
        let value_end = value_end(nodes, value_start)?;
        list.push((key.span, value_start, value_end));
        j = value_end.checked_add(1)?;
    }
    Some(list)
}

/// The index of the last node of the value beginning at `v` (inclusive). For a
/// scalar this is `v`; for a container it is the matching `End`.
fn value_end(nodes: &[Node], v: usize) -> Option<usize> {
    match nodes.get(v)?.kind {
        NodeKind::ObjectStart { .. } | NodeKind::ArrayStart { .. } => {
            let mut depth = 0i32;
            let mut k = v;
            loop {
                match nodes.get(k)?.kind {
                    NodeKind::ObjectStart { .. } | NodeKind::ArrayStart { .. } => depth += 1,
                    NodeKind::ObjectEnd | NodeKind::ArrayEnd => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(k);
                        }
                    }
                    _ => {}
                }
                k = k.checked_add(1)?;
            }
        }
        // A key is never the start of a value; other kinds are single-node scalars.
        NodeKind::Key => None,
        _ => Some(v),
    }
}

// ---------------------------------------------------------------------------
// Compact (table-free) rendering of a single value subtree, for row cells.
// ---------------------------------------------------------------------------

/// Emit the value spanning nodes `[lo, hi]` as minified JSON with verbatim lexemes.
/// Never starts a table, so a cell can never contain a nested table block.
pub(super) fn emit_compact(
    nodes: &[Node],
    input: &str,
    out: &mut String,
    lo: usize,
    hi: usize,
) -> Option<()> {
    let mut frames: Vec<RenderFrame> = Vec::new();
    let mut i = lo;
    while i <= hi {
        let node = *nodes.get(i)?;
        match node.kind {
            NodeKind::Null | NodeKind::Bool(_) | NodeKind::Number | NodeKind::String => {
                open_value(&mut frames, out);
                out.push_str(span_str(input, node.span)?);
            }
            NodeKind::Key => {
                open_key(&mut frames, out);
                out.push_str(span_str(input, node.span)?);
                out.push(':');
            }
            NodeKind::ObjectStart { .. } => {
                open_value(&mut frames, out);
                out.push('{');
                frames.push(RenderFrame::object());
            }
            NodeKind::ObjectEnd => {
                out.push('}');
                frames.pop();
            }
            NodeKind::ArrayStart { .. } => {
                open_value(&mut frames, out);
                out.push('[');
                frames.push(RenderFrame::array());
            }
            NodeKind::ArrayEnd => {
                out.push(']');
                frames.pop();
            }
        }
        i = i.checked_add(1)?;
    }
    Some(())
}

// ---------------------------------------------------------------------------
// Shared minified-JSON emission helpers (mirror E1's separator logic).
// ---------------------------------------------------------------------------

/// One open container during emission; `seen` drives comma placement.
pub(super) struct RenderFrame {
    is_array: bool,
    seen: bool,
}

impl RenderFrame {
    pub(super) fn object() -> Self {
        Self {
            is_array: false,
            seen: false,
        }
    }

    pub(super) fn array() -> Self {
        Self {
            is_array: true,
            seen: false,
        }
    }
}

/// Emit the separator preceding a value: a comma before every array element after
/// the first. In an object the comma belongs before the key, and a top-level value
/// has no frame, so both emit nothing here.
pub(super) fn open_value(frames: &mut [RenderFrame], out: &mut String) {
    if let Some(frame) = frames.last_mut() {
        if frame.is_array {
            if frame.seen {
                out.push(',');
            }
            frame.seen = true;
        }
    }
}

/// Emit the separator preceding an object key: a comma before every member after
/// the first.
pub(super) fn open_key(frames: &mut [RenderFrame], out: &mut String) {
    if let Some(frame) = frames.last_mut() {
        if frame.seen {
            out.push(',');
        }
        frame.seen = true;
    }
}

/// Resolve a node span to its source slice, or `None` if it is out of bounds.
pub(super) fn span_str(input: &str, span: Span) -> Option<&str> {
    input.get(span.start as usize..span.end as usize)
}

/// Append `n` in decimal.
///
/// This *does* allocate — `to_string` builds a `String` — but it has no panic path,
/// unlike `write!`, whose `fmt::Result` would have to be unwrapped or discarded. The
/// workspace's `unwrap_used` and `expect_used` denies are what pick that trade.
pub(super) fn push_usize(out: &mut String, n: usize) {
    out.push_str(&n.to_string());
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::needless_range_loop,
        clippy::too_many_lines
    )]

    use proptest::collection::vec as prop_vec;
    use proptest::prelude::{Strategy, proptest};
    use proptest::sample::select;

    use super::{emit_compact, render, value_end};
    use crate::tape::{self, Node, NodeKind, Span, Tape};

    fn tape_of(input: &str) -> Tape {
        tape::parse(input, 512).unwrap()
    }

    fn e2(input: &str) -> Option<String> {
        render(&tape_of(input), input)
    }

    /// The whole document as minified JSON with verbatim lexemes — the canonical
    /// form the reconstructed body must match byte-for-byte.
    fn compact(input: &str) -> String {
        let t = tape_of(input);
        let nodes = t.nodes();
        let mut out = String::new();
        emit_compact(nodes, input, &mut out, 0, nodes.len() - 1).unwrap();
        out
    }

    /// Split a minified-JSON array or object `s` (which begins with its opening `[`
    /// or `{`) into its top-level element slices, brackets excluded. Delimiters (`,`
    /// `:` `[` `]` `{` `}`) that occur *inside* a nested container or a string are not
    /// split points, so this tracks brace/bracket depth and string state with `\`
    /// escapes — a naive `split(',')` would corrupt any value holding those bytes.
    fn split_top_level(s: &str) -> Vec<&str> {
        let bytes = s.as_bytes();
        let mut elems: Vec<&str> = Vec::new();
        let mut depth = 0i32;
        let mut in_str = false;
        let mut esc = false;
        let mut start = 1usize; // skip the opening bracket
        for i in 1..bytes.len() {
            let c = bytes[i];
            if in_str {
                if esc {
                    esc = false;
                } else if c == b'\\' {
                    esc = true;
                } else if c == b'"' {
                    in_str = false;
                }
                continue;
            }
            match c {
                b'"' => in_str = true,
                b'[' | b'{' => depth += 1,
                b']' | b'}' if depth > 0 => depth -= 1,
                b']' | b'}' => {
                    // The outer container's closing bracket: emit the final element
                    // (unless the container was empty) and stop.
                    if i > start {
                        elems.push(&s[start..i]);
                    }
                    return elems;
                }
                b',' if depth == 0 => {
                    elems.push(&s[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        elems
    }

    /// Reference decoder for the documented `tbl` body grammar: rebuild minified
    /// JSON, expanding every table block back into an array. Proves the body is
    /// self-contained reversible from the rendering alone.
    ///
    /// The block has no end marker — the header's declared count `N` is its *only*
    /// terminator — so this decoder holds the body to that count instead of trusting
    /// it. Exactly `N` row lines must follow the header, each carrying a row marker,
    /// and the line after the block must not be a row. A body that declares `N` but
    /// carries a different number of rows is corrupt and panics here rather than
    /// silently decoding to a shorter or longer array; a lenient reader would let a
    /// dropped-row bug through as a plausible-looking result.
    fn reconstruct(body: &str) -> String {
        let lines: Vec<&str> = body.split('\n').collect();
        let mut out = String::new();
        let mut idx = 0;
        while idx < lines.len() {
            let line = lines[idx];
            if let Some(header) = line.strip_prefix('#') {
                // `#<N>[<key0>,<key1>,…]`: the decimal count runs up to the `[` that
                // opens the JSON array of hoisted keys.
                let bracket = header.find('[').unwrap();
                let count: usize = header[..bracket].parse().unwrap();
                let keys = split_top_level(&header[bracket..]);
                idx += 1;
                assert!(
                    idx + count <= lines.len(),
                    "header declares {count} rows but only {} lines follow it",
                    lines.len() - idx
                );
                out.push('[');
                for r in 0..count {
                    if r > 0 {
                        out.push(',');
                    }
                    let row = lines[idx];
                    idx += 1;
                    match row.as_bytes().first().copied() {
                        // Plain `+[v0,v1,…]`: pair the values back with header keys.
                        Some(b'+') => {
                            let vals = split_top_level(&row[1..]);
                            assert_eq!(
                                vals.len(),
                                keys.len(),
                                "plain row {r} carries {} cells for {} header keys: {row:?}",
                                vals.len(),
                                keys.len()
                            );
                            out.push('{');
                            for (ki, key) in keys.iter().enumerate() {
                                if ki > 0 {
                                    out.push(',');
                                }
                                out.push_str(key);
                                out.push(':');
                                out.push_str(vals[ki]);
                            }
                            out.push('}');
                        }
                        // Deviating `*{…}`: the object is already minified JSON.
                        Some(b'*') => out.push_str(&row[1..]),
                        other => panic!(
                            "header declares {count} rows but line {r} of the block is not a \
                             row (marker {other:?}, line {row:?})"
                        ),
                    }
                }
                out.push(']');
                // Nothing marks the end of the block, so the count is only verified
                // once both sides are checked: the first line after the block is
                // resumed minified JSON, which can never open with a row marker
                // (JSON continues with `,`, `}` or `]`, or the body ends).
                if let Some(next) = lines.get(idx) {
                    assert!(
                        !next.starts_with(['+', '*']),
                        "header declares {count} rows but an undeclared row follows: {next:?}"
                    );
                }
            } else {
                // A minified-JSON segment: copy it verbatim (it holds no newline).
                out.push_str(line);
                idx += 1;
            }
        }
        out
    }

    /// End-to-end: E2 must fire and its body must reconstruct to the canonical
    /// minified original.
    fn assert_roundtrip(input: &str) -> String {
        let body = e2(input).expect("E2 should apply");
        assert_eq!(
            reconstruct(&body),
            compact(input),
            "reconstruction mismatch for {input:?}\nbody: {body:?}"
        );
        body
    }

    #[test]
    fn homogeneous_array_compresses_and_reconstructs() {
        let input = r#"[{"id":1,"name":"a"},{"id":2,"name":"b"},{"id":3,"name":"c"}]"#;
        let body = assert_roundtrip(input);
        // Keys are hoisted once, not repeated on every element.
        assert_eq!(body.matches("\"id\"").count(), 1);
        assert_eq!(body.matches("\"name\"").count(), 1);
        // Header lists the shared keys; three plain rows follow.
        assert!(body.contains("#3[\"id\",\"name\"]"), "body: {body:?}");
        assert_eq!(body.matches('+').count(), 3);
    }

    #[test]
    fn heterogeneous_shapes_are_annotated_and_reconstruct() {
        // Two elements share {a,b}; the third deviates (missing b, extra c).
        let input = r#"[{"a":1,"b":2},{"a":3,"b":4},{"a":5,"c":6}]"#;
        let body = assert_roundtrip(input);
        assert!(body.contains("#3[\"a\",\"b\"]"), "body: {body:?}");
        assert_eq!(body.matches('+').count(), 2, "two plain rows");
        assert_eq!(body.matches('*').count(), 1, "one deviating row");
        // The deviating row self-describes its own keys and values.
        assert!(body.contains("*{\"a\":5,\"c\":6}"), "body: {body:?}");
    }

    #[test]
    fn array_of_scalars_is_declined() {
        assert_eq!(e2("[1,2,3]"), None);
        assert_eq!(e2(r#"["a","b","c"]"#), None);
        assert_eq!(e2("[true,false,null]"), None);
    }

    /// Equivalence proof for a constructor mutation this suite provably cannot kill:
    /// seeding `AnalyzeFrame::array` with `elem_count: 1` instead of `0` changes no
    /// output. `finish_array`'s `elem_count < 2` test is a fast path, not a decision —
    /// when `all_objects` still holds, every element was an object, so the per-shape
    /// counters sum to `elem_count`, and the only array the off-by-one would newly let
    /// through is a one-element one, whose single shape has `count == 1` and is
    /// rejected by `best.count < 2` a few lines later. This test pins the decline that
    /// both gates agree on; no input can separate the two seeds.
    #[test]
    fn single_element_array_is_declined() {
        assert_eq!(e2(r#"[{"a":1}]"#), None);
    }

    /// Also the equivalence proof for four constructor mutations that survive the
    /// suite by construction: `AnalyzeFrame::object` seeds `is_array`, `all_objects`,
    /// `elem_count` and `start_index`, and an object frame's copies of those four are
    /// never read. The tape is balanced by construction, so an object frame is only
    /// ever popped in the `ObjectEnd` arm, which consults `done.keys` alone;
    /// `finish_array` (the sole reader of `all_objects` and `elem_count`) and the
    /// `plans.insert` keyed on `start_index` are reached only from `ArrayEnd`, whose
    /// popped frame always came from `AnalyzeFrame::array`. Flipping the object seed's
    /// `is_array` merely redirects bookkeeping into those same unread fields. So these
    /// are equivalent mutants, not an untested path — this test covers the observable
    /// half, that a document whose containers are objects yields no plan at all.
    #[test]
    fn no_array_is_declined() {
        assert_eq!(e2(r#"{"a":1,"b":2}"#), None);
        assert_eq!(e2("42"), None);
        assert_eq!(e2(r#""just a string""#), None);
    }

    #[test]
    fn all_distinct_shapes_are_declined() {
        // No shape occurs twice: nothing to hoist, so E2 declines.
        let input = r#"[{"a":1},{"b":2},{"c":3}]"#;
        assert_eq!(e2(input), None);
    }

    /// Pins what the module determinism note says about a shape-hash collision.
    /// `["a03c67ad","b03bbddf"]` and `["c004d13f","d009908a"]` are two key lists with
    /// the same 64-bit `shape_hash` under rustc-hash 2.1.3 on a 64-bit target — found
    /// by a four-list generalized-birthday search over 2^22 keys per list, which the
    /// polynomial structure of `FxHasher` makes a matter of seconds. The control
    /// changes one hex digit of one key. With the collision, the one element of the
    /// first shape and the six of the second are counted as one shape of seven, and
    /// the header is the *minority* shape, so every majority row deviates; without it,
    /// the majority shape heads the table. Both round-trip. The gate is the hasher's:
    /// `FxHasher` computes a different value on a 32-bit target and through a
    /// different multiply on `sparc64`/`wasm64`, where these two lists need not
    /// collide and other lists do.
    #[cfg(all(
        target_pointer_width = "64",
        not(any(target_arch = "sparc64", target_arch = "wasm64"))
    ))]
    #[test]
    fn a_shape_hash_collision_merges_two_shapes_into_one_count() {
        let doc = |first: &str| {
            let rows: Vec<String> = (0..6)
                .map(|i| format!(r#"{{"c004d13f":{i},"d009908a":{i}}}"#))
                .collect();
            format!(r#"[{{"{first}":1,"b03bbddf":2}},{}]"#, rows.join(","))
        };
        let colliding = doc("a03c67ad");
        let control = doc("a03c67ae");

        let header = |input: &str| {
            let body = assert_roundtrip(input);
            body.lines().nth(1).unwrap().to_owned()
        };
        assert_eq!(header(&colliding), r#"#7["a03c67ad","b03bbddf"]"#);
        assert_eq!(header(&control), r#"#7["c004d13f","d009908a"]"#);
        assert_eq!(e2(&colliding).unwrap().matches("\n*{").count(), 6);
        assert_eq!(e2(&control).unwrap().matches("\n*{").count(), 1);

        // Two elements, no key list repeated: the control declines, as "the dominant
        // shape must occur twice" says, and the colliding pair qualifies.
        let pair = |first: &str| {
            format!(r#"[{{"{first}":1,"b03bbddf":2}},{{"c004d13f":0,"d009908a":0}}]"#)
        };
        assert_eq!(e2(&pair("a03c67ae")), None);
        assert_eq!(
            assert_roundtrip(&pair("a03c67ad")),
            "\n#2[\"a03c67ad\",\"b03bbddf\"]\n+[1,2]\n*{\"c004d13f\":0,\"d009908a\":0}\n"
        );
    }

    #[test]
    fn number_lexemes_survive_verbatim() {
        // 1.0 stays 1.0, 1e3 stays 1e3 — never round-tripped through f64.
        let input = r#"[{"x":1.0,"y":1e3},{"x":2.5e10,"y":-0}]"#;
        let body = assert_roundtrip(input);
        assert!(body.contains("1.0"), "body: {body:?}");
        assert!(body.contains("1e3"), "body: {body:?}");
        assert!(body.contains("2.5e10"), "body: {body:?}");
        assert!(body.contains("-0"), "body: {body:?}");
        // A 100-digit integer survives byte-for-byte.
        let big = "9".repeat(100);
        let input = format!(r#"[{{"n":{big}}},{{"n":{big}}}]"#);
        let body = assert_roundtrip(&input);
        assert!(body.contains(&big));
    }

    #[test]
    fn duplicate_keys_inside_element_are_preserved() {
        // Homogeneous duplicate keys: the header carries "a" twice, plain rows hold
        // both values in order.
        let input = r#"[{"a":1,"a":2},{"a":3,"a":4}]"#;
        let body = assert_roundtrip(input);
        assert!(body.contains("#2[\"a\",\"a\"]"), "body: {body:?}");

        // Deviating case: an element with duplicate keys against a single-key header.
        let input = r#"[{"a":1},{"a":2},{"a":3,"a":4}]"#;
        let body = assert_roundtrip(input);
        assert!(body.contains("*{\"a\":3,\"a\":4}"), "body: {body:?}");
    }

    #[test]
    fn determinism_render_twice_is_byte_identical() {
        let input = r#"[{"k":"v","n":1},{"k":"w","n":2},{"k":"x","n":3}]"#;
        let a = e2(input).unwrap();
        let b = e2(input).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn nested_array_of_objects_in_a_cell_stays_compact() {
        // The outer array is tabularized; the inner arrays-of-objects sit inside
        // row cells and remain compact JSON, so rows stay single-line.
        let input = r#"[{"a":1,"items":[{"x":1},{"x":2}]},{"a":2,"items":[{"x":3},{"x":4}]}]"#;
        let body = assert_roundtrip(input);
        // Exactly one table (the outer array): one header line.
        assert_eq!(body.matches('#').count(), 1, "body: {body:?}");
        // The inner arrays are rendered inline, not hoisted.
        assert!(body.contains(r#"[{"x":1},{"x":2}]"#), "body: {body:?}");
    }

    #[test]
    fn sibling_arrays_of_objects_are_both_tabularized() {
        let input = r#"[[{"a":1},{"a":2}],[{"b":3},{"b":4}]]"#;
        let body = assert_roundtrip(input);
        // The outer array holds arrays (not objects), so it is not a table; each
        // inner array-of-objects becomes its own table block.
        assert_eq!(body.matches('#').count(), 2, "body: {body:?}");
    }

    #[test]
    fn array_of_objects_under_a_key_reconstructs() {
        let input = r#"{"results":[{"a":1},{"a":2}],"ok":true}"#;
        assert_roundtrip(input);
    }

    #[test]
    fn container_values_in_rows_reconstruct() {
        // Values that are objects/arrays render compactly as cells and round-trip.
        let input = r#"[{"a":{"p":1},"b":[1,2]},{"a":{"p":2},"b":[3,4]}]"#;
        assert_roundtrip(input);
    }

    #[test]
    fn a_mixed_array_declines_without_disabling_a_sibling_table() {
        // The `mixed` array carries two objects of one shape *and* a non-object
        // element. "All elements are objects" is a hard qualifying condition, not a
        // preference: a table row can only be built from an object, so planning such
        // an array would make emission fail at its non-object element and drag the
        // whole document down to passthrough — losing the table the qualifying
        // sibling array had already earned. Both flavours of non-object element are
        // covered: a scalar and a nested array.
        for mixed in [r#"[{"b":1},{"b":2},3]"#, r#"[{"b":1},{"b":2},[7]]"#] {
            let input = format!(r#"{{"good":[{{"a":1}},{{"a":2}}],"mixed":{mixed}}}"#);
            let body = assert_roundtrip(&input);
            assert_eq!(
                body.matches('#').count(),
                1,
                "exactly the `good` array is tabularized: {body:?}"
            );
            // The declined array survives as ordinary minified JSON, in place.
            assert!(
                body.contains(&format!(r#""mixed":{mixed}"#)),
                "body: {body:?}"
            );
        }
    }

    #[test]
    fn tied_shape_counts_keep_the_first_seen_header() {
        // Two shapes with two elements each: the winner is the one seen first, so the
        // header is `["a"]` and the `b` elements pay the deviating-row markup. Both
        // choices reconstruct identically, so only the exact body pins which shape was
        // hoisted — and with it the determinism guarantee that ties never depend on
        // map iteration order.
        let input = r#"[{"a":1},{"a":2},{"b":3},{"b":4}]"#;
        let body = assert_roundtrip(input);
        assert_eq!(body, "\n#4[\"a\"]\n+[1]\n+[2]\n*{\"b\":3}\n*{\"b\":4}\n");
    }

    #[test]
    fn the_most_frequent_shape_wins_even_when_it_appears_later() {
        // First appearance only breaks *ties*: a strictly more frequent shape takes the
        // header even though a rarer shape opened the array. Here `{a}` is seen first
        // but occurs once, so hoisting it would leave one plain row and three deviating
        // ones — and would in fact decline the array outright, since a header shape must
        // occur at least twice (its hash must, to be exact: see
        // `a_shape_hash_collision_merges_two_shapes_into_one_count`).
        let input = r#"[{"a":1},{"b":1},{"b":2},{"b":3}]"#;
        let body = assert_roundtrip(input);
        assert_eq!(body, "\n#4[\"b\"]\n*{\"a\":1}\n+[1]\n+[2]\n+[3]\n");
    }

    /// A tape node at `[start, end)`, for the synthetic sequences below.
    fn node(kind: NodeKind, start: u32, end: u32) -> Node {
        Node {
            kind,
            span: Span { start, end },
            depth: 0,
        }
    }

    #[test]
    fn value_end_fails_closed_on_a_key_in_value_position() {
        // `value_end` is asked where the value starting at `v` ends, so a `Key` node
        // there means the node sequence is not the shape the caller assumed. It must
        // fail closed — `None`, which aborts the render and degrades the document to
        // passthrough — rather than answer "the key is a one-node value": that would
        // emit the key lexeme as its own cell and shift every following member by one,
        // silently corrupting the row instead of declining.
        let nodes = [
            node(NodeKind::Key, 1, 4),
            node(NodeKind::Number, 5, 6),
            node(NodeKind::ObjectStart { members: 0 }, 7, 8),
            node(NodeKind::ObjectEnd, 8, 9),
        ];
        assert_eq!(value_end(&nodes, 0), None, "a key never starts a value");
        // Every other kind still answers: a scalar ends at itself, a container at its
        // matching end.
        assert_eq!(value_end(&nodes, 1), Some(1));
        assert_eq!(value_end(&nodes, 2), Some(3));
        // Out of bounds is also `None`, and never a panic.
        assert_eq!(value_end(&nodes, 4), None);
    }

    /// `render`'s span guard, reached. The module docs called every guard in the walk
    /// "unreachable by construction"; that holds for a tape and the input it was
    /// parsed from, which is the only pairing this crate ever passes, but the
    /// signature does not tie the two -- `render(tape, input)` takes them separately.
    /// Handed a tape and an unrelated shorter input, `analyze` still plans a table,
    /// because `shape_hash` skips a span it cannot resolve instead of failing, and
    /// the walk then reaches `span_str`, which declines. The document degrades to
    /// passthrough, which is what the guard is for.
    #[test]
    fn the_span_guard_is_reachable_with_a_tape_from_another_input() {
        let input = r#"[{"a":1},{"a":2}]"#;
        let t = tape_of(input);
        assert!(render(&t, input).is_some(), "the matched pair renders");
        assert_eq!(
            render(&t, ""),
            None,
            "an unrelated input hits the span guard"
        );
    }

    // -----------------------------------------------------------------------
    // Property tests.
    //
    // Every hand-written case above uses two or three elements, which leaves the
    // header's declared row count effectively untested: a body that emits only the
    // first three rows of an N-row array while still declaring N passes all of them.
    // These generators run the element count to 32 so that count is load-bearing.
    // -----------------------------------------------------------------------

    /// One generated element: ordered `(key lexeme, value lexeme)` pairs.
    type ObjectSpec = Vec<(&'static str, &'static str)>;

    /// Key lexemes the generator draws from. Sampling with repetition also produces
    /// objects with duplicate keys, which the encoder must preserve in order.
    const KEY_LEXEMES: &[&str] = &[
        r#""id""#,
        r#""name""#,
        r#""value""#,
        r#""nested""#,
        r#""flag""#,
        r#""with space""#,
        r#""esc\"aped""#,
        r#""""#,
    ];

    /// Value lexemes covering every JSON type: strings (empty, escaped, and one full
    /// of the delimiters the row splitter keys on), integer and float lexemes, the
    /// three literals, and nested arrays/objects — including a nested array of
    /// objects, which must stay compact inside a cell rather than become a table.
    const VALUE_LEXEMES: &[&str] = &[
        r#""""#,
        r#""plain""#,
        r#""with \"quotes\"""#,
        r#""back\\slash""#,
        r#""escaped\nnewline""#,
        r#""escaped\ttab""#,
        r#""unicode é \ud834""#,
        r#""punctuation ,:[]{}\\""#,
        "\"emoji \u{1F680}\"",
        "0",
        "-0",
        "42",
        "-17",
        "1.0",
        "3.14159",
        "1e3",
        "2.5e10",
        "-1.5E-7",
        "true",
        "false",
        "null",
        "[]",
        "{}",
        "[1,2,3]",
        r#"["a",null,false]"#,
        r#"{"p":1,"q":[true,{}]}"#,
        r#"[{"x":1},{"x":2}]"#,
        r#"{"nested":{"deep":["v",-0.5]}}"#,
    ];

    /// Where the generated array sits in the document. A table block is spliced in at
    /// the array's value position, so the wrapper decides what the decoder has to
    /// resume into after the block's last row — the boundary the row count guards.
    #[derive(Clone, Copy, Debug)]
    enum Wrap {
        /// The array is the whole document; the body ends right after the last row.
        Bare,
        /// Under an object key, so the block resumes into `,"ok":true}`.
        UnderKey,
        /// Twice inside an outer array: two blocks separated only by a comma line.
        Twice,
    }

    const WRAPS: &[Wrap] = &[Wrap::Bare, Wrap::UnderKey, Wrap::Twice];

    /// Render the generated elements as a JSON array lexeme.
    fn array_lexeme(objects: &[ObjectSpec]) -> String {
        let mut s = String::from("[");
        for (i, obj) in objects.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push('{');
            for (j, (key, value)) in obj.iter().enumerate() {
                if j > 0 {
                    s.push(',');
                }
                s.push_str(key);
                s.push(':');
                s.push_str(value);
            }
            s.push('}');
        }
        s.push(']');
        s
    }

    /// Place the array lexeme into its surrounding document.
    fn wrap_document(arr: &str, wrap: Wrap) -> String {
        match wrap {
            Wrap::Bare => arr.to_owned(),
            Wrap::UnderKey => format!(r#"{{"results":{arr},"ok":true}}"#),
            Wrap::Twice => format!("[{arr},{arr}]"),
        }
    }

    /// `n` objects (1..=32) sharing one ordered key list of 1..=5 keys, each with
    /// independently drawn values — the shape E2 tabularizes. Yields the document
    /// text and `n`, so the test can also demand that E2 fires when the array
    /// qualifies (`n >= 2`) instead of passing vacuously on a declined input.
    fn homogeneous_document() -> impl Strategy<Value = (String, usize)> {
        (
            prop_vec(select(KEY_LEXEMES), 1..=5),
            1usize..=32,
            select(WRAPS),
        )
            .prop_flat_map(|(keys, n, wrap)| {
                let width = keys.len();
                prop_vec(select(VALUE_LEXEMES), n * width).prop_map(move |values| {
                    let objects: Vec<ObjectSpec> = values
                        .chunks(width)
                        .map(|row| keys.iter().copied().zip(row.iter().copied()).collect())
                        .collect();
                    (wrap_document(&array_lexeme(&objects), wrap), n)
                })
            })
    }

    /// Arrays whose elements draw their key lists independently (0..=4 members each),
    /// so most have no shape occurring twice. This is the decline path — and, when
    /// two elements happen to coincide, the deviating-row path.
    fn heterogeneous_document() -> impl Strategy<Value = String> {
        (
            prop_vec(
                prop_vec((select(KEY_LEXEMES), select(VALUE_LEXEMES)), 0..=4),
                1..=32,
            ),
            select(WRAPS),
        )
            .prop_map(|(objects, wrap)| wrap_document(&array_lexeme(&objects), wrap))
    }

    proptest! {
        /// Homogeneous arrays of up to 32 elements must reconstruct to the canonical
        /// minified document, and E2 must actually fire whenever the array qualifies.
        #[test]
        fn prop_homogeneous_tables_reconstruct((doc, n) in homogeneous_document()) {
            let rendered = e2(&doc);
            if n >= 2 {
                assert!(rendered.is_some(), "E2 declined a qualifying array: {doc:?}");
            }
            if let Some(body) = rendered {
                assert_eq!(
                    reconstruct(&body),
                    compact(&doc),
                    "reconstruction mismatch for {doc:?}\nbody: {body:?}"
                );
            }
        }

        /// Heterogeneous arrays: E2 either declines or emits a table with deviating
        /// rows. Whichever it does, any body it produced must reconstruct.
        #[test]
        fn prop_heterogeneous_arrays_decline_or_reconstruct(doc in heterogeneous_document()) {
            if let Some(body) = e2(&doc) {
                assert_eq!(
                    reconstruct(&body),
                    compact(&doc),
                    "reconstruction mismatch for {doc:?}\nbody: {body:?}"
                );
            }
        }
    }
}
