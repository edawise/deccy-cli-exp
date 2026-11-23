//! Milestone 7b contract: `describe`, `rationale` and `claim`, observed at the process boundary.
//!
//! Every behaviour is asserted through the built `deccy` binary: flags, the human envelope, the
//! JSON envelope, exit codes, and the bytes the verbs leave on disk. Digests are recomputed here
//! from .rounds/api.md with `blake3` directly, never by calling a deccy library function, so a
//! claim hash or a content-defined node digest can be checked independently of the implementation.
//!
//! Every test owns one `TempDir` and builds its fixture with `deccy init` and `deccy new`. The two
//! hand-written records in the ambiguity fixture, and the one in the store-claim refresh fixture,
//! exist only to construct inputs the verbs must refuse; every refusal under test still comes from
//! the binary. Nothing here touches the repository's own store.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

#[cfg(unix)]
use std::fs::Permissions;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;

const EMPTY_BLOB_HASH: &str = "b6aa9f3c176c3240c3f6eba3f3880e00d157e0d0c4388b7685e06faaccbfa630";
const UNKNOWN: &str = "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk";
const AMBIGUOUS: &str = "kkkkkkkk";
const AMBIGUOUS_ONE: &str = "kkkkkkkkyyyyyyyyyyyyyyyyyyyyyyyy";
const AMBIGUOUS_TWO: &str = "kkkkkkkkzzzzzzzzzzzzzzzzzzzzzzzz";

// ---------------------------------------------------------------- process boundary

/// One command, one isolated working directory. Host editor overrides are removed so an editor
/// test can set exactly the variable it means to exercise.
fn deccy(dir: &TempDir) -> Command {
    let mut command = Command::cargo_bin("deccy").expect("binary built by cargo");
    command.current_dir(dir.path());
    command.env_remove("EDITOR");
    command.env_remove("VISUAL");
    command
}

/// Every run gets an explicit stdin, even when the verb does not read it, so no test can hang on
/// an inherited terminal.
fn run_opts<'a>(dir: &TempDir, args: &[&str], stdin: &[u8], env: &[(&'a str, &'a str)]) -> Output {
    let mut command = deccy(dir);
    command.args(args).write_stdin(stdin.to_vec());
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().expect("run deccy")
}

fn run(dir: &TempDir, args: &[&str]) -> Output {
    run_opts(dir, args, &[], &[])
}

fn code(output: &Output) -> i32 {
    output
        .status
        .code()
        .unwrap_or_else(|| panic!("process terminated by a signal: {output:?}"))
}

/// A success: exit 0, no diagnostic, one non-empty fact per line (wording is the verb's own).
fn human_success(output: &Output) -> String {
    assert_eq!(code(output), 0, "a success exits 0: {output:?}");
    assert!(output.stderr.is_empty(), "a success says nothing on stderr");
    let text = String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8");
    if !text.is_empty() {
        assert!(
            text.ends_with('\n'),
            "facts are newline-terminated: {text:?}"
        );
        for line in text.lines() {
            assert!(!line.is_empty(), "no blank fact line: {text:?}");
            assert!(
                !line
                    .chars()
                    .next()
                    .map(|c| c.is_whitespace())
                    .unwrap_or(false),
                "facts have no leading indentation: {text:?}"
            );
        }
    }
    text
}

fn one_line(output: &Output) -> String {
    let text = human_success(output);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1, "one fact was expected: {text:?}");
    lines[0].to_string()
}

/// Human refusals are `deccy: <reason>` on stderr, exit 1 and nothing on stdout. Needles are
/// matched case-insensitively: the contract is the named thing, not its capitalisation.
fn assert_human_refusal(output: &Output, needles: &[&str]) {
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
    assert!(
        !stderr.contains("panicked"),
        "a refusal is no panic: {stderr:?}"
    );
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
    assert!(output.stderr.is_empty(), "no duplicate human diagnostic");
    let envelope = one_json(output);
    assert_eq!(envelope["ok"].as_bool(), Some(true), "{envelope}");
    assert_eq!(envelope["verb"].as_str(), Some(verb), "{envelope}");
    envelope
}

/// Every refusal has the same two spellings: human on stderr, or exactly one `ok:false` object
/// with `error` and `evidence` on stdout under `--json`.
fn assert_json_refusal(output: &Output, needles: &[&str]) {
    assert_eq!(code(output), 1, "a JSON refusal exits 1: {output:?}");
    assert!(output.stderr.is_empty(), "the JSON refusal goes to stdout");
    let envelope = one_json(output);
    assert_eq!(
        envelope.as_object().map(|object| object.len()),
        Some(3),
        "ok, error and evidence — no extra fields: {envelope}"
    );
    assert_eq!(envelope["ok"].as_bool(), Some(false), "{envelope}");
    assert!(
        envelope["error"].is_string(),
        "a refusal names its error: {envelope}"
    );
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
}

