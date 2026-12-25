# npm distribution

This directory is the npm side of `tokfold`. It ships the **CLI binary**, not the
engine: `npm i -g tokfold` gives you the `tokfold` command, built from the same
crate as `cargo build -p tokfold-cli` but not the same artefact. `release.yml`
builds `--package tokfold-cli --release --locked --target "$TARGET"` with
`profile.release.strip="symbols"`; a bare `cargo build -p tokfold-cli` is an
unstripped debug build for the host. The sizes separate them: 5 198 424 bytes
for the debug build of commit `181ec00` in this repository against 981 675 bytes
unpacked for `tokfold-darwin-arm64` 0.0.1 on the registry (the debug figure
measured 2026-10-14, the registry one 2026-10-03). Those
two are a file against a four-file package; the `bin/tokfold` inside that package
is 968 480 bytes, and the release build of commit `181ec00` — built with
`release.yml`'s own flags, `--target aarch64-apple-darwin --locked` included — is
1 261 984 bytes without the `strip` config and 1 002 928 with it (measured
2026-10-14), so most of the gap is `--release`
and not `strip`. Those two numbers are the step's: dropping `--target` gives
1 262 112 and 1 002 960 from the same sources, so a size is a claim about the flags
that produced it. A release size is reproducible from the commit alone —
`git archive 181ec00 | tar -x -C <dir>` followed by the same flags gives those bytes
in any directory — but a **debug** size is not, because a debug binary embeds the
absolute path it was built at. One command (`cargo build -p tokfold-cli`) on that one
commit gave 5 198 424 bytes in this repository, 5 245 736 and 5 247 416 in two scratch
directories, and 5 267 816 in a third whose path is 34 characters longer than the
first of those (all measured 2026-10-14, macOS Darwin 27.0.0 arm64, rustc 1.97.0), so
a debug size is a claim about the directory too. Until that date this paragraph read
5 254 392 for "the debug build on this machine", which is none of those four.
Neither is the 968 480 published for 0.0.1, and neither can be: that
binary was built from a different commit (`tokfold-darwin-arm64` 0.0.1 records
`gitHead` `81c7681`), by a different toolchain, on a GitHub runner.
There are no JavaScript bindings to the
engine here and none are planned in this directory — that would be a native addon,
a different product with its own public surface to support.

Nothing in this directory is compiled or published by `cargo`. It is invisible to
the Rust build: no crate lists it, and every crate manifest carries an explicit
`include` allow list, so `cargo package` cannot pick it up by accident.

## Layout

```
npm/
  tokfold/                     the package a user installs
    package.json               declares optionalDependencies on the five platform packages
    bin/tokfold                the launcher (JS); npm links this onto PATH
    lib/resolve.js             platform -> package mapping, and the error messages
  platforms/
    darwin-arm64/              one package per target; each holds one binary
    darwin-x64/
    linux-x64-gnu/
    linux-arm64-gnu/
    windows-x64/
  tests/                       the launcher's test suite; not part of any package
```

## Tests

```sh
cd npm/tests && node --test
```

`npm/tests/` covers `bin/tokfold` and `lib/resolve.js`: the platform table against
the directories in `platforms/`, the musl refusal, the missing-package path, the
launcher's exit-code and signal contract, and what each of the six packages would
actually publish. `.github/workflows/ci.yml` runs it on every pull request and on
every push to `main` — pushes to other branches run nothing — across Node 18 and
22 on Linux, and Node 22 on Windows and macOS.

The three operating systems are not redundancy. Windows is the only host where
`lib/resolve.js` takes its `.exe` branch for real, and the only one where the
packaging test has to go through a shell to reach `npm.cmd`; macOS is the only
non-Linux host that exercises the launcher's exit-code and signal contract,
because it is the only one where the stand-in binary runs. It is not the only
non-Linux host that spawns the launcher: Windows does that for real on every
failure path it reaches. What `SKIP` takes there is each test that needs a child
that runs, so signals, orphan reaping and inherited descriptors are measured on
Linux and macOS alone — and they are kernel behaviour rather than something Linux
can vouch for on macOS's behalf. The same holds between Node versions, and the
matrix has no macOS leg on Node 18: an intermittent hang of the launcher measured
only on macOS with Node v18.20.8 is therefore invisible to CI.
`npm/tokfold/README.md` has the measurement under "Known issue"; no fix has been
chosen.

