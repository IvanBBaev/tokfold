# Contributing to tokfold

Bug reports, questions and pull requests are welcome. For anything that changes the
rendering format, the archive format or a public API, open an issue first: those
changes affect text and archives that already exist.

**A suspected security problem does not belong in a normal issue.** Follow
[SECURITY.md](SECURITY.md).

## Reporting a bug

A useful report has the smallest input that shows the problem, the exact command or
API call, what you expected and what happened. Tool outputs often hold tokens, names
and internal URLs, so replace them before you post; if the bug disappears when you do,
say so instead of posting the original.

`tokfold --version` does not tell a local build from a released one, so say where the
binary came from: npm, or a commit you built.

## Building

You need Rust, and Node.js for the npm launcher and the benchmark harnesses. The
minimum supported Rust version is 1.85. `rust-toolchain.toml` selects the current
stable, so a feature newer than 1.85 (let-chains, for example) compiles locally and
fails in CI.

```sh
cargo build --workspace
cargo test --workspace --all-features
```

## Before you open a pull request

CI runs these, among others:

```sh
cargo fmt --all --check
cargo fmt --manifest-path fuzz/Cargo.toml --check
cargo fmt --manifest-path wasm-probe/Cargo.toml --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps
cargo deny check
node --test npm/tests/*.test.js
```

`fuzz/` and `wasm-probe/` are workspaces of their own, which is why each has its own
formatting line.
`cargo deny` is a separate install (`cargo install cargo-deny --locked`).

To test against the minimum version:

```sh
cargo +1.85 test --workspace --all-features --target-dir target/msrv
```

### If you change an encoder

- Every rendering has to decode to the values it was made from, and an archive has to
  give back the input byte for byte. Add a test with an input that reaches your change.
- [FORMAT.md](crates/tokfold-core/FORMAT.md) describes both formats; keep it true.
- Old renderings and archives have to keep decoding. The files in
  `crates/tokfold-core/tests/golden/` are fixed: add new ones, never edit old ones.
- The committed benchmark results will move. Build with the real tokenizer, look at
  the drift, and commit the new `bench/ratio/expected.json` if it is what you meant:

  ```sh
  cargo build --release -p tokfold-cli --features tiktoken
  node bench/ratio/bench.mjs --check
  node bench/ratio/bench.mjs --update
  ```

- CI also compares `tokfold-core` as wasm32 with the native build. To reproduce a red
  `wasm32-digest` job, run the commands at the top of
  [wasm-probe/compare.mjs](wasm-probe/compare.mjs).

### If you change a parser or a decoder

Run the fuzz target that covers it. [fuzz/README.md](fuzz/README.md) lists the targets,
the pinned toolchain and the commands.

### Dependencies

`deny.toml` bans network and async-runtime crates on purpose: tokfold makes no network
calls. A new dependency needs a reason in the pull request.

## Documentation

Write down what you measured, with the command that measures it. A number or an "always"
in the docs that nobody ran is treated as a bug here. If your change makes a sentence
elsewhere false, fix that sentence in the same pull request, and add a line to the
`[Unreleased]` section of [CHANGELOG.md](CHANGELOG.md), creating the section if it is
not there.
