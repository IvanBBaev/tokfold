# The tokfold formats

tokfold writes two things: a **rendering**, the text a model reads, and an
**archive**, the bytes that give the original input back. This page describes both
well enough to write a reader in another language. It covers rendering version 1 (the
`1` in `#tkfd1`) and archive version 1.

The examples are checked: `tests/format_doc.rs` in this crate reads them from this
file, compares them with what the crate writes, and decodes them. Where this page and
the code disagree, the code is right and the page has a bug; please report it.

Which one to use:

- To get the input back **byte for byte**, keep the archive. Its reader checks a
  SHA-256 of the original.
- A rendering gives back the same JSON **values**, not the same bytes: whitespace
  between tokens is gone. It carries no checksum, so a rendering edited into another
  well-formed one decodes, to whatever it now says.

## Renderings

A rendering is UTF-8 text. If tokfold changed the input, the first line is a sentinel,
`#tkfd1 <tag>`, ended by one LF. JSON never starts with `#`, so a text without a
sentinel is the input itself, passed through.

| Tag | Encoder id | Body |
|---|---|---|
| none | 0 | the input, unchanged: one JSON document, or JSON Lines |
| `min` | 1 | minified JSON |
| `tbl` | 2 | minified JSON with tables |
| `refs` | 3 | a legend, then a `grid` body or minified JSON |
| `jsonl` | 4 | a JSON Lines input as one array, with tables |
| `grid` | 5 | minified JSON with grids |

What each one keeps:

- The spelling of numbers, the order of keys and duplicate keys are kept by every
  encoder.
- String escapes are kept as written by every encoder except `min`, which may rewrite
  an escape to an equivalent one (`"\u00e9"` to `"é"`).
- A JSON Lines input decodes to one array of its records. Blank lines are not kept.

tokfold 0.0.1 wrote a different first line, `⟦tkfd:v1:<tag>⟧`, with the tag `raw`,
`min` or `tbl`. An input it could not parse as one JSON document, JSON Lines included,
it printed unchanged, with no first line. Builds after 0.0.1 and before `#tkfd1` also
wrote the tag `jsonl`. The bodies read the same way; `raw` is the unchanged input.

### `min`

The document with the whitespace between its tokens removed.

<!-- format-example: min balanced -->
```json
{
    "service": "api",
    "ports": [
        80,
        443
    ],
    "owner": {
        "team": "core",
        "mail": null
    }
}
```

```text
#tkfd1 min
{"service":"api","ports":[80,443],"owner":{"team":"core","mail":null}}
```

### `grid`

Minified JSON in which an array of objects may be replaced, where it stands, by a
block. Minified JSON contains no raw LF, so an LF always belongs to a block:

```text
<LF>
#<N>[<column>,<column>,…]<LF>
<row><LF>            exactly N rows
```

The JSON resumes right after the LF of the last row. Nothing else marks the end: count
the rows. Only the outermost array on a path becomes a grid, so a cell never contains
one.

A **column** is `<path>`, or `<path>=<cell>` when every plain row has that same cell.
A path is one or more key segments joined by `.`; more than one means nested objects,
so `user.name` is the key `name` inside the key `user`. A segment is written without
quotes if it matches `[A-Za-z_][A-Za-z0-9_-]*`, and otherwise as the JSON string it was
in the input. A key that contains a dot is therefore always quoted.

In a header no two columns have the same path, and no column's path goes on below
another column's path: `a` and `a.b` are never both columns, and neither are `a` and `"a"`,
which name one key. The columns below one key stand next to each other, so
`a.b,c,a.d` is not a header. A reader refuses a header that breaks either rule. A
column `<path>=~` adds nothing to any row and is left out of both rules.

A **cell** is a JSON value in minified form, or `~` when the element does not have that
key.

A **row** is one of:

- `+<cell>,<cell>,…`: one cell for each column without a `=`, in header order. If every
  column has a `=`, the row is `+` alone.
- `*<object>`: the element as minified JSON, used when its keys do not follow the
  header's order or one of them is repeated.

To rebuild a `+` row, take each column's cell, from the header if it has a `=`, drop
those that are `~`, and nest the rest by path in header order. A nested object whose
cells are all `~` was absent; an empty object is never split into columns.

<!-- format-example: grid balanced -->
```json
{"rows":[
  {"id":0,"state":"open","user":{"name":"ana","mail":"ana@example.com"}},
  {"id":1,"state":"open","user":{"name":"ben","mail":"ben@example.com"},"note":"late"},
  {"id":2,"state":"open","user":{"name":"cho","mail":"cho@example.com"}},
  {"id":3,"state":"open","user":{"name":"dia","mail":"dia@example.com"}}
]}
```

```text
#tkfd1 grid
{"rows":
#4[id,state="open",user.name,user.mail,note]
+0,"ana","ana@example.com",~
+1,"ben","ben@example.com","late"
+2,"cho","cho@example.com",~
+3,"dia","dia@example.com",~
}
```

