//! `tokfold doctor` through the built binary, with `HOME` and `PATH` set to scratch
//! directories and every other variable cleared, so no test reads the real
//! `~/.claude` or finds the `tokfold` installed on the machine.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// How long one doctor run may take before the test calls it hung. Far above a run's
/// time on a loaded machine; a run that blocks on a FIFO never ends without it.
const DEADLINE: Duration = Duration::from_secs(60);

/// An empty directory for one test, under the directory cargo gives integration tests.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("doctor")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create the scratch directory");
    dir
}

/// A scratch home and an empty scratch `PATH` directory for one test.
struct Env {
    root: PathBuf,
    home: PathBuf,
    bin: PathBuf,
}

impl Env {
    fn new(name: &str) -> Self {
        let root = scratch(name);
        let home = root.join("home");
        let bin = root.join("bin");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&bin).unwrap();
        Self { root, home, bin }
    }

    /// The settings file doctor reads by default under this home.
    fn settings(&self) -> PathBuf {
        self.home.join(".claude").join("settings.json")
    }

    fn write_settings(&self, text: &str) -> PathBuf {
        let path = self.settings();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    /// `tokfold doctor args` with this home and `PATH`, and `extra` variables beside them.
    fn command(&self, args: &[&str], extra: &[(&str, &str)]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tokfold"));
        command
            .arg("doctor")
            .args(args)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", &self.bin)
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        command.env("USERPROFILE", &self.home);
        for (name, value) in extra {
            command.env(name, value);
        }
        command
    }

    fn doctor(&self, args: &[&str]) -> Output {
        bounded(self.command(args, &[]))
    }

    /// The report of a run that must exit `0` with nothing on standard error.
    fn report(&self, args: &[&str]) -> String {
        printed(&self.doctor(args))
    }
}

/// Run `command` and collect its output, or kill it and fail after [`DEADLINE`].
fn bounded(mut command: Command) -> Output {
    let mut child = command.spawn().expect("spawn tokfold");
    let drain = |mut pipe: Box<dyn std::io::Read + Send>| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            bytes
        })
    };
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > DEADLINE {
            let _ = child.kill();
            let _ = child.wait();
            panic!("tokfold doctor did not finish within {DEADLINE:?}");
        }
        thread::sleep(Duration::from_millis(20));
    };
    Output {
        status,
        stdout: stdout.join().unwrap(),
        stderr: stderr.join().unwrap(),
    }
}

fn printed(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    String::from_utf8(out.stdout.clone()).expect("UTF-8")
}

fn text_of(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 path")
}

/// The lines of `report` under `heading`, up to the next heading.
fn section<'a>(report: &'a str, heading: &str) -> Vec<&'a str> {
    report
        .lines()
        .skip_while(|line| *line != heading)
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .collect()
}

/// Whether some line of `lines` starts with `mark` and contains every one of `parts`.
fn has(lines: &[&str], mark: &str, parts: &[&str]) -> bool {
    let prefix = format!("  {mark}: ");
    lines
        .iter()
        .any(|line| line.starts_with(&prefix) && parts.iter().all(|part| line.contains(part)))
}

fn problems(report: &str) -> u64 {
    report
        .lines()
        .last()
        .and_then(|line| line.strip_prefix("problems found: "))
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no count at the end of {report}"))
}

/// Every file and directory under `dir`, so a test can see that nothing was created.
fn tree(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if fs::symlink_metadata(&path).unwrap().is_dir() {
                stack.push(path.clone());
            }
            found.push(path);
        }
    }
    found.sort();
    found
}

/// The settings fragment `tokfold hook --print-config` prints for `args`.
fn print_config(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(["hook", "--print-config"])
        .args(args)
        .env_clear()
        .output()
        .expect("run --print-config");
    printed(&out)
}

/// Settings holding one hook command under `event` for `matcher`.
fn one_hook(event: &str, matcher: &str, command: &str) -> String {
    let command = tokfold_mcp::json::Value::string(command);
    format!(
        r#"{{"hooks":{{"{event}":[{{"matcher":"{matcher}","hooks":[{{"type":"command","command":{command}}}]}}]}}}}"#
    )
}