/// Run one refusal both ways and assert the whole working tree is byte-identical after each:
/// a refusal never writes a partial record, a prose file or a `--create` file.
fn refuse_opts(dir: &TempDir, args: &[&str], stdin: &[u8], env: &[(&str, &str)], needles: &[&str]) {
    let before = snapshot(dir.path());

    let human = run_opts(dir, args, stdin, env);
    assert_human_refusal(&human, needles);
    assert_eq!(
        snapshot(dir.path()),
        before,
        "a human refusal writes nothing for {args:?}"
    );

    let mut json_args = vec!["--json".to_string()];
    json_args.extend(args.iter().map(|argument| argument.to_string()));
    let json_refs: Vec<&str> = json_args.iter().map(String::as_str).collect();
    let json = run_opts(dir, &json_refs, stdin, env);
    assert_json_refusal(&json, needles);
    assert_eq!(
        snapshot(dir.path()),
        before,
        "a JSON refusal writes nothing for {args:?}"
    );
}

fn refuse(dir: &TempDir, args: &[&str], needles: &[&str]) {
    refuse_opts(dir, args, &[], &[], needles);
}

// ---------------------------------------------------------------- files on disk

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

/// A whole tree as sorted (relative path, bytes) pairs; directories carry a trailing `/`.
fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    snapshot_at(dir, "", &mut out);
    out.sort_by(|left, right| left.0.cmp(&right.0));
    out
}

fn nodes_dir(dir: &TempDir) -> PathBuf {
    dir.path().join(".deccy").join("nodes")
}

fn rationale_dir(dir: &TempDir) -> PathBuf {
    dir.path().join(".deccy").join("rationale")
}

fn node_path(dir: &TempDir, id: &str) -> PathBuf {
    nodes_dir(dir).join(format!("{id}.json"))
}

fn record_bytes(dir: &TempDir, id: &str) -> Vec<u8> {
    fs::read(node_path(dir, id)).expect("read record")
}

fn record(dir: &TempDir, id: &str) -> Value {
    serde_json::from_slice(&record_bytes(dir, id)).expect("a record is strict JSON")
}

fn pointer(dir: &TempDir, id: &str) -> Option<String> {
    match record(dir, id)["rationale"] {
        Value::Null => None,
        Value::String(ref path) => Some(path.clone()),
        ref other => panic!("rationale is a string or null: {other}"),
    }
}

fn rationale_bytes(dir: &TempDir, id: &str) -> Vec<u8> {
    let path = pointer(dir, id).expect("the node now has a rationale pointer");
    fs::read(dir.path().join(".deccy").join(path)).expect("read rationale bytes")
}

fn assert_id(id: &str) {
    assert_eq!(id.len(), 32, "an id is 32 characters: {id:?}");
    assert!(
        id.bytes().all(|byte| (b'k'..=b'z').contains(&byte)),
        "an id is reverse hex k..z: {id:?}"
    );
}

fn must_init(dir: &TempDir) {
    let output = run(dir, &["init"]);
    let text = human_success(&output);
    assert!(
        text.lines().any(|line| line.trim() == "vcs none"),
        "a bare TempDir has no VCS: {text:?}"
    );
    assert_eq!(
        entries(dir.path()),
        vec![".deccy".to_string()],
        "init creates only the store"
    );
    assert_eq!(
        entries(&dir.path().join(".deccy")),
        vec![
            "format".to_string(),
            "nodes".to_string(),
            "rationale".to_string()
        ]
    );
}

fn must_new_opts(dir: &TempDir, args: &[&str], stdin: &[u8]) -> String {
    let output = run_opts(dir, args, stdin, &[]);
    let id = one_line(&output);
    assert_id(&id);
    assert!(
        node_path(dir, &id).is_file(),
        "the printed id names a record"
    );
    id
}

fn must_new(dir: &TempDir, args: &[&str]) -> String {
    must_new_opts(dir, args, &[])
}

/// A decision with one claimed file and one rationale: editing metadata must touch neither.
fn edit_fixture(dir: &TempDir) -> String {
    must_init(dir);
    fs::create_dir(dir.path().join("src")).expect("create parent");
    fs::write(dir.path().join("src/owned.rs"), b"fn owned() {}\n").expect("claimed file");
    fs::write(dir.path().join("note.md"), b"Original prose.\n").expect("rationale source");
    must_new(
        dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Editable node",
            "--claim",
            "src/owned.rs",
            "--rationale",
            "note.md",
        ],
    )
}

/// A decision with two claims, used for refresh and release.
fn two_claim_fixture(dir: &TempDir) -> (String, Vec<u8>, Vec<u8>) {
    must_init(dir);
    fs::create_dir(dir.path().join("src")).expect("create parent");
    let one = b"one\n".to_vec();
    let two = b"two\n".to_vec();
    fs::write(dir.path().join("src/one.rs"), &one).expect("first claim");
    fs::write(dir.path().join("src/two.rs"), &two).expect("second claim");
    let id = must_new(
        dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Two claims",
            "--claim",
            "src/one.rs",
            "--claim",
            "src/two.rs",
        ],
    );
    (id, one, two)
}

/// Two valid records sharing an eight-character prefix, used only for the ambiguity refusal.
fn ambiguous_fixture(dir: &TempDir) {
    must_init(dir);
    for (id, title) in [
        (AMBIGUOUS_ONE, "Ambiguous one"),
        (AMBIGUOUS_TWO, "Ambiguous two"),
    ] {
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
        .expect("write ambiguous fixture");
    }
}

#[cfg(unix)]
fn write_executable(path: &Path, body: &str) {
    fs::write(path, body).expect("write executable script");
    fs::set_permissions(path, Permissions::from_mode(0o755)).expect("make script executable");
}

// ---------------------------------------------------------------- independent hashes

