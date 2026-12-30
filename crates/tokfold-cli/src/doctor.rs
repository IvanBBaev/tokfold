//! `tokfold doctor`: check an installation without changing it.
//!
//! Four checks, each printed as lines marked `ok`, `problem` or `note`, and a count of the
//! problems at the end:
//!
//! * **This build**: its version, its path, and whether it was built with the `tiktoken`
//!   feature, which is what `--tokenizer cl100k|o200k` needs. That is a fact about the
//!   compiled code; no tokenizer is built to find it out.
//! * **`tokfold` on `PATH`**: the first executable file named `tokfold` in the `PATH`
//!   doctor was started with, the later ones it shadows, and whether it is this build —
//!   the same file, or a file with the same bytes. Bytes, because `tokfold --version` does
//!   not identify a build: two builds of one version can differ in their features.
//! * **The Claude Code settings file** (`~/.claude/settings.json`, or `--settings PATH`):
//!   whether `disableAllHooks` is set, and every hook command in it that runs `tokfold`.
//! * **The log**: `--log PATH`, and the `--log` of every installed `tokfold hook`.
//!
//! # What it reads, runs and writes
//!
//! It writes nothing but its report: no file is created, truncated, appended to or
//! removed, and no timestamp is set. It runs no other program, so the version of a
//! `tokfold` on `PATH` that is not this build is not learnt. Running it would learn it,
//! at the price of executing a program doctor cannot vouch for — the npm launcher starts
//! Node, a stale build could be anything, and either could write a file or open a socket,
//! which is all this command promises not to do — and a version would still not say which
//! build it is. The report names the command that prints it instead.
//!
//! It reads two environment variables: `HOME` (on Windows `USERPROFILE` when `HOME` is
//! unset), to find the settings file and to expand a `~` in a hook command, and `PATH`,
//! to search it. It prints neither value whole: `HOME` appears inside the settings path,
//! and `PATH` only as the directories that hold a file named `tokfold`.
//!
//! The files it opens:
//!
//! * the settings file, read-only, when it resolves to a regular file of at most
//!   [`MAX_SETTINGS_BYTES`], and read up to that length. Anything else — missing, a
//!   directory, a FIFO, a device, a larger file — is reported and not opened, or not read.
//! * a `tokfold` found on `PATH`, and a program path an installed hook names, read-only,
//!   only when it is a regular file of the length of this build, to compare the bytes; and
//!   this build itself, for the same comparison.
//! * a log path that resolves to a regular file, **for appending**, without create and
//!   without truncate, closed again with nothing written ([`check_log`]).
//!
//! Each of those is checked to be a regular file before it is opened, and the opened file
//! is asked again. A file replaced by a FIFO between the check and the open blocks that
//! open, the window `bench` documents: closing it needs an `O_NONBLOCK` open, which this
//! crate cannot ask for without a platform constant it does not carry. On Unix a standard
//! output that is the settings file is refused before that file is read, as `report`
//! refuses one that is its log.
//!
//! # What it prints from the settings file
//!
//! Only what concerns the hook. A command is split into words as a POSIX shell splits it
//! ([`shell_words`]); a command that holds other shell syntax — a pipe, a `$`, a glob — is
//! not interpreted, and if it mentions `tokfold` it is counted, not printed. A hook with
//! an `args` list runs without a shell, so its words are taken as they are
//! ([`exec_words`]). Leading
//! `NAME=value` words are environment assignments: they are counted, and neither their
//! names nor their values are printed. The rest is parsed by this build's own command line
//! parser, so what doctor calls a hook run is what this build would run; a parse error is
//! reported by its kind, never with the word that caused it. From a command that parses,
//! the report prints the event, the matcher and the flags, rebuilt from what was parsed:
//! `--profile`, `--tokenizer`, `--dry-run` and the `--log` path. No other setting is read
//! at all. Every text from the file and every path is printed escaped ([`shown`]).

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, ensure};
use clap::{Parser as _, ValueEnum as _};
use tokfold_mcp::json::{self, Value};

use crate::{Cli, Command, DoctorArgs, HookArgs};

/// The contract for `doctor`, appended to its `--help`.
pub const HELP: &str = "Checks an installation and changes nothing: it creates, edits and writes \
     no file, runs no other program, opens no network connection and reads no standard input. \
     Each finding is a line marked ok, problem or note; the last line counts the problems.\n\n\
     this build: its version and path, and whether it was built with the tiktoken feature that \
     --tokenizer cl100k|o200k needs.\n\n\
     tokfold on PATH: the first executable file named tokfold in the PATH doctor was started \
     with, the later ones it shadows, and whether it is this build: the same file, or a file \
     with the same bytes. The version of any other file is not checked, because that means \
     running it; the report names the command that prints it. Claude Code may start a hook \
     with another PATH.\n\n\
     settings: the Claude Code settings file, ~/.claude/settings.json or --settings PATH. A \
     path that is not a regular file of at most 1 MiB is reported and not read. From the file \
     doctor prints only what concerns tokfold hook: whether disableAllHooks is true, and for \
     each hook command that runs tokfold, its event, its matcher and the flags this build \
     parses from it. It never prints another setting, the rest of a command or an environment \
     variable a command sets. A command is split into words as a POSIX shell splits it; one \
     that holds other shell syntax is counted, not read. A hook with an args list runs \
     without a shell, and its words are taken as written. The JSON parser refuses a duplicate \
     key, which Claude Code may accept.\n\n\
     log: --log PATH, and the --log of each installed hook. A regular file is opened for \
     appending, without create or truncate, and closed with nothing written: that shows \
     doctor could append to it at that moment, as the same user, not that the hook will. A \
     missing file is not created, so whether the hook could create it is not checked; doctor \
     says whether its directory exists. Anything that is not a regular file is reported and \
     not opened. A relative --log in a settings file is resolved by the hook against a \
     directory doctor cannot know, and is not checked.\n\n\
     On Unix a standard output redirected into the settings file is refused before it is \
     read.\n\n\
     Exit codes: 0 report printed, whatever it found; 2 usage, a standard output that is the \
     settings file, or a report that cannot be written.";

