//! Milestone 7a contract: `init [path]` and `new`, observed at the process boundary.
//!
//! Every assertion goes through the built `deccy` binary, so the flags, the human envelope, the
//! JSON envelope and the exit codes are the contract. Files are read where the layout matters:
//! the four entries `init` creates, the record `new` writes, the prose it points at, and the exact
//! bytes of a claimed or created file.
//!
//! Digests are recomputed here from .rounds/api.md with `blake3` directly — never by calling a
//! deccy library function — so a pin written at "the target's current digest" can be checked
//! without `status` or `list`. Every test owns a `TempDir` and runs the binary inside it; this
//! repository's own `.deccy/` is never touched.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;

const FORMAT_LINE: &[u8] = b"deccy-cli-exp 1\n";
const EMPTY_BLOB_HASH: &str = "b6aa9f3c176c3240c3f6eba3f3880e00d157e0d0c4388b7685e06faaccbfa630";

// ---------------------------------------------------------------- helpers: process boundary

fn deccy(dir: &TempDir) -> Command {
    let mut command = Command::cargo_bin("deccy").expect("binary built by cargo");
    command.current_dir(dir.path());
    command
}

fn run(dir: &TempDir, args: &[&str]) -> Output {
    deccy(dir).args(args).output().expect("run deccy")
}

fn run_env(dir: &TempDir, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = deccy(dir);
    command.args(args);
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().expect("run deccy with overrides")
}

fn run_stdin(dir: &TempDir, args: &[&str], stdin: &[u8]) -> Output {
    deccy(dir)
        .args(args)
        .write_stdin(stdin.to_vec())
        .output()
        .expect("run deccy with stdin")
}

fn code(output: &Output) -> i32 {
    output
        .status
        .code()
        .unwrap_or_else(|| panic!("process terminated by a signal: {output:?}"))
}

fn stdout(output: &Output) -> String {
    assert_eq!(code(output), 0, "a success exits 0: {output:?}");
    assert!(output.stderr.is_empty(), "a success says nothing on stderr");
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

/// One success fact on stdout: newline-terminated, exactly one line, no decoration.
fn one_line(output: &Output) -> String {
    let text = stdout(output);
    assert!(
        text.ends_with('\n'),
        "a human fact is newline-terminated: {text:?}"
    );
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1, "new prints one fact: {text:?}");
    lines[0].to_string()
}

/// Human refusals are `deccy: <reason>` on stderr with two-space-indented evidence, exit 1 and no
/// stdout. Needles are matched case-insensitively so the contract is the named thing, not its
/// capitalisation in a particular sentence.
fn human_refusal(output: &Output, needles: &[&str]) {
    assert_eq!(code(output), 1, "a refusal exits 1: {output:?}");
    assert!(output.stdout.is_empty(), "a human refusal writes no stdout");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.starts_with("deccy: "),
        "a refusal starts with `deccy: `: {stderr:?}"
    );
    assert!(
        stderr.lines().skip(1).all(|line| line.starts_with("  ")),
        "every evidence line is indented two spaces: {stderr:?}"
    );
    assert!(!stderr.contains("panicked"), "no panic: {stderr:?}");
    let lower = stderr.to_lowercase();
    for needle in needles {
        assert!(
            lower.contains(&needle.to_lowercase()),
            "{needle:?} missing from {stderr:?}"
        );
    }
}

/// Exactly one newline-terminated JSON object: a second object, a log line or pretty-printed
/// multi-line JSON would all break the frozen envelope.
fn one_json(output: &Output) -> Value {
    let bytes = &output.stdout;
    assert_eq!(bytes.last(), Some(&b'\n'), "envelope is newline-terminated");
    assert_eq!(
        bytes.iter().filter(|&&byte| byte == b'\n').count(),
        1,
        "expected exactly one JSON object on stdout: {:?}",
        String::from_utf8_lossy(bytes)
    );
    serde_json::from_slice(bytes)
        .unwrap_or_else(|error| panic!("stdout is one JSON object: {error}: {bytes:?}"))
}

fn json_success(output: &Output, verb: &str) -> Value {
    assert_eq!(code(output), 0, "a JSON success exits 0: {output:?}");
    assert!(output.stderr.is_empty(), "no duplicate human refusal");
    let envelope = one_json(output);
    assert_eq!(envelope["ok"].as_bool(), Some(true), "{envelope}");
    assert_eq!(envelope["verb"].as_str(), Some(verb), "{envelope}");
    envelope
}