What Windows skips is narrower than it looks. The tests that need the launcher
to *succeed* are skipped there, because the stand-in binary is a `#!/bin/sh`
script Windows cannot exec — so the exit-code and signal contract is verified on
Linux and macOS. Nearly every test in which the launcher is supposed to fail
runs on all three, because those paths do not reach the stand-in: an unsupported
platform, a platform package that is not installed, and a binary that cannot be
started all end before there is a child process, and those are the paths a user
is most likely to hit.

Two of them are exceptions, and both are named in the suite rather than left to
be inferred. A binary whose execute bits are cleared is skipped on Windows,
which does not decide execution by mode bits at all, so staging an EACCES there
would be testing the fixture rather than the launcher — the aggregate
"no launcher-level failure exits anything but 1" test therefore pins six
fixtures on Linux and macOS and five on Windows. A truncated binary is skipped
wherever the host starts it anyway, for the reason in the next paragraph.

Two of those deserve naming, because they are the reason the `spawn` call is
wrapped in a `try`. Node reports most start-up failures on the asynchronous
`error` event but throws the rest synchronously, so "the file is there and the
kernel will not run it" arrives by a different route than "the file is not
there". The suite covers both: a plain file where `bin/` should be, which every
platform reports the same way, and a truncated ELF. The second one is probed for
first and skipped when the probe says the host started it anyway — glibc's
`execvp` retries an `ENOEXEC` through `/bin/sh`, so on a glibc Linux a corrupt
binary begins life as a shell script instead of failing, and asserting a
launcher-level failure there would be asserting something untrue.

Two constraints on anything added there. It imports **nothing from outside
Node's standard library** — six builtins today (`node:assert/strict`,
`node:child_process`, `node:fs`, `node:os`, `node:path`, `node:test`) plus the
local `./fixtures.js`. The constraint is "no third-party package", not that
list: an enumeration here is a claim about every import in `npm/tests/`, and
the two this sentence used to name were already four short. The packages in
this directory ship zero dependencies, and a `node_modules` under `npm/` would be a regression in the thing
being tested, so there is no lockfile and nothing to install. And it lives *beside*
`tokfold/` rather than inside it, so no `files` entry can reach it and no test file
can end up in the published tarball.

That second one is asserted rather than assumed. `packaging.test.js` runs
`npm pack --dry-run` in all six package directories and checks the file list against
an allow list — an allow list rather than an exact set, because a release run stages
a binary and copies two licence files in before packing, so the exact set is
different in CI from what a checkout produces. It also asserts the launcher tarball
still contains the two files it exists to ship, since an allow list on its own is
satisfied by an empty package.

Run it with **no path argument, from inside the directory**: `cd npm/tests &&
node --test`, or pass a glob: `node --test npm/tests/*.test.js`. Both ran all 76
tests on Node v18.20.8, v20.20.2 and v22.23.2 (measured on macOS). Naming the
directory is not portable, because whether it works depends on the Node version:
from the repository root, `node --test npm/tests` (with or without the trailing
slash) ran all 76 on Node v18.20.8 and v20.20.2, and on v22.23.0 and v22.23.2
handed the directory to the module loader instead and died with `Cannot find
module .../npm/tests` before a single test ran (all measured on macOS). The
release in between where it changed was not bisected.

The launcher is spawned as a real process against a stand-in binary
(`fake-tokfold.sh`), because exit codes, signals and inherited descriptors are not
observable from inside the module. Non-host platforms are simulated by redefining
`process.platform`, `process.arch` and `process.report` from outside the launcher —
in-process for the resolver tests, via `node --require` for the process-level ones.
Nothing in `tokfold/` has a hook, flag or export that exists for the tests.