/// The largest settings file doctor reads. Claude Code's own are a few kilobytes; a
/// larger one is reported and not read, so a huge or endless file costs nothing.
pub const MAX_SETTINGS_BYTES: u64 = 1024 * 1024;

/// The event `tokfold hook` replies to; under any other it replaces nothing.
const POST_TOOL_USE: &str = crate::hook::EVENT;

/// The most characters of one text the report prints; the rest is cut.
const MAX_SHOWN_CHARS: usize = 1024;

/// The names a `PATH` directory is searched for, in order.
#[cfg(unix)]
const PROGRAM_NAMES: &[&str] = &["tokfold"];
/// The names a `PATH` directory is searched for, in order: the binary, then the npm
/// shim. Not measured on Windows.
#[cfg(not(unix))]
const PROGRAM_NAMES: &[&str] = &["tokfold.exe", "tokfold.cmd", "tokfold"];

/// Run the checks and print the report.
pub fn run(args: &DoctorArgs) -> Result<ExitCode> {
    let home = home_dir();
    let settings = args.settings.clone().or_else(|| {
        home.as_ref()
            .map(|home| home.join(".claude").join("settings.json"))
    });
    if let Some(path) = &settings {
        // Before the read, as `report` does for its log.
        ensure!(
            !crate::stdout_is_the_input(Some(path)),
            "the settings file {} is the file standard output is redirected to; \
             the report may not be written into a file doctor reads",
            path.display()
        );
    }
    let mut report = Report::default();
    let this = check_build(&mut report);
    let on_path = check_path(&mut report, this.as_deref());
    let found = Found {
        this: this.as_deref(),
        on_path,
    };
    let mut logs = Vec::new();
    if let Some(log) = &args.log {
        logs.push((log.clone(), "--log".to_owned()));
    }
    report.heading("settings");
    match &settings {
        Some(path) => check_settings(&mut report, path, home.as_deref(), &found, &mut logs),
        None => report
            .problem("HOME is not set, so no settings file was read; name one with --settings"),
    }
    report.heading("log");
    if logs.is_empty() {
        report.note("no log to check: no --log was given and no installed hook has one");
    }
    for (path, source) in &logs {
        check_log(&mut report, path, source);
    }
    let problems = report.problems;
    let _ = writeln!(report.text, "\nproblems found: {problems}");
    crate::write_stdout(report.text.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}

/// The report as it is built: its text and the number of problem lines.
#[derive(Default)]
struct Report {
    text: String,
    problems: u64,
}

impl Report {
    fn heading(&mut self, name: &str) {
        if !self.text.is_empty() {
            self.text.push('\n');
        }
        let _ = writeln!(self.text, "{name}");
    }

    fn line(&mut self, mark: &str, message: &str) {
        let _ = writeln!(self.text, "  {mark}: {message}");
    }

    fn ok(&mut self, message: impl AsRef<str>) {
        self.line("ok", message.as_ref());
    }

    fn note(&mut self, message: impl AsRef<str>) {
        self.line("note", message.as_ref());
    }

    fn problem(&mut self, message: impl AsRef<str>) {
        self.problems = self.problems.saturating_add(1);
        self.line("problem", message.as_ref());
    }
}

/// What the settings check needs from the two before it.
struct Found<'a> {
    /// The path of this build, when the platform could say.
    this: Option<&'a Path>,
    /// Whether the first `tokfold` on `PATH` is this build.
    on_path: Identity,
}

/// What a program file is, measured against this build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Identity {
    /// No such program was found.
    Missing,
    /// The same file, or a file with the same bytes.
    This,
    /// Another file with other bytes, or one that could not be compared.
    Other,
}

/// `HOME`, or on Windows `USERPROFILE` when `HOME` is unset; `None` when neither is set
/// or the one found is empty.
fn home_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    #[cfg(not(unix))]
    let home = home.or_else(|| std::env::var_os("USERPROFILE").filter(|home| !home.is_empty()));
    home.map(PathBuf::from)
}

/// Report this build, and return its path when the platform can give one.
fn check_build(report: &mut Report) -> Option<PathBuf> {
    report.heading("this build");
    let version = env!("CARGO_PKG_VERSION");
    let this = std::env::current_exe().ok();
    match &this {
        Some(path) => report.ok(format!("tokfold {version}, at {}", shown_path(path))),
        None => report.note(format!(
            "tokfold {version}; the platform did not say where this build is, so nothing \
             can be compared with it"
        )),
    }
    if cfg!(feature = "tiktoken") {
        report.ok("built with the tiktoken feature: it counts with cl100k and o200k");
    } else {
        report.note(
            "built without the tiktoken feature: --tokenizer cl100k|o200k is refused, and a \
             hook run given it leaves every result alone",
        );
    }
    this
}

