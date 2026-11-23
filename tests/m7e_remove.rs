//! Milestone 7e contract: `deccy remove`, observed at the process boundary.
//!
//! Every behaviour here goes through the built `deccy` binary: flags, the human envelope, the JSON
//! envelope, exit codes, and the exact bytes the verb leaves under `.deccy/`. Every test owns one
//! `TempDir`, gives every run an explicit stdin, removes host editor overrides, and never touches
//! the repository's own store. Records written by hand exist only to build inputs the verb must
//! refuse (a shared rationale pointer, an id mismatch); every refusal under test comes from the
//! binary. Ids that must sort are seeded with `DECCY_ID_SEED` and then read from the tool's own
//! stdout — the expected order is computed from those observed ids, never from a hardcoded seed id.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;

const UNKNOWN: &str = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";
// Two seeds whose first seeded candidates share their first eight characters (as in m7c).
const AMBIGUOUS_FIRST_SEED: &str = "m7c-amb-62178";
const AMBIGUOUS_SECOND_SEED: &str = "m7c-amb-82259";
// Distinct seeds for the connector whose evidence order is asserted.
const TWO_FIRST_SEED: &str = "m7e-two-first";
const TWO_SECOND_SEED: &str = "m7e-two-second";
// Seeds whose ids sort in the opposite order to their creation, so a creation-order emission
// cannot pass the evidence-order assertion. The ids themselves are read from stdout.
const LATE_SORT_SEED: &str = "m7e-zz";
const EARLY_SORT_SEED: &str = "m7e-aa";

// ---------------------------------------------------------------- process boundary

/// One command, one isolated working directory. Host editor overrides are removed so a seeded
/// fixture cannot be changed by the environment.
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

/// A success: exit 0, no diagnostic, one non-empty fact per line.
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
/// matched case-insensitively; the callers below also check the exact reason strings where the
/// spec pins wording.
fn human_refusal(output: &Output, needles: &[&str]) -> String {
    assert_eq!(code(output), 1, "a refusal exits 1: {output:?}");
    assert!(output.stdout.is_empty(), "a human refusal writes no stdout");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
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
    stderr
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

/// Run one human refusal and assert the whole `.deccy/` tree is byte-identical afterwards.
fn refuse_unchanged(dir: &TempDir, args: &[&str], needles: &[&str]) -> String {
    let before = store_snapshot(dir);
    let output = run(dir, args);
    let stderr = human_refusal(&output, needles);
    assert_eq!(
        store_snapshot(dir),
        before,
        "a refusal writes nothing under .deccy/ for {args:?}"
    );
    stderr
}

/// The evidence of a human refusal, with the two-space envelope indentation removed.
fn evidence_lines(stderr: &str) -> Vec<String> {
    stderr
        .lines()
        .skip(1)
        .map(|line| line.trim_start().to_string())
        .collect()
}

/// A refusal under `--json`: exit 1, no human diagnostic, one `ok:false` object whose error and
/// evidence are exactly the human form's. Callers also check that nothing was written.
fn json_refusal(output: &Output, reason: &str, expected: &[String]) -> Value {
    assert_eq!(code(output), 1, "a JSON refusal exits 1: {output:?}");
    assert!(
        output.stderr.is_empty(),
        "a JSON refusal writes no human diagnostic: {output:?}"
    );
    let envelope = one_json(output);
    let mut keys: Vec<&String> = envelope.as_object().expect("object").keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        ["error", "evidence", "ok"],
        "the refusal fact set: {envelope}"
    );
    assert_eq!(envelope["ok"].as_bool(), Some(false), "{envelope}");
    assert_eq!(
        envelope["error"].as_str(),
        Some(reason),
        "the JSON reason matches the human reason: {envelope}"
    );
    let evidence: Vec<String> = envelope["evidence"]
        .as_array()
        .expect("evidence is an array")
        .iter()
        .map(|line| line.as_str().expect("evidence is a string").to_string())
        .collect();
    assert_eq!(
        evidence, expected,
        "the JSON evidence matches the human evidence: {envelope}"
    );
    envelope
}

// ---------------------------------------------------------------- files on disk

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

/// The whole store as sorted (relative path, bytes) pairs; directories carry a trailing `/`.
fn store_snapshot(dir: &TempDir) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    snapshot_at(&dir.path().join(".deccy"), "", &mut out);
    out.sort_by(|left, right| left.0.cmp(&right.0));
    out
}

fn store_dir(dir: &TempDir) -> PathBuf {
    dir.path().join(".deccy")
}

fn nodes_dir(dir: &TempDir) -> PathBuf {
    store_dir(dir).join("nodes")
}

fn rationale_dir(dir: &TempDir) -> PathBuf {
    store_dir(dir).join("rationale")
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

fn rationale_snapshot(dir: &TempDir) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for entry in fs::read_dir(rationale_dir(dir)).expect("read rationale dir") {
        let entry = entry.expect("entry");
        let name = entry.file_name().into_string().expect("utf-8 name");
        out.push((name, fs::read(entry.path()).expect("read prose")));
    }
    out.sort_by(|left, right| left.0.cmp(&right.0));
    out
}

fn count_line(text: &str, key: &str) -> usize {
    text.lines()
        .find_map(|line| {
            let (name, count) = line.split_once(' ')?;
            (name == key).then(|| count.parse::<usize>().expect("a count"))
        })
        .unwrap_or_else(|| panic!("{key} count missing from {text:?}"))
}

fn assert_id(id: &str) {
    assert_eq!(id.len(), 32, "an id is 32 characters: {id:?}");
    assert!(
        id.bytes().all(|byte| (b'k'..=b'z').contains(&byte)),
        "an id is reverse hex k..z: {id:?}"
    );
}

/// A second legal id, derived from an observed one so no seed-derived literal is pinned here.
fn sibling_id(id: &str) -> String {
    assert_id(id);
    let last = if id.ends_with('z') { 'y' } else { 'z' };
    format!("{}{last}", &id[..31])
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
}

fn entries(path: &Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(path)
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("utf-8 name")
        })
        .collect();
    found.sort();
    found
}

fn must_new_env(dir: &TempDir, args: &[&str], env: &[(&str, &str)]) -> String {
    let output = run_opts(dir, args, &[], env);
    let id = one_line(&output);
    assert_id(&id);
    assert!(
        node_path(dir, &id).is_file(),
        "the printed id names a record"
    );
    id
}

fn must_new(dir: &TempDir, args: &[&str]) -> String {
    must_new_env(dir, args, &[])
}

fn new_decision(dir: &TempDir, title: &str) -> String {
    must_new(
        dir,
        &[
            "new", "--kind", "decision", "--type", "text", "--title", title,
        ],
    )
}

fn two_end_fixture(dir: &TempDir) -> (String, String, String) {
    must_init(dir);
    let tail = new_decision(dir, "Tail");
    let head = new_decision(dir, "Head");
    let connector = must_new(
        dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Check",
            "--tail",
            &tail,
            "--head",
            &head,
        ],
    );
    (connector, tail, head)
}

/// Two seeded ids whose first eight characters agree; the prefix is read from stdout and only
/// compared to the other observed id.
fn ambiguous_fixture(dir: &TempDir) -> (String, String) {
    must_init(dir);
    let first = must_new_env(
        dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Ambiguous one",
        ],
        &[("DECCY_ID_SEED", AMBIGUOUS_FIRST_SEED)],
    );
    let second = must_new_env(
        dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Ambiguous two",
        ],
        &[("DECCY_ID_SEED", AMBIGUOUS_SECOND_SEED)],
    );
    assert_eq!(&first[..8], &second[..8], "the seeded ids really collide");
    assert_ne!(first, second);
    (first, second)
}

// ================================================================ case 1: happy path, prose + claim