## The launcher relays shutdown signals to the binary

`bin/tokfold` spawns the binary **asynchronously** and forwards `SIGINT`,
`SIGTERM`, `SIGHUP`, `SIGQUIT` and `SIGUSR1` to it. `spawnSync` would be shorter and is
wrong: it blocks the event loop for the whole life of the child, so no signal
handler can run while the child is alive — and with no handler installed, a signal
sent to the launcher alone gets its default disposition and kills the launcher on
the spot, leaving the binary running, reparented to init, still holding the
caller's fds 0/1/2.

That is what `timeout`, a cancelled CI job, systemd with `KillMode=process`, and
any parent calling `child.kill()` on a pid all do. For `tokfold mcp` it means an
orphaned protocol server holding a client's pipes open after the client believes
it killed the session. `Ctrl-C` never showed it, which is why it went unnoticed:
a terminal interrupt goes to the whole foreground process group, so the binary was
signalled directly and died on its own.

The relay covers five signals, not every signal, so the launcher can still end
before the binary. `SIGKILL` cannot be caught by any launcher. Other signals sent
to the launcher's pid alone get Node's disposition, not the kernel's: `SIGUSR2`
and `SIGALRM` were measured to kill it and leave the binary running, while
`SIGPIPE` and `SIGXFSZ` are ignored by Node, so both keep running. `SIGUSR1` is
relayed for a reason of its own: with no listener, Node does not die of it but
opens its inspector on `127.0.0.1:9229` — the published `0.0.1` launcher does
that, measured on Node 20 and 22 — and a listener suppresses it, from the point the
launcher's script installs it: a `SIGUSR1` landing while Node is still booting opens
the inspector anyway, or kills the launcher by the kernel default if it lands earlier
still, in both cases before any binary exists (an inspector opened then stays open
while the launcher goes on to start the binary). Everything in this paragraph
assumes the caller left each signal at its default: a signal the caller ignores is
not ignored through the launcher, so `nohup tokfold mcp &` dies on a hangup the
binary run directly survives — `npm/tokfold/README.md` has the measurement, and the
`0.0.1` launcher does the same. Each of the five
is tested — `launcher.test.js` signals the launcher's pid alone and asserts the
binary is gone afterwards. The four shutdown-signal tests would fail against the
`spawnSync` launcher of commit `81c7681`, which was never published: signalled that
way with the binary held, it left the binary running for `SIGTERM`, `SIGINT`,
`SIGHUP` and `SIGQUIT` alike (measured on macOS, Node v22.23.2). The published
`0.0.1` launcher (commit `87fb332`) already relays those four, and in the same
measurement took the binary with it for each; it has no listener for `SIGUSR1`.

Two smaller things in the same file, for the same reason of being frozen once
published. Its own error messages go through `fs.writeSync(2, …)` rather than
`process.stderr.write`, which is documented as *asynchronous* when stderr is a TTY
on Windows and would let `process.exit` discard the one explanation the user gets.
And `lib/resolve.js` resolves `<pkg>/package.json` and joins to `bin/tokfold`
rather than resolving the binary's subpath directly, so a future `exports` field in
a platform package cannot intercept the lookup.

## Why five extra packages instead of one

A single package would have to carry every platform's binary, so every user would
download all five to run one. The split is the standard answer (esbuild, biome,
swc use it): each platform package declares `os` and `cpu`, the main package lists
all five under `optionalDependencies`, and npm installs **only** the one that
matches the machine. The other four are skipped before download.

`optionalDependencies` rather than `dependencies` is what makes an unsupported
platform a clean failure: the install still succeeds, and the launcher explains
what happened when you run it. Under `dependencies`, `npm install` itself would
fail on any platform not in the list.

## Why the versions are pinned exactly