/// Report the `tokfold` files on `PATH`, and say whether the first is this build.
fn check_path(report: &mut Report, this: Option<&Path>) -> Identity {
    report.heading("tokfold on PATH");
    let Some(path) = std::env::var_os("PATH").filter(|path| !path.is_empty()) else {
        report.problem("PATH is not set: a hook command that starts with tokfold finds no program");
        return Identity::Missing;
    };
    let mut found = Vec::new();
    for dir in std::env::split_paths(&path) {
        for name in PROGRAM_NAMES {
            let candidate = dir.join(name);
            // `metadata` follows a link and only `stat`s, so a FIFO is not opened.
            let Ok(meta) = fs::metadata(&candidate) else {
                continue;
            };
            if !meta.is_file() {
                report.note(format!(
                    "{} is {}, which a shell skips",
                    shown_path(&candidate),
                    kind_of(&meta)
                ));
            } else if !is_executable(&meta) {
                report.note(format!(
                    "{} is not executable, which a shell skips",
                    shown_path(&candidate)
                ));
            } else {
                found.push(candidate);
            }
        }
    }
    let Some((first, rest)) = found.split_first() else {
        report.problem(
            "no executable tokfold on PATH: a hook command that starts with tokfold finds no \
             program, unless Claude Code starts it with another PATH",
        );
        return Identity::Missing;
    };
    let target = link_target(first);
    report.ok(format!("{}{target}", shown_path(first)));
    let identity = describe_identity(report, first, this);
    for later in rest {
        report.note(format!(
            "{} comes later on PATH, so the first one shadows it",
            shown_path(later)
        ));
    }
    identity
}

/// `, a symbolic link to <target>` when `path` is a link whose target resolves, `, a
/// symbolic link` when it does not, and nothing otherwise.
fn link_target(path: &Path) -> String {
    if !fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return String::new();
    }
    fs::canonicalize(path).map_or_else(
        |_| ", a symbolic link".to_owned(),
        |target| format!(", a symbolic link to {}", shown_path(&target)),
    )
}

/// Say whether the regular file at `program` is this build, and return the answer.
fn describe_identity(report: &mut Report, program: &Path, this: Option<&Path>) -> Identity {
    let version = env!("CARGO_PKG_VERSION");
    let Some(this) = this else {
        report.note("not compared with this build, whose path is not known");
        return Identity::Other;
    };
    match compare(program, this) {
        Ok(Same::File) => {
            report.ok(format!("the same file as this build, so tokfold {version}"));
            Identity::This
        }
        Ok(Same::Bytes) => {
            report.ok(format!(
                "the same bytes as this build, so tokfold {version} with this build's features"
            ));
            Identity::This
        }
        Ok(Same::No) => {
            report.note(format!(
                "not this build: other bytes. Its version is not checked, because doctor runs \
                 no other program; {} --version prints it",
                shown_path(program)
            ));
            Identity::Other
        }
        Err(err) => {
            report.note(format!("could not be compared with this build: {err}"));
            Identity::Other
        }
    }
}

/// How a program file compares with this build.
enum Same {
    /// The same file: one device and inode on Unix, one canonical path elsewhere.
    File,
    /// Another file with the same length and bytes.
    Bytes,
    /// Another file with another length or other bytes.
    No,
}

/// Compare the file at `program` with the file at `this`.
fn compare(program: &Path, this: &Path) -> io::Result<Same> {
    let a = fs::metadata(program)?;
    let b = fs::metadata(this)?;
    let same_file = match (crate::identity_of(&a), crate::identity_of(&b)) {
        (Some(a), Some(b)) => a == b,
        _ => fs::canonicalize(program)? == fs::canonicalize(this)?,
    };
    if same_file {
        return Ok(Same::File);
    }
    if !a.is_file() || !b.is_file() || a.len() != b.len() {
        return Ok(Same::No);
    }
    Ok(if same_bytes(program, this, a.len())? {
        Same::Bytes
    } else {
        Same::No
    })
}

/// Whether the regular files at `a` and `b` hold the same `len` bytes, read in chunks and
/// stopped at the first difference.
fn same_bytes(a: &Path, b: &Path, len: u64) -> io::Result<bool> {
    const CHUNK: usize = 64 * 1024;
    let open = |path: &Path| -> io::Result<fs::File> {
        let file = fs::File::open(path)?;
        let meta = file.metadata()?;
        if meta.is_file() && meta.len() == len {
            Ok(file)
        } else {
            Err(io::Error::other("it changed while it was compared"))
        }
    };
    let (mut a, mut b) = (open(a)?, open(b)?);
    let (mut left, mut right) = (vec![0; CHUNK], vec![0; CHUNK]);
    let mut remaining = len;
    while remaining > 0 {
        let take = usize::try_from(remaining).map_or(CHUNK, |n| n.min(CHUNK));
        let (Some(left), Some(right)) = (left.get_mut(..take), right.get_mut(..take)) else {
            return Err(io::Error::other("a chunk outside its buffer"));
        };
        a.read_exact(left)?;
        b.read_exact(right)?;
        if left != right {
            return Ok(false);
        }
        remaining -= take as u64;
    }
    Ok(true)
}

