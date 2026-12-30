//! `docs/json-output.md` against the JSON the built binary prints.
//!
//! The document lists, for every JSON output of the CLI, the keys of each object in
//! tables this file parses. Each test below runs the binary on synthetic inputs and
//! checks every object of the output against the shape the document gives it: the keys,
//! in the document's order, and the type of each value. A key the output adds, drops,
//! renames or moves fails the test until the document says the same, and so does a key the
//! document lists that no run here reaches.
//!
//! # Extending it
//!
//! * **A new key** in an output: add its row to the table of its shape in the document.
//!   When the existing inputs do not reach it, extend the fixture of that output's test
//!   until they do; the test names the path no run reached.
//! * **A key present only under a flag**: write the flag in its *Present* cell,
//!   add that text to [`CONDITIONS`], and add a [`Run`] with the flag that lists the text
//!   in its `conditions`. A run that does not list it must not print the key.
//! * **A new object**: a `### Name` heading, a `<!-- shape: Name -->` line and a table, and
//!   a `[Name](#name)` link in the *Type* cell of the key that holds it.
//! * **A new output**: a section with a `<!-- output: name -->` table, a test here that
//!   calls [`check_output`] with its runs, and its name in [`OUTPUTS`].
//!
//! The runs that need an exact tokenizer happen only in a build with the `tiktoken`
//! feature. Without it, a key only those runs can print is not required to be reached.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokfold_mcp::json::{self, Object, Value};

/// The reference, from the root of the repository.
const DOC: &str = "docs/json-output.md";

/// Every output the document describes, by the name of its `<!-- output: -->` table.
const OUTPUTS: [&str; 7] = [
    "stats",
    "bench",
    "bench-payloads",
    "hook-log",
    "hook-reply",
    "hook-config",
    "report",
];

/// What a *Present* cell can say besides `always`.
const CONDITIONS: [&str; 5] = [EXPLAIN, EXACT, FILTER, TOP, PRICE];
const EXPLAIN: &str = "with `--explain`";
const EXACT: &str = "with `--tokenizer cl100k` or `o200k`";
const FILTER: &str = "with `--since` or `--project`";
const TOP: &str = "with `--top`";
const PRICE: &str = "with `--base-price`";

/// How long one run of the binary may take. Loading an exact tokenizer takes seconds in
/// a debug build, and more on a loaded machine; a run that hangs fails at this bound
/// instead of stalling the test.
const LIMIT: Duration = Duration::from_secs(300);

/// A homogeneous array the `grid` encoder wins on, with a rendering shorter in bytes.
const TABLE: &str = r#"[{"id":0,"name":"item0","active":true},{"id":1,"name":"item1","active":true},{"id":2,"name":"item2","active":true},{"id":3,"name":"item3","active":true}]"#;

/// Records the JSON Lines encoder wins on in tokens, with a rendering longer in bytes.
const SMALL_TABLE: &str = "{\"x_y\":8}\n{\"x_y\":3}\n{\"x_y\":3}\n{\"x_y\":9}\n";

// ---------------------------------------------------------------------------------------
// The document.

/// The type a *Type* cell names.
#[derive(Debug, Clone)]
struct Type {
    array: bool,
    kind: Kind,
    nullable: bool,
}

#[derive(Debug, Clone)]
enum Kind {
    String,
    Integer,
    Number,
    Boolean,
    Any,
    Shape(String),
}

/// One row of a table.
#[derive(Debug, Clone)]
enum Row {
    Key {
        key: String,
        ty: Type,
        present: String,
    },
    /// A `...` row: the keys of the shape it names.
    Spread(String),
}

/// One key of a shape, with the spreads resolved.
#[derive(Debug, Clone)]
struct Field {
    key: String,
    ty: Type,
    present: String,
}

/// The tables of the document.
#[derive(Debug)]
struct Doc {
    outputs: BTreeSet<String>,
    shapes: BTreeMap<String, Vec<Row>>,
    headings: BTreeSet<String>,
}

const HEADER: &str = "| Key | Type | Present | Meaning |";
const RULE: &str = "|---|---|---|---|";

fn load_doc() -> Doc {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(DOC);
    let text = fs::read_to_string(&path).unwrap_or_else(|err| {
        panic!(
            "reading {}: {err}; the reference lives in the repository, not in the package",
            path.display()
        )
    });
    parse_doc(&text)
}