/// Doctor finds the hook `--print-config` installs, with every flag it carries, and checks
/// its log; the home holds nothing new afterwards.
#[test]
fn the_hook_print_config_installs_is_found_with_its_flags() {
    let env = Env::new("print_config");
    let log = env.root.join("logs").join("hook.jsonl");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    let settings = env.write_settings(&print_config(&[
        "--profile",
        "aggressive",
        "--dry-run",
        "--log",
        text_of(&log),
    ]));
    let before = tree(&env.root);
    let report = env.report(&[]);
    let lines = section(&report, "settings");
    assert!(has(&lines, "ok", &[text_of(&settings), "read"]), "{report}");
    assert!(
        has(
            &lines,
            "ok",
            &[
                "tokfold hook under PostToolUse, matcher \"mcp__.*\": --profile aggressive \
                 --tokenizer heuristic --dry-run --log",
                text_of(&log),
            ]
        ),
        "{report}"
    );
    assert!(has(&lines, "note", &["--dry-run"]), "{report}");
    let logs = section(&report, "log");
    assert!(
        has(
            &logs,
            "note",
            &[text_of(&log), "does not exist", "not checked"]
        ),
        "{report}"
    );
    assert_eq!(tree(&env.root), before, "doctor created something");
    assert!(!log.exists());
    // No tokfold on the scratch PATH is the one problem.
    assert!(
        has(
            &section(&report, "tokfold on PATH"),
            "problem",
            &["no executable tokfold"]
        ),
        "{report}"
    );
    assert_eq!(problems(&report), 1, "{report}");
}

/// A home without a settings file is reported as one, and doctor creates no `.claude`.
#[test]
fn a_missing_settings_file_is_a_problem_and_nothing_is_created() {
    let env = Env::new("missing");
    let report = env.report(&[]);
    assert!(
        has(
            &section(&report, "settings"),
            "problem",
            &[text_of(&env.settings()), "does not exist"]
        ),
        "{report}"
    );
    assert!(
        has(&section(&report, "log"), "note", &["no log to check"]),
        "{report}"
    );
    assert!(!env.home.join(".claude").exists());
    assert_eq!(fs::read_dir(&env.home).unwrap().count(), 0);
}

/// Without `HOME` doctor reads no settings file and says so.
#[test]
fn without_home_no_settings_file_is_read() {
    let env = Env::new("no_home");
    env.write_settings(&one_hook("PostToolUse", "mcp__.*", "tokfold hook"));
    let mut command = env.command(&[], &[]);
    command.env_remove("HOME");
    #[cfg(windows)]
    command.env_remove("USERPROFILE");
    let report = printed(&bounded(command));
    assert!(
        has(
            &section(&report, "settings"),
            "problem",
            &["HOME is not set"]
        ),
        "{report}"
    );
    assert!(!report.contains("tokfold hook under"), "{report}");
}

/// Nothing from the settings file reaches either stream but what concerns the hook: not
/// another setting, not another hook, not an environment assignment in the hook's own
/// command, not a word this build refuses. Nor does a variable from doctor's environment.
#[test]
fn other_settings_env_values_and_secrets_are_never_printed() {
    let env = Env::new("secrets");
    let log = env.root.join("hook's log.jsonl");
    // Quote the argument for the command parser, then encode the command as JSON.
    // In particular, a Windows path contains backslashes at both layers.
    let quoted = text_of(&log).replace('\'', "'\\''");
    let settings = format!(
        r#"{{
  "env": {{"API_KEY": "SECRET-ENV-VALUE"}},
  "permissions": {{"allow": ["Bash(SECRET-PERMISSION)"]}},
  "apiKeyHelper": "SECRET-HELPER",
  "hooks": {{
    "PreToolUse": [{{"matcher": "Bash", "hooks": [{{"type": "command", "command": "SECRET-OTHER-HOOK"}}]}}],
    "PostToolUse": [
      {{"matcher": "mcp__.*", "hooks": [
        {{"type": "command", "command": {command}}},
        {{"type": "command", "command": "tokfold hook --SECRET-UNKNOWN-FLAG"}},
        {{"type": "command", "command": "tokfold hook --profile SECRET-PROFILE"}},
        {{"type": "command", "command": "SECRET-PIPED=1 tokfold hook | cat"}},
        {{"type": "command", "command": "npx tokfold hook SECRET-NPX"}},
        {{"type": "command", "command": "tokfold report SECRET-REPORT"}}
      ]}}
    ]
  }}
}}"#,
        command = tokfold_mcp::json::Value::string(format!(
            "TOKEN=SECRET-ASSIGNED OTHER='SECRET QUOTED' tokfold hook --log '{quoted}'"
        ))
    );
    env.write_settings(&settings);
    let out = bounded(env.command(&[], &[("SECRET_VARIABLE", "SECRET-DOCTOR-ENV")]));
    let report = printed(&out);
    assert!(!report.contains("SECRET"), "{report}");
    let lines = section(&report, "settings");
    assert!(
        has(&lines, "ok", &["PostToolUse", "--log", text_of(&log)]),
        "{report}"
    );
    assert!(
        has(&lines, "note", &["sets 2 environment variable(s)"]),
        "{report}"
    );
    assert!(
        has(
            &lines,
            "problem",
            &["this build refuses (unexpected argument found)"]
        ),
        "{report}"
    );
    assert!(
        has(
            &lines,
            "problem",
            &["this build refuses (one of the values isn't valid for an argument)"]
        ),
        "{report}"
    );
    assert!(
        has(&lines, "note", &["2 hook command(s) mention tokfold"]),
        "{report}"
    );
    assert!(
        has(
            &lines,
            "note",
            &["1 hook command(s) run tokfold with a subcommand"]
        ),
        "{report}"
    );
}