/// Whether a regular file may be run: on Unix any execute bit, as a shell's search asks
/// before it tries; elsewhere always.
fn is_executable(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        true
    }
}

/// What a file that is not a regular one is, for a message.
fn kind_of(meta: &fs::Metadata) -> &'static str {
    let kind = meta.file_type();
    if kind.is_dir() {
        return "a directory";
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt as _;
        if kind.is_fifo() {
            return "a FIFO";
        }
        if kind.is_socket() {
            return "a socket";
        }
        if kind.is_char_device() {
            return "a character device";
        }
        if kind.is_block_device() {
            return "a block device";
        }
    }
    "not a regular file"
}

/// Read the settings file at `path` and report the tokfold hooks in it, adding the log
/// path of each to `logs`.
fn check_settings(
    report: &mut Report,
    path: &Path,
    home: Option<&Path>,
    found: &Found<'_>,
    logs: &mut Vec<(PathBuf, String)>,
) {
    let text = match read_settings(path) {
        Ok(Some(text)) => text,
        Ok(None) => {
            report.problem(format!(
                "{} does not exist, so no hook is installed there; name another settings \
                 file with --settings",
                shown_path(path)
            ));
            return;
        }
        Err(message) => {
            report.problem(message);
            return;
        }
    };
    let settings = match json::parse(&text) {
        Ok(settings) if settings.as_object().is_some() => settings,
        Ok(_) => {
            report.problem(format!("{} is JSON but not an object", shown_path(path)));
            return;
        }
        Err(err) => {
            report.problem(format!(
                "{} cannot be read as JSON: {err}",
                shown_path(path)
            ));
            return;
        }
    };
    report.ok(format!("{} read", shown_path(path)));
    if settings.get("disableAllHooks").and_then(Value::as_bool) == Some(true) {
        report.problem("disableAllHooks is true: Claude Code runs no hook while it is set");
    }
    let mut tally = Tally::default();
    match settings.get("hooks") {
        None => {}
        Some(hooks) => match hooks.as_object() {
            Some(events) => {
                for (event, groups) in events {
                    for group in groups.as_array().unwrap_or_default() {
                        let matcher = group.get("matcher").and_then(Value::as_str);
                        let commands = group
                            .get("hooks")
                            .and_then(Value::as_array)
                            .unwrap_or_default();
                        for hook in commands {
                            if hook.get("type").and_then(Value::as_str) != Some("command") {
                                continue;
                            }
                            let Some(command) = hook.get("command").and_then(Value::as_str) else {
                                continue;
                            };
                            let site = Site {
                                settings: path,
                                event,
                                matcher,
                            };
                            let words = match hook.get("args") {
                                None if command.contains("tokfold") => shell_words(command, home),
                                Some(args) if mentions_tokfold(command, args) => {
                                    exec_words(command, args)
                                }
                                _ => continue,
                            };
                            check_command(report, &site, words, found, logs, &mut tally);
                        }
                    }
                }
            }
            None => report.problem("its hooks key is not an object"),
        },
    }
    if tally.unread > 0 {
        report.note(format!(
            "{} hook command(s) mention tokfold but are not a plain tokfold command: they run \
             it through another program or hold shell syntax, and are not read",
            tally.unread
        ));
    }
    if tally.other > 0 {
        report.note(format!(
            "{} hook command(s) run tokfold with a subcommand other than hook",
            tally.other
        ));
    }
    if tally.hooks == 0 {
        report.problem(format!("no tokfold hook in {}", shown_path(path)));
    }
}

/// Read the settings file at `path`: `Ok(None)` when nothing is there, `Err` with the
/// problem to report when it is not a regular file of at most [`MAX_SETTINGS_BYTES`] of
/// UTF-8, or cannot be read.
fn read_settings(path: &Path) -> Result<Option<String>, String> {
    let at = shown_path(path);
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("{at} cannot be checked: {err}")),
    };
    if !meta.is_file() {
        return Err(format!(
            "{at} is {}, not a regular file: not opened",
            kind_of(&meta)
        ));
    }
    let too_large = |len: u64| {
        format!("{at} holds {len} bytes, more than the {MAX_SETTINGS_BYTES} doctor reads: not read")
    };
    if meta.len() > MAX_SETTINGS_BYTES {
        return Err(too_large(meta.len()));
    }
    let read = || -> io::Result<Vec<u8>> {
        let file = fs::File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_SETTINGS_BYTES + 1).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let bytes = read().map_err(|err| format!("{at} cannot be read: {err}"))?;
    let len = bytes.len() as u64;
    if len > MAX_SETTINGS_BYTES {
        return Err(too_large(len));
    }
    String::from_utf8(bytes).map(Some).map_err(|err| {
        format!(
            "{at} is not UTF-8 (byte {} is not), so it is not JSON",
            err.utf8_error().valid_up_to()
        )
    })
}

/// Where in the settings file a hook command sits.
struct Site<'a> {
    settings: &'a Path,
    event: &'a str,
    matcher: Option<&'a str>,
}