#[test]
fn remove_with_prose_and_a_claim_deletes_both_files_and_leaves_the_sibling_alone() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::create_dir(dir.path().join("src")).expect("create claim parent");
    let claimed = b"owned content\n".to_vec();
    fs::write(dir.path().join("src/owned.rs"), &claimed).expect("claimed file");
    fs::write(dir.path().join("note.md"), b"Why this exists.\n").expect("prose source");
    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Documented decision",
            "--claim",
            "src/owned.rs",
            "--rationale",
            "note.md",
        ],
    );
    let deleted = claimed_paths(&dir, &id);
    assert_eq!(deleted, vec!["src/owned.rs".to_string()]);

    fs::create_dir(dir.path().join("sibling")).expect("sibling claim parent");
    let sibling_claimed = b"sibling content\n".to_vec();
    fs::write(dir.path().join("sibling/owned.txt"), &sibling_claimed).expect("sibling claim");
    fs::write(dir.path().join("sibling-note.md"), b"Sibling prose.\n").expect("sibling prose");
    let sibling = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Sibling",
            "--claim",
            "sibling/owned.txt",
            "--rationale",
            "sibling-note.md",
        ],
    );
    let sibling_pointer = pointer(&dir, &sibling).expect("the sibling has a pointer");
    let removed_pointer = pointer(&dir, &id).expect("the decision has a pointer");
    let sibling_before = record_bytes(&dir, &sibling);
    let sibling_prose_before =
        fs::read(store_dir(&dir).join(&sibling_pointer)).expect("sibling prose");

    let output = run(&dir, &["remove", &id]);
    assert_eq!(
        human_success(&output),
        claim_reply(&id, "Documented decision", Some(&removed_pointer), &deleted),
        "the three facts are followed by one deleted line per removed claim"
    );

    assert!(!node_path(&dir, &id).exists(), "the record is gone");
    assert!(
        !store_dir(&dir).join(&removed_pointer).exists(),
        "the prose the record pointed at is gone"
    );
    for path in &deleted {
        assert!(
            !dir.path().join(path).exists(),
            "the claimed file {path} is deleted with its node"
        );
    }
    assert_eq!(
        record_bytes(&dir, &sibling),
        sibling_before,
        "the sibling record is byte-identical"
    );
    assert_eq!(
        fs::read(store_dir(&dir).join(&sibling_pointer)).expect("sibling prose"),
        sibling_prose_before,
        "the sibling prose is byte-identical"
    );
    assert_eq!(
        fs::read(dir.path().join("sibling/owned.txt")).expect("sibling claim"),
        sibling_claimed,
        "the sibling's claimed file is byte-identical"
    );

    let shown = run(&dir, &["show", &id]);
    human_refusal(&shown, &[id.as_str()]);
    let listed = human_success(&run(&dir, &["list"]));
    assert!(
        !listed
            .lines()
            .any(|line| line.split_whitespace().next() == Some(id.as_str())),
        "list no longer names the removed node: {listed:?}"
    );
    assert!(
        listed
            .lines()
            .any(|line| line.split_whitespace().next() == Some(sibling.as_str())),
        "list still names the sibling: {listed:?}"
    );
}

// ================================================================ case 2: connector with both ends

#[test]
fn remove_a_connector_with_both_ends_leaves_validate_clean() {
    let dir = TempDir::new().expect("TempDir");
    let (connector, _tail, _head) = two_end_fixture(&dir);

    let output = run(&dir, &["remove", &connector]);
    let text = human_success(&output);
    assert_eq!(
        text,
        format!("id {connector}\ntitle Check\nprose none\n"),
        "a connector removes like any other node"
    );
    assert!(!node_path(&dir, &connector).exists());

    let validate = run(&dir, &["validate"]);
    assert_eq!(
        human_success(&validate),
        "valid 0 problems\n",
        "the graph stays green"
    );
}

// ================================================================ case 3: rationale null

#[test]
fn remove_a_node_without_prose_prints_prose_none_and_leaves_rationale_unchanged() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let id = new_decision(&dir, "No prose");
    assert_eq!(pointer(&dir, &id), None);
    let before = rationale_snapshot(&dir);
    assert!(
        before.is_empty(),
        "the fixture starts with empty rationale/"
    );

    let output = run(&dir, &["remove", &id]);
    let text = human_success(&output);
    assert_eq!(text, format!("id {id}\ntitle No prose\nprose none\n"));
    assert_eq!(
        rationale_snapshot(&dir),
        before,
        "rationale/ is unchanged, including its emptiness"
    );
    assert!(!node_path(&dir, &id).exists());
}

// ================================================================ case 4: JSON success envelope

#[test]
fn remove_json_reports_the_id_title_and_rationale_or_null() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("note.md"), b"JSON prose.\n").expect("prose source");
    let with_prose = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "With prose",
            "--rationale",
            "note.md",
        ],
    );
    let without_prose = new_decision(&dir, "Without prose");
    let pointer = pointer(&dir, &with_prose).expect("prose pointer");

    let output = run(&dir, &["--json", "remove", &with_prose]);
    let envelope = json_success(&output, "remove");
    let mut keys: Vec<&String> = envelope.as_object().expect("object").keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        ["deleted", "id", "ok", "rationale", "title", "verb"],
        "the success fact set: {envelope}"
    );
    assert_eq!(envelope["id"].as_str(), Some(with_prose.as_str()));
    assert_eq!(envelope["title"].as_str(), Some("With prose"));
    assert_eq!(envelope["rationale"].as_str(), Some(pointer.as_str()));
    assert_eq!(
        envelope["deleted"],
        json!([]),
        "nothing was unlinked: {envelope}"
    );

    let output = run(&dir, &["--json", "remove", &without_prose]);
    let envelope = json_success(&output, "remove");
    assert_eq!(envelope["id"].as_str(), Some(without_prose.as_str()));
    assert_eq!(envelope["title"].as_str(), Some("Without prose"));
    assert!(
        envelope["rationale"].is_null(),
        "no prose is JSON null: {envelope}"
    );
    assert_eq!(
        envelope["deleted"],
        json!([]),
        "a claimless node unlinks nothing: {envelope}"
    );
}

// ================================================================ case 5: eight-character prefix

#[test]
fn remove_resolves_an_eight_character_prefix_and_reports_the_full_id() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let id = must_new_env(
        &dir,
        &[
            "new", "--kind", "decision", "--type", "text", "--title", "Prefixed",
        ],
        &[("DECCY_ID_SEED", "m7e-prefix")],
    );
    let prefix = &id[..8];
    assert_ne!(prefix, id, "the prefix is shorter than the full id");

    let output = run(&dir, &["remove", prefix]);
    assert_eq!(
        human_success(&output),
        format!("id {id}\ntitle Prefixed\nprose none\n"),
        "the reply carries the full id, not the prefix"
    );
    assert!(!node_path(&dir, &id).exists());
}

// ================================================================ case 6: refusals, write-free

#[test]
fn remove_refuses_unknown_short_and_ambiguous_prefixes_without_writing() {
    let dir = TempDir::new().expect("TempDir");
    let (first, second) = ambiguous_fixture(&dir);
    let prefix = &first[..8];

    let stderr = refuse_unchanged(
        &dir,
        &["remove", UNKNOWN],
        &["no id starts with prefix", UNKNOWN],
    );
    assert!(
        stderr.contains(&format!("no id starts with prefix {UNKNOWN:?}")),
        "exact unknown-prefix reason: {stderr:?}"
    );

    let stderr = refuse_unchanged(
        &dir,
        &["remove", &prefix[..7]],
        &["shorter than 8 characters"],
    );
    assert!(
        stderr.contains("is shorter than 8 characters"),
        "exact short-prefix reason: {stderr:?}"
    );

    let stderr = refuse_unchanged(
        &dir,
        &["remove", prefix],
        &["is ambiguous", prefix, first.as_str(), second.as_str()],
    );
    assert!(
        stderr.contains(&format!("prefix {prefix:?} is ambiguous")),
        "exact ambiguity reason: {stderr:?}"
    );
}

#[test]
fn remove_refuses_missing_and_extra_positionals_without_writing() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let id = new_decision(&dir, "Stays put");

    let stderr = refuse_unchanged(
        &dir,
        &["remove"],
        &["remove needs a node id", "usage: deccy remove <id>"],
    );
    assert!(stderr.contains("remove needs a node id"), "{stderr:?}");

    let stderr = refuse_unchanged(
        &dir,
        &["remove", &id, "extra"],
        &[
            "remove takes one node id",
            "unexpected: \"extra\"",
            "usage: deccy remove <id>",
        ],
    );
    assert!(stderr.contains("remove takes one node id"), "{stderr:?}");
    assert!(node_path(&dir, &id).is_file(), "nothing was deleted");
}