/// Each way a settings file can fail to be read is a problem of its own, and doctor
/// goes on to the log check after it.
#[test]
fn an_unusable_settings_file_is_reported_and_not_read() {
    let env = Env::new("unusable");
    let cases: [(&str, Vec<u8>, &str); 5] = [
        (
            "invalid",
            b"{\"hooks\": ".to_vec(),
            "cannot be read as JSON: invalid JSON at byte 10",
        ),
        (
            "duplicate",
            b"{\"a\":1,\"a\":2}".to_vec(),
            "cannot be read as JSON",
        ),
        ("array", b"[]".to_vec(), "is JSON but not an object"),
        (
            "binary",
            b"{\"a\":\"\xff\"}".to_vec(),
            "is not UTF-8 (byte 6 is not)",
        ),
        ("empty", Vec::new(), "cannot be read as JSON"),
    ];
    for (name, bytes, expected) in cases {
        let path = env.root.join(format!("{name}.json"));
        fs::write(&path, &bytes).unwrap();
        let report = env.report(&["--settings", text_of(&path)]);
        assert!(
            has(
                &section(&report, "settings"),
                "problem",
                &[text_of(&path), expected]
            ),
            "{name}: {report}"
        );
        assert!(report.contains("\nlog\n"), "{name}: {report}");
        assert_eq!(fs::read(&path).unwrap(), bytes, "{name}");
    }
}

/// A settings file past the limit is refused by its length, before a byte is read; one
/// at the limit is read.
#[test]
fn a_huge_settings_file_is_not_read() {
    let env = Env::new("huge");
    let limit = 1024 * 1024;
    let path = env.root.join("huge.json");
    let mut text = vec![b' '; limit];
    text[0] = b'{';
    *text.last_mut().unwrap() = b'}';
    fs::write(&path, &text).unwrap();
    let report = env.report(&["--settings", text_of(&path)]);
    assert!(
        has(&section(&report, "settings"), "ok", &["read"]),
        "{report}"
    );
    text.push(b'\n');
    fs::write(&path, &text).unwrap();
    let report = env.report(&["--settings", text_of(&path)]);
    assert!(
        has(
            &section(&report, "settings"),
            "problem",
            &["holds 1048577 bytes, more than the 1048576 doctor reads: not read"]
        ),
        "{report}"
    );
}

/// A directory, and on Unix a FIFO with no writer, at the settings path are named and
/// not opened: an open of the FIFO would block the run past [`DEADLINE`].
#[test]
fn a_settings_path_that_is_not_a_regular_file_is_not_opened() {
    let env = Env::new("special");
    let dir = env.root.join("dir.json");
    fs::create_dir(&dir).unwrap();
    let report = env.report(&["--settings", text_of(&dir)]);
    assert!(
        has(
            &section(&report, "settings"),
            "problem",
            &["is a directory, not a regular file: not opened"]
        ),
        "{report}"
    );
    #[cfg(unix)]
    {
        let fifo = env.root.join("fifo.json");
        if !mkfifo(&fifo) {
            return;
        }
        let report = env.report(&["--settings", text_of(&fifo)]);
        assert!(
            has(
                &section(&report, "settings"),
                "problem",
                &["is a FIFO, not a regular file: not opened"]
            ),
            "{report}"
        );
    }
}