/// The hook commands that mention `tokfold`, by what they turned out to be.
#[derive(Default)]
struct Tally {
    /// `tokfold hook` commands, reported one by one.
    hooks: u64,
    /// Commands that mention `tokfold` and are not a plain `tokfold` command.
    unread: u64,
    /// `tokfold` commands with another subcommand.
    other: u64,
}

/// Whether an exec-form hook, `command` with an `args` list, names `tokfold` anywhere.
fn mentions_tokfold(command: &str, args: &Value) -> bool {
    command.contains("tokfold")
        || args
            .as_array()
            .unwrap_or_default()
            .iter()
            .any(|arg| arg.as_str().is_some_and(|arg| arg.contains("tokfold")))
}

/// The words of an exec-form hook: `command`, then each element of `args`, as written,
/// because Claude Code starts it without a shell. `None` when `args` is not a list of
/// strings, or when a word holds `${`, which may be a placeholder Claude Code substitutes.
fn exec_words(command: &str, args: &Value) -> Option<Vec<Word>> {
    std::iter::once(Some(command))
        .chain(args.as_array()?.iter().map(Value::as_str))
        .map(|word| {
            let text = word.filter(|word| !word.contains("${"))?.to_owned();
            Some(Word {
                text,
                assignment: false,
            })
        })
        .collect()
}

/// Report one hook command that mentions `tokfold`, if it runs `tokfold hook`. `words` is
/// `None` when the command could not be split.
fn check_command(
    report: &mut Report,
    site: &Site<'_>,
    words: Option<Vec<Word>>,
    found: &Found<'_>,
    logs: &mut Vec<(PathBuf, String)>,
    tally: &mut Tally,
) {
    let Some(words) = words else {
        tally.unread += 1;
        return;
    };
    let assignments = words.iter().take_while(|word| word.assignment).count();
    let mut rest = words.into_iter().skip(assignments).map(|word| word.text);
    let Some(program) = rest.next() else {
        tally.unread += 1;
        return;
    };
    if !is_tokfold(&program) {
        tally.unread += 1;
        return;
    }
    let args: Vec<String> = rest.collect();
    if args.first().map(String::as_str) != Some("hook") {
        tally.other += 1;
        return;
    }
    tally.hooks += 1;
    let matcher = site.matcher.map_or_else(
        || "no matcher".to_owned(),
        |matcher| format!("matcher \"{}\"", shown(matcher)),
    );
    let at = format!("{}, {matcher}", shown(site.event));
    let parsed = Cli::try_parse_from(std::iter::once("tokfold".to_owned()).chain(args));
    let hook = match parsed {
        Ok(Cli {
            command: Command::Hook(hook),
        }) => hook,
        Ok(_) => return,
        Err(err) => {
            use clap::error::ErrorKind;
            let kind = err.kind().as_str().unwrap_or("a usage error");
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                report.problem(format!(
                    "a tokfold hook under {at} that asks for help or the version ({kind}), \
                     which it prints instead of judging the result"
                ));
            } else {
                report.problem(format!(
                    "a tokfold hook under {at} that this build refuses ({kind}): a hook run \
                     it refuses exits 2 before it reads the event; the words are not printed"
                ));
            }
            return;
        }
    };
    report.ok(format!("tokfold hook under {at}: {}", rebuilt(&hook)));
    check_hook(report, site, &hook, &program, assignments, found, logs);
}

/// Report what a parsed `tokfold hook` command at `site` will do, and add its log path,
/// when it is absolute, to `logs`.
fn check_hook(
    report: &mut Report,
    site: &Site<'_>,
    hook: &HookArgs,
    program: &str,
    assignments: usize,
    found: &Found<'_>,
    logs: &mut Vec<(PathBuf, String)>,
) {
    if assignments > 0 {
        report.note(format!(
            "the command sets {assignments} environment variable(s) before tokfold; their \
             names and values are not printed"
        ));
    }
    let identity = if program.contains('/') {
        check_program(report, Path::new(program), found.this)
    } else {
        found.on_path
    };
    if site.event != POST_TOOL_USE {
        report.problem(format!(
            "it is installed under {}, and tokfold hook replaces a result only under \
             {POST_TOOL_USE}",
            shown(site.event)
        ));
    }
    if site.matcher.is_none_or(str::is_empty) {
        report.note(
            "with no matcher it runs after every tool; a built-in tool's result is left alone",
        );
    }
    if hook.print_config {
        report.problem(
            "it carries --print-config, so each run prints a settings fragment instead of \
             judging the result",
        );
    }
    if hook.dry_run {
        report.note("--dry-run: results are judged and logged, never replaced");
    }
    if hook.tokenizer != crate::TokenizerArg::Heuristic {
        check_exact_tokenizer(report, identity);
    }
    if let Some(log) = &hook.log {
        if log.is_relative() {
            report.note(format!(
                "its --log {} is relative: the hook resolves it against the directory \
                 Claude Code starts it in, which doctor cannot know, so it is not checked",
                shown_path(log)
            ));
        } else {
            let source = format!(
                "the --log of the hook under {} in {}",
                shown(site.event),
                shown_path(site.settings)
            );
            logs.push((log.clone(), source));
        }
    }
}

/// Whether a command's program word names `tokfold`: its last path component is
/// `tokfold` or `tokfold.exe`.
fn is_tokfold(program: &str) -> bool {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    name == "tokfold" || name == "tokfold.exe"
}