#[test]
fn remove_refuses_a_connector_tail_target_without_writing() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let target = new_decision(&dir, "Tail target");
    let other = new_decision(&dir, "Head target");
    let connector = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Names the tail",
            "--tail",
            &target,
            "--head",
            &other,
        ],
    );

    let reason = format!("node {target} is still named by 1 connector");
    let pin = format!("connector {connector} tail {target}");
    let remedy = format!("deccy link {connector} --tail");
    let clear = format!("or deccy link {connector} --clear tail");
    let stderr = refuse_unchanged(
        &dir,
        &["remove", &target],
        &[&reason, "is still named by", &pin, &remedy, &clear],
    );
    assert!(stderr.contains(&reason), "exact reason: {stderr:?}");
    let evidence = evidence_lines(&stderr);
    assert!(evidence.iter().any(|line| line == &pin), "{evidence:?}");
    assert!(
        evidence.iter().any(|line| line.starts_with(&remedy)),
        "the remedy names the connector and its end: {evidence:?}"
    );
    assert!(evidence.iter().any(|line| line == &clear), "{evidence:?}");
}

#[test]
fn remove_refuses_a_connector_head_target_without_writing() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let target = new_decision(&dir, "Head target");
    let other = new_decision(&dir, "Tail target");
    let connector = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Names the head",
            "--head",
            &target,
            "--tail",
            &other,
        ],
    );

    let reason = format!("node {target} is still named by 1 connector");
    let pin = format!("connector {connector} head {target}");
    let remedy = format!("deccy link {connector} --head");
    let clear = format!("or deccy link {connector} --clear head");
    let stderr = refuse_unchanged(
        &dir,
        &["remove", &target],
        &[&reason, "is still named by", &pin, &remedy, &clear],
    );
    assert!(stderr.contains(&reason), "exact reason: {stderr:?}");
    let evidence = evidence_lines(&stderr);
    assert!(evidence.iter().any(|line| line == &pin), "{evidence:?}");
    assert!(
        evidence.iter().any(|line| line.starts_with(&remedy)),
        "the remedy names the connector and its end: {evidence:?}"
    );
    assert!(evidence.iter().any(|line| line == &clear), "{evidence:?}");
}

#[test]
fn remove_refuses_when_two_connectors_name_it_in_sorted_order() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let target = new_decision(&dir, "Shared target");
    let first = must_new_env(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "First connector",
            "--head",
            &target,
            "--tail",
            &target,
        ],
        &[("DECCY_ID_SEED", TWO_FIRST_SEED)],
    );
    let second = must_new_env(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Second connector",
            "--head",
            &target,
            "--tail",
            &target,
        ],
        &[("DECCY_ID_SEED", TWO_SECOND_SEED)],
    );
    let mut connectors = vec![first, second];
    connectors.sort();
    assert_ne!(connectors[0], connectors[1]);

    let reason = format!("node {target} is still named by 2 connectors");
    let stderr = refuse_unchanged(
        &dir,
        &["remove", &target],
        &[&reason, "is still named by", target.as_str()],
    );
    assert!(stderr.contains(&reason), "exact reason: {stderr:?}");

    // Both connectors name the target at both ends, so the sorted evidence is connector id, then
    // `head` before `tail`. The order comes from the ids the tool printed, not from the seeds.
    let mut expected = Vec::new();
    for connector in &connectors {
        for end in ["head", "tail"] {
            expected.push(format!("connector {connector} {end} {target}"));
        }
    }
    let evidence = evidence_lines(&stderr);
    let named: Vec<&String> = evidence
        .iter()
        .filter(|line| line.starts_with("connector "))
        .collect();
    assert_eq!(
        named,
        expected.iter().collect::<Vec<&String>>(),
        "one evidence line per (connector, end), sorted: {evidence:?}"
    );

    let first = &connectors[0];
    let remedy = format!("deccy link {first} --head");
    let clear = format!("or deccy link {first} --clear head");
    assert!(
        evidence.iter().any(|line| line.starts_with(&remedy)),
        "the remedy names the first sorted connector and its first end: {evidence:?}"
    );
    assert!(evidence.iter().any(|line| line == &clear), "{evidence:?}");
}

#[test]
fn remove_refuses_a_shared_rationale_pointer_without_writing() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("note.md"), b"Shared prose.\n").expect("prose source");
    let first = must_new_env(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "First reason",
            "--rationale",
            "note.md",
        ],
        &[("DECCY_ID_SEED", "m7e-shared")],
    );
    let pointer = pointer(&dir, &first).expect("the first node owns the prose");
    let other = sibling_id(&first);
    assert_ne!(other, first);

    // Hand-written like m7b's fixtures: every decision field present, claims `{}`, and the shared
    // pointer spelled exactly as the first record spells it.
    let value = json!({
        "claims": {},
        "id": other,
        "kind": "decision",
        "rationale": pointer.as_str(),
        "title": "Second reason",
        "type": "text",
    });
    fs::write(
        node_path(&dir, &other),
        serde_json::to_vec_pretty(&value).expect("encode fixture"),
    )
    .expect("write the second record");

    let reason = format!("rationale {pointer} is also {other}'s reasoning");
    let stderr = refuse_unchanged(
        &dir,
        &["remove", &first],
        &[&reason, "is also", &pointer, other.as_str()],
    );
    assert!(stderr.contains(&reason), "exact reason: {stderr:?}");
    assert!(
        stderr.contains(&format!("other node: {other}")),
        "the other node is named: {stderr:?}"
    );
    assert!(
        stderr.contains(&format!("pointer: {pointer}")),
        "the pointer is named: {stderr:?}"
    );
    assert!(
        stderr.contains("removing this node would delete prose another record points at"),
        "the explanation is present: {stderr:?}"
    );
    assert!(node_path(&dir, &first).is_file());
    assert!(store_dir(&dir).join(&pointer).is_file());
}

#[test]
fn remove_refuses_a_broken_own_record_by_path_without_writing() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let id = new_decision(&dir, "Broken record");
    fs::write(node_path(&dir, &id), b"{\n  \"id\": \n").expect("write non-record bytes");
    let path = format!(".deccy/nodes/{id}.json");

    let stderr = refuse_unchanged(
        &dir,
        &["remove", &id],
        &["record:", path.as_str(), id.as_str()],
    );
    assert!(
        stderr.contains(&format!("record: ./.deccy/nodes/{id}.json")),
        "the refused path is named as evidence: {stderr:?}"
    );
    assert_eq!(
        record_bytes(&dir, &id),
        b"{\n  \"id\": \n",
        "the broken bytes are unchanged"
    );
}

#[test]
fn remove_refuses_when_a_sibling_record_is_unreadable_without_writing() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let target = new_decision(&dir, "Target");
    let sibling = new_decision(&dir, "Broken sibling");
    fs::write(node_path(&dir, &sibling), b"{\n  \"id\": \n").expect("broken sibling");

    let reason = "1 record is unreadable, so a reference could be hidden";
    let stderr = refuse_unchanged(
        &dir,
        &["remove", &target],
        &[reason, "run deccy validate to name them"],
    );
    assert!(stderr.contains(reason), "exact reason: {stderr:?}");
    assert!(
        stderr.contains("run deccy validate to name them"),
        "the evidence names the remedy: {stderr:?}"
    );
    assert!(node_path(&dir, &target).is_file());
}

#[test]
fn remove_refuses_a_record_whose_id_differs_from_its_file_name() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let id = must_new_env(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Record with another id",
        ],
        &[("DECCY_ID_SEED", "m7e-mismatch")],
    );
    let other = sibling_id(&id);
    assert_ne!(other, id);
    fs::write(node_path(&dir, &other), record_bytes(&dir, &id)).expect("misnamed record");

    let reason = format!("node file {other} holds a record for {id}");
    let evidence = format!("file: ./.deccy/nodes/{other}.json");
    let stderr = refuse_unchanged(
        &dir,
        &["remove", &other],
        &[
            &reason,
            "holds a record for",
            &evidence,
            "refusing to delete a record under another id's name",
        ],
    );
    assert!(stderr.contains(&reason), "exact reason: {stderr:?}");
    assert!(
        stderr.contains(&evidence),
        "exact file evidence: {stderr:?}"
    );
    assert!(node_path(&dir, &other).is_file());
}