/// Make a FIFO at `path` with the `mkfifo` found on the test's own `PATH`; `false`, and
/// the caller returns early, on a machine without one.
#[cfg(unix)]
fn mkfifo(path: &Path) -> bool {
    Command::new("mkfifo")
        .arg(path)
        .status()
        .is_ok_and(|status| status.success())
}

/// A settings file this process cannot read is reported with the error, not as missing.
#[cfg(unix)]
#[test]
fn an_unreadable_settings_file_is_reported_with_its_error() {
    use std::os::unix::fs::PermissionsExt as _;
    let env = Env::new("unreadable");
    let path = env.write_settings("{}");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&path).is_ok() {
        // Running as a user the mode does not stop, such as root: nothing to show.
        return;
    }
    let report = env.report(&[]);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(
        has(
            &section(&report, "settings"),
            "problem",
            &["cannot be read: Permission denied"]
        ),
        "{report}"
    );
}

/// `disableAllHooks` stops every hook, so it is a problem even beside a hook that is fine.
#[test]
fn disable_all_hooks_is_a_problem() {
    let env = Env::new("disabled");
    let mut settings = one_hook("PostToolUse", "mcp__.*", "tokfold hook");
    settings.insert_str(1, r#""disableAllHooks": true, "#);
    env.write_settings(&settings);
    let report = env.report(&[]);
    let lines = section(&report, "settings");
    assert!(
        has(&lines, "problem", &["disableAllHooks is true"]),
        "{report}"
    );
    assert!(
        has(&lines, "ok", &["tokfold hook under PostToolUse"]),
        "{report}"
    );
}

/// A hook under another event replaces nothing; a hook with no matcher runs after every
/// tool; one with `--print-config` prints a fragment; none of them is mistaken for fine.
#[test]
fn a_hook_installed_where_it_does_nothing_is_a_problem() {
    let env = Env::new("misplaced");
    let path = env.write_settings(&one_hook("PreToolUse", "mcp__.*", "tokfold hook"));
    let report = env.report(&[]);
    let lines = section(&report, "settings");
    assert!(
        has(
            &lines,
            "problem",
            &["installed under PreToolUse", "only under PostToolUse"]
        ),
        "{report}"
    );
    fs::write(
        &path,
        r#"{"hooks":{"PostToolUse":[{"hooks":[{"type":"command","command":"tokfold hook --print-config"}]}]}}"#,
    )
    .unwrap();
    let report = env.report(&[]);
    let lines = section(&report, "settings");
    assert!(has(&lines, "ok", &["PostToolUse, no matcher"]), "{report}");
    assert!(has(&lines, "note", &["runs after every tool"]), "{report}");
    assert!(has(&lines, "problem", &["--print-config"]), "{report}");
    fs::write(&path, r#"{"hooks":{"PostToolUse":[]}}"#).unwrap();
    let report = env.report(&[]);
    assert!(
        has(
            &section(&report, "settings"),
            "problem",
            &["no tokfold hook in"]
        ),
        "{report}"
    );
}

/// A text from the settings file cannot drive the terminal the report is printed on.
#[test]
fn a_matcher_is_printed_escaped() {
    let env = Env::new("escaped");
    env.write_settings(&one_hook(
        "PostToolUse",
        "mcp__\\u001b[31m\\u202e",
        "tokfold hook",
    ));
    let report = env.report(&[]);
    assert!(
        !report.contains('\u{1b}') && !report.contains('\u{202e}'),
        "{report:?}"
    );
    assert!(
        report.contains("matcher \"mcp__\\u{1b}[31m\\u{202e}\""),
        "{report}"
    );
}

/// The build line says what this build was compiled with.
#[test]
fn the_build_line_names_the_tiktoken_feature() {
    let env = Env::new("build");
    let report = env.report(&[]);
    let lines = section(&report, "this build");
    let version = format!("tokfold {}", env!("CARGO_PKG_VERSION"));
    assert!(has(&lines, "ok", &[&version]), "{report}");
    if cfg!(feature = "tiktoken") {
        assert!(
            has(&lines, "ok", &["built with the tiktoken feature"]),
            "{report}"
        );
    } else {
        assert!(
            has(&lines, "note", &["built without the tiktoken feature"]),
            "{report}"
        );
    }
}

/// An executable script that leaves a mark beside itself when it runs.
#[cfg(unix)]
fn marking_script(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    fs::write(path, "#!/bin/sh\ntouch \"$0.ran\"\necho tokfold 9.9.9\n").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// The first executable `tokfold` on `PATH` is the one named; one that is not this build
/// is not run to learn its version; the ones after it are named as shadowed; files a
/// shell would skip are noted and skipped.
#[cfg(unix)]
#[test]
fn path_lookup_names_the_first_executable_and_never_runs_it() {
    use std::os::unix::fs::PermissionsExt as _;
    let env = Env::new("path_lookup");
    let dirs: Vec<PathBuf> = ["a", "b", "c", "d"]
        .iter()
        .map(|d| env.root.join(d))
        .collect();
    for dir in &dirs {
        fs::create_dir_all(dir).unwrap();
    }
    let not_executable = dirs[0].join("tokfold");
    fs::write(&not_executable, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&not_executable, fs::Permissions::from_mode(0o644)).unwrap();
    fs::create_dir(dirs[1].join("tokfold")).unwrap();
    let first = dirs[2].join("tokfold");
    marking_script(&first);
    let later = dirs[3].join("tokfold");
    marking_script(&later);
    let path = std::env::join_paths(&dirs).unwrap();
    let mut command = env.command(&[], &[]);
    command.env("PATH", &path);
    let report = printed(&bounded(command));
    let lines = section(&report, "tokfold on PATH");
    assert!(
        has(
            &lines,
            "note",
            &[text_of(&not_executable), "is not executable"]
        ),
        "{report}"
    );
    assert!(
        has(&lines, "note", &["is a directory, which a shell skips"]),
        "{report}"
    );
    assert!(has(&lines, "ok", &[text_of(&first)]), "{report}");
    assert!(
        has(
            &lines,
            "note",
            &[
                "not this build: other bytes",
                "doctor runs no other program",
                &format!("{} --version", first.display())
            ]
        ),
        "{report}"
    );
    assert!(
        has(&lines, "note", &[text_of(&later), "shadows it"]),
        "{report}"
    );
    assert!(!report.contains("9.9.9"), "{report}");
    for script in [&first, &later] {
        let mark = PathBuf::from(format!("{}.ran", script.display()));
        assert!(!mark.exists(), "doctor ran {}", script.display());
    }
}

/// A copy of this build on `PATH` is recognised by its bytes, a link to it as the same
/// file; either way it is this build, so a hook's exact tokenizer is judged by this
/// build's features.
#[cfg(unix)]
#[test]
fn this_build_on_path_is_recognised_by_bytes_and_by_identity() {
    let env = Env::new("this_build");
    let bin = Path::new(env!("CARGO_BIN_EXE_tokfold"));
    env.write_settings(&one_hook(
        "PostToolUse",
        "mcp__.*",
        "tokfold hook --tokenizer o200k",
    ));
    let copy = env.bin.join("tokfold");
    fs::copy(bin, &copy).unwrap();
    let report = env.report(&[]);
    let lines = section(&report, "tokfold on PATH");
    assert!(has(&lines, "ok", &[text_of(&copy)]), "{report}");
    assert!(
        has(&lines, "ok", &["the same bytes as this build"]),
        "{report}"
    );
    let settings = section(&report, "settings");
    if cfg!(feature = "tiktoken") {
        assert!(
            has(&settings, "ok", &["this build, which has it"]),
            "{report}"
        );
    } else {
        assert!(
            has(&settings, "problem", &["this build, which lacks it"]),
            "{report}"
        );
    }
    // One byte more, and it is another build.
    let mut bytes = fs::read(&copy).unwrap();
    bytes.push(0);
    fs::write(&copy, &bytes).unwrap();
    let report = env.report(&[]);
    assert!(
        has(
            &section(&report, "tokfold on PATH"),
            "note",
            &["not this build: other bytes"]
        ),
        "{report}"
    );
    assert!(
        has(&section(&report, "settings"), "note", &["is not known"]),
        "{report}"
    );
    // The same length, one byte changed in the middle.
    bytes.pop();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    fs::write(&copy, &bytes).unwrap();
    let report = env.report(&[]);
    assert!(
        has(
            &section(&report, "tokfold on PATH"),
            "note",
            &["not this build: other bytes"]
        ),
        "{report}"
    );
    fs::remove_file(&copy).unwrap();
    std::os::unix::fs::symlink(bin, &copy).unwrap();
    let report = env.report(&[]);
    let lines = section(&report, "tokfold on PATH");
    assert!(
        has(&lines, "ok", &[text_of(&copy), ", a symbolic link to"]),
        "{report}"
    );
    assert!(
        has(&lines, "ok", &["the same file as this build"]),
        "{report}"
    );
}

/// A hook command that names its program by path is checked against that file, not
/// against `PATH`.
#[cfg(unix)]
#[test]
fn a_program_path_in_the_hook_is_checked_itself() {
    let env = Env::new("program_path");
    let script = env.root.join("tokfold");
    marking_script(&script);
    let missing = env.root.join("gone").join("tokfold");
    let settings = format!(
        r#"{{"hooks":{{"PostToolUse":[{{"matcher":"mcp__.*","hooks":[
            {{"type":"command","command":"{} hook"}},
            {{"type":"command","command":"{} hook"}},
            {{"type":"command","command":"{} hook"}}]}}]}}}}"#,
        script.display(),
        missing.display(),
        env!("CARGO_BIN_EXE_tokfold"),
    );
    env.write_settings(&settings);
    let report = env.report(&[]);
    let lines = section(&report, "settings");
    assert!(
        has(&lines, "ok", &["it runs", text_of(&script)]),
        "{report}"
    );
    assert!(
        has(&lines, "note", &["not this build: other bytes"]),
        "{report}"
    );
    assert!(
        has(&lines, "problem", &[text_of(&missing), "cannot be found"]),
        "{report}"
    );
    assert!(
        has(&lines, "ok", &["the same file as this build"]),
        "{report}"
    );
    assert!(
        !Path::new(&format!("{}.ran", script.display())).exists(),
        "doctor ran the script"
    );
}