fn parse_doc(text: &str) -> Doc {
    let lines: Vec<&str> = text.lines().collect();
    let mut doc = Doc {
        outputs: BTreeSet::new(),
        shapes: BTreeMap::new(),
        headings: BTreeSet::new(),
    };
    let mut i = 0;
    while let Some(line) = lines.get(i) {
        let number = i + 1;
        i += 1;
        if let Some(heading) = line.strip_prefix("### ") {
            doc.headings.insert(heading.trim().to_owned());
        }
        assert!(
            line.trim() != HEADER,
            "{DOC}:{number}: a key table without an `<!-- output: -->` or `<!-- shape: -->` \
             line above it"
        );
        if !line.trim_start().starts_with("<!--") {
            continue;
        }
        let marker = line
            .trim()
            .strip_prefix("<!--")
            .and_then(|rest| rest.strip_suffix("-->"))
            .map_or_else(
                || panic!("{DOC}:{number}: a comment that is not one line"),
                str::trim,
            );
        let (output, name) = match marker.split_once(':') {
            Some(("output", name)) => (true, name.trim()),
            Some(("shape", name)) => (false, name.trim()),
            _ => panic!("{DOC}:{number}: an unknown marker {marker:?}"),
        };
        assert_eq!(
            (lines.get(i).copied(), lines.get(i + 1).copied()),
            (Some(HEADER), Some(RULE)),
            "{DOC}:{number}: the table of {name} must follow its marker"
        );
        i += 2;
        let mut rows = Vec::new();
        while let Some(row) = lines.get(i).filter(|row| row.starts_with('|')) {
            rows.push(parse_row(row, i + 1));
            i += 1;
        }
        assert!(!rows.is_empty(), "{DOC}:{number}: {name} has no keys");
        if output {
            doc.outputs.insert(name.to_owned());
        }
        let earlier = doc.shapes.insert(name.to_owned(), rows);
        assert!(earlier.is_none(), "{DOC}:{number}: {name} is defined twice");
    }
    doc
}

fn parse_row(line: &str, number: usize) -> Row {
    let cells: Vec<&str> = line
        .trim()
        .strip_prefix('|')
        .and_then(|rest| rest.strip_suffix('|'))
        .unwrap_or_else(|| panic!("{DOC}:{number}: a row must start and end with `|`"))
        .split('|')
        .map(str::trim)
        .collect();
    let [key, ty, present, _meaning] = cells.as_slice() else {
        panic!("{DOC}:{number}: a row has four cells, and no `|` inside one: {line}");
    };
    let ty = parse_type(ty, number);
    if *key == "..." {
        let Type {
            array: false,
            kind: Kind::Shape(name),
            nullable: false,
        } = ty
        else {
            panic!("{DOC}:{number}: a `...` row names one shape");
        };
        assert_eq!(
            *present, "always",
            "{DOC}:{number}: a `...` row is always present"
        );
        return Row::Spread(name);
    }
    let key = key
        .strip_prefix('`')
        .and_then(|rest| rest.strip_suffix('`'))
        .filter(|key| !key.is_empty() && !key.contains('`'))
        .unwrap_or_else(|| panic!("{DOC}:{number}: a key is written in backticks: {key}"));
    Row::Key {
        key: key.to_owned(),
        ty,
        present: (*present).to_owned(),
    }
}

fn parse_type(cell: &str, number: usize) -> Type {
    let (cell, nullable) = cell
        .strip_suffix(" or null")
        .map_or((cell, false), |rest| (rest, true));
    let (cell, array) = cell
        .strip_prefix("array of ")
        .map_or((cell, false), |rest| (rest, true));
    let kind = match cell {
        "string" => Kind::String,
        "integer" => Kind::Integer,
        "number" => Kind::Number,
        "boolean" => Kind::Boolean,
        "any JSON value" => Kind::Any,
        link => {
            let (name, anchor) = link
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(')'))
                .and_then(|rest| rest.split_once("](#"))
                .unwrap_or_else(|| panic!("{DOC}:{number}: an unknown type {link:?}"));
            assert_eq!(
                anchor,
                name.to_lowercase(),
                "{DOC}:{number}: the link to {name} points elsewhere"
            );
            Kind::Shape(name.to_owned())
        }
    };
    Type {
        array,
        kind,
        nullable,
    }
}