// ================================================================ case 7: the graph after a removal

#[test]
fn remove_leaves_a_clean_graph_and_turns_a_pinned_decision_into_an_orphan() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let leaf = new_decision(&dir, "Leaf");
    let connector = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Names the leaf",
            "--tail",
            &leaf,
        ],
    );

    let before = human_success(&run(&dir, &["status"]));
    let nodes_before = count_line(&before, "nodes");
    assert_eq!(count_line(&before, "orphans"), 0);
    assert!(
        !before.lines().any(|line| line == format!("orphan {leaf}")),
        "the leaf is still named before the removal: {before:?}"
    );
    assert_eq!(
        human_success(&run(&dir, &["validate"])),
        "valid 0 problems\n"
    );

    human_success(&run(&dir, &["remove", &connector]));

    let after = human_success(&run(&dir, &["status"]));
    assert_eq!(
        count_line(&after, "nodes"),
        nodes_before - 1,
        "exactly one node disappeared: {after:?}"
    );
    assert_eq!(count_line(&after, "orphans"), 1, "{after:?}");
    assert!(
        after.lines().any(|line| line == format!("orphan {leaf}")),
        "the leaf now has no connector: {after:?}"
    );
    assert_eq!(
        human_success(&run(&dir, &["validate"])),
        "valid 0 problems\n",
        "an orphan is a work item, not a problem"
    );
}

// ================================================================ case 8: help

#[test]
fn remove_help_prints_the_usage_line_and_json_help_is_the_lines_envelope() {
    let dir = TempDir::new().expect("TempDir");

    let output = run(&dir, &["remove", "--help"]);
    let text = human_success(&output);
    assert!(
        text.lines().any(|line| line == "usage: deccy remove <id>"),
        "the usage line is printed verbatim: {text:?}"
    );
    assert!(
        text.lines()
            .any(|line| line.split_whitespace().any(|word| word == "remove")),
        "help names its verb: {text:?}"
    );

    let json = run(&dir, &["--json", "remove", "--help"]);
    assert_eq!(code(&json), 0, "help succeeds under --json: {json:?}");
    assert!(json.stderr.is_empty());
    let envelope = one_json(&json);
    assert_eq!(envelope["ok"].as_bool(), Some(true), "{envelope}");
    assert!(
        envelope.get("verb").is_none(),
        "help carries lines: {envelope}"
    );
    let lines = envelope["lines"].as_array().expect("help lines");
    assert!(
        lines
            .iter()
            .any(|line| line.as_str() == Some("usage: deccy remove <id>")),
        "the usage line survives JSON: {envelope}"
    );

    let topic = run(&dir, &["help", "remove"]);
    let text = human_success(&topic);
    assert!(
        text.lines()
            .any(|line| line.split_whitespace().any(|word| word == "remove")),
        "help remove names the verb: {text:?}"
    );
}

// ================================================================ judge additions: spec gaps

#[test]
fn rm_alias_removes_like_remove_and_reports_the_canonical_verb() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let first = new_decision(&dir, "Via alias");
    let second = new_decision(&dir, "Via json alias");

    assert_eq!(
        human_success(&run(&dir, &["rm", &first])),
        format!("id {first}\ntitle Via alias\nprose none\n"),
        "rm removes exactly as remove does"
    );
    assert!(!node_path(&dir, &first).exists());

    let envelope = json_success(&run(&dir, &["--json", "rm", &second]), "remove");
    assert_eq!(envelope["id"].as_str(), Some(second.as_str()));
    assert_eq!(envelope["title"].as_str(), Some("Via json alias"));

    let own = human_success(&run(&dir, &["rm", "--help"]));
    assert!(
        own.lines().any(|line| line == "usage: deccy remove <id>"),
        "rm --help uses the canonical usage line: {own:?}"
    );
    let topic = human_success(&run(&dir, &["help", "rm"]));
    assert!(
        topic.lines().any(|line| line.contains("remove")),
        "help rm names the canonical verb: {topic:?}"
    );
    let json_help = one_json(&run(&dir, &["--json", "rm", "--help"]));
    assert_eq!(json_help["ok"].as_bool(), Some(true), "{json_help}");
    assert!(
        json_help["lines"]
            .as_array()
            .expect("lines")
            .iter()
            .any(|line| line.as_str() == Some("usage: deccy remove <id>")),
        "JSON help is the lines envelope: {json_help}"
    );
}

#[test]
fn remove_evidence_is_sorted_by_connector_id_not_by_creation_order() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let target = new_decision(&dir, "Reversed target");
    let late = must_new_env(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Created first",
            "--head",
            &target,
            "--tail",
            &target,
        ],
        &[("DECCY_ID_SEED", LATE_SORT_SEED)],
    );
    let early = must_new_env(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Created second",
            "--head",
            &target,
            "--tail",
            &target,
        ],
        &[("DECCY_ID_SEED", EARLY_SORT_SEED)],
    );
    assert_id(&late);
    assert_id(&early);
    assert!(
        early < late,
        "the fixture reverses creation order: {early:?} then {late:?}"
    );

    let reason = format!("node {target} is still named by 2 connectors");
    let stderr = refuse_unchanged(&dir, &["remove", &target], &[&reason]);
    let ordered = vec![
        format!("connector {early} head {target}"),
        format!("connector {early} tail {target}"),
        format!("connector {late} head {target}"),
        format!("connector {late} tail {target}"),
        format!("deccy link {early} --head <ids to keep>"),
        format!("or deccy link {early} --clear head"),
    ];
    assert_eq!(
        evidence_lines(&stderr),
        ordered,
        "connector id, then head before tail, then the remedy: {stderr:?}"
    );
}

#[test]
fn remove_succeeds_when_a_claimed_file_is_already_missing() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::create_dir(dir.path().join("src")).expect("create claim parent");
    let claimed = dir.path().join("src/owned.txt");
    fs::write(&claimed, b"owned content\n").expect("claimed file");
    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Missing claim",
            "--claim",
            "src/owned.txt",
        ],
    );
    fs::remove_file(&claimed).expect("remove the claimed file");

    assert_eq!(
        human_success(&run(&dir, &["remove", &id])),
        format!("id {id}\ntitle Missing claim\nprose none\n"),
        "the store never consults claims"
    );
    assert!(!node_path(&dir, &id).exists());
    assert!(!claimed.exists());
}

#[test]
fn unreadable_siblings_refuse_before_a_naming_connector_and_pluralise() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let target = new_decision(&dir, "Target");
    let connector = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Names the target",
            "--tail",
            &target,
        ],
    );
    for title in ["Broken one", "Broken two"] {
        let broken = new_decision(&dir, title);
        fs::write(node_path(&dir, &broken), b"{\n  \"id\": \n").expect("broken sibling");
    }

    let stderr = refuse_unchanged(
        &dir,
        &["remove", &target],
        &[
            "2 records are unreadable, so a reference could be hidden",
            "run deccy validate to name them",
        ],
    );
    assert!(
        !stderr.contains(&format!("connector {connector}")),
        "the unreadable check wins before the connector check: {stderr:?}"
    );
    assert!(node_path(&dir, &target).is_file());
}

#[test]
fn a_full_id_wins_over_another_id_with_the_same_long_prefix() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let exact = new_decision(&dir, "Exact id");
    let other = sibling_id(&exact);
    assert_ne!(other, exact);
    let mut value = record(&dir, &exact);
    value["id"] = json!(other);
    fs::write(
        node_path(&dir, &other),
        serde_json::to_vec_pretty(&value).expect("encode fixture"),
    )
    .expect("write the other record");

    let long_prefix = &exact[..31];
    let stderr = refuse_unchanged(
        &dir,
        &["remove", long_prefix],
        &["is ambiguous", exact.as_str(), other.as_str()],
    );
    assert!(
        stderr.contains(&format!("prefix {long_prefix:?} is ambiguous")),
        "exact-match precedence is not prefix guessing: {stderr:?}"
    );

    assert_eq!(
        human_success(&run(&dir, &["remove", &exact])),
        format!("id {exact}\ntitle Exact id\nprose none\n"),
        "the whole id resolves to its own record"
    );
    assert!(!node_path(&dir, &exact).exists());
    assert!(
        node_path(&dir, &other).is_file(),
        "the overlapping id survives"
    );
}