/// `BLAKE3("deccy-blob\n" || bytes)` from §4, with no deccy code involved.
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

/// Recompute a node's current digest from its two files on disk.
fn current_digest(dir: &TempDir, id: &str) -> String {
    let value = record(dir, id);
    let prose = match &value["rationale"] {
        Value::Null => Vec::new(),
        Value::String(path) => fs::read(dir.path().join(".deccy").join(path))
            .expect("a rationale pointer names a real file"),
        other => panic!("rationale is a string or null: {other}"),
    };
    node_digest(&value, &prose)
}

fn assert_hash(text: &str) {
    assert_eq!(text.len(), 64, "a digest is 64 characters: {text:?}");
    assert!(
        text.bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
        "a digest is lowercase hex: {text:?}"
    );
}

/// Field-by-field comparison of the pretty file, plus a structural check of the claims block and
/// a line-by-line check of everything outside it. `changed` names the top-level fields allowed to
/// differ: claims may gain or lose lines, every other field keeps its lines.
fn assert_only_fields_changed(before: &[u8], after: &[u8], changed: &[&str]) {
    let before_value: Value = serde_json::from_slice(before).expect("before is strict JSON");
    let after_value: Value = serde_json::from_slice(after).expect("after is strict JSON");
    let before_object = before_value.as_object().expect("before is an object");
    let after_object = after_value.as_object().expect("after is an object");
    let mut before_keys: Vec<&String> = before_object.keys().collect();
    let mut after_keys: Vec<&String> = after_object.keys().collect();
    before_keys.sort();
    after_keys.sort();
    assert_eq!(before_keys, after_keys, "the field set never changes");
    for key in before_keys {
        if !changed.contains(&key.as_str()) {
            assert_eq!(
                before_object[key], after_object[key],
                "field {key:?} must be identical as a value"
            );
        }
    }

    let before_text = String::from_utf8(before.to_vec()).expect("pretty JSON is UTF-8");
    let after_text = String::from_utf8(after.to_vec()).expect("pretty JSON is UTF-8");
    for (label, text, value) in [
        ("before", &before_text, &before_value),
        ("after", &after_text, &after_value),
    ] {
        assert!(
            text.lines().all(|line| !line.trim().is_empty()),
            "a record has no blank lines ({label}): {text:?}"
        );
        assert_claims_layout(text, value, label);
    }
    assert_eq!(
        other_field_lines(&before_text, changed),
        other_field_lines(&after_text, changed),
        "every field other than claims keeps its lines"
    );
}

/// The claims block is a set written one entry per line, sorted by path, so a merge sees its
/// elements. Nothing else is allowed between the braces.
fn assert_claims_layout(text: &str, record: &Value, label: &str) {
    let claims = record["claims"].as_object().expect("claims is an object");
    let mut entries: Vec<(&String, &Value)> = claims.iter().collect();
    entries.sort_by(|(left, _), (right, _)| left.as_bytes().cmp(right.as_bytes()));
    let mut expected: Vec<String> = Vec::new();
    if entries.is_empty() {
        expected.push("  \"claims\": {},".to_string());
    } else {
        expected.push("  \"claims\": {".to_string());
        for (index, (path, hash)) in entries.iter().enumerate() {
            let path = serde_json::to_string(path).expect("encode a claim path");
            let hash = serde_json::to_string(hash.as_str().expect("a claim hash is a string"))
                .expect("encode a claim hash");
            let comma = if index + 1 == entries.len() { "" } else { "," };
            expected.push(format!("    {path}: {hash}{comma}"));
        }
        expected.push("  },".to_string());
    }

    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|line| line.trim_start().starts_with("\"claims\":"))
        .expect("the record has a claims field");
    let end = if entries.is_empty() {
        start + 1
    } else {
        lines
            .iter()
            .enumerate()
            .skip(start + 1)
            .find(|(_, line)| **line == "  },")
            .map(|(index, _)| index + 1)
            .unwrap_or_else(|| panic!("the claims block closes: {text:?}"))
    };
    let actual: Vec<String> = lines[start..end]
        .iter()
        .map(|line| (*line).to_string())
        .collect();
    assert_eq!(
        actual, expected,
        "{label}: one sorted claim per line: {text:?}"
    );
}

/// Every line outside the claims block, except the lines of fields explicitly allowed to change.
/// Comparing these sequences drops absolute line numbers while keeping every other field's place.
fn other_field_lines(text: &str, changed: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_claims = false;
    for line in text.lines() {
        if in_claims {
            if line == "  }," {
                in_claims = false;
            }
            continue;
        }
        if line == "  \"claims\": {" {
            in_claims = true;
            continue;
        }
        if line.trim_start().starts_with("\"claims\":") {
            continue; // The empty block is one line: `  "claims": {},`.
        }
        if changed.iter().any(|field| {
            let prefix = format!("\"{field}\":");
            line.trim_start().starts_with(prefix.as_str())
        }) {
            continue;
        }
        out.push(line.to_string());
    }
    out
}

// ---------------------------------------------------------------- JSON success facts

fn assert_describe_json(envelope: &Value, id: &str, title: &str, kind_type: &str) {
    assert_eq!(envelope["id"].as_str(), Some(id), "{envelope}");
    assert_eq!(envelope["title"].as_str(), Some(title), "{envelope}");
    assert_eq!(envelope["type"].as_str(), Some(kind_type), "{envelope}");
}