fn json_refusal(output: &Output, needles: &[&str]) -> Value {
    assert_eq!(code(output), 1, "a JSON refusal exits 1: {output:?}");
    assert!(output.stderr.is_empty(), "the JSON refusal goes to stdout");
    let envelope = one_json(output);
    assert_eq!(
        envelope.as_object().map(|object| object.len()),
        Some(3),
        "ok, error and evidence — no extra fields: {envelope}"
    );
    assert_eq!(envelope["ok"].as_bool(), Some(false), "{envelope}");
    let evidence = envelope["evidence"]
        .as_array()
        .expect("evidence is an array");
    assert!(
        evidence.iter().all(|item| item.is_string()),
        "evidence items are strings: {envelope}"
    );
    let text = format!("{} {:?}", envelope["error"], evidence);
    let lower = text.to_lowercase();
    for needle in needles {
        assert!(
            lower.contains(&needle.to_lowercase()),
            "{needle:?} missing from {envelope}"
        );
    }
    envelope
}

// ---------------------------------------------------------------- helpers: files on disk

fn entries(path: &Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(path)
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("utf-8 file name")
        })
        .collect();
    found.sort();
    found
}

fn snapshot_at(base: &Path, relative: &str, out: &mut Vec<(String, Vec<u8>)>) {
    let directory = if relative.is_empty() {
        base.to_path_buf()
    } else {
        base.join(relative)
    };
    for entry in fs::read_dir(&directory).expect("read_dir") {
        let entry = entry.expect("directory entry");
        let name = entry.file_name().into_string().expect("utf-8 name");
        let child = if relative.is_empty() {
            name
        } else {
            format!("{relative}/{name}")
        };
        let metadata = fs::symlink_metadata(entry.path()).expect("symlink_metadata");
        if metadata.file_type().is_symlink() {
            let target = fs::read_link(entry.path()).expect("read_link");
            out.push((child, target.to_string_lossy().as_bytes().to_vec()));
        } else if metadata.is_dir() {
            out.push((format!("{child}/"), Vec::new()));
            snapshot_at(base, &child, out);
        } else if metadata.is_file() {
            out.push((child, fs::read(entry.path()).expect("read file")));
        } else {
            out.push((child, format!("{:?}", metadata.file_type()).into_bytes()));
        }
    }
}

/// A whole tree as (relative path, bytes) pairs; directories are marked with a trailing `/`.
fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    snapshot_at(dir, "", &mut out);
    out.sort_by(|left, right| left.0.cmp(&right.0));
    out
}

fn nodes_dir(dir: &TempDir) -> PathBuf {
    dir.path().join(".deccy").join("nodes")
}

fn node_path(dir: &TempDir, id: &str) -> PathBuf {
    nodes_dir(dir).join(format!("{id}.json"))
}

/// The four entries §2 puts under the root, and nothing else.
fn assert_fresh_layout(root: &Path) {
    let store = root.join(".deccy");
    assert_eq!(
        entries(root),
        vec![".deccy".to_string()],
        "root holds only the store"
    );
    assert_eq!(
        entries(&store),
        vec![
            "format".to_string(),
            "nodes".to_string(),
            "rationale".to_string()
        ]
    );
    assert_eq!(fs::read(store.join("format")).expect("format"), FORMAT_LINE);
    assert!(store.join("nodes").is_dir(), "nodes is a directory");
    assert!(store.join("rationale").is_dir(), "rationale is a directory");
    assert!(
        entries(&store.join("nodes")).is_empty(),
        "nodes starts empty"
    );
    assert!(
        entries(&store.join("rationale")).is_empty(),
        "rationale starts empty"
    );
}

fn must_init(dir: &TempDir) {
    let output = run(dir, &["init"]);
    let text = stdout(&output);
    assert!(
        text.lines().any(|line| line.trim() == "vcs none"),
        "a bare TempDir has no VCS: {text:?}"
    );
    assert_fresh_layout(dir.path());
}

fn assert_id(id: &str) {
    assert_eq!(id.len(), 32, "an id is 32 characters: {id:?}");
    assert!(
        id.bytes().all(|byte| (b'k'..=b'z').contains(&byte)),
        "an id is reverse hex k..z: {id:?}"
    );
}

fn must_new(dir: &TempDir, args: &[&str]) -> String {
    let output = run(dir, args);
    let id = one_line(&output);
    assert_id(&id);
    assert!(
        node_path(dir, &id).is_file(),
        "the printed id names the record"
    );
    id
}

fn must_new_stdin(dir: &TempDir, args: &[&str], stdin: &[u8]) -> String {
    let output = run_stdin(dir, args, stdin);
    let id = one_line(&output);
    assert_id(&id);
    assert!(
        node_path(dir, &id).is_file(),
        "the printed id names the record"
    );
    id
}

fn must_new_env(dir: &TempDir, args: &[&str], env: &[(&str, &str)]) -> String {
    let output = run_env(dir, args, env);
    let id = one_line(&output);
    assert_id(&id);
    assert!(
        node_path(dir, &id).is_file(),
        "the printed id names the record"
    );
    id
}

fn record(dir: &TempDir, id: &str) -> Value {
    let bytes = fs::read(node_path(dir, id)).expect("read record from disk");
    serde_json::from_slice(&bytes).expect("a record is strict JSON")
}