/// The flags of a parsed hook command, in the order `hook --print-config` writes them,
/// each with the value it parsed to.
fn rebuilt(hook: &HookArgs) -> String {
    let name = |value: Option<clap::builder::PossibleValue>| {
        value.map_or_else(String::new, |value| value.get_name().to_owned())
    };
    let mut text = format!(
        "--profile {} --tokenizer {}",
        name(hook.profile.to_possible_value()),
        name(hook.tokenizer.to_possible_value())
    );
    if hook.dry_run {
        text.push_str(" --dry-run");
    }
    if let Some(log) = &hook.log {
        let _ = write!(text, " --log {}", shown_path(log));
    }
    text
}

/// Report a program path a hook command names, and return whether it is this build.
fn check_program(report: &mut Report, program: &Path, this: Option<&Path>) -> Identity {
    if program.is_relative() {
        report.note(format!(
            "it runs {}, a relative path the hook resolves against a directory doctor cannot \
             know: not checked",
            shown_path(program)
        ));
        return Identity::Other;
    }
    match fs::metadata(program) {
        Ok(meta) if meta.is_file() && is_executable(&meta) => {
            report.ok(format!("it runs {}", shown_path(program)));
            describe_identity(report, program, this)
        }
        Ok(meta) if meta.is_file() => {
            report.problem(format!(
                "it runs {}, which is not executable",
                shown_path(program)
            ));
            Identity::Missing
        }
        Ok(meta) => {
            report.problem(format!(
                "it runs {}, which is {}",
                shown_path(program),
                kind_of(&meta)
            ));
            Identity::Missing
        }
        Err(err) => {
            report.problem(format!(
                "it runs {}, which cannot be found: {err}",
                shown_path(program)
            ));
            Identity::Missing
        }
    }
}

/// Report whether the program a hook with `--tokenizer cl100k|o200k` runs can count
/// with that tokenizer.
fn check_exact_tokenizer(report: &mut Report, program: Identity) {
    match (program, cfg!(feature = "tiktoken")) {
        (Identity::This, true) => report.ok(
            "its --tokenizer needs the tiktoken feature, and the program it runs is this \
             build, which has it",
        ),
        (Identity::This, false) => report.problem(
            "its --tokenizer needs the tiktoken feature, and the program it runs is this \
             build, which lacks it: every result is left alone",
        ),
        (Identity::Other | Identity::Missing, _) => report.note(
            "its --tokenizer needs the tiktoken feature; whether the program it runs has it \
             is not known, because that program is not this build",
        ),
    }
}

/// Check a log path the way `hook --log` would reach it, and report what was found.
///
/// The hook (`append_log` in `hook.rs`) `stat`s the path, skips anything that does not
/// resolve to a regular file or to nothing, and opens it to append and create. This asks
/// the same `stat`, and then:
///
/// * **Nothing there.** Nothing is created. Whether the hook could create the file is not
///   checked, because the only way to find out is to create one. What is checked is that
///   its directory is a directory; when it is not, the hook skips every line.
/// * **A regular file.** It is opened for appending — without create and without
///   truncate — and closed again, with nothing written. That open does not change the
///   file's length, its content or its modification time, which a test pins along with
///   its access time. A process watching the file for opens sees one. What it shows is
///   that this process could append to that file at that moment: the same user, the same
///   groups. It does not show that the hook will — Claude Code may run it in another
///   environment, the disk may be full, and the file may be replaced later.
/// * **Anything else**, or a path that cannot be `stat`ed: not opened; the hook skips
///   every line, and this says so.
///
/// A descriptor spelling (`/dev/stdout`, `/dev/fd/N`, `/proc/self/fd/N`) names whatever
/// that descriptor is in the process that opens it, which in the hook is not what it is
/// here, so it is not checked at all.
fn check_log(report: &mut Report, path: &Path, source: &str) {
    let at = format!("{} ({source})", shown_path(path));
    if is_descriptor_spelling(path) {
        report.note(format!(
            "{at} names a descriptor of whichever process opens it, which in the hook is not \
             this one: not checked"
        ));
        return;
    }
    let link = link_target(path);
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            check_missing_log(report, path, &at);
            return;
        }
        Err(err) => {
            report.problem(format!(
                "{at}{link} cannot be checked: {err}; the hook, which asks the same way, skips \
                 every line"
            ));
            return;
        }
    };
    if !meta.is_file() {
        report.problem(format!(
            "{at}{link} is {}: the hook skips every line, and doctor did not open it",
            kind_of(&meta)
        ));
        return;
    }
    match fs::OpenOptions::new().append(true).open(path) {
        Ok(file) => {
            let still = file.metadata().is_ok_and(|after| {
                after.is_file() && crate::identity_of(&after) == crate::identity_of(&meta)
            });
            if still {
                report.ok(format!(
                    "{at}{link} is a regular file this process could open for appending; \
                     nothing was written to it"
                ));
            } else {
                report.note(format!(
                    "{at}{link} was replaced while it was checked: run doctor again"
                ));
            }
        }
        Err(err) => report.problem(format!(
            "{at}{link} cannot be opened for appending: {err}; the hook skips every line"
        )),
    }
}