fn assert_rationale_json(envelope: &Value, id: &str, path: &str) {
    assert_eq!(envelope["id"].as_str(), Some(id), "{envelope}");
    assert_eq!(envelope["rationale"].as_str(), Some(path), "{envelope}");
}

fn assert_claim_json(dir: &TempDir, envelope: &Value, id: &str) {
    assert_eq!(envelope["id"].as_str(), Some(id), "{envelope}");
    let reported = envelope["claims"]
        .as_object()
        .expect("claims fact is an object");
    let disk_record = record(dir, id);
    let on_disk = disk_record["claims"]
        .as_object()
        .expect("record claims is an object");
    assert_eq!(reported.len(), on_disk.len(), "{envelope}");
    for (path, hash) in reported {
        assert_eq!(on_disk.get(path), Some(hash), "{envelope}");
        assert_hash(hash.as_str().expect("a claim hash is a string"));
    }
}

// ================================================================ describe

#[test]
fn describe_title_only_rewrites_one_line_and_nothing_else() {
    let dir = TempDir::new().expect("TempDir");
    let id = edit_fixture(&dir);
    let before = record_bytes(&dir, &id);
    let before_digest = current_digest(&dir, &id);
    let before_prose = rationale_bytes(&dir, &id);

    let output = run(&dir, &["describe", &id, "--title", "A refined title"]);
    human_success(&output);

    let after = record_bytes(&dir, &id);
    assert_only_fields_changed(&before, &after, &["title"]);
    assert_eq!(record(&dir, &id)["title"].as_str(), Some("A refined title"));
    assert_eq!(
        rationale_bytes(&dir, &id),
        before_prose,
        "prose is untouched"
    );
    assert_eq!(
        record(&dir, &id)["claims"],
        json!({ "src/owned.rs": blob_hash(b"fn owned() {}\n") }),
        "the claim hash is untouched"
    );
    assert_ne!(
        current_digest(&dir, &id),
        before_digest,
        "editing a field moves the content-defined digest"
    );
}

#[test]
fn describe_type_only_and_both_fields_move_the_digest_only_when_a_field_changed() {
    let dir = TempDir::new().expect("TempDir");
    let id = edit_fixture(&dir);

    let before = record_bytes(&dir, &id);
    let before_digest = current_digest(&dir, &id);
    human_success(&run(&dir, &["describe", &id, "--type", "review-criteria"]));
    let after_type = record_bytes(&dir, &id);
    assert_only_fields_changed(&before, &after_type, &["type"]);
    assert_eq!(record(&dir, &id)["type"].as_str(), Some("review-criteria"));
    assert_ne!(current_digest(&dir, &id), before_digest);

    human_success(&run(
        &dir,
        &["describe", &id, "--title", "Both fields", "--type", "text"],
    ));
    let after_both = record_bytes(&dir, &id);
    assert_only_fields_changed(&after_type, &after_both, &["title", "type"]);
    assert_eq!(record(&dir, &id)["title"].as_str(), Some("Both fields"));
    assert_eq!(record(&dir, &id)["type"].as_str(), Some("text"));
    assert_ne!(current_digest(&dir, &id), before_digest);
}

#[test]
fn describe_refuses_no_change_empty_fields_and_multiline_values() {
    let dir = TempDir::new().expect("TempDir");
    let id = edit_fixture(&dir);

    refuse(&dir, &["describe", &id], &["title", "type"]);
    refuse(
        &dir,
        &["describe", &id, "--title", ""],
        &["--title", "empty"],
    );
    refuse(&dir, &["describe", &id, "--type", ""], &["--type", "empty"]);
    refuse(
        &dir,
        &["describe", &id, "--title", "two\nlines"],
        &["title", "line"],
    );
    refuse(
        &dir,
        &["describe", &id, "--type", "a\nb"],
        &["type", "line"],
    );
}

#[test]
fn describe_refuses_an_unknown_id_and_an_ambiguous_prefix() {
    let dir = TempDir::new().expect("TempDir");
    ambiguous_fixture(&dir);

    refuse(
        &dir,
        &["describe", UNKNOWN, "--title", "Nobody"],
        &[UNKNOWN],
    );
    refuse(
        &dir,
        &["describe", AMBIGUOUS, "--title", "Which one"],
        &[AMBIGUOUS, "ambiguous"],
    );
}

#[test]
fn describe_json_reports_the_id_title_and_type_it_wrote() {
    let dir = TempDir::new().expect("TempDir");
    let id = edit_fixture(&dir);
    let before_digest = current_digest(&dir, &id);

    let output = run(
        &dir,
        &[
            "--json",
            "describe",
            &id,
            "--title",
            "JSON title",
            "--type",
            "json-schema",
        ],
    );
    let envelope = json_success(&output, "describe");
    assert_describe_json(&envelope, &id, "JSON title", "json-schema");
    assert_eq!(record(&dir, &id)["title"].as_str(), Some("JSON title"));
    assert_eq!(record(&dir, &id)["type"].as_str(), Some("json-schema"));
    assert_ne!(current_digest(&dir, &id), before_digest);
}

// ================================================================ rationale