A document that is itself an array starts its body with the block's LF, which shows as
an empty line. Here the third element has its keys in another order:

<!-- format-example: grid-deviating balanced -->
```json
[
  {"id":0,"na me":"row 0","v w":0},
  {"id":1,"na me":"row 1","v w":3},
  {"na me":"row 2","id":2,"v w":6},
  {"id":3,"na me":"row 3","v w":9},
  {"id":4,"na me":"row 4","v w":12},
  {"id":5,"na me":"row 5","v w":15}
]
```

```text
#tkfd1 grid

#6[id,"na me","v w"]
+0,"row 0",0
+1,"row 1",3
*{"na me":"row 2","id":2,"v w":6}
+3,"row 3",9
+4,"row 4",12
+5,"row 5",15
```

### `tbl` and `jsonl`

The same kind of block with a simpler header and bracketed rows:

```text
<LF>
#<N>[<key>,<key>,…]<LF>
<row><LF>            exactly N rows
```

The header is a JSON array of the keys. A row is `+[<value>,…]`, one value for each
key, or `*{…}`, the element as minified JSON, when its keys are not exactly the
header's, in that order. There are no paths, constant columns or `~`.

`tbl` is a JSON document. This one is only decoded by the test, because `grid` is the
smaller choice for this input:

<!-- format-example: tbl decode-only -->
```json
{"rows":[{"id":1,"ok":true},{"id":2,"ok":false},{"id":3}]}
```

```text
#tkfd1 tbl
{"rows":
#3["id","ok"]
+[1,true]
+[2,false]
*{"id":3}
}
```

`jsonl` is a JSON Lines input, read as an array of its records. An input is taken as
JSON Lines only if it is not one JSON document, has at least two records, and has
exactly one JSON value on every line that is not blank. A blank line holds nothing but
spaces, tabs and carriage returns.

<!-- format-example: jsonl balanced -->
```json
{"time": "2026-01-01T00:00:00", "level": "info", "message": "started 0"}
{"time": "2026-01-01T00:00:01", "level": "info", "message": "started 1"}
{"time": "2026-01-01T00:00:02", "level": "info", "message": "started 2"}
{"time": "2026-01-01T00:00:03", "level": "info", "message": "started 3"}
{"time": "2026-01-01T00:00:04", "level": "info", "message": "started 4"}
{"time": "2026-01-01T00:00:05", "level": "info", "message": "started 5"}
```

```text
#tkfd1 jsonl

#6["time","level","message"]
+["2026-01-01T00:00:00","info","started 0"]
+["2026-01-01T00:00:01","info","started 1"]
+["2026-01-01T00:00:02","info","started 2"]
+["2026-01-01T00:00:03","info","started 3"]
+["2026-01-01T00:00:04","info","started 4"]
+["2026-01-01T00:00:05","info","started 5"]
```

### `refs`

Written only by the `aggressive` profile. String values that repeat are moved to a
legend, and each occurrence becomes a reference. After the sentinel come:

1. an explanation for the model, always this line:
   `#refs a value "$N" is a reference: replace it with entry N (from 0) of $= before reading the data`
2. the legend, `$=` followed by a JSON array of strings, on one line;
3. the body: a `grid` body, or minified JSON if it contains no LF.

In the body, look at string **values** only, never at keys:

- `"$0"`, `"$1"`, … (one `$`, then an index with no leading zero) is that entry of the
  legend.
- A value that had such a shape in the input, one or more `$` and then only digits, was
  written with one more `$`. Remove one: `"$$5"` stands for `"$5"`.
- Every other value stands for itself. Legend entries are not themselves escaped.

<!-- format-example: refs aggressive -->
```json
[
  {"n": 0, "by": "9f2c41d07ab8e6135c0d4be2917fa368", "for": "9f2c41d07ab8e6135c0d4be2917fa368"},
  {"n": 1, "by": "03be7d15c9f6482ab07e51d3c86a2f94", "for": "9f2c41d07ab8e6135c0d4be2917fa368"},
  {"n": 2, "by": "9f2c41d07ab8e6135c0d4be2917fa368", "for": "03be7d15c9f6482ab07e51d3c86a2f94"},
  {"n": 3, "by": "03be7d15c9f6482ab07e51d3c86a2f94", "for": "03be7d15c9f6482ab07e51d3c86a2f94"},
  {"n": 4, "by": "9f2c41d07ab8e6135c0d4be2917fa368", "for": "9f2c41d07ab8e6135c0d4be2917fa368"}
]
```

```text
#tkfd1 refs
#refs a value "$N" is a reference: replace it with entry N (from 0) of $= before reading the data
$=["9f2c41d07ab8e6135c0d4be2917fa368","03be7d15c9f6482ab07e51d3c86a2f94"]

#5[n,by,for]
+0,"$0","$0"
+1,"$1","$0"
+2,"$0","$1"
+3,"$1","$1"
+4,"$0","$0"
```

