# Cost benchmark

Counts the CPU instructions tokfold executes per input byte, for `compress` and
`expand`, on synthetic documents of about 100 KB and 800 KB. It answers one question:
does the cost per byte stay flat when the input grows? With `--latency` it times whole
processes instead, at about 10 KB, 100 KB and 800 KB.

## Running it

```sh
cargo build --release -p tokfold-cli
node bench/cost/cost.mjs            # print the table
node bench/cost/cost.mjs --check    # also exit 1 if a cost per byte more than doubles
node bench/cost/cost.mjs --latency  # wall-clock time; run it on a quiet machine
```

It needs Node 18.3 or later and, except with `--latency`, an instruction counter:
`/usr/bin/time -l` on macOS, `valgrind` on Linux. Counting is not supported on other
systems. CI's `bench-tools` job runs the `--check` form on Linux on every push and pull
request.

An unreadable, zero or imprecise instruction count makes the command exit 2. The same
applies when subtracting startup leaves zero or fewer instructions for an operation.
In both cases the benchmark stops before printing a growth comparison.

## Results

Instructions per byte of the JSON document, startup subtracted. Default-feature release
build of 0.0.2, macOS on Apple silicon, 2026-12-24, lowest of three runs:

| Operation | 100 KB | 800 KB |
|---|---:|---:|
| `compress --profile balanced` | 220 to 827 | 218 to 816 |
| `compress --profile aggressive` | 223 to 1400 | 219 to 1387 |
| `expand --rendering` | 27 to 59 | 26 to 58 |
| `expand` of an archive | 33 to 35 | 32 to 34 |

Each range covers the six documents. The most expensive is `distinct`, records that each
hold a different 64-character string. Starting the process (`tokfold --version`) took
about 18 million instructions, which is more than `expand` spends on 100 KB.

## What the numbers do not say

- **They are not latency.** `--latency` measures that, on your machine; no result of it
  is recorded here. Time also depends on the processor, its caches and what else the
  machine is doing. Instructions are counted because they vary far less with load.
- **They are not comparable across counters.** macOS counts what the processor retired,
  valgrind what it simulated, and the two run different machine code.
- **A flat cost here is not a proof.** It holds for these shapes at these two sizes. A
  shape that is not in the list can still behave differently.
- **`--check` does not catch a slowdown that is the same at both sizes.** It compares a
  build with itself, so that a new compiler or processor does not turn it red.

## The documents

`lib/cost.mjs` builds them from a fixed seed and word list: uniform records, sparse
records, records of distinct strings, records that share no key, one object with
thousands of keys, and JSON Lines. They hold no data from any real system or person.

## Tests

```sh
node --test bench/cost/tests/*.test.mjs
```

They use a made-up counter, so they need no build. One feeds the check a quadratic cost
and expects it to fail.