#[cfg(unix)]
#[test]
fn rationale_from_null_pointer_creates_the_default_prose_file() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let source = b"First prose.\nStill prose.\n";
    fs::write(dir.path().join("note.md"), source).expect("rationale source");
    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "No prose yet",
        ],
    );
    assert_eq!(pointer(&dir, &id), None);
    let before = record_bytes(&dir, &id);

    let output = run(&dir, &["rationale", &id, "--file", "note.md"]);
    human_success(&output);

    let expected = format!("rationale/{id}.md");
    assert_eq!(pointer(&dir, &id).as_deref(), Some(expected.as_str()));
    assert_eq!(
        rationale_bytes(&dir, &id),
        source.to_vec(),
        "bytes are copied verbatim"
    );
    assert!(rationale_dir(&dir).join(format!("{id}.md")).is_file());
    assert_only_fields_changed(&before, &record_bytes(&dir, &id), &["rationale"]);
}

#[cfg(unix)]
#[test]
fn rationale_from_null_pointer_honours_a_custom_path_under_rationale() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let source = b"TLA, not prose to this tool.\n";
    fs::write(dir.path().join("source"), source).expect("rationale source");
    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Custom pointer",
        ],
    );

    let output = run(
        &dir,
        &[
            "rationale",
            &id,
            "--file",
            "source",
            "--path",
            "rationale/custom.tla",
        ],
    );
    human_success(&output);

    assert_eq!(pointer(&dir, &id).as_deref(), Some("rationale/custom.tla"));
    assert_eq!(
        fs::read(rationale_dir(&dir).join("custom.tla")).expect("custom prose"),
        source.to_vec()
    );
    assert!(
        !rationale_dir(&dir).join(format!("{id}.md")).exists(),
        "the default spelling is not also written"
    );
}

#[cfg(unix)]
#[test]
fn rationale_replaces_existing_prose_byte_for_byte_from_file_and_stdin() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let original = b"Original.\n";
    fs::write(dir.path().join("original.md"), original).expect("initial source");
    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Byte-for-byte",
            "--rationale",
            "original.md",
        ],
    );
    let old_pointer = pointer(&dir, &id).expect("new wrote a pointer");
    let before_digest = current_digest(&dir, &id);

    // Not JSON, not UTF-8, not text: the bytes are never parsed or rewritten.
    let from_file = b"{\"unparsed\": true}\n\x00\xff";
    fs::write(dir.path().join("replacement.bin"), from_file).expect("replacement source");
    human_success(&run(&dir, &["rationale", &id, "--file", "replacement.bin"]));
    assert_eq!(pointer(&dir, &id).as_deref(), Some(old_pointer.as_str()));
    assert_eq!(rationale_bytes(&dir, &id), from_file.to_vec());
    assert_ne!(
        current_digest(&dir, &id),
        before_digest,
        "prose is in the digest"
    );

    // `--file -` reads stdin and takes precedence over a hostile $EDITOR.
    let editor = dir.path().join("bad-editor.sh");
    write_executable(&editor, "#!/bin/sh\nexit 17\n");
    let from_stdin = b"stdin bytes\nsecond line\n";
    let output = run_opts(
        &dir,
        &["rationale", &id, "--file", "-"],
        from_stdin,
        &[("EDITOR", editor.to_string_lossy().as_ref())],
    );
    human_success(&output);
    assert_eq!(pointer(&dir, &id).as_deref(), Some(old_pointer.as_str()));
    assert_eq!(rationale_bytes(&dir, &id), from_stdin.to_vec());
}

#[cfg(unix)]
#[test]
fn rationale_path_repoints_without_rewriting_the_target_bytes() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("first.md"), b"first\n").expect("initial source");
    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Re-point",
            "--rationale",
            "first.md",
        ],
    );
    let old_pointer = pointer(&dir, &id).expect("initial pointer");
    fs::write(rationale_dir(&dir).join("x.txt"), b"already there\n")
        .expect("pre-existing prose under rationale/");
    let before = record_bytes(&dir, &id);

    human_success(&run(&dir, &["rationale", &id, "--path", "rationale/x.txt"]));

    assert_eq!(pointer(&dir, &id).as_deref(), Some("rationale/x.txt"));
    assert_eq!(
        fs::read(rationale_dir(&dir).join("x.txt")).expect("re-pointed prose"),
        b"already there\n",
        "a re-point never rewrites the bytes"
    );
    assert!(
        !dir.path().join(".deccy").join(&old_pointer).exists(),
        "re-pointing removes the old rationale file"
    );
    assert_only_fields_changed(&before, &record_bytes(&dir, &id), &["rationale"]);
}

#[cfg(unix)]
#[test]
fn rationale_accepts_any_name_and_extension_under_rationale() {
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
            "Any extension",
        ],
    );

    for (name, bytes) in [
        ("prose.json", &b"not json at all\xff\n"[..]),
        ("prose.tla", &b"---- MODULE x ----\n"[..]),
        ("plain", &b"no extension here\n"[..]),
        ("prose.md", &b"# markdown\n"[..]),
    ] {
        let source = dir.path().join("source.bin");
        fs::write(&source, bytes).expect("write source");
        let target_pointer = format!("rationale/{name}");
        human_success(&run(
            &dir,
            &[
                "rationale",
                &id,
                "--file",
                "source.bin",
                "--path",
                &target_pointer,
            ],
        ));
        assert_eq!(pointer(&dir, &id).as_deref(), Some(target_pointer.as_str()));
        assert_eq!(
            fs::read(rationale_dir(&dir).join(name)).expect("named prose"),
            bytes.to_vec(),
            "{name} is the same thing to deccy"
        );
    }
}