### What the crate's own reader also does

`tokfold_core::decode`, and `tokfold expand --rendering` on the command line, return
minified JSON for a rendering as `compress` wrote it, except for a passthrough
rendering, which comes back as written: one document as the whole text,
JSON Lines as `[`, then every line that is not blank as written without its LF
(spaces, tabs and a CR included), joined by `,`, then `]`. The reader accepts a
rendering whose final newline was trimmed or added on the way, except a `grid` or
`refs` text that then ends in a digit: the number may have been cut, so it is refused.
What was added can come back with the document: a `min` rendering comes back as its
body, a newline added after its end included. It limits the size and the nesting of
what it reads and writes. A reader for untrusted text should do the same, because a
short reference can stand for a long string many times over.

## Archives

All integers are little-endian.

| Field | Size | Value |
|---|---|---|
| magic | 4 | `TKFD` |
| version | 1 | `1` |
| encoder id | 1 | `0`: the payload is the input itself |
| tokenizer id | 2 | `0` |
| flags | 2 | `0` |
| original length | 1 to 10 | length of the input in bytes, unsigned LEB128 |
| checksum | 32 | SHA-256 of the input |
| payload | the rest | |

**Every archive written so far has encoder id `0`, and its payload is the input
itself**, whichever encoder made the rendering. The payload is not compressed: an
archive is the size of the input plus its header.

A reader should refuse:

- another magic, or a version other than 1;
- an encoder id other than `0`, the only one written. The table under "Renderings"
  gives ids 1 to 5 to renderings, but no archive payload is defined for them, and this
  crate's reader refuses every id but `0`;
- a tokenizer id or a flag other than `0`. Bits 0 to 2 of the flags have names in the
  code and no writer; bits 3 to 15 are reserved;
- an LEB128 length that is longer than it needs to be, or does not fit in 64 bits;
- a payload whose length or SHA-256 does not match the header.

The checksum has no key. It finds damage, not tampering: whoever can change the payload
can change the checksum too.

The archive of the seven bytes `{"a":1}`:

<!-- format-archive -->
```text
54 4b 46 44                                        magic
01                                                 version
00                                                 encoder id
00 00                                              tokenizer id
00 00                                              flags
07                                                 original length
01 5a bd 7f 5c c5 7a 2d d9 4b 75 90 f0 4a d8 08    checksum
42 73 90 5e e3 3e c5 ce be ae 62 27 6a 97 f8 62
7b 22 61 22 3a 31 7d                               payload
```

## Conformance fixtures

`tests/conformance/` in this crate holds cases for a second reader: renderings to
decode, archives to restore, and texts and archives to refuse. `manifest.json` there
lists them, as a JSON array with one object per case. A file name in it is relative to
its directory. The files are compared byte for byte: git does not convert their line
ends, and the crate's package carries them. `tests/conformance.rs` checks every case
against this crate.

| Field | Value |
|---|---|
| `id` | the name of the case, unique |
| `case` | `decode`, `refuse-rendering` or `refuse-archive` |
| `source` | in a `decode` case, what wrote the rendering: `compress` (this crate; the test writes it again and compares), `0.0.1` (the released 0.0.1), `a21a26a` (the commit of that name, which came after 0.0.1 and before `#tkfd1`; 0.0.1 refused JSON Lines) or `hand` |
| `profile` | in a `compress` case, the profile it was written under: `conservative`, `balanced` or `aggressive` |
| `input` | the original input. A name that ends in `.jsonl` is JSON Lines |
| `encoder` | the encoder id of the rendering, from the table under "Renderings" |
| `rendering` | the rendering |
| `decoded` | the JSON this crate's reader returns for the rendering |
| `archive` | the archive of the input; in a `refuse-archive` case, the archive to refuse |
| `rule` | the rule of this page that the rendering or archive breaks |
| `error` | the message this crate's reader refuses it with |
| `about` | what the case shows |

A reader passes a `decode` case when it reads the rendering to the same JSON values as
`decoded`: the same arrays, the keys of every object in the same order with their
duplicates, every number spelled the same, strings equal in the characters they stand
for, whitespace between tokens ignored. `decoded` holds the input's values in that
sense; for a JSON Lines input they are the array of its records. Where a case names an
archive, the archive restores `input` byte for byte. A `hand` case is a rendering of
another case with its final newline removed or one added.

A reader passes a `refuse-rendering` or `refuse-archive` case when it refuses it. The
`error` is what this crate says; another reader need not say the same. Each refused
archive is the archive of `{"a":1}` above with the one change its `rule` names. Each
refusal is made to break one rule; together they are examples, not every text a reader
must refuse.

The `compress` cases pin what this crate writes. Another writer need not write the same
bytes, because which encoder wins depends on a token estimate; what it writes must
decode, by this page, to its input's values.

## Versions

Archives written by 0.0.1 use this same layout and still open. Both numbers are
separate from the crate's version. A change that makes this page wrong for text or
bytes already written needs a new number.