fn assert_field_set(value: &Value, kind: &str) {
    let object = value.as_object().expect("a record is a JSON object");
    let mut keys: Vec<String> = object.keys().cloned().collect();
    keys.sort();
    let expected: Vec<String> = if kind == "connector" {
        vec![
            "claims",
            "head",
            "id",
            "kind",
            "rationale",
            "tail",
            "title",
            "type",
        ]
    } else {
        vec!["claims", "id", "kind", "rationale", "title", "type"]
    }
    .into_iter()
    .map(str::to_string)
    .collect();
    assert_eq!(
        keys, expected,
        "every field is present and no field is extra"
    );
}

// ---------------------------------------------------------------- helpers: independent hashes

/// `BLAKE3("deccy-blob\n" || bytes)` from the formula in §4, with no deccy code involved.
fn blob_hash(bytes: &[u8]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"deccy-blob\n");
    hasher.update(bytes);
    hasher.finalize().to_hex().to_string()
}

/// Compact canonical JSON: keys sorted bytewise at every depth, no insignificant whitespace.
fn canonical(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => serde_json::to_string(text).expect("encode a JSON string"),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(canonical)
                .collect::<Vec<String>>()
                .join(",")
        ),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
            let body = keys
                .into_iter()
                .map(|key| {
                    format!(
                        "{}:{}",
                        canonical(&Value::String(key.clone())),
                        canonical(&map[key])
                    )
                })
                .collect::<Vec<String>>()
                .join(",");
            format!("{{{body}}}")
        }
    }
}

/// `BLAKE3("deccy-node\n" || u64le(len(canonical)) || canonical || rationale_bytes)`.
fn node_digest(record: &Value, rationale: &[u8]) -> String {
    let bytes = canonical(record);
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"deccy-node\n");
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes.as_bytes());
    hasher.update(rationale);
    hasher.finalize().to_hex().to_string()
}

/// Recompute a target's current digest from the two files on disk, exactly as §4 defines it.
/// A null pointer contributes no rationale bytes; a pointer's file supplies the bytes.
fn current_digest(dir: &TempDir, id: &str) -> String {
    let value = record(dir, id);
    let rationale = match &value["rationale"] {
        Value::Null => Vec::new(),
        Value::String(pointer) => fs::read(dir.path().join(".deccy").join(pointer.as_str()))
            .expect("a rationale pointer names a real file"),
        other => panic!("rationale is a string or null: {other}"),
    };
    node_digest(&value, &rationale)
}

fn assert_hash(text: &str) {
    assert_eq!(text.len(), 64, "a digest is 64 characters: {text:?}");
    assert!(
        text.bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
        "a digest is lowercase hex: {text:?}"
    );
}

/// A valid but hand-written node file, used only to create an ambiguous prefix fixture. Writing a
/// fixture is not a substitute for observing any verb: the refusal under test still comes from
/// the binary.
fn hand_write_decision(dir: &TempDir, id: &str, title: &str) {
    let value = json!({
        "claims": {},
        "id": id,
        "kind": "decision",
        "rationale": Value::Null,
        "title": title,
        "type": "text",
    });
    fs::write(
        node_path(dir, id),
        serde_json::to_vec_pretty(&value).expect("encode fixture"),
    )
    .expect("write fixture record");
}

/// A store with one owned file, a directory at a claim path, a directory rationale source, two
/// ids sharing a prefix, and an existing node to use as a connector end. Used by the whole-tree
/// refusal checks: every refusal is run against this exact tree.
fn refusal_fixture(dir: &TempDir) -> String {
    must_init(dir);
    fs::create_dir(dir.path().join("a-directory.rs")).expect("claim directory");
    fs::create_dir(dir.path().join("note-dir")).expect("rationale directory");
    fs::write(dir.path().join("shared.rs"), b"shared\n").expect("owned file");
    let owner = must_new(
        dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Owner",
            "--claim",
            "shared.rs",
        ],
    );
    hand_write_decision(dir, "kkkkkkkkyyyyyyyyyyyyyyyyyyyyyyyy", "Ambiguous one");
    hand_write_decision(dir, "kkkkkkkkzzzzzzzzzzzzzzzzzzzzzzzz", "Ambiguous two");
    owner
}

/// Ask the binary itself what a seed's first id is, in a throwaway store, so a test can name the
/// path `new` will publish without calling a library hash function.
fn seeded_id(seed: &str) -> String {
    let scratch = TempDir::new().expect("scratch TempDir");
    must_init(&scratch);
    must_new_env(
        &scratch,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Predicted",
        ],
        &[("DECCY_ID_SEED", seed)],
    )
}

// ---------------------------------------------------------------- init