#[cfg(unix)]
#[test]
fn rationale_refuses_paths_outside_rationale_or_not_normalised() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("note.md"), b"prose\n").expect("source");
    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Path rules",
        ],
    );

    for path in [
        "rationale/../x",
        "/tmp/x",
        "x",
        "rationale//x.md",
        "rationale/./x.md",
        "rationale/sub/../x.md",
    ] {
        refuse(
            &dir,
            &["rationale", &id, "--file", "note.md", "--path", path],
            &[path, "rationale"],
        );
        assert_eq!(pointer(&dir, &id), None, "a refused pointer is not written");
    }
}

#[cfg(unix)]
#[test]
fn rationale_refuses_a_missing_file_flag_and_an_absent_source() {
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
            "Missing source",
        ],
    );

    refuse(&dir, &["rationale", &id, "--file"], &["--file"]);
    refuse(
        &dir,
        &["rationale", &id, "--file", "absent-note.txt"],
        &["absent-note.txt"],
    );
    assert_eq!(pointer(&dir, &id), None);
    assert!(rationale_dir(&dir)
        .read_dir()
        .expect("read rationale dir")
        .next()
        .is_none());
}

#[cfg(unix)]
#[test]
fn rationale_refuses_a_symlink_or_directory_source_by_kind() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("note.md"), b"real prose\n").expect("real source");
    std::os::unix::fs::symlink("note.md", dir.path().join("link.md")).expect("symlink source");
    fs::create_dir(dir.path().join("note-dir")).expect("directory source");
    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Kind rules",
        ],
    );

    refuse(
        &dir,
        &["rationale", &id, "--file", "link.md"],
        &["symlink", "link.md"],
    );
    refuse(
        &dir,
        &["rationale", &id, "--file", "note-dir"],
        &["directory", "note-dir"],
    );
    assert_eq!(pointer(&dir, &id), None);
}

#[test]
fn rationale_refuses_an_unknown_node_without_writing_prose() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("note.md"), b"prose\n").expect("source");
    let _existing = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Someone else",
        ],
    );

    refuse(
        &dir,
        &["rationale", UNKNOWN, "--file", "note.md"],
        &[UNKNOWN],
    );
    assert!(rationale_dir(&dir)
        .read_dir()
        .expect("read rationale dir")
        .next()
        .is_none());
}

#[cfg(unix)]
#[test]
fn editor_supplies_prose_when_neither_flag_is_given_and_a_failing_editor_writes_nothing() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    // The script writes its first argument, with a fallback to the default pointer path in case
    // an implementation invokes the editor without arguments. No real editor is involved.
    let first = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Editor wrote this",
        ],
    );
    let fallback = dir
        .path()
        .join(".deccy/rationale")
        .join(format!("{first}.md"));
    let writing_editor = dir.path().join("writing-editor.sh");
    write_executable(
        &writing_editor,
        &format!(
            "#!/bin/sh\nif [ \"$#\" -gt 0 ]; then\n  target=\"$1\"\nelse\n  target='{}'\nfi\nprintf 'prose from $EDITOR\\n' > \"$target\"\n",
            fallback.display()
        ),
    );
    human_success(&run_opts(
        &dir,
        &["rationale", &first],
        &[],
        &[("EDITOR", writing_editor.to_string_lossy().as_ref())],
    ));
    assert_eq!(
        pointer(&dir, &first).as_deref(),
        Some(format!("rationale/{first}.md").as_str())
    );
    assert_eq!(rationale_bytes(&dir, &first), b"prose from $EDITOR\n");

    // A second node has no prose; a failing editor must leave it that way, byte for byte.
    let second = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Editor failed",
        ],
    );
    let failing_editor = dir.path().join("failing-editor.sh");
    write_executable(&failing_editor, "#!/bin/sh\nexit 9\n");
    let before = record_bytes(&dir, &second);
    refuse_opts(
        &dir,
        &["rationale", &second],
        &[],
        &[("EDITOR", failing_editor.to_string_lossy().as_ref())],
        &["EDITOR"],
    );
    assert_eq!(
        record_bytes(&dir, &second),
        before,
        "the record is untouched"
    );
    assert_eq!(pointer(&dir, &second), None);
}

#[cfg(unix)]
#[test]
fn rationale_json_reports_the_id_and_the_pointer_it_wrote() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("note.md"), b"JSON prose\n").expect("source");
    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "JSON rationale",
        ],
    );

    let output = run(&dir, &["--json", "rationale", &id, "--file", "note.md"]);
    let envelope = json_success(&output, "rationale");
    let expected = format!("rationale/{id}.md");
    assert_rationale_json(&envelope, &id, &expected);
    assert_eq!(rationale_bytes(&dir, &id), b"JSON prose\n");
}

// ================================================================ claim