// ================================================================ stage 3: link --clear

#[test]
fn clear_tail_frees_the_only_target_and_leaves_a_clean_graph() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    // Ids are seeded, then read back from the tool's own stdout.
    let decision = must_new_env(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Only target",
        ],
        &[("DECCY_ID_SEED", "m7e-clear-target")],
    );
    let connector = must_new_env(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Single end",
            "--tail",
            &decision,
        ],
        &[("DECCY_ID_SEED", "m7e-clear-connector")],
    );
    let before = record(&dir, &connector);
    assert_eq!(before["head"], json!([]), "the head starts empty");
    assert_eq!(
        before["tail"]
            .as_array()
            .and_then(|pins| pins.first())
            .and_then(|pin| pin["id"].as_str()),
        Some(decision.as_str()),
        "the connector's only end names the decision"
    );

    let reason = format!("node {decision} is still named by 1 connector");
    let stderr = refuse_unchanged(
        &dir,
        &["remove", &decision],
        &[&reason, connector.as_str(), "--clear tail"],
    );
    assert!(stderr.contains(&reason), "exact reason: {stderr:?}");
    assert!(
        node_path(&dir, &decision).is_file(),
        "nothing was removed yet"
    );

    let output = run(&dir, &["link", &connector, "--clear", "tail"]);
    let _ = human_success(&output);
    let after = record(&dir, &connector);
    assert_eq!(
        after["tail"],
        json!([]),
        "the tail is an empty array on disk"
    );
    assert_eq!(after["head"], before["head"], "the head is untouched");

    let status = human_success(&run(&dir, &["status"]));
    assert!(
        status
            .lines()
            .any(|line| line == format!("orphan {connector}")),
        "a connector with no ends is a status orphan: {status:?}"
    );
    assert_eq!(
        human_success(&run(&dir, &["validate"])),
        "valid 0 problems\n",
        "an empty-ended connector is not a validate problem"
    );

    let output = run(&dir, &["remove", &decision]);
    assert_eq!(
        human_success(&output),
        format!("id {decision}\ntitle Only target\nprose none\n"),
        "the decision is free once the end is cleared"
    );
    assert!(!node_path(&dir, &decision).exists());
    assert_eq!(
        human_success(&run(&dir, &["validate"])),
        "valid 0 problems\n",
        "the graph stays green after the removal"
    );
}

#[test]
fn clearing_an_already_empty_end_succeeds_and_leaves_the_record_valid() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let tail = new_decision(&dir, "Tail stays");
    let connector = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Empty head",
            "--tail",
            &tail,
        ],
    );
    assert_eq!(record(&dir, &connector)["head"], json!([]));

    let output = run(&dir, &["link", &connector, "--clear", "head"]);
    let _ = human_success(&output);

    let value = record(&dir, &connector);
    assert_eq!(value["head"], json!([]), "still empty, still strict JSON");
    let tail_ids: Vec<&str> = value["tail"]
        .as_array()
        .expect("tail is an array")
        .iter()
        .map(|pin| pin["id"].as_str().expect("a pin id"))
        .collect();
    assert_eq!(tail_ids, vec![tail.as_str()], "the other end is untouched");
}

#[test]
fn clear_bogus_is_refused_by_name_without_writing() {
    let dir = TempDir::new().expect("TempDir");
    let (connector, _tail, _head) = two_end_fixture(&dir);
    let reason = "--clear bogus is not an end";
    let stderr = refuse_unchanged(
        &dir,
        &["link", &connector, "--clear", "bogus"],
        &[reason, "values: tail head", "nothing was written"],
    );
    assert!(
        stderr.starts_with(&format!("deccy: {reason}\n")),
        "exact reason: {stderr:?}"
    );
    assert_eq!(
        evidence_lines(&stderr),
        vec![
            "values: tail head".to_string(),
            "nothing was written".to_string()
        ],
        "exact evidence: {stderr:?}"
    );
}

#[test]
fn clear_tail_together_with_tail_is_refused_without_writing() {
    let dir = TempDir::new().expect("TempDir");
    let (connector, tail, _head) = two_end_fixture(&dir);
    let reason = "--clear tail and --tail name the same end";
    let stderr = refuse_unchanged(
        &dir,
        &["link", &connector, "--clear", "tail", "--tail", &tail],
        &[reason, "write one or the other"],
    );
    assert!(
        stderr.starts_with(&format!("deccy: {reason}\n")),
        "exact reason naming both spellings: {stderr:?}"
    );
    assert!(
        evidence_lines(&stderr)
            .iter()
            .any(|line| line == "write one or the other"),
        "the remedy is evidence: {stderr:?}"
    );
}

#[test]
fn clearing_both_ends_with_json_returns_the_link_success_envelope() {
    let dir = TempDir::new().expect("TempDir");
    let (connector, _tail, _head) = two_end_fixture(&dir);

    let output = run(
        &dir,
        &[
            "--json", "link", &connector, "--clear", "tail", "--clear", "head",
        ],
    );
    let envelope = json_success(&output, "link");
    assert!(
        envelope.get("id").is_none() || envelope["id"].as_str() == Some(connector.as_str()),
        "no surprising id fact: {envelope}"
    );

    let value = record(&dir, &connector);
    assert_eq!(value["tail"], json!([]), "the tail is empty on disk");
    assert_eq!(value["head"], json!([]), "the head is empty on disk");
    assert_eq!(
        human_success(&run(&dir, &["validate"])),
        "valid 0 problems\n",
        "a connector with no ends is not a validate problem"
    );
}

#[test]
fn clear_together_with_repin_is_refused_for_each_end_without_writing() {
    let dir = TempDir::new().expect("TempDir");
    let (connector, _tail, _head) = two_end_fixture(&dir);

    for end in ["tail", "head"] {
        let reason = format!("--clear {end} and --repin name the same end");
        let stderr = refuse_unchanged(
            &dir,
            &["link", &connector, "--clear", end, "--repin"],
            &[&reason, "write one or the other", "nothing was written"],
        );
        assert!(
            stderr.starts_with(&format!("deccy: {reason}\n")),
            "exact reason naming the end and --repin: {stderr:?}"
        );
        assert_eq!(
            evidence_lines(&stderr),
            vec![
                "write one or the other".to_string(),
                "nothing was written".to_string()
            ],
            "exact evidence: {stderr:?}"
        );
    }
}

// ================================================================ stage 5b: claims in the reply

/// The paths actually recorded on a node, sorted here so no test pins the record's key order or
/// the order files happened to be created in.
fn claimed_paths(dir: &TempDir, id: &str) -> Vec<String> {
    let mut paths: Vec<String> = record(dir, id)["claims"]
        .as_object()
        .expect("claims is an object")
        .keys()
        .cloned()
        .collect();
    paths.sort();
    paths
}

/// The three facts, then exactly one `deleted` line per path this run unlinked.
fn claim_reply(id: &str, title: &str, pointer: Option<&str>, deleted: &[String]) -> String {
    let mut text = format!(
        "id {id}\ntitle {title}\nprose {}\n",
        pointer.unwrap_or("none")
    );
    for path in deleted {
        text.push_str(&format!("deleted {path}\n"));
    }
    text
}

/// Hand-write a claim key the `claim` verb itself would refuse. The record format accepts any
/// one-line key; removal has to inspect the path before it decides what may be unlinked.
fn overwrite_claims(dir: &TempDir, id: &str, key: &str) {
    let mut value = record(dir, id);
    let mut claims = serde_json::Map::new();
    claims.insert(key.to_string(), json!("a".repeat(64)));
    value["claims"] = Value::Object(claims);
    fs::write(
        node_path(dir, id),
        serde_json::to_vec_pretty(&value).expect("encode fixture"),
    )
    .expect("write the hand-written claim");
}