impl Doc {
    /// The keys of `shape`, in order, with every `...` row replaced by the keys it names.
    fn fields(&self, shape: &str) -> Vec<Field> {
        let rows = self
            .shapes
            .get(shape)
            .unwrap_or_else(|| panic!("{DOC} names the shape {shape} and defines none"));
        let mut fields = Vec::new();
        for row in rows {
            match row {
                Row::Key { key, ty, present } => fields.push(Field {
                    key: key.clone(),
                    ty: ty.clone(),
                    present: present.clone(),
                }),
                Row::Spread(name) => fields.extend(self.fields(name)),
            }
        }
        let mut seen = BTreeSet::new();
        for field in &fields {
            assert!(
                seen.insert(&field.key),
                "{DOC}: {shape} lists `{}` twice",
                field.key
            );
        }
        fields
    }

    /// Every path under `shape`, with the conditions that must all hold for it to be
    /// printed.
    fn paths(&self, shape: &str, prefix: &str, needs: &[String], out: &mut Vec<KeyPath>) {
        for field in self.fields(shape) {
            let path = join(prefix, &field.key);
            let mut needs = needs.to_vec();
            if field.present != "always" {
                needs.push(field.present.clone());
            }
            if let Kind::Shape(inner) = &field.ty.kind {
                if field.ty.array {
                    self.paths(inner, &format!("{path}[]"), &needs, out);
                } else {
                    self.paths(inner, &path, &needs, out);
                }
            }
            out.push(KeyPath { path, needs });
        }
    }

    /// The shapes `shape` holds, itself included.
    fn reachable(&self, shape: &str, out: &mut BTreeSet<String>) {
        if !out.insert(shape.to_owned()) {
            return;
        }
        for row in self.shapes.get(shape).into_iter().flatten() {
            match row {
                Row::Key {
                    ty:
                        Type {
                            kind: Kind::Shape(name),
                            ..
                        },
                    ..
                }
                | Row::Spread(name) => self.reachable(name, out),
                Row::Key { .. } => {}
            }
        }
    }
}

/// A key's place in an output, `tools[].classes.replaced` say, and what it needs.
#[derive(Debug)]
struct KeyPath {
    path: String,
    needs: Vec<String>,
}

fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

// ---------------------------------------------------------------------------------------
// The check.

/// One run of the binary for an output: what it printed, as the JSON values the output
/// holds, and the conditions of the document it meets. `values` is `None` for a run this
/// build cannot make.
struct Run {
    label: String,
    conditions: Vec<&'static str>,
    values: Option<Vec<Value>>,
}

impl Run {
    fn new(label: &str, conditions: &[&'static str], values: Vec<Value>) -> Self {
        Self {
            label: label.to_owned(),
            conditions: conditions.to_vec(),
            values: Some(values),
        }
    }

    /// A run that needs an exact tokenizer, made only by a build that has one.
    fn exact(label: &str, conditions: &[&'static str], run: impl FnOnce() -> Vec<Value>) -> Self {
        Self {
            label: label.to_owned(),
            conditions: conditions.to_vec(),
            values: cfg!(feature = "tiktoken").then(run),
        }
    }

    fn meets(&self, needs: &[String]) -> bool {
        needs
            .iter()
            .all(|need| self.conditions.iter().any(|c| c == need))
    }
}

struct Checker<'a> {
    doc: &'a Doc,
    conditions: &'a [&'static str],
    label: &'a str,
    reached: BTreeSet<String>,
    errors: Vec<String>,
}