#[test]
fn init_creates_exactly_four_entries_and_reports_no_vcs() {
    let dir = TempDir::new().expect("TempDir");
    let output = run(&dir, &["init"]);
    let text = stdout(&output);
    assert!(
        text.lines().any(|line| line.trim() == "vcs none"),
        "init prints the VCS it can see: {text:?}"
    );
    assert_fresh_layout(dir.path());
}

#[test]
fn init_twice_refuses_naming_the_path_and_leaves_the_tree_byte_identical() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let before = snapshot(dir.path());

    let output = run(&dir, &["init"]);
    human_refusal(&output, &[".deccy"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("init") || stderr.contains("exists"),
        "the refusal says init could not claim the store: {stderr:?}"
    );
    assert_eq!(
        snapshot(dir.path()),
        before,
        "a refused init writes nothing"
    );
}

#[test]
fn init_path_initializes_that_subdirectory_only() {
    let dir = TempDir::new().expect("TempDir");
    let sub = dir.path().join("project");
    fs::create_dir(&sub).expect("create subdirectory");

    let output = run(&dir, &["init", "project"]);
    let text = stdout(&output);
    assert!(
        text.lines().any(|line| line.trim() == "vcs none"),
        "init <path> still reports the VCS: {text:?}"
    );
    assert_fresh_layout(&sub);
    assert_eq!(entries(dir.path()), vec!["project".to_string()]);
    assert!(!dir.path().join(".deccy").exists(), "no store at the CWD");
}

#[cfg(unix)]
#[test]
fn init_reports_the_vcs_at_the_requested_path_and_configures_nothing() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new().expect("TempDir");
    let bin = temp.path().join("bin");
    fs::create_dir(&bin).expect("fake bin directory");
    for name in ["git", "jj"] {
        let path = bin.join(name);
        fs::write(&path, "#!/bin/sh\nexit 99\n").expect("fake tool");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
            .expect("executable fake tool");
    }

    for (marker, expected) in [(".git", "git"), (".jj", "jj")] {
        let root = temp.path().join(marker.trim_start_matches('.'));
        fs::create_dir(&root).expect("store root");
        fs::create_dir(root.join(marker)).expect("VCS marker");

        let output = assert_cmd::Command::cargo_bin("deccy")
            .expect("binary built by cargo")
            .current_dir(&root)
            .env("PATH", &bin)
            .arg("init")
            .output()
            .expect("run deccy in the marked root");
        assert_eq!(stdout(&output), format!("vcs {expected}\n"));

        assert_eq!(
            entries(&root),
            vec![".deccy".to_string(), marker.to_string()]
        );
        assert_eq!(
            entries(&root.join(".deccy")),
            vec![
                "format".to_string(),
                "nodes".to_string(),
                "rationale".to_string()
            ]
        );
        assert_eq!(
            fs::read(root.join(".deccy").join("format")).expect("format"),
            FORMAT_LINE
        );
        assert!(
            root.join(marker).is_dir(),
            "the VCS marker was not configured"
        );
    }
}

// ---------------------------------------------------------------- new: the record and its prose

#[test]
fn new_decision_writes_one_strict_record_and_prints_that_id() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Use plain files",
        ],
    );

    // A skeleton node has no prose: the record is the only new file under the store.
    assert_eq!(
        entries(&nodes_dir(&dir)),
        vec![format!("{id}.json")],
        "one record, no second spelling of an absent rationale"
    );
    assert!(
        entries(&dir.path().join(".deccy").join("rationale")).is_empty(),
        "new writes no rationale of its own"
    );

    let value = record(&dir, &id);
    assert_field_set(&value, "decision");
    assert_eq!(value["id"].as_str(), Some(id.as_str()));
    assert_eq!(value["kind"].as_str(), Some("decision"));
    assert_eq!(value["type"].as_str(), Some("text"));
    assert_eq!(value["title"].as_str(), Some("Use plain files"));
    assert_eq!(value["rationale"], Value::Null);
    assert!(value["claims"].is_object(), "claims is an object");
    assert_eq!(value["claims"], json!({}), "no claims were asked for");
}

#[test]
fn new_rationale_stdin_writes_the_prose_file_and_points_at_it_byte_for_byte() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let prose = b"Chosen after review.\nSecond line: \xc3\xa9\n";

    let id = must_new_stdin(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "From stdin",
            "--rationale",
            "-",
        ],
        prose,
    );

    let value = record(&dir, &id);
    let pointer = value["rationale"]
        .as_str()
        .expect("a rationale pointer is a string");
    assert!(
        pointer.starts_with("rationale/") && !pointer.contains(".."),
        "the pointer stays inside rationale/: {pointer:?}"
    );
    let rationale_dir = dir.path().join(".deccy").join("rationale");
    assert_eq!(entries(&rationale_dir).len(), 1, "exactly one prose file");
    assert_eq!(
        fs::read(dir.path().join(".deccy").join(pointer)).expect("prose bytes"),
        prose.to_vec(),
        "the file the record points at holds the stdin bytes"
    );
    assert_eq!(entries(&nodes_dir(&dir)), vec![format!("{id}.json")]);
}