/// Reading the contents before doctor runs can itself advance the access time.
/// Take metadata only until both observations are complete.
#[cfg(unix)]
fn stamp(path: &Path) -> (std::time::SystemTime, std::time::SystemTime, i64, i64, u64) {
    use std::os::unix::fs::MetadataExt as _;
    let meta = fs::metadata(path).unwrap();
    (
        meta.modified().unwrap(),
        meta.accessed().unwrap(),
        meta.ctime(),
        meta.ctime_nsec(),
        meta.len(),
    )
}

/// An existing log is opened for appending and left exactly as it was: content, length,
/// modification, access and change times. Its times are set into the past first, so a
/// touch would show as a move to the present.
#[cfg(unix)]
#[test]
fn an_existing_log_is_opened_for_appending_and_left_untouched() {
    let env = Env::new("log_existing");
    let log = env.root.join("hook.jsonl");
    let contents = b"{\"tool\":\"x\"}\n";
    fs::write(&log, contents).unwrap();
    let past = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let times = fs::FileTimes::new().set_accessed(past).set_modified(past);
    fs::File::options()
        .write(true)
        .open(&log)
        .unwrap()
        .set_times(times)
        .unwrap();
    let before = stamp(&log);
    let report = env.report(&["--log", text_of(&log)]);
    assert!(
        has(
            &section(&report, "log"),
            "ok",
            &[
                text_of(&log),
                "(--log)",
                "could open for appending; nothing was written"
            ]
        ),
        "{report}"
    );
    assert_eq!(stamp(&log), before);
    assert_eq!(fs::read(&log).unwrap(), contents);
}