#[test]
fn claim_snapshots_every_named_existing_file_and_changes_only_the_claims_field() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::create_dir(dir.path().join("src")).expect("parent");
    let one = b"one\n".to_vec();
    let two = b"two\n".to_vec();
    fs::write(dir.path().join("src/one.rs"), &one).expect("first file");
    fs::write(dir.path().join("src/two.rs"), &two).expect("second file");
    let id = must_new(
        &dir,
        &[
            "new", "--kind", "decision", "--type", "text", "--title", "Owns two",
        ],
    );
    let before = record_bytes(&dir, &id);

    let output = run(&dir, &["claim", &id, "src/one.rs", "src/two.rs"]);
    human_success(&output);

    let expected = json!({
        "src/one.rs": blob_hash(&one),
        "src/two.rs": blob_hash(&two),
    });
    assert_eq!(record(&dir, &id)["claims"], expected);
    assert_only_fields_changed(&before, &record_bytes(&dir, &id), &["claims"]);
    for hash in expected.as_object().expect("object").values() {
        assert_hash(hash.as_str().expect("a hash"));
    }
}

#[test]
fn claim_refresh_recomputes_every_stale_hash_after_both_claims_move() {
    let dir = TempDir::new().expect("TempDir");
    let (id, original_one, original_two) = two_claim_fixture(&dir);
    assert_eq!(
        record(&dir, &id)["claims"],
        json!({
            "src/one.rs": blob_hash(&original_one),
            "src/two.rs": blob_hash(&original_two),
        })
    );
    let before = record_bytes(&dir, &id);

    let edited_one = b"one edited\n".to_vec();
    let edited_two = b"two edited\n".to_vec();
    fs::write(dir.path().join("src/one.rs"), &edited_one).expect("edit first claim");
    fs::write(dir.path().join("src/two.rs"), &edited_two).expect("edit second claim");

    let stale_claims = record(&dir, &id)["claims"].clone();
    for (path, bytes) in [("src/one.rs", &edited_one), ("src/two.rs", &edited_two)] {
        let current_hash = blob_hash(bytes);
        assert_ne!(
            stale_claims[path].as_str(),
            Some(current_hash.as_str()),
            "{path} is stale until refresh"
        );
    }

    human_success(&run(&dir, &["claim", &id, "--refresh"]));

    let refreshed = record(&dir, &id)["claims"].clone();
    for (path, bytes) in [("src/one.rs", &edited_one), ("src/two.rs", &edited_two)] {
        let current_hash = blob_hash(bytes);
        assert_eq!(
            refreshed[path].as_str(),
            Some(current_hash.as_str()),
            "refresh re-snapshots {path} from its current bytes"
        );
    }
    assert_eq!(
        refreshed,
        json!({
            "src/one.rs": blob_hash(&edited_one),
            "src/two.rs": blob_hash(&edited_two),
        }),
        "refresh re-snapshots every existing claim"
    );
    assert_only_fields_changed(&before, &record_bytes(&dir, &id), &["claims"]);
}

#[test]
fn claim_create_makes_an_empty_file_and_records_the_empty_file_hash() {
    assert_eq!(
        blob_hash(b""),
        EMPTY_BLOB_HASH,
        "the golden hasher is right"
    );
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
            "Pending check",
        ],
    );
    let before = record_bytes(&dir, &id);

    let output = run(
        &dir,
        &["--json", "claim", &id, "src/pending.rs", "--create"],
    );
    let envelope = json_success(&output, "claim");
    assert_claim_json(&dir, &envelope, &id);
    assert_eq!(
        fs::read(dir.path().join("src/pending.rs")).expect("created file"),
        Vec::<u8>::new(),
        "--create makes an empty file"
    );
    assert_eq!(
        record(&dir, &id)["claims"],
        json!({ "src/pending.rs": EMPTY_BLOB_HASH })
    );
    assert_only_fields_changed(&before, &record_bytes(&dir, &id), &["claims"]);
}

#[test]
fn claim_refuses_an_absent_path_without_create_and_an_absent_parent_with_create() {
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
            "Typo guard",
        ],
    );

    refuse(&dir, &["claim", &id, "src/typo.rs"], &["src/typo.rs"]);
    assert!(
        !dir.path().join("src").exists(),
        "no file or parent was invented"
    );

    refuse(
        &dir,
        &["claim", &id, "absent-parent/pending.rs", "--create"],
        &["absent-parent/pending.rs"],
    );
    assert!(
        !dir.path().join("absent-parent").exists(),
        "--create never invents a directory"
    );
    assert_eq!(record(&dir, &id)["claims"], json!({}));
}

#[cfg(unix)]
#[test]
fn claim_refuses_a_symlink_or_directory_by_kind() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("target.rs"), b"real bytes\n").expect("symlink target");
    std::os::unix::fs::symlink("target.rs", dir.path().join("link.rs")).expect("symlink claim");
    fs::create_dir(dir.path().join("a-directory.rs")).expect("directory claim");
    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Kind guard",
        ],
    );

    refuse(&dir, &["claim", &id, "link.rs"], &["symlink", "link.rs"]);
    refuse(
        &dir,
        &["claim", &id, "a-directory.rs"],
        &["directory", "a-directory.rs"],
    );
    assert_eq!(record(&dir, &id)["claims"], json!({}));
}

#[test]
fn claim_refuses_a_takeover_by_another_node_naming_path_and_owner() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("shared.rs"), b"shared\n").expect("shared file");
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
            "--claim",
            "shared.rs",
        ],
    );
    let other = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Would take over",
        ],
    );
    let before = record_bytes(&dir, &other);

    refuse(
        &dir,
        &["claim", &other, "shared.rs"],
        &["shared.rs", &owner],
    );
    assert_eq!(record_bytes(&dir, &other), before);
    assert_eq!(
        record(&dir, &owner)["claims"],
        json!({ "shared.rs": blob_hash(b"shared\n") }),
        "the real owner is untouched"
    );
}