#[test]
fn new_rationale_file_writes_the_prose_file_and_points_at_it_byte_for_byte() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let prose = b"Prose from a file.\nNot parsed: { \"a\": 1 }\n";
    fs::write(dir.path().join("note.txt"), prose).expect("write rationale source");

    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "From a file",
            "--rationale",
            "note.txt",
        ],
    );

    let value = record(&dir, &id);
    let pointer = value["rationale"]
        .as_str()
        .expect("a rationale pointer is a string");
    assert!(
        pointer.starts_with("rationale/") && !pointer.contains(".."),
        "the pointer stays inside rationale/: {pointer:?}"
    );
    assert_eq!(
        fs::read(dir.path().join(".deccy").join(pointer)).expect("prose bytes"),
        prose.to_vec(),
        "the file the record points at holds the file's exact bytes"
    );
    assert_eq!(
        entries(&dir.path().join(".deccy").join("rationale")).len(),
        1
    );
}

// ---------------------------------------------------------------- new: refusals about its own flags

#[test]
fn new_without_a_required_flag_refuses_by_name_and_writes_nothing() {
    for missing in ["--kind", "--type", "--title"] {
        let dir = TempDir::new().expect("TempDir");
        must_init(&dir);
        let mut args = vec!["new"];
        if missing != "--kind" {
            args.extend(["--kind", "decision"]);
        }
        if missing != "--type" {
            args.extend(["--type", "text"]);
        }
        if missing != "--title" {
            args.extend(["--title", "Has all three"]);
        }
        let output = run(&dir, &args);
        human_refusal(&output, &[missing]);
        assert!(
            entries(&nodes_dir(&dir)).is_empty(),
            "a refused new writes no record: {args:?}"
        );
    }
}

#[test]
fn new_refuses_an_unknown_flag_by_name() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    let output = run(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Unknown flag",
            "--bogus",
        ],
    );
    human_refusal(&output, &["--bogus"]);
    assert!(entries(&nodes_dir(&dir)).is_empty());
}

#[test]
fn an_empty_deccy_id_seed_is_a_refusal_that_names_the_override() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    let output = run_env(
        &dir,
        &[
            "new", "--kind", "decision", "--type", "text", "--title", "Seeded",
        ],
        &[("DECCY_ID_SEED", "")],
    );
    human_refusal(&output, &["DECCY_ID_SEED"]);
    assert!(entries(&nodes_dir(&dir)).is_empty());
}

#[test]
fn every_new_refusal_leaves_the_whole_tree_byte_identical() {
    let dir = TempDir::new().expect("TempDir");
    let owner = refusal_fixture(&dir);
    let before = snapshot(dir.path());

    let check = |args: &[&str], needles: &[&str]| {
        let output = run(&dir, args);
        human_refusal(&output, needles);
        assert_eq!(snapshot(dir.path()), before, "no write for {args:?}");
    };

    check(&["new", "--type", "text", "--title", "X"], &["--kind"]);
    check(&["new", "--kind", "decision", "--title", "X"], &["--type"]);
    check(
        &["new", "--kind", "decision", "--type", "text"],
        &["--title"],
    );
    check(
        &[
            "new", "--kind", "decision", "--type", "text", "--title", "X", "--bogus",
        ],
        &["--bogus"],
    );
    check(
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "X",
            "--tail",
            "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk",
        ],
        &["kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk"],
    );
    check(
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "X",
            "--tail",
            "kkkkkkkk",
        ],
        &["ambiguous"],
    );
    check(
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "X",
            "--tail",
            owner.as_str(),
        ],
        &["--tail"],
    );
    check(
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "X",
            "--head",
            owner.as_str(),
        ],
        &["--head"],
    );
    check(
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "X",
            "--claim",
            "absent.rs",
        ],
        &["absent.rs"],
    );
    check(
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "X",
            "--claim",
            "a-directory.rs",
        ],
        &["directory"],
    );
    check(
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "X",
            "--claim",
            "shared.rs",
        ],
        &[owner.as_str()],
    );
    check(
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "X",
            "--claim",
            "absent-parent/pending.rs",
            "--create",
        ],
        &["absent-parent/pending.rs"],
    );
    check(
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "X",
            "--rationale",
            "absent-note.txt",
        ],
        &["absent-note.txt"],
    );
    check(
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "X",
            "--rationale",
            "note-dir",
        ],
        &["directory"],
    );
    check(
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Two\nlines",
        ],
        &["single line"],
    );

    for seed in ["", "   "] {
        let args = [
            "new", "--kind", "decision", "--type", "text", "--title", "X",
        ];
        let output = run_env(&dir, &args, &[("DECCY_ID_SEED", seed)]);
        human_refusal(&output, &["DECCY_ID_SEED"]);
        assert_eq!(
            snapshot(dir.path()),
            before,
            "no write for an invalid seed {seed:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_symlinked_claim_refusal_leaves_the_whole_tree_byte_identical() {
    let dir = TempDir::new().expect("TempDir");
    refusal_fixture(&dir);
    fs::write(dir.path().join("target.rs"), b"real\n").expect("symlink target");
    std::os::unix::fs::symlink("target.rs", dir.path().join("link.rs")).expect("symlink");
    let before = snapshot(dir.path());

    let output = run(
        &dir,
        &[
            "new", "--kind", "decision", "--type", "text", "--title", "X", "--claim", "link.rs",
        ],
    );
    human_refusal(&output, &["symlink", "link.rs"]);
    assert_eq!(
        snapshot(dir.path()),
        before,
        "a refused symlinked claim writes nothing, not even the link target"
    );
}

// ---------------------------------------------------------------- new: claims

#[test]
fn new_claim_on_an_existing_file_records_the_blob_digest() {
    assert_eq!(
        blob_hash(b""),
        EMPTY_BLOB_HASH,
        "the independent hasher matches the published empty-file golden"
    );
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let bytes = b"fn main() {}\n";
    fs::create_dir(dir.path().join("src")).expect("create parent");
    fs::write(dir.path().join("src/main.rs"), bytes).expect("write claimed file");

    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Owns main",
            "--claim",
            "src/main.rs",
        ],
    );

    let value = record(&dir, &id);
    assert_eq!(value["claims"], json!({ "src/main.rs": blob_hash(bytes) }));
    assert_hash(
        value["claims"]["src/main.rs"]
            .as_str()
            .expect("hash string"),
    );
}