impl Checker<'_> {
    fn error(&mut self, path: &str, message: &str) {
        let at = if path.is_empty() { "the root" } else { path };
        self.errors
            .push(format!("{}: at {at}: {message}", self.label));
    }

    fn object(&mut self, value: &Value, shape: &str, path: &str) {
        let Some(actual) = value.as_object() else {
            self.error(
                path,
                &format!("{} where {shape} is an object", kind_of(value)),
            );
            return;
        };
        let mut expected = Vec::new();
        for field in self.doc.fields(shape) {
            if field.present == "always" || self.conditions.contains(&field.present.as_str()) {
                expected.push(field);
            } else if !CONDITIONS.contains(&field.present.as_str()) {
                self.error(
                    path,
                    &format!(
                        "`{}` has an unknown Present cell {:?}",
                        field.key, field.present
                    ),
                );
            }
        }
        let want: Vec<&str> = expected.iter().map(|f| f.key.as_str()).collect();
        let have: Vec<&str> = actual.iter().map(|(key, _)| key.as_str()).collect();
        if want != have {
            let missing: Vec<&&str> = want.iter().filter(|k| !have.contains(k)).collect();
            let extra: Vec<&&str> = have.iter().filter(|k| !want.contains(k)).collect();
            let how = if missing.is_empty() && extra.is_empty() {
                "the same keys in another order".to_owned()
            } else {
                format!("not documented {extra:?}, not printed {missing:?}")
            };
            self.error(
                path,
                &format!(
                    "{shape} keys differ from {DOC}: printed {have:?}, documented {want:?}; {how}"
                ),
            );
        }
        for (key, value) in actual {
            if let Some(field) = expected.iter().find(|f| &f.key == key) {
                let at = join(path, key);
                self.reached.insert(at.clone());
                self.value(value, &field.ty, &at);
            }
        }
    }

    fn value(&mut self, value: &Value, ty: &Type, path: &str) {
        if value.is_null() {
            if !ty.nullable {
                self.error(path, "null where the type has no `or null`");
            }
            return;
        }
        if ty.array {
            let Some(items) = value.as_array() else {
                self.error(
                    path,
                    &format!("{} where an array is documented", kind_of(value)),
                );
                return;
            };
            let at = format!("{path}[]");
            for item in items {
                self.one(item, &ty.kind, &at);
            }
        } else {
            self.one(value, &ty.kind, path);
        }
    }

    fn one(&mut self, value: &Value, kind: &Kind, path: &str) {
        let fits = match (kind, value) {
            (Kind::Any, _)
            | (Kind::String, Value::Str(_))
            | (Kind::Integer, Value::Int(_))
            | (Kind::Number, Value::Int(_) | Value::Float(_))
            | (Kind::Boolean, Value::Bool(_)) => true,
            (Kind::Shape(shape), _) => {
                self.object(value, shape, path);
                true
            }
            _ => false,
        };
        if !fits {
            self.error(
                path,
                &format!("{} where {kind:?} is documented", kind_of(value)),
            );
        }
    }
}

fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Int(_) => "an integer",
        Value::Float(_) => "a number with a fraction",
        Value::Str(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// Check every value of `runs` against the table of `output`, and that the runs that this
/// build made reach every key the document lists for it.
fn check_output(output: &str, runs: &[Run]) {
    let doc = load_doc();
    assert!(
        doc.outputs.contains(output),
        "{DOC} has no `<!-- output: {output} -->` table"
    );
    let mut reached = BTreeSet::new();
    let mut errors = Vec::new();
    for run in runs {
        let Some(values) = &run.values else { continue };
        assert!(!values.is_empty(), "{}: printed no JSON", run.label);
        let mut checker = Checker {
            doc: &doc,
            conditions: &run.conditions,
            label: &run.label,
            reached: BTreeSet::new(),
            errors: Vec::new(),
        };
        for value in values {
            checker.object(value, output, "");
        }
        reached.extend(checker.reached);
        errors.extend(checker.errors);
    }
    let mut paths = Vec::new();
    doc.paths(output, "", &[], &mut paths);
    for KeyPath { path, needs } in &paths {
        if !runs.iter().any(|run| run.meets(needs)) {
            errors.push(format!(
                "{output}: no run of this test meets {needs:?}, which `{path}` needs"
            ));
        } else if runs
            .iter()
            .any(|run| run.values.is_some() && run.meets(needs))
            && !reached.contains(path)
        {
            errors.push(format!(
                "{output}: no run reached `{path}`; extend the fixture so that one prints it"
            ));
        }
    }
    let mut report = String::new();
    for error in &errors {
        writeln!(report, "- {error}").unwrap();
    }
    assert!(
        errors.is_empty(),
        "{output} disagrees with {DOC}:\n{report}"
    );
}

// ---------------------------------------------------------------------------------------
// Running the binary.

/// An empty directory for one test.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("json_keys")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create the scratch directory");
    dir
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("the scratch path is UTF-8")
}