#[test]
fn remove_two_claims_reports_one_sorted_deleted_line_each_in_human_and_json() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::create_dir(dir.path().join("src")).expect("create claim parent");
    fs::create_dir(dir.path().join("json")).expect("create claim parent");
    // Written in reverse sort order: only a sorted report can be correct.
    for (path, bytes) in [
        ("src/zeta.rs", &b"zeta\n"[..]),
        ("src/alpha.rs", &b"alpha\n"[..]),
        ("json/zeta.rs", &b"json zeta\n"[..]),
        ("json/alpha.rs", &b"json alpha\n"[..]),
    ] {
        fs::write(dir.path().join(path), bytes).expect("claim source");
    }

    let human = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Two human claims",
            "--claim",
            "src/zeta.rs",
            "--claim",
            "src/alpha.rs",
        ],
    );
    let expected = claimed_paths(&dir, &human);
    assert_eq!(expected.len(), 2, "both paths are recorded: {expected:?}");
    assert_eq!(
        human_success(&run(&dir, &["remove", &human])),
        claim_reply(&human, "Two human claims", None, &expected),
        "one deleted line per file, after the three facts: {expected:?}"
    );
    for path in &expected {
        assert!(!dir.path().join(path).exists(), "{path} was unlinked");
    }

    let json_id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Two JSON claims",
            "--claim",
            "json/zeta.rs",
            "--claim",
            "json/alpha.rs",
        ],
    );
    let expected_json = claimed_paths(&dir, &json_id);
    assert_eq!(
        expected_json.len(),
        2,
        "both paths are recorded: {expected_json:?}"
    );
    let output = run(&dir, &["--json", "remove", &json_id]);
    let envelope = json_success(&output, "remove");
    assert_eq!(
        envelope["deleted"],
        json!(expected_json),
        "the JSON array is the same sorted set: {envelope}"
    );
    assert_eq!(envelope["id"].as_str(), Some(json_id.as_str()));
    for path in &expected_json {
        assert!(
            !dir.path().join(path).exists(),
            "{path} was unlinked in the JSON run"
        );
    }
}

#[test]
fn remove_without_a_live_claim_prints_no_deleted_line_and_an_empty_json_array() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    let bare = new_decision(&dir, "No claims");
    assert_eq!(record(&dir, &bare)["claims"], json!({}));
    assert_eq!(
        human_success(&run(&dir, &["remove", &bare])),
        claim_reply(&bare, "No claims", None, &[]),
        "no claims means no deleted lines"
    );

    let bare_json = new_decision(&dir, "No claims JSON");
    let envelope = json_success(&run(&dir, &["--json", "remove", &bare_json]), "remove");
    assert_eq!(
        envelope["deleted"],
        json!([]),
        "the deleted array is always present: {envelope}"
    );

    fs::create_dir(dir.path().join("src")).expect("create claim parent");
    let absent_human = "src/absent-human.rs";
    let absent_json = "src/absent-json.rs";
    for path in [absent_human, absent_json] {
        fs::write(dir.path().join(path), b"gone before removal\n").expect("claim source");
    }
    let human = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Already absent",
            "--claim",
            absent_human,
        ],
    );
    assert_eq!(
        claimed_paths(&dir, &human),
        vec![absent_human.to_string()],
        "the fixture really records a claim"
    );
    fs::remove_file(dir.path().join(absent_human)).expect("delete the claim first");
    assert_eq!(
        human_success(&run(&dir, &["remove", &human])),
        claim_reply(&human, "Already absent", None, &[]),
        "an already-absent claim was not unlinked by this run"
    );

    let json_id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Already absent JSON",
            "--claim",
            absent_json,
        ],
    );
    fs::remove_file(dir.path().join(absent_json)).expect("delete the claim first");
    let envelope = json_success(&run(&dir, &["--json", "remove", &json_id]), "remove");
    assert_eq!(
        envelope["deleted"],
        json!([]),
        "a missing claim is not reported as deleted: {envelope}"
    );
}

#[test]
fn remove_refuses_a_directory_claim_without_touching_the_store_or_the_directory() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::create_dir(dir.path().join("artifacts")).expect("claim directory");
    let inside = b"still here\n".to_vec();
    fs::write(dir.path().join("artifacts/keep.txt"), &inside).expect("file in directory");
    let id = new_decision(&dir, "Directory claim");
    let key = "artifacts";
    overwrite_claims(&dir, &id, key);

    let reason = format!("claim path {key:?} is a directory, not a regular file");
    let stderr = refuse_unchanged(
        &dir,
        &["remove", &id],
        &[&reason, "found kind: directory", "release it first", key],
    );
    assert!(
        stderr.starts_with(&format!("deccy: {reason}\n")),
        "exact reason: {stderr:?}"
    );
    assert_eq!(
        evidence_lines(&stderr),
        vec![
            format!("node: {id}"),
            format!("path: {key:?}"),
            "found kind: directory".to_string(),
            format!("release it first with deccy claim {id} --release {key}"),
        ],
        "the store names the node, the kind and the remedy: {stderr:?}"
    );
    assert!(dir.path().join(key).is_dir(), "the directory survives");
    assert_eq!(
        fs::read(dir.path().join("artifacts/keep.txt")).expect("file in directory"),
        inside,
        "the directory's file is untouched"
    );
}

#[test]
fn remove_refuses_a_parent_escape_claim_without_touching_the_store_or_outside_file() {
    // The store lives in a nested TempDir so `../` names a file owned by this test alone.
    let outer = TempDir::new().expect("TempDir");
    let dir = TempDir::new_in(outer.path()).expect("nested TempDir");
    must_init(&dir);
    let outside_name = format!(
        "{}-outside.md",
        dir.path()
            .file_name()
            .expect("directory name")
            .to_string_lossy()
    );
    let outside = outer.path().join(&outside_name);
    let outside_bytes = b"outside the store\n".to_vec();
    fs::write(&outside, &outside_bytes).expect("file outside the store");
    let key = format!("../{outside_name}");
    let id = new_decision(&dir, "Escaping claim");
    overwrite_claims(&dir, &id, &key);

    let reason = format!("claim path {key:?} is not a relative path");
    let stderr = refuse_unchanged(
        &dir,
        &["remove", &id],
        &[&reason, "never leaves it", "release it first", &key],
    );
    assert!(
        stderr.starts_with(&format!("deccy: {reason}\n")),
        "exact reason: {stderr:?}"
    );
    assert_eq!(
        evidence_lines(&stderr),
        vec![
            format!("node: {id}"),
            format!("path: {key:?}"),
            "a claim path is relative to the working directory and never leaves it".to_string(),
            format!("release it first with deccy claim {id} --release {key}"),
        ],
        "the store names the node, the rule and the remedy: {stderr:?}"
    );
    assert_eq!(
        fs::read(&outside).expect("file outside the store"),
        outside_bytes,
        "the path outside the store is untouched"
    );
}

#[test]
fn releasing_a_claim_then_removing_keeps_that_file_and_deletes_the_other_claims() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::create_dir(dir.path().join("artifacts")).expect("claim parent");
    let kept = b"kept by the release\n".to_vec();
    let dropped = b"removed with the node\n".to_vec();
    fs::write(dir.path().join("artifacts/kept.txt"), &kept).expect("kept claim");
    fs::write(dir.path().join("artifacts/dropped.txt"), &dropped).expect("dropped claim");
    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Released claim",
            "--claim",
            "artifacts/kept.txt",
            "--claim",
            "artifacts/dropped.txt",
        ],
    );

    let released = run(&dir, &["claim", &id, "--release", "artifacts/kept.txt"]);
    let _ = human_success(&released);
    let remaining = claimed_paths(&dir, &id);
    assert_eq!(
        remaining,
        vec!["artifacts/dropped.txt".to_string()],
        "the remedy drops only the named claim from the record"
    );

    let output = run(&dir, &["remove", &id]);
    assert_eq!(
        human_success(&output),
        claim_reply(&id, "Released claim", None, &remaining),
        "only the still-owned claim is reported as deleted"
    );
    assert!(!node_path(&dir, &id).exists(), "the record is gone");
    assert_eq!(
        fs::read(dir.path().join("artifacts/kept.txt")).expect("released claim"),
        kept,
        "a released file survives byte-identical"
    );
    assert!(
        !dir.path().join("artifacts/dropped.txt").exists(),
        "the other claim is deleted"
    );
}