#[test]
fn new_claim_on_a_missing_file_without_create_refuses_by_name() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    let output = run(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Typo",
            "--claim",
            "src/typo.rs",
        ],
    );
    human_refusal(&output, &["src/typo.rs"]);
    assert!(
        !dir.path().join("src/typo.rs").exists(),
        "no file was invented"
    );
    assert!(entries(&nodes_dir(&dir)).is_empty());
}

#[test]
fn new_claim_create_makes_an_empty_file_and_records_the_empty_hash() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::create_dir(dir.path().join("src")).expect("the parent must already exist");

    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Check pending",
            "--claim",
            "src/pending.rs",
            "--create",
        ],
    );

    let path = dir.path().join("src/pending.rs");
    assert!(path.is_file(), "--create made the file");
    assert_eq!(fs::read(&path).expect("created file"), Vec::<u8>::new());
    assert_eq!(
        record(&dir, &id)["claims"],
        json!({ "src/pending.rs": EMPTY_BLOB_HASH }),
        "the hash describes the bytes that are really there"
    );
}

#[test]
fn new_claim_create_refuses_when_the_parent_directory_is_absent() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    let output = run(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "No parent",
            "--claim",
            "absent-parent/pending.rs",
            "--create",
        ],
    );
    human_refusal(&output, &["absent-parent/pending.rs"]);
    assert!(
        !dir.path().join("absent-parent").exists(),
        "--create never invents a directory"
    );
    assert!(entries(&nodes_dir(&dir)).is_empty());
}

#[test]
fn new_claim_on_a_directory_is_refused_by_kind() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::create_dir(dir.path().join("a-directory.rs")).expect("a directory at the claim path");

    let output = run(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Wrong kind",
            "--claim",
            "a-directory.rs",
        ],
    );
    human_refusal(&output, &["directory", "a-directory.rs"]);
    assert!(entries(&nodes_dir(&dir)).is_empty());
}

#[cfg(unix)]
#[test]
fn new_claim_on_a_symlink_is_refused_by_kind() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("target.rs"), b"real bytes\n").expect("write the target");
    std::os::unix::fs::symlink("target.rs", dir.path().join("link.rs")).expect("make the symlink");

    let output = run(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Wrong kind",
            "--claim",
            "link.rs",
        ],
    );
    human_refusal(&output, &["symlink", "link.rs"]);
    assert!(entries(&nodes_dir(&dir)).is_empty());
}

#[test]
fn new_claim_already_owned_refuses_naming_the_path_and_the_owner() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let bytes = b"shared\n";
    fs::write(dir.path().join("shared.rs"), bytes).expect("write the shared file");
    let claim_args = ["--claim", "shared.rs"];

    let owner = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "First owner",
            claim_args[0],
            claim_args[1],
        ],
    );

    let output = run(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Second owner",
            claim_args[0],
            claim_args[1],
        ],
    );
    human_refusal(&output, &["shared.rs", &owner]);
    assert_eq!(
        entries(&nodes_dir(&dir)),
        vec![format!("{owner}.json")],
        "a refused takeover writes no second record"
    );
}

// ---------------------------------------------------------------- new: connector ends and pins