/// Run `tokfold args` with `stdin` as its standard input, and its standard output going
/// to `stdout`, or to a file of `dir` when that is `None`. Returns the exit status and
/// what that file holds. Files rather than pipes, so that no output size can block the
/// child while this waits for it.
fn run_in(dir: &Path, args: &[&str], stdin: &[u8], stdout: Option<File>) -> (ExitStatus, Vec<u8>) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let input = dir.join(format!("stdin-{n}"));
    let output = dir.join(format!("stdout-{n}"));
    fs::write(&input, stdin).expect("write the standard input");
    let stdout = stdout.unwrap_or_else(|| File::create(&output).expect("create the output"));
    let mut child = Command::new(env!("CARGO_BIN_EXE_tokfold"))
        .args(args)
        .stdin(File::open(&input).expect("open the standard input"))
        .stdout(stdout)
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn tokfold");
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait for tokfold") {
            break status;
        }
        if start.elapsed() > LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            panic!("tokfold {args:?} did not finish within {LIMIT:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    (status, fs::read(&output).unwrap_or_default())
}

/// The JSON lines of `bytes`, each ended by a newline.
fn lines(bytes: &[u8], what: &str) -> Vec<Value> {
    let text = std::str::from_utf8(bytes).unwrap_or_else(|_| panic!("{what}: not UTF-8"));
    assert!(
        text.ends_with('\n'),
        "{what}: not ended by a newline: {text:?}"
    );
    text.lines()
        .map(|line| json::parse(line).unwrap_or_else(|err| panic!("{what}: {err}: {line}")))
        .collect()
}

/// The one JSON line `args` prints, after an exit `0`.
fn one_line(dir: &Path, args: &[&str]) -> Vec<Value> {
    let (status, out) = run_in(dir, args, b"", None);
    assert_eq!(status.code(), Some(0), "tokfold {args:?}");
    let values = lines(&out, &format!("tokfold {args:?}"));
    assert_eq!(values.len(), 1, "tokfold {args:?} prints one line");
    values
}

/// A text as a JSON string.
fn quoted(text: &str) -> String {
    Value::string(text).to_string()
}

// ---------------------------------------------------------------------------------------
// The outputs.