/// Every log that cannot take a line is a problem, and none of them is created, opened
/// or changed: a missing directory, a directory, a FIFO, a file this process cannot
/// write. A missing file in a directory is a note: it is not created to find out more.
#[cfg(unix)]
#[test]
fn a_log_the_hook_cannot_append_to_is_a_problem_and_nothing_is_created() {
    use std::os::unix::fs::PermissionsExt as _;
    let env = Env::new("log_problems");
    let missing_dir = env.root.join("no").join("hook.jsonl");
    let dir = env.root.join("dir.jsonl");
    fs::create_dir(&dir).unwrap();
    let read_only = env.root.join("read_only.jsonl");
    fs::write(&read_only, "").unwrap();
    fs::set_permissions(&read_only, fs::Permissions::from_mode(0o444)).unwrap();
    let missing = env.root.join("new.jsonl");
    let fifo = env.root.join("fifo.jsonl");
    let have_fifo = mkfifo(&fifo);
    let before = tree(&env.root);
    let check = |log: &Path| env.report(&["--log", text_of(log)]);

    let report = check(&missing_dir);
    assert!(
        has(
            &section(&report, "log"),
            "problem",
            &["does not exist, and its directory", "skips every line"]
        ),
        "{report}"
    );
    let report = check(&dir);
    assert!(
        has(
            &section(&report, "log"),
            "problem",
            &["is a directory: the hook skips every line, and doctor did not open it"]
        ),
        "{report}"
    );
    let report = check(&missing);
    assert!(
        has(
            &section(&report, "log"),
            "note",
            &["does not exist; the hook would create it in", "not checked"]
        ),
        "{report}"
    );
    if fs::OpenOptions::new()
        .append(true)
        .open(&read_only)
        .is_err()
    {
        let report = check(&read_only);
        assert!(
            has(
                &section(&report, "log"),
                "problem",
                &["cannot be opened for appending: Permission denied"]
            ),
            "{report}"
        );
    }
    if have_fifo {
        let report = check(&fifo);
        assert!(
            has(
                &section(&report, "log"),
                "problem",
                &["is a FIFO: the hook skips every line, and doctor did not open it"]
            ),
            "{report}"
        );
    }
    let report = check(Path::new("/dev/stdout"));
    assert!(
        has(
            &section(&report, "log"),
            "note",
            &["names a descriptor", "not checked"]
        ),
        "{report}"
    );
    assert_eq!(tree(&env.root), before, "doctor created something");
    assert_eq!(fs::read(&read_only).unwrap(), b"");
}