#[test]
fn new_connector_pins_each_end_at_the_targets_current_digest() {
    // Check the independent digest helpers against the published goldens first: a helper bug must
    // not be able to make a wrong pin look right.
    assert_eq!(
        node_digest(&json!({ "a": 1, "b": 2 }), b""),
        "e29de431d90d7655a51676ccd9f8a772f152935f870fffc1979e3523e6be72c2"
    );
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    let tail = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Tail target",
        ],
    );
    let head = must_new_stdin(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Head target",
            "--rationale",
            "-",
        ],
        b"the head target's prose\n",
    );
    assert_ne!(
        current_digest(&dir, &tail),
        current_digest(&dir, &head),
        "two distinct targets with distinct digests"
    );

    let connector = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Check both targets",
            "--tail",
            &tail,
            "--head",
            &head,
        ],
    );
    let value = record(&dir, &connector);
    assert_field_set(&value, "connector");
    assert_eq!(value["kind"].as_str(), Some("connector"));
    assert_eq!(
        value["claims"],
        json!({}),
        "a connector can have an empty claims object"
    );
    assert_eq!(value["rationale"], Value::Null);

    let head_pins = value["head"].as_array().expect("head is an array");
    let tail_pins = value["tail"].as_array().expect("tail is an array");
    assert_eq!(head_pins.len(), 1);
    assert_eq!(tail_pins.len(), 1);
    assert_eq!(head_pins[0]["id"].as_str(), Some(head.as_str()));
    assert_eq!(tail_pins[0]["id"].as_str(), Some(tail.as_str()));
    let head_at = head_pins[0]["at"].as_str().expect("a concrete digest");
    let tail_at = tail_pins[0]["at"].as_str().expect("a concrete digest");
    assert_hash(head_at);
    assert_hash(tail_at);
    assert_ne!(head_at, "current");
    assert_ne!(tail_at, "current");
    assert_eq!(head_at, current_digest(&dir, &head), "head pin is current");
    assert_eq!(tail_at, current_digest(&dir, &tail), "tail pin is current");
}

#[test]
fn new_connector_refuses_unknown_and_ambiguous_ids() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let first = "kkkkkkkkyyyyyyyyyyyyyyyyyyyyyyyy";
    let second = "kkkkkkkkzzzzzzzzzzzzzzzzzzzzzzzz";
    hand_write_decision(&dir, first, "First fixture");
    hand_write_decision(&dir, second, "Second fixture");
    let unknown = "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk";
    let ambiguous = "kkkkkkkk";

    for id in [unknown, ambiguous] {
        let output = run(
            &dir,
            &[
                "new",
                "--kind",
                "connector",
                "--type",
                "ears",
                "--title",
                "Pins a decision",
                "--tail",
                id,
            ],
        );
        human_refusal(&output, &[id]);
        assert_eq!(
            entries(&nodes_dir(&dir)),
            vec![format!("{first}.json"), format!("{second}.json")],
            "a refused pin writes no connector"
        );
    }
    let output = run(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Pins a decision",
            "--tail",
            ambiguous,
        ],
    );
    human_refusal(&output, &[ambiguous, "ambiguous"]);
}

#[test]
fn new_refuses_ends_on_a_decision() {
    for flag in ["--tail", "--head"] {
        let dir = TempDir::new().expect("TempDir");
        must_init(&dir);
        let target = must_new(
            &dir,
            &[
                "new", "--kind", "decision", "--type", "text", "--title", "A target",
            ],
        );

        let output = run(
            &dir,
            &[
                "new",
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                "Not a connector",
                flag,
                &target,
            ],
        );
        human_refusal(&output, &["decision", flag]);
        assert_eq!(
            entries(&nodes_dir(&dir)),
            vec![format!("{target}.json")],
            "the refused decision was not written: {flag}"
        );
    }
}

#[test]
fn new_connector_without_ends_writes_a_skeleton_that_is_an_orphan() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "No ends yet",
        ],
    );
    // Both ends are present and empty: a connector skeleton is a valid node, exactly as a
    // decision skeleton is, and the graph reports it as an orphan rather than a problem.
    assert_eq!(record(&dir, &id)["head"], json!([]));
    assert_eq!(record(&dir, &id)["tail"], json!([]));
    assert_eq!(one_line(&run(&dir, &["validate"])), "valid 0 problems");
    let text = stdout(&run(&dir, &["status"]));
    assert!(text.contains("connectors 1\n"), "{text}");
    assert!(text.contains("orphans 1\n"), "{text}");
    assert!(text.contains(&format!("orphan {id}\n")), "{text}");
}

// ---------------------------------------------------------------- determinism