The main package depends on `"tokfold-darwin-arm64": "0.0.2"` — no caret, no
tilde. The launcher and the binary are two halves of one release: a semver range
would let npm pair a new launcher with an old binary from a cache, and the failure
would look like a tokfold bug rather than a resolution artefact. Every package in
this directory carries the same version, and `.github/workflows/release.yml`
refuses to publish if any of them disagrees with `[workspace.package].version` in
the root `Cargo.toml`.

## The binaries are not in this repository

Each `platforms/*/` directory has no `bin/` until a release run builds one. The
release workflow cross-compiles the five targets, drops each binary into the
matching directory, and publishes. A checkout of this repository therefore cannot
publish a working package by hand, which is deliberate — the workflow verifies the
binary exists and refuses to publish an empty package.

Four of the five are executed before they are published: the three native legs run
a compress/expand round trip on the runner that built them, and the aarch64 Linux
binary runs the same round trip under `qemu-user-static` against the cross sysroot
the linker step already installs. Only `darwin-x64` ships unexecuted — the macOS
runners are arm64 and Rosetta is not guaranteed to be present. Emulation is
invoked explicitly rather than through `binfmt_misc`, so the step does not depend
on whether the runner image has the handlers registered.

That is the workflow as it stands, and it was not retroactive. The four `0.0.1` platform
packages that went out in the first release run were built before the aarch64
smoke test existed, when the step was gated on `if: matrix.native` — so CI has
never executed the published `0.0.1` `tokfold-linux-arm64-gnu` binary. It has been run once
by hand: on 2026-09-26 the registry tarball (`dist.shasum`
`08af891b2e7a02bd822eb7b12b7c1fee5b30d4ae`, matched locally) printed `tokfold 0.0.1`
for `--version` in a Linux aarch64 VM (glibc 2.39), and a `compress --archive` then
`expand` round trip exited `0` both times and reproduced the input byte for byte.
That is one manual run, not a gate. A later
run for the same version rebuilds and smoke-tests that target, which verifies the
*source* at that commit, but the skip means it does not republish it: the bytes a user
of that version downloads stay the ones from the first run. Replacing them costs a
version number, and `0.0.2`, not published yet, will be the first version built with the test in place: the
binary the publish job packs will be the one the build job executed. It is written down here rather than quietly fixed, because "verified" and
"verified for these exact bytes" are different claims and only the second one is
worth much. `darwin-x64` at `0.0.1` was likewise unexecuted in CI, though that one
has since been run by hand under Rosetta 2 and round-trips correctly.

The Windows binary is linked against the **static** C runtime. rustc does not do
that by default on `x86_64-pc-windows-msvc` — `rustc --print cfg` for that target
lists no `crt-static` feature — so a default build produces a `tokfold.exe` that
needs `VCRUNTIME140.dll`, which ships with the Visual C++ Redistributable and not
with Windows. A user installing a CLI from npm has not been told a C++ toolchain
is involved, and the failure they would get names a DLL rather than tokfold. The
flag is scoped to that one target as a `[target.<triple>]` entry, so it does not
reach build scripts or proc macros, which are host artefacts a bare `RUSTFLAGS`
would break.

Release builds also run **without a cargo cache**, unlike `ci.yml`. `--locked` pins
which dependency versions resolve; it says nothing about where a compiled `.rlib`
came from, so a restored cache entry would let the provenance attestation read
"built from commit X" while covering a binary partly made of code that commit
cannot account for.

## The licences are copied in at publish time, not linked

No `LICENSE-MIT` or `LICENSE-APACHE` sits in these directories, and none may be
added as a symlink. The crates reach the repository-root licences through
symlinks, which is fine there because cargo follows a symlink when it builds a
`.crate`.

**npm does not.** `npm pack` drops symlinks silently — no warning, no error, just
a tarball missing files that `files` says are in it. Linking here would have
published six packages under `MIT OR Apache-2.0` carrying neither licence text,
which both licences require to accompany a distribution.

The release workflow copies the two root files into all six directories before
packing, so there is still exactly one canonical copy in the repository and
nothing to drift. A verify step fails the run if a symlink ever reappears under
`npm/`.