/// Report a log path with nothing at it: the hook would create the file there.
fn check_missing_log(report: &mut Report, path: &Path, at: &str) {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    match fs::metadata(dir) {
        Ok(meta) if meta.is_dir() => report.note(format!(
            "{at} does not exist; the hook would create it in {}, a directory. Whether it may \
             is not checked, because finding out means creating a file",
            shown_path(dir)
        )),
        Ok(meta) => report.problem(format!(
            "{at} does not exist, and {} is {}, not a directory: the hook skips every line",
            shown_path(dir),
            kind_of(&meta)
        )),
        Err(err) => report.problem(format!(
            "{at} does not exist, and its directory {} cannot be checked: {err}; the hook \
             skips every line",
            shown_path(dir)
        )),
    }
}

/// Whether `path`, as typed, names a descriptor rather than a file: a standard stream
/// under `/dev`, or an entry of a descriptor directory.
fn is_descriptor_spelling(path: &Path) -> bool {
    ["/dev/stdin", "/dev/stdout", "/dev/stderr"]
        .iter()
        .any(|name| path == Path::new(name))
        || ["/dev/fd", "/proc/self/fd", "/proc/thread-self/fd"]
            .iter()
            .any(|dir| path.parent() == Some(Path::new(dir)))
}

/// One word of a hook command, after quote removal.
#[derive(Debug, PartialEq, Eq)]
struct Word {
    text: String,
    /// `NAME=value` with an unquoted name: an environment assignment when it comes
    /// before the program.
    assignment: bool,
}

/// The words of `command` as a POSIX shell splits them, or `None` when it holds syntax
/// this does not interpret.
///
/// Blanks separate words; single quotes keep everything up to the next one; double quotes
/// keep everything but `\` before `$`, `` ` ``, `"`, `\` or a newline; a `\` outside quotes
/// keeps the character after it, and before a newline removes both, which between words
/// leaves no word behind. A `~` that starts a
/// word, alone or before `/`, is `home`. Everything else a shell would act on — `|`, `&`,
/// `;`, `<`, `>`, `(`, `)`, `$`, `` ` ``, `*`, `?`, `[`, `{`, `}`, a `#` that starts a word, a
/// `$` or `` ` `` inside double quotes, `~user`, an unclosed quote, a trailing `\`, or a `~`
/// when `home` is unknown — gives `None`, so a command is never read differently from the
/// way the shell would run it; it may only be left unread.
fn shell_words(command: &str, home: Option<&Path>) -> Option<Vec<Word>> {
    let mut words = Vec::new();
    let mut chars = command.chars().peekable();
    loop {
        loop {
            if chars.next_if(|c| matches!(c, ' ' | '\t' | '\n')).is_some() {
                continue;
            }
            let mut ahead = chars.clone();
            if ahead.next() == Some('\\') && ahead.next() == Some('\n') {
                chars = ahead;
                continue;
            }
            break;
        }
        let Some(&first) = chars.peek() else {
            return Some(words);
        };
        if first == '#' {
            return None;
        }
        let mut text = String::new();
        // Whether every character so far is an unquoted identifier character.
        let mut in_name = true;
        let mut assignment = false;
        if first == '~' {
            chars.next();
            if !matches!(chars.peek(), None | Some(' ' | '\t' | '\n' | '/')) {
                return None;
            }
            text.push_str(home?.to_str()?);
            in_name = false;
        }
        while let Some(&c) = chars.peek() {
            chars.next();
            match c {
                ' ' | '\t' | '\n' => break,
                '\'' => {
                    in_name = false;
                    loop {
                        match chars.next()? {
                            '\'' => break,
                            c => text.push(c),
                        }
                    }
                }
                '"' => {
                    in_name = false;
                    loop {
                        match chars.next()? {
                            '"' => break,
                            '$' | '`' => return None,
                            '\\' => match chars.next()? {
                                '\n' => {}
                                c @ ('$' | '`' | '"' | '\\') => text.push(c),
                                c => {
                                    text.push('\\');
                                    text.push(c);
                                }
                            },
                            c => text.push(c),
                        }
                    }
                }
                '\\' => {
                    in_name = false;
                    match chars.next()? {
                        '\n' => {}
                        c => text.push(c),
                    }
                }
                '|' | '&' | ';' | '<' | '>' | '(' | ')' | '$' | '`' | '*' | '?' | '[' | '{'
                | '}' => return None,
                '=' if in_name && !text.is_empty() => {
                    assignment = true;
                    in_name = false;
                    text.push(c);
                }
                c => {
                    let identifier = c == '_'
                        || c.is_ascii_alphabetic()
                        || (c.is_ascii_digit() && !text.is_empty());
                    in_name &= identifier;
                    text.push(c);
                }
            }
        }
        words.push(Word { text, assignment });
    }
}

/// `path` as the report prints it: see [`shown`].
fn shown_path(path: &Path) -> String {
    shown(&path.to_string_lossy())
}