#[test]
fn the_same_seed_reproduces_the_same_ids_in_the_same_order() {
    let first_dir = TempDir::new().expect("first TempDir");
    let second_dir = TempDir::new().expect("second TempDir");
    must_init(&first_dir);
    must_init(&second_dir);
    let seed = "m7a-determinism";

    let mut first_ids = Vec::new();
    let mut second_ids = Vec::new();
    for title in ["First seeded node", "Second seeded node"] {
        let args = [
            "new", "--kind", "decision", "--type", "text", "--title", title,
        ];
        first_ids.push(must_new_env(&first_dir, &args, &[("DECCY_ID_SEED", seed)]));
        second_ids.push(must_new_env(&second_dir, &args, &[("DECCY_ID_SEED", seed)]));
    }
    assert_eq!(
        first_ids, second_ids,
        "two fresh stores agree on the id sequence"
    );
    assert_ne!(first_ids[0], first_ids[1], "successive ids are distinct");
    for id in &first_ids {
        assert_id(id);
        assert!(node_path(&second_dir, id).is_file());
    }
}

#[test]
fn a_created_claim_must_match_the_bytes_after_new_publishes_the_rationale() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let prose = b"prose bytes\n";
    fs::write(dir.path().join("note.txt"), prose).expect("rationale source");
    let seed = "m7a-overlap-rationale";
    let predicted = seeded_id(seed);
    let pointer = format!("rationale/{predicted}.md");
    let claim = format!(".deccy/{pointer}");
    let before = snapshot(dir.path());

    let args = vec![
        "new",
        "--kind",
        "decision",
        "--type",
        "text",
        "--title",
        "Overlapping prose",
        "--claim",
        claim.as_str(),
        "--create",
        "--rationale",
        "note.txt",
    ];
    let output = run_env(&dir, &args, &[("DECCY_ID_SEED", seed)]);
    if code(&output) != 0 {
        human_refusal(&output, &[]);
        assert_eq!(snapshot(dir.path()), before, "a refusal writes nothing");
        return;
    }

    let id = one_line(&output);
    assert_eq!(id, predicted, "the seed predicted the published path");
    let value = record(&dir, &id);
    assert_eq!(value["rationale"].as_str(), Some(pointer.as_str()));
    let final_bytes = fs::read(dir.path().join(".deccy").join(&pointer)).expect("final prose");
    assert_eq!(final_bytes, prose.to_vec());
    assert_eq!(
        value["claims"][claim.as_str()],
        blob_hash(&final_bytes),
        "a claim must name the bytes present when new finishes"
    );
}

#[test]
fn a_refusal_that_overlaps_the_node_record_leaves_no_stray_file() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let seed = "m7a-overlap-record";
    let predicted = seeded_id(seed);
    let claim = format!(".deccy/nodes/{predicted}.json");
    let before = snapshot(dir.path());

    let args = vec![
        "new",
        "--kind",
        "decision",
        "--type",
        "text",
        "--title",
        "Overlapping record",
        "--claim",
        claim.as_str(),
        "--create",
    ];
    let output = run_env(&dir, &args, &[("DECCY_ID_SEED", seed)]);
    if code(&output) != 0 {
        human_refusal(&output, &[]);
        assert_eq!(
            snapshot(dir.path()),
            before,
            "a refused new leaves no empty file where the record will be written"
        );
        return;
    }

    let id = one_line(&output);
    let value = record(&dir, &id);
    let final_bytes = fs::read(node_path(&dir, &id)).expect("final record bytes");
    assert_eq!(
        value["claims"][claim.as_str()],
        blob_hash(&final_bytes),
        "a claim must name the bytes present when new finishes"
    );
}

// ---------------------------------------------------------------- the --json envelope

#[test]
fn init_json_is_one_ok_true_object_with_the_verb_and_vcs_fact() {
    let dir = TempDir::new().expect("TempDir");
    let output = run(&dir, &["--json", "init"]);
    let envelope = json_success(&output, "init");
    assert_eq!(
        envelope["vcs"].as_str(),
        Some("none"),
        "the vcs fact is under the stable key `vcs`: {envelope}"
    );
    assert_fresh_layout(dir.path());
}

#[test]
fn new_json_is_one_ok_true_object_with_the_verb_and_id_fact() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    let output = run(
        &dir,
        &[
            "--json",
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "JSON node",
        ],
    );
    let envelope = json_success(&output, "new");
    let id = envelope["id"].as_str().expect("the id fact is a string");
    assert_id(id);
    assert_eq!(
        record(&dir, id)["id"].as_str(),
        Some(id),
        "the JSON id and the record on disk agree"
    );
}

#[test]
fn refusals_under_json_are_one_ok_false_object_with_error_and_evidence() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    let second_init = run(&dir, &["--json", "init"]);
    json_refusal(&second_init, &[".deccy"]);

    let new_without_type = run(
        &dir,
        &["--json", "new", "--kind", "decision", "--title", "No type"],
    );
    json_refusal(&new_without_type, &["--type"]);
    assert_eq!(
        entries(&nodes_dir(&dir)),
        Vec::<String>::new(),
        "a JSON refusal writes nothing either"
    );
}