#[test]
fn remove_help_advertises_only_the_universal_switches() {
    let dir = TempDir::new().expect("TempDir");
    let own = human_success(&run(&dir, &["remove", "--help"]));
    assert!(
        own.lines().any(|line| line == "usage: deccy remove <id>"),
        "the verb's own usage line is unchanged: {own:?}"
    );

    let topic = human_success(&run(&dir, &["help", "remove"]));
    let flags: Vec<&str> = topic
        .split_whitespace()
        .filter(|word| word.starts_with('-'))
        .collect();
    assert_eq!(
        flags,
        vec!["-h", "-j"],
        "only the universal switches are advertised: {topic:?}"
    );
    for text in [&own, &topic] {
        assert!(
            !text.split_whitespace().any(|word| word.starts_with("--")),
            "no new long flag in help: {text:?}"
        );
    }
}

#[test]
fn remove_converges_when_claims_and_prose_were_already_deleted() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    // The whole job was interrupted after the two claims and the prose: only the record is left.
    for path in ["a-full.md", "b-full.md"] {
        fs::write(dir.path().join(path), format!("{path}\n")).expect("claim source");
    }
    fs::write(dir.path().join("full-note.md"), b"prose\n").expect("prose source");
    let full = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Full retry",
            "--claim",
            "a-full.md",
            "--claim",
            "b-full.md",
            "--rationale",
            "full-note.md",
        ],
    );
    let full_pointer = pointer(&dir, &full).expect("the record names its prose");
    for path in ["a-full.md", "b-full.md"] {
        fs::remove_file(dir.path().join(path)).expect("delete the claim by hand");
    }
    fs::remove_file(store_dir(&dir).join(&full_pointer)).expect("delete the prose by hand");
    let before = store_snapshot(&dir);
    assert_eq!(
        human_success(&run(&dir, &["remove", &full])),
        claim_reply(&full, "Full retry", Some(&full_pointer), &[]),
        "a retry reports no deleted line when every artifact was already gone"
    );
    let expected: Vec<_> = before
        .into_iter()
        .filter(|(name, _)| name != &format!("nodes/{full}.json"))
        .collect();
    assert_eq!(store_snapshot(&dir), expected, "nothing is left behind");

    // Half the job was interrupted: one claim is still present and must be the only deleted line.
    for path in ["a-partial.md", "b-partial.md"] {
        fs::write(dir.path().join(path), format!("{path}\n")).expect("claim source");
    }
    fs::write(dir.path().join("partial-note.md"), b"prose\n").expect("prose source");
    let partial = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Partial retry",
            "--claim",
            "a-partial.md",
            "--claim",
            "b-partial.md",
            "--rationale",
            "partial-note.md",
        ],
    );
    let partial_pointer = pointer(&dir, &partial).expect("the record names its prose");
    fs::remove_file(dir.path().join("a-partial.md")).expect("delete one claim by hand");
    fs::remove_file(store_dir(&dir).join(&partial_pointer)).expect("delete the prose by hand");
    assert_eq!(
        human_success(&run(&dir, &["remove", &partial])),
        claim_reply(
            &partial,
            "Partial retry",
            Some(&partial_pointer),
            &["b-partial.md".to_string()]
        ),
        "the retry unlinks only what survived"
    );
    assert!(!node_path(&dir, &partial).exists(), "the record is gone");
    assert!(
        !store_dir(&dir).join(&partial_pointer).exists(),
        "the prose is gone"
    );
    for path in ["a-partial.md", "b-partial.md"] {
        assert!(!dir.path().join(path).exists(), "{path} is gone");
    }

    // The same fully-interrupted state in JSON still carries an empty, never null, array.
    for path in ["a-json.md", "b-json.md"] {
        fs::write(dir.path().join(path), format!("{path}\n")).expect("claim source");
    }
    fs::write(dir.path().join("json-note.md"), b"prose\n").expect("prose source");
    let retried = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "JSON retry",
            "--claim",
            "a-json.md",
            "--claim",
            "b-json.md",
            "--rationale",
            "json-note.md",
        ],
    );
    let retried_pointer = pointer(&dir, &retried).expect("the record names its prose");
    for path in ["a-json.md", "b-json.md"] {
        fs::remove_file(dir.path().join(path)).expect("delete the claim by hand");
    }
    fs::remove_file(store_dir(&dir).join(&retried_pointer)).expect("delete the prose by hand");
    let envelope = json_success(&run(&dir, &["--json", "remove", &retried]), "remove");
    assert_eq!(
        envelope["deleted"],
        json!([]),
        "a retry with nothing left reports an empty array: {envelope}"
    );
    assert!(!node_path(&dir, &retried).exists(), "the record is gone");
}

// ================================================================ stage 5d: shared claim paths

#[test]
fn remove_refuses_one_shared_claim_path_in_human_and_json_without_writing() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::create_dir(dir.path().join("src")).expect("create claim parent");
    let shared = "src/shared.rs";
    let shared_bytes = b"shared content\n".to_vec();
    fs::write(dir.path().join(shared), &shared_bytes).expect("shared claim");
    let target = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Shared path target",
            "--claim",
            shared,
        ],
    );
    assert_eq!(claimed_paths(&dir, &target), vec![shared.to_string()]);
    let other = new_decision(&dir, "Other owner");
    // `new`/`claim` refuse an already-owned path, so the second owner is hand-written, as in the
    // shared-rationale fixtures above. The resulting store is a validate collision.
    overwrite_claims(&dir, &other, shared);
    assert_eq!(claimed_paths(&dir, &other), vec![shared.to_string()]);
    let validate = String::from_utf8_lossy(&run(&dir, &["validate"]).stdout).into_owned();
    assert!(
        validate.contains("collision")
            && validate.contains(shared)
            && validate.contains(&target)
            && validate.contains(&other),
        "the fixture is really a validate collision: {validate:?}"
    );

    let reason = format!("claim path {shared:?} is also claimed by {other}");
    let evidence = vec![
        format!("path: {shared:?}"),
        format!("other node: {other}"),
        format!("release it first with deccy claim {other} --release {shared}"),
        "or fix the collision deccy validate reports".to_string(),
    ];
    let store_before = store_snapshot(&dir);
    let stderr = refuse_unchanged(&dir, &["remove", &target], &[&reason]);
    assert!(
        stderr.starts_with(&format!("deccy: {reason}\n")),
        "exact reason: {stderr:?}"
    );
    assert_eq!(
        evidence_lines(&stderr),
        evidence,
        "exact evidence, in order: {stderr:?}"
    );
    assert!(node_path(&dir, &target).is_file(), "nothing was removed");
    assert_eq!(
        fs::read(dir.path().join(shared)).expect("shared claim"),
        shared_bytes,
        "the shared file is byte-identical"
    );

    let output = run(&dir, &["--json", "remove", &target]);
    json_refusal(&output, &reason, &evidence);
    assert_eq!(
        store_snapshot(&dir),
        store_before,
        "the JSON refusal writes nothing under .deccy/"
    );
    assert_eq!(
        fs::read(dir.path().join(shared)).expect("shared claim"),
        shared_bytes,
        "the JSON refusal leaves the shared file byte-identical"
    );
}

#[test]
fn remove_refuses_two_other_claimants_with_a_plural_reason_and_sorted_evidence() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let shared = "shared.txt";
    fs::write(dir.path().join(shared), b"three owners\n").expect("shared claim");
    let target = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Three-way target",
            "--claim",
            shared,
        ],
    );
    // Created late-first: only the ids read from stdout decide the evidence order.
    let late = must_new_env(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Late-sorting owner",
        ],
        &[("DECCY_ID_SEED", LATE_SORT_SEED)],
    );
    let early = must_new_env(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Early-sorting owner",
        ],
        &[("DECCY_ID_SEED", EARLY_SORT_SEED)],
    );
    assert_id(&late);
    assert_id(&early);
    assert!(
        early < late,
        "the seeded ids sort opposite to creation: {early:?} then {late:?}"
    );
    overwrite_claims(&dir, &late, shared);
    overwrite_claims(&dir, &early, shared);
    let mut others = vec![late, early];
    others.sort();

    let reason = format!("claim path {shared:?} is also claimed by 2 nodes");
    let evidence = vec![
        format!("path: {shared:?}"),
        format!("other node: {}", others[0]),
        format!("other node: {}", others[1]),
        format!(
            "release it first with deccy claim {} --release {shared}",
            others[0]
        ),
        "or fix the collision deccy validate reports".to_string(),
    ];
    let stderr = refuse_unchanged(&dir, &["remove", &target], &[&reason]);
    assert!(
        stderr.starts_with(&format!("deccy: {reason}\n")),
        "exact plural reason: {stderr:?}"
    );
    assert_eq!(
        evidence_lines(&stderr),
        evidence,
        "both owners sorted, then the remedy naming the first: {stderr:?}"
    );
    assert!(node_path(&dir, &target).is_file());
}

