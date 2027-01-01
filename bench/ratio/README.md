# Ratio benchmark

Measures bytes and tokens before and after tokfold, for each document of a
synthetic corpus and each profile. It shows which shapes shrink, which are left
alone, and which get longer. When a profile uses more tokens, **Token increases**
lists the document, profile, encoder, extra tokens and signed byte change.
A smaller byte count can still cost more tokens.

A successful `stats` response must describe the measured input and provide
valid counts for the selected tokenizer. All profiles that accept a document
must agree on its initial token count. A malformed response stops the run
with exit code 2 before it writes reports or replaces an expected result.

## Running it

```sh
cargo build --release -p tokfold-cli --features tiktoken
node bench/ratio/bench.mjs            # print the tables, write target/ratio/
node bench/ratio/bench.mjs --check    # also compare with expected.json; exit 1 on drift
```

CI's `bench-tools` job runs the `--check` form on every push and pull request, so a
change that moves a number has to commit the new `expected.json` with it.
The expected file must contain a JSON object with arrays for `corpus.documents`
and `results`. If either list is missing or stored as an object with numeric keys,
`--check` exits with code 2 before measuring the corpus or writing output files.
Keep the expected file separate from the report, results and corpus files.
`--check` exits with code 2 before writing those files if one points to the
baseline, including through a symbolic link or hard link. Use another `--out`
directory to compare against a previous run.
`--update` also exits with code 2 if `--expected` points to a generated
file. A new baseline need not exist yet. The benchmark checks the planned
paths before measuring and compares the files again before writing the
baseline. A collision visible only after file creation leaves the generated
files in place.
All modes also refuse to overwrite the binary being measured, even through
a symbolic link or hard link. This includes the expected file with `--update`.

It needs Node 18.3 or later and no packages. `--help` lists every option.

A run writes the following to `--out` (default `target/ratio/`, ignored by git):

- `report.md`: the tables printed on standard output;
- `results.json`: the same numbers, with the corpus version and hash, the
  tokenizer, the tokfold version, the binary's SHA-256, and the repository HEAD
  with whether the tree was dirty. HEAD is the checkout the script ran in; nothing
  proves the binary was built from it;
- `corpus/`: the exact input documents.

The output has no timestamp: the same binary and checkout give the same bytes.

## What the numbers do not say

- **The corpus is synthetic.** The ratios describe these documents and say nothing
  about any given workload. `tokfold bench` measures your own transcripts.
- **The tokenizer is not Claude's.** `o200k` is a GPT vocabulary. Claude's token
  counts differ, and a small gain or loss here may be the opposite there.
- **There is no headline number.** An average would only describe the mix of
  documents chosen for the corpus.
- **There are no latency numbers.** They depend on the machine, so they could not be
  checked against a committed file. [`bench/cost`](../cost/README.md) counts CPU
  instructions per input byte instead.
- **Fewer tokens is not better understanding.** `bench/comprehension` tests whether
  models read the renderings.

## Reading the tables

Each cell gives the size after, the encoder that won and the change.

- `passthrough`: no encoder passed tokfold's gate, so the text is unchanged.
- `declined`: the input is not JSON or JSON Lines. `compress` forwards it unchanged;
  `stats` gives no token counts for it, so none are shown.
- `LOSS`: the rendering is larger than the input. In tokens this can happen because
  tokfold picks an encoder by its own estimate, not by `o200k`. Corpus version 1 has
  none.

The `-min` and `-pretty` documents of a pair hold the same data. For pretty-printed
input much of the saving is plain minification, which any JSON library can do: the
`conservative` column shows that part.

A build without the `tiktoken` feature cannot count `o200k` tokens. The run then
uses tokfold's own estimate and says so in the report. `--check` refuses to compare
the two.

## The corpus

`lib/corpus.mjs` builds it from a fixed seed and word lists. It holds no data from
any real system or person. It covers tool results (from the comprehension harness),
uniform and sparse records, nested objects, a deep configuration object, lists of
unrelated shapes, integer rows, repeated long strings, JSON Lines logs, random
strings, small payloads, prose and a plain text log.

`expected.json` holds the corpus version and hash, the tokenizer and every result.
It leaves out the binary hash, version and commit, which change without changing a
result.

- After an intended encoder change, run with `--update` and review the diff.
- After any change to the corpus, also raise `CORPUS_VERSION`. Results from
  different corpus versions are not comparable.

## Tests

```sh
node --test bench/ratio/tests/*.test.mjs
```

They use a fake `tokfold`, so they need no build. One test checks that the corpus
still matches the hash in `expected.json`.