/// `text` as the report prints it: control characters and the characters that reorder
/// text written as `\u{…}`, and everything after [`MAX_SHOWN_CHARS`] characters cut, so
/// that no text from a settings file or a path can move a terminal's cursor, change its
/// colours or set the width of the report.
fn shown(text: &str) -> String {
    let mut out = String::new();
    for (i, c) in text.chars().enumerate() {
        if i == MAX_SHOWN_CHARS {
            out.push('…');
            break;
        }
        let reorders = matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
        if c.is_control() || reorders {
            let _ = write!(out, "{}", c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::path::Path;

    use super::{Word, is_descriptor_spelling, is_tokfold, shell_words, shown};

    fn words(command: &str) -> Option<Vec<(String, bool)>> {
        shell_words(command, Some(Path::new("/home/u"))).map(|words| {
            words
                .into_iter()
                .map(|Word { text, assignment }| (text, assignment))
                .collect()
        })
    }

    fn texts(command: &str) -> Vec<String> {
        words(command)
            .unwrap_or_else(|| panic!("{command:?} should split"))
            .into_iter()
            .map(|(text, _)| text)
            .collect()
    }

    /// The quoting `hook --print-config` writes, and the hand-written forms a shell reads
    /// the same way.
    #[test]
    fn a_command_splits_as_a_shell_splits_it() {
        assert_eq!(texts("tokfold hook"), ["tokfold", "hook"]);
        assert_eq!(
            texts("tokfold hook --log '/a b/it'\\''s.jsonl'"),
            ["tokfold", "hook", "--log", "/a b/it's.jsonl"]
        );
        assert_eq!(
            texts(r#"tokfold  hook	--log "/a \"b\" \\ \c""#),
            ["tokfold", "hook", "--log", r#"/a "b" \ \c"#]
        );
        assert_eq!(
            texts("tokfold hook --log /a\\ b"),
            ["tokfold", "hook", "--log", "/a b"]
        );
        assert_eq!(texts("tok\\\nfold"), ["tokfold"]);
        assert_eq!(
            texts("tokfold --log ~/x ~"),
            ["tokfold", "--log", "/home/u/x", "/home/u"]
        );
        assert_eq!(
            texts("tokfold \\\n  hook --log \\\n~/x \\\n"),
            ["tokfold", "hook", "--log", "/home/u/x"]
        );
        assert_eq!(texts("tokfold ''"), ["tokfold", ""]);
        assert_eq!(texts("a=b~c"), ["a=b~c"]);
        assert_eq!(texts("  "), Vec::<String>::new());
    }

    /// Anything the shell would act on leaves the command unread rather than misread.
    #[test]
    fn shell_syntax_is_not_interpreted() {
        for command in [
            "tokfold hook | tee x",
            "tokfold hook && true",
            "tokfold hook; rm x",
            "tokfold hook > x",
            "tokfold hook < x",
            "tokfold hook &",
            "(tokfold hook)",
            "tokfold hook --log $HOME/x",
            "tokfold hook --log \"$HOME/x\"",
            "tokfold hook --log `pwd`/x",
            "tokfold hook --log /x/*.jsonl",
            "tokfold hook --log /x/?",
            "tokfold hook --log /x/[ab]",
            "tokfold hook --log /x/{a,b}",
            "# tokfold hook",
            "tokfold hook --log ~user/x",
            "tokfold hook --log 'open",
            "tokfold hook --log \"open",
            "tokfold hook \\",
        ] {
            assert_eq!(words(command), None, "{command:?}");
        }
        assert_eq!(shell_words("tokfold --log ~/x", None), None);
    }

    /// A leading `NAME=value` is an assignment; a quoted name or a later word is not.
    #[test]
    fn an_assignment_needs_an_unquoted_name() {
        let assignment = |command: &str| words(command).unwrap().first().unwrap().1;
        assert!(assignment("TOKEN=secret tokfold hook"));
        assert!(assignment("_A1='x y' tokfold hook"));
        assert!(!assignment("'TOKEN'=secret tokfold hook"));
        assert!(!assignment("1A=x tokfold"));
        assert!(!assignment("=x tokfold"));
        assert!(!assignment("A-B=x tokfold"));
        assert!(!assignment("--log=/x"));
    }

    #[test]
    fn the_program_is_tokfold_by_its_last_component() {
        assert!(is_tokfold("tokfold"));
        assert!(is_tokfold("/usr/local/bin/tokfold"));
        assert!(is_tokfold("C:\\bin\\tokfold.exe"));
        assert!(!is_tokfold("tokfold-dev"));
        assert!(!is_tokfold("/tokfold/bin/npx"));
    }

    #[test]
    fn descriptor_spellings_are_recognised_as_typed() {
        for path in [
            "/dev/stdout",
            "/dev/stderr",
            "/dev/stdin",
            "/dev/fd/3",
            "/proc/self/fd/1",
        ] {
            assert!(is_descriptor_spelling(Path::new(path)), "{path}");
        }
        for path in ["/dev/shm/log", "/tmp/dev/stdout", "/dev/fd"] {
            assert!(!is_descriptor_spelling(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn shown_text_cannot_drive_a_terminal() {
        assert_eq!(
            shown("a\u{1b}[31mb\nc\u{202e}d\u{9b}"),
            "a\\u{1b}[31mb\\u{a}c\\u{202e}d\\u{9b}"
        );
        let long = "x".repeat(super::MAX_SHOWN_CHARS + 5);
        assert_eq!(shown(&long).chars().count(), super::MAX_SHOWN_CHARS + 1);
        assert_eq!(shown("ünïcode/ok"), "ünïcode/ok");
    }
}