#[test]
fn remove_refuses_a_shared_rationale_before_a_shared_claim_path() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let shared = "shared.rs";
    fs::write(dir.path().join(shared), b"claimed by two\n").expect("shared claim");
    fs::write(dir.path().join("note.md"), b"Shared prose.\n").expect("prose source");
    let target = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Both conditions",
            "--claim",
            shared,
            "--rationale",
            "note.md",
        ],
    );
    let shared_pointer = pointer(&dir, &target).expect("the target owns the prose");

    let reason_owner = new_decision(&dir, "Other reason");
    let mut value = record(&dir, &reason_owner);
    value["rationale"] = json!(shared_pointer);
    fs::write(
        node_path(&dir, &reason_owner),
        serde_json::to_vec_pretty(&value).expect("encode fixture"),
    )
    .expect("write the second rationale owner");
    let claim_owner = new_decision(&dir, "Other claimant");
    overwrite_claims(&dir, &claim_owner, shared);

    // Both refusals are armed: the same pointer and the same claim path are owned elsewhere.
    assert_eq!(
        pointer(&dir, &reason_owner).as_deref(),
        Some(shared_pointer.as_str())
    );
    assert!(claimed_paths(&dir, &target).contains(&shared.to_string()));
    assert!(claimed_paths(&dir, &claim_owner).contains(&shared.to_string()));

    let reason = format!("rationale {shared_pointer} is also {reason_owner}'s reasoning");
    let stderr = refuse_unchanged(&dir, &["remove", &target], &[&reason]);
    assert!(
        stderr.starts_with(&format!("deccy: {reason}\n")),
        "the rationale refusal wins: {stderr:?}"
    );
    assert!(
        stderr.contains(&format!("pointer: {shared_pointer}"))
            && stderr.contains(&format!("other node: {reason_owner}"))
            && stderr.contains("removing this node would delete prose another record points at"),
        "the rationale evidence is intact: {stderr:?}"
    );
    assert!(
        !stderr.contains("claim path")
            && !stderr.contains("also claimed by")
            && !stderr.contains(&format!("other node: {claim_owner}"))
            && !stderr.contains("fix the collision"),
        "the shared-claim check never reported: {stderr:?}"
    );
    assert!(node_path(&dir, &target).is_file());
    assert_eq!(
        fs::read(dir.path().join(shared)).expect("shared claim"),
        b"claimed by two\n",
        "the shared file survives"
    );
}

#[test]
fn remove_refuses_a_shared_claim_without_deleting_the_unshared_claim() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    // The unshared path sorts first, so reaching the shared path needs a walk over all claims.
    let alone = "a-alone.txt";
    let shared = "z-shared.txt";
    let alone_bytes = b"only this node\n".to_vec();
    let shared_bytes = b"shared content\n".to_vec();
    fs::write(dir.path().join(alone), &alone_bytes).expect("unshared claim");
    fs::write(dir.path().join(shared), &shared_bytes).expect("shared claim");
    let target = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Two claims, one shared",
            "--claim",
            alone,
            "--claim",
            shared,
        ],
    );
    assert_eq!(
        claimed_paths(&dir, &target),
        vec![alone.to_string(), shared.to_string()]
    );
    let other = new_decision(&dir, "Second owner");
    overwrite_claims(&dir, &other, shared);

    let reason = format!("claim path {shared:?} is also claimed by {other}");
    let evidence = vec![
        format!("path: {shared:?}"),
        format!("other node: {other}"),
        format!("release it first with deccy claim {other} --release {shared}"),
        "or fix the collision deccy validate reports".to_string(),
    ];
    let store_before = store_snapshot(&dir);
    let stderr = refuse_unchanged(&dir, &["remove", &target], &[&reason]);
    assert!(
        stderr.starts_with(&format!("deccy: {reason}\n")),
        "the shared path is named, not the unshared one: {stderr:?}"
    );
    assert_eq!(
        evidence_lines(&stderr),
        evidence,
        "exact evidence: {stderr:?}"
    );
    assert_eq!(store_snapshot(&dir), store_before);
    assert!(node_path(&dir, &target).is_file(), "the record survives");
    assert_eq!(
        fs::read(dir.path().join(alone)).expect("unshared claim"),
        alone_bytes,
        "the unshared claim is still present, byte-identical"
    );
    assert_eq!(
        fs::read(dir.path().join(shared)).expect("shared claim"),
        shared_bytes,
        "the shared claim is untouched"
    );
}

#[test]
fn remove_refuses_an_unreadable_sibling_before_reporting_a_shared_claim() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let shared = "shared.txt";
    let shared_bytes = b"shared content\n".to_vec();
    fs::write(dir.path().join(shared), &shared_bytes).expect("shared claim");
    let target = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Target with a broken sibling",
            "--claim",
            shared,
        ],
    );
    let other = new_decision(&dir, "Readable owner");
    overwrite_claims(&dir, &other, shared);
    // This sibling might claim the path, but an unreadable record is not a readable owner.
    let broken = new_decision(&dir, "Broken sibling");
    overwrite_claims(&dir, &broken, shared);
    fs::write(node_path(&dir, &broken), b"{\n  \"id\": \n").expect("broken sibling");

    let reason = "1 record is unreadable, so a reference could be hidden";
    let stderr = refuse_unchanged(
        &dir,
        &["remove", &target],
        &[reason, "run deccy validate to name them"],
    );
    assert!(
        stderr.starts_with(&format!("deccy: {reason}\n")),
        "the unreadable-record refusal wins: {stderr:?}"
    );
    assert_eq!(
        evidence_lines(&stderr),
        vec!["run deccy validate to name them".to_string()],
        "the unreadable-record evidence only: {stderr:?}"
    );
    assert!(
        !stderr.contains("claim path")
            && !stderr.contains("also claimed by")
            && !stderr.contains(&format!("other node: {other}"))
            && !stderr.contains("fix the collision"),
        "no shared-claim refusal was emitted: {stderr:?}"
    );
    assert!(node_path(&dir, &target).is_file());
    assert_eq!(
        fs::read(dir.path().join(shared)).expect("shared claim"),
        shared_bytes,
        "the shared file is untouched"
    );
}

#[test]
fn remove_refuses_the_first_shared_path_in_sorted_order_when_two_paths_collide() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let first = "a-first.txt";
    let second = "z-second.txt";
    for path in [first, second] {
        fs::write(dir.path().join(path), format!("{path} content\n")).expect("claim source");
    }
    let target = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Two colliding paths",
            "--claim",
            second,
            "--claim",
            first,
        ],
    );
    assert_eq!(
        claimed_paths(&dir, &target),
        vec![first.to_string(), second.to_string()]
    );
    let first_owner = new_decision(&dir, "Owner of first path");
    let second_owner = new_decision(&dir, "Owner of second path");
    overwrite_claims(&dir, &second_owner, second);
    overwrite_claims(&dir, &first_owner, first);

    let reason = format!("claim path {first:?} is also claimed by {first_owner}");
    let evidence = vec![
        format!("path: {first:?}"),
        format!("other node: {first_owner}"),
        format!("release it first with deccy claim {first_owner} --release {first}"),
        "or fix the collision deccy validate reports".to_string(),
    ];
    let stderr = refuse_unchanged(&dir, &["remove", &target], &[&reason]);
    assert!(
        stderr.starts_with(&format!("deccy: {reason}\n")),
        "the first sorted shared path is reported: {stderr:?}"
    );
    assert_eq!(
        evidence_lines(&stderr),
        evidence,
        "exact evidence: {stderr:?}"
    );
    assert!(
        !stderr.contains(second),
        "the later shared path is not reported: {stderr:?}"
    );
    assert_eq!(
        fs::read(dir.path().join(first)).expect("first claim"),
        b"a-first.txt content\n",
        "the first shared file survives"
    );
    assert_eq!(
        fs::read(dir.path().join(second)).expect("second claim"),
        b"z-second.txt content\n",
        "the later shared file survives too"
    );
}