/// A relative `--log` in an installed hook is not checked against doctor's directory,
/// where the file may exist and mean nothing; an absolute one is checked.
#[test]
fn a_relative_log_in_the_settings_is_not_checked() {
    let env = Env::new("log_relative");
    fs::write(env.root.join("rel.jsonl"), "").unwrap();
    env.write_settings(&one_hook(
        "PostToolUse",
        "mcp__.*",
        "tokfold hook --log rel.jsonl",
    ));
    let report = env.report(&[]);
    assert!(
        has(
            &section(&report, "settings"),
            "note",
            &["its --log rel.jsonl is relative", "not checked"]
        ),
        "{report}"
    );
    assert!(
        has(&section(&report, "log"), "note", &["no log to check"]),
        "{report}"
    );
}

/// On Unix the report is not appended to the settings file it read: refused before the
/// read, exit `2`, the file as it was.
#[cfg(unix)]
#[test]
fn standard_output_redirected_into_the_settings_file_is_refused() {
    let env = Env::new("into_settings");
    let text = one_hook("PostToolUse", "mcp__.*", "tokfold hook");
    let path = env.write_settings(&text);
    let mut command = env.command(&[], &[]);
    command.stdout(fs::OpenOptions::new().append(true).open(&path).unwrap());
    let mut child = command.spawn().unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("is the file standard output is redirected to"),
        "{stderr}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

/// A hook with an `args` list runs without a shell: its words are taken as written, so a
/// `$` or a space in one is no shell syntax, and a placeholder leaves the command unread.
#[test]
fn an_exec_form_hook_is_read_from_its_args() {
    let home = Env::new("exec-form");
    let settings = |command: &str, args: &str| {
        format!(
            r#"{{"hooks":{{"PostToolUse":[{{"matcher":"mcp__.*","hooks":[{{"type":"command","command":"{command}","args":{args}}}]}}]}}}}"#
        )
    };
    home.write_settings(&settings(
        "tokfold",
        r#"["hook", "--dry-run", "--log", "/no-such-dir/a $b"]"#,
    ));
    let report = home.report(&[]);
    let lines = section(&report, "settings");
    assert!(
        has(
            &lines,
            "ok",
            &["PostToolUse", "--dry-run", "/no-such-dir/a $b"]
        ),
        "{report}"
    );
    for (command, args) in [
        ("tokfold", r#"["hook", "--log", "${CLAUDE_PROJECT_DIR}/x"]"#),
        ("tokfold", r#""hook""#),
        ("npx", r#"["tokfold", "hook"]"#),
        ("tokfold hook", "[]"),
    ] {
        home.write_settings(&settings(command, args));
        let report = home.report(&[]);
        let lines = section(&report, "settings");
        assert!(
            has(&lines, "note", &["1 hook command(s) mention tokfold"]),
            "{command} {args}: {report}"
        );
        assert!(has(&lines, "problem", &["no tokfold hook"]), "{report}");
    }
}