## Publishing

See `.github/workflows/release.yml`. It is `workflow_dispatch`-only and defaults
to a dry run; publishing takes an explicit `dry_run: false` plus a typed
confirmation. It is never triggered by a push, a tag, or a merge.

### Trusted publishing

The workflow logs in with npm [trusted publishing](https://docs.npmjs.com/trusted-publishers):
the `publish` job exchanges a GitHub OIDC token for a short-lived npm token, and the
repository stores no npm token. npm has to be told once, **separately on each of the six
packages**, under Settings → Trusted Publisher on npmjs.com:

| Field | Value |
|---|---|
| Publisher | GitHub Actions |
| Organization or user | `IvanBBaev` |
| Repository | `tokfold` |
| Workflow filename | `release.yml` |
| Environment name | leave empty |
| Allowed actions | `npm publish` |

What the npm documentation says about that form (read 2026-12-25), and is easy to miss:

- Direct `npm publish` has to be ticked. A new configuration allows only
  `npm stage publish` by default.
- A new configuration expires unless a publish succeeds through it within 2 days, so
  create all six shortly before the real release. An expired one is deleted and created
  again.
- npm does not check the values when they are saved, and the names are case-sensitive. A
  mistake shows up when publishing, as `ENEEDAUTH` or `E404`.

A dry run exchanges the token for every package whose version is not on npm yet, and
says per package whether npm accepted it. That is the way to test the form before a
release. It uploads nothing, so it does not count as the first publish, and it does not
show that the upload itself would be accepted.

### What a run skips, and what stops it

The publish step **skips any package whose exact version is already on the registry
and was published by us**, so a run that
failed halfway can simply be run again. This is not theoretical tidiness: the first
real release of `0.0.1` published four platform packages and was then refused on
the fifth, and npm never lets a version be reused, so without the skip the only way
out of a partial release would have been to burn a version number.

The publisher half of that condition is load-bearing, not paranoia. "Already there"
and "already ours" are different questions, and only the second one is safe to skip
on. All six names carry a `0.0.1`, though not from one run and not on one day:
four went out on 2026-08-27 and the last two, including `tokfold` itself, on
2026-08-29. That settles a version once it is published and nothing else: every later one is still
an unclaimed coordinate on a public name, and the design publishes the most
valuable one — `tokfold` itself — last. A bare existence check would turn a
squatter's upload into a workflow that reports success having uploaded nothing,
while `npm i -g tokfold` runs their code.

There is no login to compare against, because `npm whoami` does not reflect trusted
publishing. So before the first upload the step reads all six packages from the public
registry. Each must exist with `ivanbaev` as its only maintainer, and a version that is
already there counts as ours only if `_npmUser` is that account or a GitHub Actions
trusted publisher. Anything else stops the entire release with nothing uploaded by that
run: another maintainer, another publisher, a version with no publisher recorded, or a
registry that does not answer after three tries. The registry does not say which
repository a trusted publisher belongs to, so the step cannot check that.

Publishing also runs with `--ignore-scripts`, and a verify-job step fails the run if
any of the six manifests grows a `scripts` block. Either half alone would do today;
both exist so that editing one away does not silently ship code that runs on every
user's machine at install time.

After a release, the sentences that say `0.0.2` is not on npm become false. Each carries
the date it was checked, so `git grep 'checked 2026-12-24'` lists the paragraphs to
reread. The supported-versions table in `SECURITY.md` and the sentence above about the
first version built with the arm64 test in place change with them.

### Why the Windows package is `windows-x64` and not `win32-x64`

Node calls the platform `win32`, the table in `lib/resolve.js` keys on `win32-x64`,
and the obvious package name to match it is `tokfold-win32-x64`. That name is not
what is published, and the reason is worth writing down because nothing in the
code explains it.

What is known, rather than assumed. The first release run published four platform
packages and was refused on the fifth, `tokfold-win32-x64`, with
`403 Forbidden - PUT https://registry.npmjs.org/tokfold-win32-x64 - Package name
triggered spam detection`. A second run 1h38m later was refused on the same name
with the same message — and that run was not a burst: the ownership-checked skip
meant it attempted exactly one publish, and that one publish was still rejected. A
third run two days later, from the same token, was refused again. So this is not a
rate limit and not a property of publishing six names at once; it is a property of
that one name. The message says so.

The name was free the whole time — `tokfold-win32-x64` still 404s — so this is the
registry declining to create it, not a collision. Unscoped `<tool>-win32-x64` is
the exact shape a wave of dependency-confusion squats took, and the classifier
appears to have learnt it.

This is documented precedent, not a guess. `git-cliff` hit the identical refusal
on 2023-01-09 and wrote it up — same status, same URL shape, same sentence — and
renamed the same day (`git-cliff` commit `ce1d468`, "rename the NPM binary package
for Windows"). npm support's reply to that report said the block was deliberate
("we've initiated some blocks related to package names… as support, we're able to
move beyond the block") and unblocked the name by creating a placeholder and
transferring write access to the maintainer. That is why `git-cliff-win32-x64` is
a `0.0.1-security` stub held by an npm staff account and `git-cliff-windows-x64`
is the live one: the stub is a fossil of the block, not the remains of a
withdrawn package.

esbuild and turbo are usually named alongside it as ecosystem confirmation of the
`-windows-` shape. They are not confirmation of it. esbuild publishes the scoped
`@esbuild/win32-x64` — Node's own spelling, kept — and turbo publishes the scoped
`@turbo/windows-64`. Neither is an unscoped rename, and a scoped name never meets
this classifier in the first place. `git-cliff` is the only unscoped precedent
found. Worth saying plainly rather than filing under "the ecosystem agrees": both
esbuild and turbo avoid this problem by scoping, not by renaming, so
what they really evidence is the option this release did not take.

`win32` is not categorically banned — recent unscoped `*-win32-x64` packages do
exist — but it is the token this name was rejected on, and `windows-x64` is the
name the one documented unscoped precedent moved to. Two other reflexes are worth ruling
out in writing, because both look obvious and neither works: retrying the same
name does not clear the flag (no publicly documented case of it doing so, and
this project's own three attempts across two days are three more), and appending
`-msvc` does not either — several `*-win32-x64-msvc` names were refused with the
same message, so the signal is not carried by the trailing token. Scoping would
sidestep it entirely, since npm's package-name guidelines apply the similarity
and authorship rules only to unscoped names; that is a larger decision than this
release needed, and the names are frozen now that the launcher has shipped.

So the package is `tokfold-windows-x64`. The table key stays `win32-x64`, because
that is what `process.platform` reports and the key is not negotiable; only the
registry name changed. `lib/resolve.js` was built to allow exactly this — its keys
are Node's names and its values are npm's, and they already disagree for Linux.

Renaming was free only because the launcher had not been published yet. That
window is closed: `tokfold` went out on 2026-08-29 with those five names frozen
into its `optionalDependencies`, so changing any of them now means publishing a
new launcher version and leaving every already-installed copy pointing at a
package that no longer receives updates.

Publishing the launcher **last** is what keeps this from being a user-visible
failure, and the ordering matters more than it first looks. Under npm and pnpm, a
launcher whose `optionalDependencies` name a package that does not exist installs
happily and then fails at run time on exactly the platform whose package is
missing — bad, but confined to that platform.

**Yarn does not do that.** A 404 on an optional dependency is fatal during
resolution, before `os`/`cpu` filtering has a chance to rule the package out, so a
single missing platform package breaks every yarn install on *every* platform. This
was measured against yarn 4.9.2 and 1.22.22 with a byte-identical control tarball;
npm and pnpm skipped the same package cleanly. Publishing the launcher last is
therefore not tidiness. It is the difference between a partial release being
invisible and a partial release being broken for everyone.

Nothing observed either failure: the launcher has never been published in the
incomplete state.