#[test]
fn claim_release_drops_one_claim_and_leaves_the_rest() {
    let dir = TempDir::new().expect("TempDir");
    let (id, one, two) = two_claim_fixture(&dir);
    let before = record_bytes(&dir, &id);

    let output = run(&dir, &["--json", "claim", &id, "--release", "src/one.rs"]);
    let envelope = json_success(&output, "claim");
    assert_eq!(
        record(&dir, &id)["claims"],
        json!({ "src/two.rs": blob_hash(&two) })
    );
    assert_claim_json(&dir, &envelope, &id);
    assert_only_fields_changed(&before, &record_bytes(&dir, &id), &["claims"]);

    let before = record_bytes(&dir, &id);
    refuse(
        &dir,
        &["claim", &id, "--release", "absent.rs"],
        &["absent.rs"],
    );
    assert_eq!(record_bytes(&dir, &id), before);
    assert_eq!(
        record(&dir, &id)["claims"],
        json!({ "src/two.rs": blob_hash(&two) }),
        "the remaining claim survives every refusal"
    );
    assert_eq!(blob_hash(&one), blob_hash(b"one\n"));
}

#[test]
fn claim_refuses_paths_inside_the_stores_own_directory() {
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
            "No bookkeeping",
        ],
    );
    let before = record_bytes(&dir, &id);

    refuse(
        &dir,
        &["claim", &id, ".deccy/format"],
        &[".deccy/format", ".deccy"],
    );
    refuse(
        &dir,
        &["claim", &id, ".deccy/generated.rs", "--create"],
        &[".deccy/generated.rs", ".deccy"],
    );
    assert_eq!(record_bytes(&dir, &id), before);
    assert!(
        !dir.path().join(".deccy/generated.rs").exists(),
        "a refused store claim creates nothing"
    );
    assert_eq!(record(&dir, &id)["claims"], json!({}));
}

#[test]
fn claim_refresh_refuses_a_store_claim_already_in_the_record() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let id = "kkkkkkkkwwwwwwwwwwwwwwwwwwwwwwww";
    let value = json!({
        "claims": { ".deccy/format": blob_hash(b"deccy-cli-exp 1\n") },
        "id": id,
        "kind": "decision",
        "rationale": Value::Null,
        "title": "Hand-written store claim",
        "type": "text",
    });
    fs::write(
        node_path(&dir, id),
        serde_json::to_vec_pretty(&value).expect("encode fixture"),
    )
    .expect("write fixture");
    let before = record_bytes(&dir, id);

    // `--refresh` must apply the same .deccy/ rule as an explicitly named path: a claim names an
    // artifact, never a file the store owns, even when the offending path came from the record.
    refuse(
        &dir,
        &["claim", id, "--refresh"],
        &[".deccy/format", ".deccy"],
    );
    assert_eq!(
        record_bytes(&dir, id),
        before,
        "the claim block is untouched"
    );
}

#[test]
fn claim_refuses_every_other_spelling_of_a_store_path() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let id = "kkkkkkkkwwwwwwwwwwwwwwwwwwwwwwww";
    let value = json!({
        "claims": { ".deccy/format": blob_hash(b"deccy-cli-exp 1\n") },
        "id": id,
        "kind": "decision",
        "rationale": Value::Null,
        "title": "Hand-written store claim",
        "type": "text",
    });
    fs::write(
        node_path(&dir, id),
        serde_json::to_vec_pretty(&value).expect("encode fixture"),
    )
    .expect("write fixture");
    let before = record_bytes(&dir, id);

    // --release and positional claims must refuse by name just like --refresh does.
    for (args, name) in [
        (
            vec!["claim", id, "--release", ".deccy/format"],
            ".deccy/format",
        ),
        (vec!["claim", id, ".deccy/format"], ".deccy/format"),
        (vec!["claim", id, "./.deccy/format"], "./.deccy/format"),
        (
            vec![
                "claim",
                id,
                ".deccy/nodes/kkkkkkkkwwwwwwwwwwwwwwwwwwwwwwww.json",
            ],
            ".deccy/nodes/kkkkkkkkwwwwwwwwwwwwwwwwwwwwwwww.json",
        ),
    ] {
        refuse(&dir, &args, &[name, ".deccy"]);
        assert_eq!(
            record_bytes(&dir, id),
            before,
            "record changed for {args:?}"
        );
    }

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(".deccy", dir.path().join("alias"))
            .expect("symlink alias into the store");
        for args in [
            vec!["claim", id, "alias/format"],
            vec!["claim", id, "./alias/format"],
            vec!["claim", id, "--release", "alias/format"],
        ] {
            refuse(&dir, &args, &["alias/format", ".deccy"]);
            assert_eq!(
                record_bytes(&dir, id),
                before,
                "record changed for {args:?}"
            );
        }
    }
}

#[test]
fn claim_refuses_an_unknown_node_by_name() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("owned.rs"), b"owned\n").expect("claim source");
    let _existing = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Someone else",
        ],
    );

    refuse(&dir, &["claim", UNKNOWN, "owned.rs"], &[UNKNOWN]);
    assert_eq!(
        fs::read(dir.path().join("owned.rs")).expect("source"),
        b"owned\n"
    );
}