#[test]
fn stats_json_has_the_documented_keys() {
    let dir = scratch("stats");
    let table = dir.join("table.json");
    fs::write(&table, TABLE).expect("write the table");
    let small = dir.join("small.json");
    fs::write(&small, r#"{"a":1}"#).expect("write the object");
    let records = dir.join("records.jsonl");
    fs::write(&records, SMALL_TABLE).expect("write the records");
    let (table, small, records) = (path_str(&table), path_str(&small), path_str(&records));
    let stats = |args: &[&str]| {
        let mut all = vec!["stats", "--json"];
        all.extend_from_slice(args);
        one_line(&dir, &all)
    };
    let runs = [
        Run::new("stats, grid wins", &[], stats(&["-i", table])),
        Run::new("stats, passthrough", &[], stats(&["-i", small])),
        Run::new(
            "stats --explain, aggressive, one encoder declines",
            &[EXPLAIN],
            stats(&["--explain", "--profile", "aggressive", "-i", table]),
        ),
        Run::new(
            "stats --explain, conservative JSON Lines, nothing offered",
            &[EXPLAIN],
            stats(&["--explain", "--profile", "conservative", "-i", records]),
        ),
        Run::exact("stats --tokenizer o200k", &[EXACT], || {
            stats(&["--tokenizer", "o200k", "-i", table])
        }),
        Run::exact(
            "stats --tokenizer cl100k --explain, passthrough",
            &[EXACT, EXPLAIN],
            || stats(&["--tokenizer", "cl100k", "--explain", "-i", small]),
        ),
    ];
    check_output("stats", &runs);
}

/// A transcript whose main chain and sidechain each hold an MCP result that is replaced,
/// one an encoder wins without a shorter rendering, and a built-in tool's text that is
/// not JSON; with a bill, a compaction and a line that is not JSON. The largest main-chain
/// result is a text, so that `--top 1` leaves a replaced and a not-shorter result out of
/// the tool table.
fn transcript() -> String {
    let call = |side: bool, request: &str, id: &str, name: &str| {
        format!(
            r#"{{"isSidechain":{side},"type":"assistant","requestId":"{request}","message":{{"usage":{{"input_tokens":10,"output_tokens":2,"cache_read_input_tokens":100,"cache_creation":{{"ephemeral_1h_input_tokens":40,"ephemeral_5m_input_tokens":3}}}},"content":[{{"type":"tool_use","id":"{id}","name":"{name}","input":{{}}}}]}}}}"#
        )
    };
    let result = |side: bool, id: &str, text: &str| {
        format!(
            r#"{{"isSidechain":{side},"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"{id}","content":{}}}]}}}}"#,
            quoted(text)
        )
    };
    [
        call(false, "r1", "t1", "mcp__srv__list"),
        result(false, "t1", TABLE),
        call(false, "r2", "t2", "mcp__srv__grep"),
        result(false, "t2", SMALL_TABLE),
        call(false, "r3", "t3", "Bash"),
        result(false, "t3", "listing.txt"),
        call(false, "r5", "t5", "Read"),
        result(false, "t5", &"a long text that is not JSON. ".repeat(20)),
        call(true, "s1", "u1", "mcp__side__list"),
        result(true, "u1", TABLE),
        call(true, "s2", "u2", "mcp__side__grep"),
        result(true, "u2", SMALL_TABLE),
        r#"{"type":"system","subtype":"compact_boundary"}"#.to_owned(),
        r#"{"type":"assistant","requestId":"r4","message":{"usage":{"input_tokens":5},"content":[]}}"#.to_owned(),
        "not json".to_owned(),
    ]
    .join("\n")
        + "\n"
}

#[test]
fn bench_json_has_the_documented_keys() {
    let dir = scratch("bench");
    let tree = dir.join("tree");
    fs::create_dir_all(tree.join("project")).expect("create the tree");
    fs::write(tree.join("project").join("session.jsonl"), transcript())
        .expect("write the transcript");
    let tree = path_str(&tree);
    let bench = |args: &[&str]| {
        let mut all = vec!["bench", "--json"];
        all.extend_from_slice(args);
        all.push(tree);
        one_line(&dir, &all)
    };
    let runs = [
        Run::new("bench", &[], bench(&[])),
        Run::new(
            "bench --profile aggressive",
            &[],
            bench(&["--profile", "aggressive"]),
        ),
        Run::exact("bench --tokenizer cl100k", &[], || {
            bench(&["--tokenizer", "cl100k"])
        }),
        Run::new("bench --top 1", &[TOP], bench(&["--top", "1"])),
        Run::new(
            "bench --base-price 3",
            &[PRICE],
            bench(&["--base-price", "3"]),
        ),
        Run::new(
            "bench --since --project",
            &[FILTER],
            bench(&["--since", "2026-12-01", "--project", "/work/app"]),
        ),
    ];
    check_output("bench", &runs);
}

#[test]
fn bench_payloads_json_has_the_documented_keys() {
    let dir = scratch("bench_payloads");
    let tree = dir.join("tree");
    fs::create_dir_all(&tree).expect("create the tree");
    for (name, text) in [
        ("table.json", TABLE),
        ("records.json", SMALL_TABLE),
        ("empty.json", ""),
        ("text.json", "not json"),
    ] {
        fs::write(tree.join(name), text).expect("write a payload");
    }
    let tree = path_str(&tree);
    let bench = |args: &[&str]| {
        let mut all = vec!["bench", "--payloads", "--json"];
        all.extend_from_slice(args);
        all.push(tree);
        one_line(&dir, &all)
    };
    let runs = [
        Run::new("bench --payloads", &[], bench(&[])),
        Run::exact("bench --payloads --tokenizer o200k", &[], || {
            bench(&["--tokenizer", "o200k"])
        }),
    ];
    check_output("bench-payloads", &runs);
}

/// The event Claude Code sends after a call of `tool`, as a `name` event.
fn event(name: &str, tool: &str, response: &Value) -> String {
    Object::new()
        .set("hook_event_name", Value::string(name))
        .set("tool_name", Value::string(tool))
        .set("tool_response", response.clone())
        .build()
        .to_string()
}

fn text_blocks(texts: &[&str]) -> Value {
    Value::Array(
        texts
            .iter()
            .map(|text| {
                Object::new()
                    .set("type", Value::string("text"))
                    .set("text", Value::string(*text))
                    .build()
            })
            .collect(),
    )
}

/// One hook run: its label, its arguments before `--log`, its standard input, and the
/// outcome its log line must say.
struct HookCase {
    label: &'static str,
    args: Vec<&'static str>,
    stdin: String,
    outcome: &'static str,
}

fn hook_cases() -> Vec<HookCase> {
    let mcp = |response: &Value| event("PostToolUse", "mcp__demo__query", response);
    let case = |label, args: &[&'static str], stdin: String, outcome| HookCase {
        label,
        args: args.to_vec(),
        stdin,
        outcome,
    };
    let exact_outcome = if cfg!(feature = "tiktoken") {
        "replaced"
    } else {
        "no_tokenizer"
    };
    vec![
        case("replaced", &[], mcp(&Value::string(TABLE)), "replaced"),
        case(
            "replaced, two texts",
            &[],
            mcp(&text_blocks(&["Found 4 rows:", TABLE])),
            "replaced",
        ),
        case(
            "would_replace",
            &["--dry-run"],
            mcp(&Value::string(TABLE)),
            "would_replace",
        ),
        case(
            "not_cheaper",
            &[],
            mcp(&Value::string(SMALL_TABLE)),
            "not_cheaper",
        ),
        case(
            "passthrough",
            &[],
            mcp(&Value::string(r#"{"a":1}"#)),
            "passthrough",
        ),
        case("rejected", &[], mcp(&Value::string("not json")), "rejected"),
        case(
            "not_a_string",
            &[],
            mcp(&Object::new().set("a", Value::Int(1)).build()),
            "not_a_string",
        ),
        case(
            "other_event",
            &[],
            event("PreToolUse", "mcp__demo__query", &Value::string(TABLE)),
            "other_event",
        ),
        case("unreadable", &[], "not an event".to_owned(), "unreadable"),
        case(
            "--tokenizer cl100k",
            &["--tokenizer", "cl100k"],
            mcp(&Value::string(TABLE)),
            exact_outcome,
        ),
    ]
}

#[test]
fn the_hook_log_line_has_the_documented_keys() {
    let dir = scratch("hook_log");
    let mut runs = Vec::new();
    for case in hook_cases() {
        let log = dir.join(format!("{}.jsonl", case.label.replace(' ', "_")));
        let mut args = vec!["hook"];
        args.extend_from_slice(&case.args);
        args.extend(["--log", path_str(&log)]);
        let (status, _) = run_in(&dir, &args, case.stdin.as_bytes(), None);
        assert_eq!(status.code(), Some(0), "{}", case.label);
        let values = lines(&fs::read(&log).expect("read the log"), case.label);
        assert_eq!(values.len(), 1, "{}: one line per run", case.label);
        let outcome = values.first().and_then(|v| v.get("outcome"));
        assert_eq!(
            outcome.and_then(Value::as_str),
            Some(case.outcome),
            "{}",
            case.label
        );
        runs.push(Run::new(case.label, &[], values));
    }
    // A standard output open for reading only: the reply cannot be written. On Unix the
    // hook writes through descriptor 1 and sees the error.
    if cfg!(unix) {
        let log = dir.join("write_failed.jsonl");
        let sink = dir.join("sink");
        fs::write(&sink, b"").expect("create the sink");
        let read_only = File::open(&sink).expect("open the sink read-only");
        let args = ["hook", "--log", path_str(&log)];
        let stdin = event("PostToolUse", "mcp__demo__query", &Value::string(TABLE));
        let (status, _) = run_in(&dir, &args, stdin.as_bytes(), Some(read_only));
        assert_eq!(status.code(), Some(0));
        let values = lines(&fs::read(&log).expect("read the log"), "write_failed");
        let outcome = values.first().and_then(|v| v.get("outcome"));
        assert_eq!(outcome.and_then(Value::as_str), Some("write_failed"));
        runs.push(Run::new("write_failed", &[], values));
    }
    check_output("hook-log", &runs);
}

#[test]
fn the_hook_reply_has_the_documented_keys() {
    let dir = scratch("hook_reply");
    let mut runs = Vec::new();
    // `--dry-run` needs `--log`, so every case is given one.
    let log = dir.join("hook.jsonl");
    for case in hook_cases() {
        let mut args = vec!["hook"];
        args.extend_from_slice(&case.args);
        args.extend(["--log", path_str(&log)]);
        let (status, out) = run_in(&dir, &args, case.stdin.as_bytes(), None);
        assert_eq!(status.code(), Some(0), "{}", case.label);
        // Only a run that replaces prints a reply; a dry run's log says `would_replace`
        // and it prints nothing.
        if case.outcome == "replaced" {
            let values = lines(&out, case.label);
            assert_eq!(values.len(), 1, "{}: one line", case.label);
            runs.push(Run::new(case.label, &[], values));
        } else {
            assert!(out.is_empty(), "{}: printed {out:?}", case.label);
        }
    }
    check_output("hook-reply", &runs);
}

#[test]
fn the_hook_settings_fragment_has_the_documented_keys() {
    let dir = scratch("hook_config");
    let log = dir.join("hook.jsonl");
    let config = |args: &[&str]| {
        let mut all = vec!["hook", "--print-config"];
        all.extend_from_slice(args);
        let (status, out) = run_in(&dir, &all, b"", None);
        assert_eq!(status.code(), Some(0), "{all:?}");
        let text = String::from_utf8(out).expect("UTF-8");
        vec![json::parse(&text).unwrap_or_else(|err| panic!("{all:?}: {err}: {text}"))]
    };
    let runs = [
        Run::new("--print-config", &[], config(&[])),
        Run::new(
            "--print-config with every flag",
            &[],
            config(&[
                "--matcher",
                "mcp__srv__.*",
                "--profile",
                "aggressive",
                "--log",
                path_str(&log),
                "--dry-run",
            ]),
        ),
        Run::exact("--print-config --tokenizer o200k", &[], || {
            config(&["--tokenizer", "o200k"])
        }),
    ];
    check_output("hook-config", &runs);
}

#[test]
fn report_json_has_the_documented_keys() {
    let dir = scratch("report");
    let log = dir.join("hook.jsonl");
    let line = |tool: &str, outcome: &str, real: &str| {
        format!(
            r#"{{"tool":{tool},"outcome":"{outcome}","encoder":"grid","bytesBefore":153,"bytesAfter":81,"estTokensBefore":56,"estTokensAfter":40,"realTokensBefore":{real},"realTokensAfter":{real},"texts":1,"outcomeTexts":1}}"#
        )
    };
    let text = [
        line(r#""mcp__srv__list""#, "replaced", "null"),
        line(r#""mcp__srv__get""#, "would_replace", "30"),
        line(r#""Bash""#, "passthrough", "null"),
        line("null", "unreadable", "null"),
        r#"{"tool":"mcp__other__x","outcome":"a_later_outcome","aLaterKey":1}"#.to_owned(),
        "not json".to_owned(),
    ]
    .join("\n")
        + "\n";
    fs::write(&log, text).expect("write the log");
    let runs = [Run::new(
        "report",
        &[],
        one_line(&dir, &["report", "--json", path_str(&log)]),
    )];
    check_output("report", &runs);
}

// ---------------------------------------------------------------------------------------
// The document itself.

/// The document describes the outputs this file checks and no other, every shape it
/// defines is held by one of them and has its heading, and every *Present* cell is one
/// this file knows.
#[test]
fn the_reference_defines_each_output_and_no_unused_shape() {
    let doc = load_doc();
    let known: BTreeSet<String> = OUTPUTS.iter().map(|&name| name.to_owned()).collect();
    assert_eq!(doc.outputs, known, "the outputs of {DOC}");
    let mut used = BTreeSet::new();
    for output in &doc.outputs {
        doc.reachable(output, &mut used);
    }
    let defined: BTreeSet<String> = doc.shapes.keys().cloned().collect();
    assert_eq!(used, defined, "every shape of {DOC} is held by an output");
    for shape in defined.difference(&doc.outputs) {
        assert!(
            doc.headings.contains(shape),
            "{DOC}: the shape {shape} has no `### {shape}` heading for its links"
        );
    }
    for (shape, rows) in &doc.shapes {
        for row in rows {
            if let Row::Key { key, present, .. } = row {
                assert!(
                    present == "always" || CONDITIONS.contains(&present.as_str()),
                    "{DOC}: {shape}.{key} has an unknown Present cell {present:?}"
                );
            }
        }
    }
}
