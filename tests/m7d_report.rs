//! Milestone 7d contract: `status`, `validate` and `explain`, observed at the process boundary.
//!
//! Every assertion goes through the built `deccy` binary: the human facts, the JSON envelope, the
//! reports and the exit codes are the contract. The files written directly here are deliberately
//! small and local — a broken record, a second claimant, a hand-pinned connector — because those
//! shapes cannot be authored by a refusing verb; all ordinary nodes are built with `deccy init`
//! and `deccy new`. Real `jj` and `git` fixtures exist only where the oracle is the point (§6):
//! each uses an isolated config and author identity, and every read the fixture itself makes of
//! `jj` carries `--ignore-working-copy`.
//!
//! One `TempDir` per test. This repository's `.git` and `.jj` are never touched.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Output};

use assert_cmd::Command;
use serde_json::{json, Map, Value};
use tempfile::TempDir;

const COLLIDER: &str = "kkkkkkkkyyyyyyyyyyyyyyyyyyyyyyyy"; // k…
const BROKEN: &str = "zvynlyossromryrnolqmnryrsowlmpuz"; // z…
const UNKNOWN: &str = "kkkkkkkkxxxxxxxxxxxxxxxxxxxxxxxx"; // no file provides this id
const CONNECTOR_A: &str = "pouvsykppxynykyovrslllkzyvvkzqmp";
const CONNECTOR_B: &str = "qonutznvlyssluxyzysswxltlztxlwro";
const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

// ---------------------------------------------------------------- helpers: process boundary

fn deccy(dir: &TempDir) -> Command {
    deccy_at(dir.path())
}

fn deccy_at(root: &Path) -> Command {
    let mut command = Command::cargo_bin("deccy").expect("binary built by cargo");
    command.current_dir(root);
    command
}

fn run(dir: &TempDir, args: &[&str]) -> Output {
    deccy(dir).args(args).output().expect("run deccy")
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

fn out(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A success: exit 0, nothing on stderr, one newline-terminated payload on stdout.
fn success(dir: &TempDir, args: &[&str]) -> String {
    let output = run(dir, args);
    assert_eq!(code(&output), 0, "a success exits 0: {output:?}");
    assert!(output.stderr.is_empty(), "a success is silent on stderr");
    let text = out(&output);
    assert!(
        text.ends_with('\n') || text.is_empty(),
        "a payload is newline-terminated: {text:?}"
    );
    text
}

/// A report has the same exit code as a success, but it is read as text rather than one fact.
fn report(dir: &TempDir, args: &[&str]) -> String {
    success(dir, args)
}

/// Human refusals are `deccy: <reason>` on stderr with two-space-indented evidence, exit 1 and
/// no stdout. Needles are matched case-insensitively: the contract names things, not their case.
fn assert_human_refusal(output: &Output, needles: &[&str]) {
    assert_eq!(code(output), 1, "a refusal exits 1: {output:?}");
    assert!(output.stdout.is_empty(), "a human refusal writes no stdout");
    let stderr = err(output);
    assert!(
        stderr.starts_with("deccy: "),
        "a refusal starts with `deccy: `: {stderr:?}"
    );
    assert!(
        stderr.lines().skip(1).all(|line| line.starts_with("  ")),
        "evidence is indented two spaces: {stderr:?}"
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

/// Exactly one newline-terminated JSON object, never two objects or a pretty-printed payload.
fn one_json(output: &Output) -> Value {
    let bytes = &output.stdout;
    assert_eq!(bytes.last(), Some(&b'\n'), "envelope is newline-terminated");
    assert_eq!(
        bytes.iter().filter(|&&byte| byte == b'\n').count(),
        1,
        "one JSON object on stdout: {:?}",
        String::from_utf8_lossy(bytes)
    );
    serde_json::from_slice(bytes)
        .unwrap_or_else(|error| panic!("stdout is one JSON object: {error}: {bytes:?}"))
}

fn json_success(output: &Output, verb: &str) -> Value {
    assert_eq!(code(output), 0, "a JSON success exits 0: {output:?}");
    assert!(output.stderr.is_empty(), "no human refusal in JSON mode");
    let envelope = one_json(output);
    assert_eq!(envelope["ok"].as_bool(), Some(true), "{envelope}");
    assert_eq!(envelope["verb"].as_str(), Some(verb), "{envelope}");
    envelope
}

/// Every refusal under `--json`: one `ok:false` object with `error` and `evidence`, nothing else.
fn assert_json_refusal(output: &Output, needles: &[&str]) -> Value {
    assert_eq!(code(output), 1, "a JSON refusal exits 1: {output:?}");
    assert!(output.stderr.is_empty(), "the JSON refusal goes to stdout");
    let envelope = one_json(output);
    assert_eq!(
        envelope.as_object().map(|object| object.len()),
        Some(3),
        "ok, error and evidence only: {envelope}"
    );
    assert_eq!(envelope["ok"].as_bool(), Some(false), "{envelope}");
    let evidence = envelope["evidence"].as_array().expect("evidence array");
    assert!(
        !evidence.is_empty() && evidence.iter().all(Value::is_string),
        "evidence is a non-empty array of strings: {envelope}"
    );
    assert!(
        envelope["error"].as_str().is_some(),
        "a refusal names its reason: {envelope}"
    );
    let text = format!("{} {:?}", envelope["error"], evidence).to_lowercase();
    for needle in needles {
        assert!(
            text.contains(&needle.to_lowercase()),
            "{needle:?} missing from {envelope}"
        );
    }
    envelope
}

/// Run a refusal in both modes. `--json` is global before the verb word, as in m6.
fn assert_refusal_both(dir: &TempDir, args: &[&str], needles: &[&str]) {
    let human = run(dir, args);
    assert_human_refusal(&human, needles);
    let mut json_args = vec!["--json"];
    json_args.extend_from_slice(args);
    let json = run(dir, &json_args);
    assert_json_refusal(&json, needles);
}

// ---------------------------------------------------------------- helpers: facts and reports

/// A count is a whole human fact: `<key> <n>`, with no indentation or decoration.
fn assert_count(text: &str, key: &str, n: usize) {
    let expected = format!("{key} {n}");
    assert!(
        text.lines().any(|line| line.trim() == expected),
        "{expected:?} missing from report:\n{text}"
    );
}

fn assert_counts(envelope: &Value, pairs: &[(&str, usize)]) {
    for (key, n) in pairs {
        assert_eq!(
            envelope.get(*key),
            Some(&json!(n)),
            "JSON fact {key:?}: {envelope}"
        );
    }
}

/// With no repository, status says so exactly once and invents no history facts.
fn assert_vcs_none_human(text: &str) {
    let vcs_lines: Vec<&str> = text
        .lines()
        .filter(|line| line.trim_start().to_lowercase().starts_with("vcs "))
        .collect();
    assert_eq!(vcs_lines, vec!["vcs none"], "one vcs line: {text:?}");
    let lower = text.to_lowercase();
    for invented in ["revision", "added", "changed", "dropped"] {
        assert!(
            !lower.contains(invented),
            "no VCS means no invented history ({invented}): {text:?}"
        );
    }
}

fn contains(text: &str, needle: &str) {
    assert!(
        text.contains(needle),
        "{needle:?} missing from output:\n{text}"
    );
}

fn absent(text: &str, needle: &str) {
    assert!(
        !text.to_lowercase().contains(&needle.to_lowercase()),
        "{needle:?} should not appear in output:\n{text}"
    );
}

fn assert_summary(text: &str, problems: usize) {
    let expected = format!(
        "{} {problems} problems",
        if problems == 0 { "valid" } else { "invalid" }
    );
    let summaries: Vec<&str> = text
        .lines()
        .filter(|line| line.trim().to_lowercase().ends_with(" problems"))
        .collect();
    assert_eq!(summaries, vec![expected.as_str()], "one summary: {text:?}");
}

/// A failed validate is a *report*, not a refusal: ok:false, summary and report, but no error.
fn assert_failed_validate_json(output: &Output, problems: usize, needles: &[&str]) -> Value {
    assert_eq!(code(output), 1, "problems exit 1: {output:?}");
    assert!(output.stderr.is_empty(), "a report is not a refusal");
    let envelope = one_json(output);
    assert_eq!(envelope["ok"].as_bool(), Some(false), "{envelope}");
    assert_eq!(envelope["verb"].as_str(), Some("validate"), "{envelope}");
    assert_eq!(envelope["problems"], json!(problems), "{envelope}");
    assert!(
        envelope.as_object().expect("object").get("error").is_none(),
        "a report has no `error` key: {envelope}"
    );
    let summary = envelope["summary"].as_str().expect("summary string");
    assert_eq!(
        summary,
        format!(
            "{} {problems} problems",
            if problems == 0 { "valid" } else { "invalid" }
        ),
        "{envelope}"
    );
    let lines = envelope["report"].as_array().expect("report array");
    assert!(
        lines.iter().all(Value::is_string),
        "report lines are strings: {envelope}"
    );
    let body = lines
        .iter()
        .map(|line| line.as_str().expect("string"))
        .collect::<Vec<_>>()
        .join("\n");
    for needle in needles {
        contains(&body, needle);
    }
    envelope
}

// ---------------------------------------------------------------- helpers: files on disk

fn write_file(dir: &TempDir, relative: &str, bytes: &[u8]) {
    let path = dir.path().join(relative);
    fs::create_dir_all(path.parent().expect("a parent")).expect("create parents");
    fs::write(path, bytes).expect("write file");
}

fn node_path(dir: &TempDir, id: &str) -> PathBuf {
    dir.path()
        .join(".deccy")
        .join("nodes")
        .join(format!("{id}.json"))
}

fn node_path_at(root: &Path, id: &str) -> PathBuf {
    root.join(".deccy").join("nodes").join(format!("{id}.json"))
}

fn assert_id(id: &str) {
    assert_eq!(id.len(), 32, "an id is 32 characters: {id:?}");
    assert!(
        id.bytes().all(|byte| (b'k'..=b'z').contains(&byte)),
        "an id is reverse hex k..z: {id:?}"
    );
}

fn must_init(dir: &TempDir) {
    let text = success(dir, &["init"]);
    assert!(
        text.lines().any(|line| line.trim() == "vcs none"),
        "a bare TempDir has no VCS: {text:?}"
    );
}

fn must_new(dir: &TempDir, args: &[&str]) -> String {
    let id = success(dir, args).trim_end().to_string();
    assert_id(&id);
    assert!(node_path(dir, &id).is_file(), "the record exists");
    id
}

fn must_new_stdin(dir: &TempDir, args: &[&str], stdin: &[u8]) -> String {
    let output = run_stdin(dir, args, stdin);
    assert_eq!(code(&output), 0, "new: {output:?}");
    assert!(output.stderr.is_empty(), "new is silent on stderr");
    let id = out(&output).trim_end().to_string();
    assert_id(&id);
    assert!(node_path(dir, &id).is_file(), "the record exists");
    id
}

fn decision_args(title: &str) -> [&str; 7] {
    [
        "new", "--kind", "decision", "--type", "text", "--title", title,
    ]
}

fn record(dir: &TempDir, id: &str) -> Value {
    let bytes = fs::read(node_path(dir, id)).expect("read node record");
    serde_json::from_slice(&bytes).expect("a record is strict JSON")
}

fn write_record(dir: &TempDir, id: &str, value: &Value) {
    fs::write(
        node_path(dir, id),
        serde_json::to_vec_pretty(value).expect("encode fixture record"),
    )
    .expect("write fixture record");
}

fn write_record_at(root: &Path, id: &str, value: &Value) {
    fs::write(
        node_path_at(root, id),
        serde_json::to_vec_pretty(value).expect("encode fixture record"),
    )
    .expect("write fixture record");
}

fn hand_decision(dir: &TempDir, id: &str, title: &str, claims: Value, rationale: Option<&str>) {
    write_record(
        dir,
        id,
        &json!({
            "claims": claims,
            "id": id,
            "kind": "decision",
            "rationale": rationale,
            "title": title,
            "type": "text",
        }),
    );
}

fn pins(items: &[(&str, &str)]) -> Vec<Value> {
    items
        .iter()
        .map(|(id, at)| json!({ "id": id, "at": at }))
        .collect()
}

fn hand_connector(
    dir: &TempDir,
    id: &str,
    head: &[(&str, &str)],
    tail: &[(&str, &str)],
    rationale: Option<&str>,
) {
    write_record(
        dir,
        id,
        &json!({
            "claims": {},
            "id": id,
            "kind": "connector",
            "rationale": rationale,
            "title": "Hand-written check",
            "type": "ears",
            "head": pins(head),
            "tail": pins(tail),
        }),
    );
}

/// Independent implementations of the two digest formulas in §4, so a stale/drift assertion never
/// depends on a deccy library function.
fn blob_hash(bytes: &[u8]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"deccy-blob\n");
    hasher.update(bytes);
    hasher.finalize().to_hex().to_string()
}

fn canonical(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => serde_json::to_string(text).expect("encode string"),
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
                .collect::<Vec<_>>()
                .join(",");
            format!("{{{body}}}")
        }
    }
}

fn node_hash(record: &Value, rationale: &[u8]) -> String {
    let bytes = canonical(record);
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"deccy-node\n");
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes.as_bytes());
    hasher.update(rationale);
    hasher.finalize().to_hex().to_string()
}

/// The digest a target has *now*, from the two files on disk.
fn current_digest(dir: &TempDir, id: &str) -> String {
    let value = record(dir, id);
    let rationale = match &value["rationale"] {
        Value::Null => Vec::new(),
        Value::String(pointer) => fs::read(dir.path().join(".deccy").join(pointer.as_str()))
            .expect("rationale pointer names a file"),
        other => panic!("rationale is a string or null: {other}"),
    };
    node_hash(&value, &rationale)
}

fn edit_rationale(dir: &TempDir, id: &str, bytes: &[u8]) {
    let pointer = record(dir, id)["rationale"]
        .as_str()
        .expect("a target with prose")
        .to_string();
    fs::write(dir.path().join(".deccy").join(pointer), bytes).expect("edit prose");
}

/// One owner plus a second, hand-written claimant for the same path.
fn collision_fixture(dir: &TempDir) -> (String, String) {
    must_init(dir);
    write_file(&dir, "src/shared.rs", b"shared\n");
    let owner = must_new(
        dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "First owner",
            "--claim",
            "src/shared.rs",
        ],
    );
    let hash = record(dir, &owner)["claims"]["src/shared.rs"]
        .as_str()
        .expect("recorded claim hash")
        .to_string();
    let mut claims = Map::new();
    claims.insert("src/shared.rs".to_string(), json!(hash));
    hand_decision(dir, COLLIDER, "Second owner", Value::Object(claims), None);
    (owner, COLLIDER.to_string())
}

// ---------------------------------------------------------------- status

#[test]
fn status_of_a_clean_bare_store_counts_everything_and_invents_no_vcs() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    let text = report(&dir, &["status"]);
    for (key, n) in [
        ("nodes", 0),
        ("decisions", 0),
        ("connectors", 0),
        ("stale", 0),
        ("drift", 0),
        ("collisions", 0),
        ("orphans", 0),
        ("no-rationale", 0),
        ("missing-claims", 0),
        ("missing-rationales", 0),
        ("unpinned", 0),
        ("dangling", 0),
        ("cycles", 0),
        ("broken", 0),
    ] {
        assert_count(&text, key, n);
    }
    assert_vcs_none_human(&text);
    absent(&text, "expects");
    absent(&text, "expected");
    // The conflicted count is conditional: it appears only when the oracle names a conflict.
    absent(&text, "conflicted");

    let output = run(&dir, &["--json", "status"]);
    let envelope = json_success(&output, "status");
    assert_eq!(envelope["vcs"], json!("none"), "{envelope}");
    assert_counts(
        &envelope,
        &[
            ("nodes", 0),
            ("decisions", 0),
            ("connectors", 0),
            ("stale", 0),
            ("drift", 0),
            ("collisions", 0),
            ("orphans", 0),
            ("no_rationale", 0),
            ("missing_claims", 0),
            ("missing_rationales", 0),
            ("unpinned", 0),
            ("dangling", 0),
            ("cycles", 0),
            ("broken", 0),
        ],
    );
    assert!(
        envelope.get("conflicted").is_none(),
        "no conflict means no conflicted fact: {envelope}"
    );
}

#[test]
fn status_names_both_eight_character_digests_of_a_stale_pin() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let target = must_new_stdin(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Checked decision",
            "--rationale",
            "-",
        ],
        b"the original prose\n",
    );
    let head_target = must_new_stdin(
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
        b"head prose\n",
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
            "Check",
            "--head",
            &head_target,
            "--tail",
            &target,
        ],
    );
    let value = record(&dir, &connector);
    let expects = value["tail"][0]["at"]
        .as_str()
        .expect("a concrete pin")
        .to_string();
    edit_rationale(&dir, &target, b"the prose was refined\n");
    let has = current_digest(&dir, &target);
    assert_ne!(expects, has, "editing the prose moves the digest");
    let (old8, new8) = (&expects[..8], &has[..8]);

    let text = report(&dir, &["status"]);
    assert_count(&text, "stale", 1);
    contains(&text, &connector);
    contains(&text, &target);
    contains(&text, &format!("expects {old8}"));
    contains(&text, &format!("has {new8}"));

    // A stale check is a work item, not a structural fault.
    let valid = report(&dir, &["validate"]);
    assert_summary(&valid, 0);
}

#[test]
fn status_names_expected_and_actual_digests_of_a_drifted_claim() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    write_file(&dir, "src/owned.rs", b"original\n");
    let owner = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Owner",
            "--claim",
            "src/owned.rs",
        ],
    );
    let expected = record(&dir, &owner)["claims"]["src/owned.rs"]
        .as_str()
        .expect("recorded hash")
        .to_string();
    fs::write(dir.path().join("src/owned.rs"), b"edited by somebody\n").expect("drift the claim");
    let has = blob_hash(b"edited by somebody\n");
    assert_ne!(expected, has);
    let (old8, new8) = (&expected[..8], &has[..8]);

    let text = report(&dir, &["status"]);
    assert_count(&text, "drift", 1);
    contains(&text, "src/owned.rs");
    contains(&text, &format!("expected {old8}"));
    contains(&text, &format!("has {new8}"));
}

#[test]
fn status_names_the_path_and_both_ids_of_a_collision() {
    let dir = TempDir::new().expect("TempDir");
    let (owner, other) = collision_fixture(&dir);

    let text = report(&dir, &["status"]);
    assert_count(&text, "collisions", 1);
    contains(&text, "src/shared.rs");
    contains(&text, &owner);
    contains(&text, &other);
}

#[test]
fn status_counts_an_orphan_and_a_node_with_no_rationale() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let id = must_new(&dir, &decision_args("Unfinished skeleton"));

    let text = report(&dir, &["status"]);
    assert_count(&text, "nodes", 1);
    assert_count(&text, "orphans", 1);
    assert_count(&text, "no-rationale", 1);
    contains(&text, &id);

    // Neither category is malformed.
    assert_summary(&report(&dir, &["validate"]), 0);
}

#[test]
fn status_reports_a_missing_claim_file_but_still_exits_zero() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("gone.rs"), b"was here\n").expect("claimed file");
    let owner = must_new(
        &dir,
        &[
            "new", "--kind", "decision", "--type", "text", "--title", "Owner", "--claim", "gone.rs",
        ],
    );
    fs::remove_file(dir.path().join("gone.rs")).expect("remove the artifact");

    let text = report(&dir, &["status"]);
    assert_count(&text, "missing-claims", 1);
    contains(&text, "gone.rs");
    contains(&text, &owner);
    assert_vcs_none_human(&text);
}

#[test]
fn status_reports_a_missing_rationale_file_without_failing() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let id = must_new_stdin(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Written but lost",
            "--rationale",
            "-",
        ],
        b"prose that will vanish\n",
    );
    let pointer = record(&dir, &id)["rationale"]
        .as_str()
        .expect("pointer")
        .to_string();
    fs::remove_file(dir.path().join(".deccy").join(&pointer)).expect("remove the prose");

    let text = report(&dir, &["status"]);
    assert_count(&text, "missing-rationales", 1);
    contains(&text, &id);
    contains(&text, &pointer);
    assert_vcs_none_human(&text);
}

#[test]
fn status_is_a_report_even_when_the_same_store_fails_validate() {
    let dir = TempDir::new().expect("TempDir");
    let (owner, other) = collision_fixture(&dir);

    let text = report(&dir, &["status"]);
    contains(&text, "src/shared.rs");
    contains(&text, &owner);
    contains(&text, &other);

    let invalid = run(&dir, &["validate"]);
    assert_eq!(code(&invalid), 1, "validate fails on the same store");
    contains(&out(&invalid), "collision");
}

// ---------------------------------------------------------------- validate

#[test]
fn validate_a_clean_store_answers_zero_and_one_summary_line() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("kept.rs"), b"kept\n").expect("claimed file");
    let _owner = must_new_stdin(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "A complete decision",
            "--claim",
            "kept.rs",
            "--rationale",
            "-",
        ],
        b"why we decided\n",
    );

    let text = report(&dir, &["validate"]);
    assert_summary(&text, 0);
    for code_name in [
        "collision",
        "dangling",
        "cycle",
        "broken",
        "unpinned",
        "missing",
    ] {
        absent(&text, code_name);
    }

    let json = run(&dir, &["--json", "validate"]);
    let envelope = json_success(&json, "validate");
    assert_eq!(envelope["problems"], json!(0), "{envelope}");
    assert_eq!(envelope["summary"], json!("valid 0 problems"), "{envelope}");
    assert_eq!(envelope["report"], json!([]), "{envelope}");
}

#[test]
fn validate_a_collision_names_both_owners_and_keeps_every_other_problem() {
    let dir = TempDir::new().expect("TempDir");
    let (owner, other) = collision_fixture(&dir);
    // A second, independent fault: a connector pinning an id no file provides.
    hand_connector(
        &dir,
        CONNECTOR_A,
        &[(UNKNOWN, DIGEST)],
        &[(COLLIDER, DIGEST)],
        None,
    );

    let output = run(&dir, &["validate"]);
    assert_eq!(code(&output), 1);
    assert!(output.stderr.is_empty(), "a report is not a refusal");
    let text = out(&output);
    assert_summary(&text, 2);
    contains(&text, "collision");
    contains(&text, "src/shared.rs");
    contains(&text, &owner);
    contains(&text, &other);
    contains(&text, "dangling");
    contains(&text, UNKNOWN);

    assert_failed_validate_json(
        &run(&dir, &["--json", "validate"]),
        2,
        &[
            "collision",
            "src/shared.rs",
            &owner,
            &other,
            "dangling",
            UNKNOWN,
        ],
    );
}

#[test]
fn validate_reports_a_cycle_and_a_dangling_end_together() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let target = must_new_stdin(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Pinned target",
            "--rationale",
            "-",
        ],
        b"target prose\n",
    );
    // B -> C -> B is a cycle; B -> UNKNOWN is dangling. Pins to `target` are stale, which is
    // deliberately present to confirm that staleness is not a validate problem.
    hand_connector(
        &dir,
        CONNECTOR_A,
        &[(UNKNOWN, DIGEST)],
        &[(CONNECTOR_B, DIGEST)],
        None,
    );
    hand_connector(
        &dir,
        CONNECTOR_B,
        &[(CONNECTOR_A, DIGEST)],
        &[(target.as_str(), DIGEST)],
        None,
    );

    let output = run(&dir, &["validate"]);
    assert_eq!(code(&output), 1);
    let text = out(&output);
    assert_summary(&text, 2);
    contains(&text, "cycle");
    contains(&text, CONNECTOR_A);
    contains(&text, CONNECTOR_B);
    contains(&text, "dangling");
    contains(&text, UNKNOWN);
    absent(&text, "stale");

    assert_failed_validate_json(
        &run(&dir, &["--json", "validate"]),
        2,
        &["cycle", CONNECTOR_A, CONNECTOR_B, "dangling", UNKNOWN],
    );
}

#[test]
fn validate_counts_a_broken_node_without_hiding_other_problems() {
    let dir = TempDir::new().expect("TempDir");
    let (owner, other) = collision_fixture(&dir);
    fs::write(node_path(&dir, BROKEN), b"{ this is not JSON\n").expect("break a node");

    let output = run(&dir, &["validate"]);
    assert_eq!(code(&output), 1);
    assert!(output.stderr.is_empty(), "a report is not a refusal");
    let text = out(&output);
    assert_summary(&text, 2);
    contains(&text, "broken");
    contains(&text, BROKEN);
    contains(&text, "collision");
    contains(&text, "src/shared.rs");
    contains(&text, &owner);
    contains(&text, &other);

    assert_failed_validate_json(
        &run(&dir, &["--json", "validate"]),
        2,
        &[
            "broken",
            BROKEN,
            "collision",
            "src/shared.rs",
            &owner,
            &other,
        ],
    );
}

#[test]
fn validate_never_reports_drift_or_stale_but_status_reports_both() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    write_file(&dir, "src/moved.rs", b"as recorded\n");
    let owner = must_new_stdin(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Owner",
            "--claim",
            "src/moved.rs",
            "--rationale",
            "-",
        ],
        b"the decision's prose\n",
    );
    let companion = must_new_stdin(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Other end",
            "--rationale",
            "-",
        ],
        b"companion prose\n",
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
            "Check",
            "--head",
            &owner,
            "--tail",
            &companion,
        ],
    );
    edit_rationale(&dir, &owner, b"the prose moved too\n");
    fs::write(dir.path().join("src/moved.rs"), b"the artifact moved\n").expect("drift the claim");

    // This is the one most likely to be implemented wrongly: both work items are present, and
    // neither is a problem.
    let valid = report(&dir, &["validate"]);
    assert_summary(&valid, 0);
    absent(&valid, "stale");
    absent(&valid, "drift");
    assert_eq!(
        code(&run(&dir, &["validate"])),
        0,
        "a store with only stale and drift is valid"
    );
    let json = run(&dir, &["--json", "validate"]);
    let envelope = json_success(&json, "validate");
    assert_eq!(envelope["problems"], json!(0), "{envelope}");
    assert_eq!(envelope["report"], json!([]), "{envelope}");

    let status = report(&dir, &["status"]);
    assert_count(&status, "stale", 1);
    assert_count(&status, "drift", 1);
    contains(&status, &connector);
    contains(&status, "src/moved.rs");
    contains(&status, "expects");
    contains(&status, "expected");
}

#[test]
fn validate_json_failure_carries_the_report_and_no_error_key() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(node_path(&dir, BROKEN), b"not a record\n").expect("break a node");
    let output = run(&dir, &["validate", "--json"]);
    let envelope = assert_failed_validate_json(&output, 1, &["broken", BROKEN]);
    assert_eq!(
        envelope["summary"].as_str(),
        Some("invalid 1 problems"),
        "{envelope}"
    );
}

#[test]
fn validate_merge_without_a_vcs_refuses_by_name_in_both_modes() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    assert_refusal_both(
        &dir,
        &["validate", "--merge"],
        &["--merge", "vcs", ".jj", ".git"],
    );
}

#[test]
fn validate_since_without_a_vcs_refuses_by_name_in_both_modes() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    assert_refusal_both(
        &dir,
        &["validate", "--since", "HEAD"],
        &["--since", "HEAD", "vcs"],
    );
}

#[test]
fn validate_merge_and_since_together_refuse_by_name_in_both_modes() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    assert_refusal_both(
        &dir,
        &["validate", "--merge", "--since", "HEAD"],
        &["--merge", "--since"],
    );
}

// ---------------------------------------------------------------- explain

#[test]
fn explain_an_owned_path_answers_with_its_owner_and_no_vcs_line() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    write_file(&dir, "src/owned.rs", b"owned\n");
    let owner = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Owner",
            "--claim",
            "src/owned.rs",
        ],
    );

    let text = report(&dir, &["explain", "src/owned.rs"]);
    contains(&text, &owner);
    absent(&text, "vcs jj");
    absent(&text, "vcs git");
    absent(&text, "change");

    let json = run(&dir, &["--json", "explain", "src/owned.rs"]);
    let envelope = json_success(&json, "explain");
    assert_eq!(envelope["path"], json!("src/owned.rs"), "{envelope}");
    assert_eq!(envelope["node"], json!(owner), "{envelope}");
    assert!(
        envelope
            .as_object()
            .expect("object")
            .get("change")
            .is_none(),
        "no VCS means no change fact: {envelope}"
    );
}

#[test]
fn explain_an_unowned_path_refuses_by_name_in_both_modes() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("unowned.rs"), b"nobody claimed this\n").expect("file");
    assert_refusal_both(&dir, &["explain", "unowned.rs"], &["unowned.rs", "owner"]);
}

#[test]
fn explain_a_path_with_two_owners_refuses_naming_both_in_both_modes() {
    let dir = TempDir::new().expect("TempDir");
    let (owner, other) = collision_fixture(&dir);
    assert_refusal_both(
        &dir,
        &["explain", "src/shared.rs"],
        &["src/shared.rs", &owner, &other],
    );
}

// ---------------------------------------------------------------- real VCS fixtures

#[cfg(unix)]
fn find_tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(name);
        if let Ok(metadata) = fs::metadata(&candidate) {
            use std::os::unix::fs::PermissionsExt;
            if metadata.is_file() && metadata.permissions().mode() & 0o111 != 0 {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(unix)]
fn output_ok(command: &mut StdCommand) -> String {
    String::from_utf8(output_bytes_ok(command))
        .expect("utf-8 stdout")
        .trim_end()
        .to_string()
}

/// Byte-exact variant for node records: trimming a trailing newline would change the digest.
#[cfg(unix)]
fn output_bytes_ok(command: &mut StdCommand) -> Vec<u8> {
    let output = command.output().expect("spawn fixture command");
    assert!(
        output.status.success(),
        "{command:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[cfg(unix)]
struct JjRepo {
    root: PathBuf,
    jj: PathBuf,
    config: PathBuf,
    home: PathBuf,
}

#[cfg(unix)]
impl JjRepo {
    fn new(root: &Path, jj: &Path) -> Self {
        let home = root.join("home");
        fs::create_dir_all(home.join(".config")).expect("jj home");
        let config = root.join("jj-config.toml");
        fs::write(
            &config,
            "[user]\nname = \"Fixture\"\nemail = \"fixture@example.test\"\n",
        )
        .expect("isolated jj config");
        Self {
            root: root.to_path_buf(),
            jj: jj.to_path_buf(),
            config,
            home,
        }
    }

    /// A setup command: jj snapshots the working copy here, as a human author would.
    fn jj(&self, args: &[&str]) -> String {
        let mut command = StdCommand::new(&self.jj);
        command
            .current_dir(&self.root)
            .env("JJ_CONFIG", &self.config)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .args(args);
        output_ok(&mut command)
    }

    /// A read command: every one of these is explicitly safe with an untouched working copy.
    fn jj_read(&self, args: &[&str]) -> String {
        let mut command = StdCommand::new(&self.jj);
        command
            .current_dir(&self.root)
            .env("JJ_CONFIG", &self.config)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .args(args)
            .arg("--ignore-working-copy");
        output_ok(&mut command)
    }

    fn deccy(&self, args: &[&str]) -> Command {
        let mut command = deccy_at(&self.root);
        command
            .env("JJ_CONFIG", &self.config)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"));
        command.args(args);
        command
    }

    fn deccy_ok(&self, args: &[&str]) -> String {
        let output = self.deccy(args).output().expect("run deccy in jj repo");
        assert_eq!(code(&output), 0, "deccy {args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "deccy stderr: {}", err(&output));
        out(&output)
    }

    fn deccy_stdin(&self, args: &[&str], stdin: &[u8]) -> String {
        let output = self
            .deccy(args)
            .write_stdin(stdin.to_vec())
            .output()
            .expect("run deccy in jj repo");
        assert_eq!(code(&output), 0, "deccy {args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "deccy stderr: {}", err(&output));
        out(&output)
    }

    fn commit_id(&self) -> String {
        self.jj_read(&["log", "-r", "@", "--no-graph", "-T", "commit_id"])
    }

    fn change_id(&self) -> String {
        self.jj_read(&["log", "-r", "@", "--no-graph", "-T", "change_id"])
    }

    fn node_bytes(&self, id: &str) -> Vec<u8> {
        let path = format!(".deccy/nodes/{id}.json");
        let mut command = StdCommand::new(&self.jj);
        command
            .current_dir(&self.root)
            .env("JJ_CONFIG", &self.config)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .args(["file", "show", "-r", "@", &path])
            .arg("--ignore-working-copy");
        output_bytes_ok(&mut command)
    }
}

#[cfg(unix)]
struct GitRepo {
    root: PathBuf,
    git: PathBuf,
    config: PathBuf,
    home: PathBuf,
}

#[cfg(unix)]
impl GitRepo {
    fn new(root: &Path, git: &Path) -> Self {
        let home = root.join("home");
        fs::create_dir_all(&home).expect("git home");
        let config = root.join("gitconfig");
        fs::write(&config, "").expect("isolated git config");
        Self {
            root: root.to_path_buf(),
            git: git.to_path_buf(),
            config,
            home,
        }
    }

    fn command(&self) -> StdCommand {
        let mut command = StdCommand::new(&self.git);
        command
            .current_dir(&self.root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &self.config)
            .env("HOME", &self.home)
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.test");
        command
    }

    fn git(&self, args: &[&str]) -> String {
        let mut command = self.command();
        command.args(args);
        output_ok(&mut command)
    }

    fn deccy(&self, args: &[&str]) -> Command {
        let mut command = deccy_at(&self.root);
        command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &self.config)
            .env("HOME", &self.home)
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.test");
        command.args(args);
        command
    }

    fn deccy_ok(&self, args: &[&str]) -> String {
        let output = self.deccy(args).output().expect("run deccy in git repo");
        assert_eq!(code(&output), 0, "deccy {args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "deccy stderr: {}", err(&output));
        out(&output)
    }

    fn deccy_stdin(&self, args: &[&str], stdin: &[u8]) -> String {
        let output = self
            .deccy(args)
            .write_stdin(stdin.to_vec())
            .output()
            .expect("run deccy in git repo");
        assert_eq!(code(&output), 0, "deccy {args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "deccy stderr: {}", err(&output));
        out(&output)
    }

    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    fn git_bytes(&self, args: &[&str]) -> Vec<u8> {
        let mut command = self.command();
        command.args(args);
        output_bytes_ok(&mut command)
    }
}

/// A decision node committed on a base revision, then refined on branch A while branch B leaves
/// the node alone. Returns `(base, a, b, id, base_bytes, refined_bytes)`.
#[cfg(unix)]
fn jj_branches(repo: &JjRepo) -> (String, String, String, String, Vec<u8>, Vec<u8>) {
    repo.jj(&["git", "init"]);
    let init = repo.deccy_ok(&["init"]);
    assert!(
        init.lines().any(|line| line.trim() == "vcs jj"),
        "init sees the jj repo: {init:?}"
    );
    fs::create_dir_all(repo.root.join("src")).expect("source dir");
    fs::write(repo.root.join("src/owned.rs"), b"base claim\n").expect("claimed file");
    let id = repo.deccy_stdin(
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Base decision",
            "--claim",
            "src/owned.rs",
            "--rationale",
            "-",
        ],
        b"base prose\n",
    );
    let id = id.trim_end().to_string();
    assert_id(&id);
    repo.jj(&["describe", "-m", "base revision"]);
    let base = repo.commit_id();
    let base_bytes = fs::read(node_path_at(&repo.root, &id)).expect("base node bytes");

    repo.jj(&["new", &base, "-m", "A refines"]);
    let mut refined: Value = serde_json::from_slice(&base_bytes).expect("record");
    refined["title"] = json!("Refined by A");
    write_record_at(&repo.root, &id, &refined);
    repo.jj(&["describe", "-m", "A refines the node"]);
    let a = repo.commit_id();
    let refined_bytes = fs::read(node_path_at(&repo.root, &id)).expect("refined node bytes");
    assert_ne!(base_bytes, refined_bytes);

    repo.jj(&["new", &base, "-m", "B leaves it alone"]);
    fs::write(repo.root.join("src/other.rs"), b"unrelated\n").expect("unrelated file");
    repo.jj(&["describe", "-m", "B leaves the node alone"]);
    let b = repo.commit_id();
    assert_eq!(repo.node_bytes(&id), base_bytes, "B did not touch the node");

    (base, a, b, id, base_bytes, refined_bytes)
}

#[cfg(unix)]
fn git_branches(repo: &GitRepo) -> (String, String, String, String, Vec<u8>, Vec<u8>) {
    repo.git(&["init", "-q"]);
    let init = repo.deccy_ok(&["init"]);
    assert!(
        init.lines().any(|line| line.trim() == "vcs git"),
        "init sees the git repo: {init:?}"
    );
    fs::create_dir_all(repo.root.join("src")).expect("source dir");
    fs::write(repo.root.join("src/owned.rs"), b"base claim\n").expect("claimed file");
    let id = repo.deccy_stdin(
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Base decision",
            "--claim",
            "src/owned.rs",
            "--rationale",
            "-",
        ],
        b"base prose\n",
    );
    let id = id.trim_end().to_string();
    assert_id(&id);
    repo.git(&["add", ".deccy", "src"]);
    repo.git(&["commit", "-qm", "base revision"]);
    let base = repo.head();
    let base_bytes = fs::read(node_path_at(&repo.root, &id)).expect("base node bytes");

    repo.git(&["checkout", "-qb", "refine"]);
    let mut refined: Value = serde_json::from_slice(&base_bytes).expect("record");
    refined["title"] = json!("Refined by A");
    write_record_at(&repo.root, &id, &refined);
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "A refines the node"]);
    let a = repo.head();
    let refined_bytes = fs::read(node_path_at(&repo.root, &id)).expect("refined node bytes");
    assert_ne!(base_bytes, refined_bytes);

    repo.git(&["checkout", "-qb", "untouched", &base]);
    fs::write(repo.root.join("src/other.rs"), b"unrelated\n").expect("unrelated file");
    repo.git(&["add", "src/other.rs"]);
    repo.git(&["commit", "-qm", "B leaves the node alone"]);
    let b = repo.head();
    let at_b = repo.git_bytes(&["show", &format!("{b}:.deccy/nodes/{id}.json")]);
    assert_eq!(at_b, base_bytes, "B did not touch the node");

    (base, a, b, id, base_bytes, refined_bytes)
}

#[cfg(unix)]
#[test]
fn jj_explain_names_the_change_that_last_touched_the_claimed_file() {
    let Some(jj) = find_tool("jj") else {
        eprintln!("skipping jj explain fixture: jj is not on PATH");
        return;
    };
    let dir = TempDir::new().expect("TempDir");
    let repo = JjRepo::new(dir.path(), &jj);
    repo.jj(&["git", "init"]);
    assert!(
        repo.deccy_ok(&["init"])
            .lines()
            .any(|line| line.trim() == "vcs jj"),
        "init sees jj"
    );
    fs::create_dir_all(repo.root.join("src")).expect("source dir");
    fs::write(repo.root.join("src/owned.rs"), b"first content\n").expect("claimed file");
    let id = repo
        .deccy_stdin(
            &[
                "new",
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                "Owner",
                "--claim",
                "src/owned.rs",
                "--rationale",
                "-",
            ],
            b"prose\n",
        )
        .trim_end()
        .to_string();
    repo.jj(&["describe", "-m", "first touched the claim"]);
    let first_change = repo.change_id();
    assert!(!first_change.is_empty(), "jj reports a change id");

    // A second commit does not touch the claimed file: "last touched" must still be the first.
    repo.jj(&["new", "-m", "second, unrelated"]);
    fs::write(repo.root.join("unrelated.txt"), b"unrelated\n").expect("unrelated file");
    repo.jj(&["describe", "-m", "second, unrelated"]);
    let second_change = repo.change_id();
    assert_ne!(first_change, second_change, "two real commits");

    let text = repo.deccy_ok(&["explain", "src/owned.rs"]);
    contains(&text, &id);
    contains(&text, &first_change);
    contains(&text, "first touched the claim");
    absent(&text, &second_change);
    absent(&text, "second, unrelated");

    // Status, too, reads history without writing it: this node is added relative to @.
    let added = repo
        .deccy_stdin(
            &[
                "new",
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                "Uncommitted leaf",
                "--rationale",
                "-",
            ],
            b"not committed yet\n",
        )
        .trim_end()
        .to_string();
    let status = repo.deccy_ok(&["status"]);
    contains(&status, "vcs jj");
    contains(&status, &added);
    contains(&status, "added");

    // Our own reads never snapshot: the uncommitted node is still only on disk.
    assert!(fs::metadata(node_path_at(&repo.root, &added)).is_ok());
    let committed = repo.jj_read(&["file", "list", "-r", "@", ".deccy/nodes"]);
    absent(&committed, &added);
}

#[cfg(unix)]
#[test]
fn validate_merge_with_a_real_jj_is_silent_then_names_a_discarded_side() {
    let Some(jj) = find_tool("jj") else {
        eprintln!("skipping jj merge fixture: jj is not on PATH");
        return;
    };
    let dir = TempDir::new().expect("TempDir");

    // Clean: the merge follows A, the only side that refined the node.
    let clean_root = dir.path().join("clean");
    fs::create_dir_all(&clean_root).expect("clean repo dir");
    let clean = JjRepo::new(&clean_root, &jj);
    let (_base, a, b, id, _base_bytes, refined_bytes) = jj_branches(&clean);
    clean.jj(&["new", &b, &a, "-m", "clean merge"]);
    assert_eq!(clean.node_bytes(&id), refined_bytes, "the merge follows A");

    let output = clean
        .deccy(&["validate", "--merge"])
        .output()
        .expect("validate");
    assert_eq!(code(&output), 0, "clean merge: {output:?}");
    assert!(
        out(&output).is_empty(),
        "a clean merge is silent: {:?}",
        out(&output)
    );
    assert!(
        output.stderr.is_empty(),
        "a clean merge says nothing on stderr"
    );

    // Discards: B is the unchanged first parent, A refined the node; the merge keeps B's file.
    let discard_root = dir.path().join("discard");
    fs::create_dir_all(&discard_root).expect("discard repo dir");
    let discard = JjRepo::new(&discard_root, &jj);
    let (base, a, b, id, base_bytes, _refined_bytes) = jj_branches(&discard);
    discard.jj(&["new", &b, &a, "-m", "merge keeps B"]);
    fs::write(node_path_at(&discard.root, &id), &base_bytes).expect("keep the unchanged side");
    discard.jj(&["describe", "-m", "merge keeps B"]);
    assert_eq!(
        discard.node_bytes(&id),
        base_bytes,
        "the merge kept B's unchanged node"
    );
    let parents = discard.jj_read(&[
        "log",
        "-r",
        "parents(@)",
        "--no-graph",
        "-T",
        "commit_id ++ \"\\n\"",
    ]);
    assert!(
        parents.lines().any(|line| line == b) && parents.lines().any(|line| line == a),
        "a real two-parent merge: {parents:?}"
    );
    let revset = format!("ancestors({b}) & ancestors({a})");
    let common = discard.jj_read(&[
        "log",
        "-r",
        &revset,
        "--no-graph",
        "-T",
        "commit_id ++ \"\\n\"",
    ]);
    assert_eq!(
        common.lines().next(),
        Some(base.as_str()),
        "the base is the branching commit: {common:?}"
    );

    let output = discard
        .deccy(&["validate", "--merge"])
        .output()
        .expect("validate");
    assert_eq!(code(&output), 1, "a discarded refinement: {output:?}");
    assert!(output.stderr.is_empty(), "a report is not a refusal");
    let text = out(&output);
    contains(&text, "discards");
    contains(&text, &format!(".deccy/nodes/{id}.json"));
    assert_summary(&text, 1);

    let json = discard
        .deccy(&["--json", "validate", "--merge"])
        .output()
        .expect("validate json");
    assert_failed_validate_json(&json, 1, &["discards", &id]);
}

#[cfg(unix)]
#[test]
fn validate_merge_with_a_real_git_is_silent_then_names_a_discarded_side() {
    let Some(git) = find_tool("git") else {
        eprintln!("skipping git merge fixture: git is not on PATH");
        return;
    };
    let dir = TempDir::new().expect("TempDir");

    // Clean: merging A into B takes A's refinement; B never touched the node.
    let clean_root = dir.path().join("clean");
    fs::create_dir_all(&clean_root).expect("clean repo dir");
    let clean = GitRepo::new(&clean_root, &git);
    let (_base, _a, _b, id, _base_bytes, refined_bytes) = git_branches(&clean);
    clean.git(&["merge", "-q", "--no-edit", "refine"]);
    assert_eq!(clean.head_parents().len(), 2, "a real merge commit");
    assert_eq!(
        fs::read(node_path_at(&clean.root, &id)).expect("node at merge"),
        refined_bytes
    );
    let output = clean
        .deccy(&["validate", "--merge"])
        .output()
        .expect("validate");
    assert_eq!(code(&output), 0, "clean merge: {output:?}");
    assert!(
        out(&output).is_empty(),
        "a clean merge is silent: {:?}",
        out(&output)
    );
    assert!(
        output.stderr.is_empty(),
        "a clean merge says nothing on stderr"
    );

    // Discards: keep B's unchanged node in the merge commit itself (amend preserves both parents).
    let discard_root = dir.path().join("discard");
    fs::create_dir_all(&discard_root).expect("discard repo dir");
    let discard = GitRepo::new(&discard_root, &git);
    let (base, a, b, id, base_bytes, _refined_bytes) = git_branches(&discard);
    discard.git(&["merge", "-q", "--no-edit", "refine"]);
    assert_eq!(
        discard.head_parents(),
        vec![b.clone(), a.clone()],
        "parent order"
    );
    discard.git(&["checkout", "-q", "untouched", "--", ".deccy/nodes"]);
    fs::write(node_path_at(&discard.root, &id), &base_bytes).expect("keep B's node");
    discard.git(&["add", ".deccy"]);
    discard.git(&["commit", "-q", "--amend", "--no-edit"]);
    assert_eq!(
        discard.head_parents(),
        vec![b, a],
        "amend preserved both parents"
    );
    assert_eq!(
        fs::read(node_path_at(&discard.root, &id)).expect("node at merge"),
        base_bytes
    );
    assert_eq!(
        discard.git(&[
            "merge-base",
            &discard.head_parents()[0],
            &discard.head_parents()[1]
        ]),
        base
    );

    let output = discard
        .deccy(&["validate", "--merge"])
        .output()
        .expect("validate");
    assert_eq!(code(&output), 1, "a discarded refinement: {output:?}");
    assert!(output.stderr.is_empty(), "a report is not a refusal");
    let text = out(&output);
    contains(&text, "discards");
    contains(&text, &format!(".deccy/nodes/{id}.json"));
    assert_summary(&text, 1);

    let json = discard
        .deccy(&["--json", "validate", "--merge"])
        .output()
        .expect("validate json");
    assert_failed_validate_json(&json, 1, &["discards", &id]);
}

#[cfg(unix)]
impl GitRepo {
    fn head_parents(&self) -> Vec<String> {
        let line = self.git(&["rev-list", "--parents", "-n1", "HEAD"]);
        line.split_whitespace()
            .skip(1)
            .map(str::to_string)
            .collect()
    }
}

// ------------------------------------------------ conflict refusals against real repositories

#[cfg(unix)]
fn retitle_node(root: &Path, id: &str, title: &str) {
    let path = node_path_at(root, id);
    let bytes = fs::read(&path).expect("node bytes");
    let mut value: Value = serde_json::from_slice(&bytes).expect("a record");
    value["title"] = json!(title);
    fs::write(
        path,
        serde_json::to_vec_pretty(&value).expect("encode record"),
    )
    .expect("write fixture record");
}

#[cfg(unix)]
fn assert_conflict_report(text: &str, path: &str) {
    contains(
        text,
        &format!("conflicted: node {path} is conflicted; resolve it first"),
    );
    assert_summary(text, 1);
    absent(text, "broken");
    absent(text, "json is not strict");
    absent(text, "parse");
}

#[cfg(unix)]
fn assert_conflicted_status(text: &str, path: &str) {
    assert_count(text, "conflicted", 1);
    assert_count(text, "broken", 0);
    contains(
        text,
        &format!("node {path} is conflicted; resolve it first"),
    );
    absent(text, "json is not strict");
    absent(text, "parse");
}

/// An owned decision and a connector pinned to it, committed on one base revision. Both branches
/// then retitle only the decision, so their merge has a genuine same-region conflict in that one
/// node file. The connector survives unchanged: a conflicted pin target is neither stale nor
/// dangling.
#[cfg(unix)]
fn conflict_base(repo: &JjRepo) -> (String, String, String, String) {
    repo.jj(&["git", "init"]);
    assert!(
        repo.deccy_ok(&["init"])
            .lines()
            .any(|line| line.trim() == "vcs jj"),
        "init sees jj"
    );
    let decision = repo
        .deccy_stdin(
            &[
                "new",
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                "Base decision",
                "--rationale",
                "-",
            ],
            b"base prose\n",
        )
        .trim_end()
        .to_string();
    assert_id(&decision);
    let _connector = repo
        .deccy_stdin(
            &[
                "new",
                "--kind",
                "connector",
                "--type",
                "ears",
                "--title",
                "Check",
                "--head",
                &decision,
                "--tail",
                &decision,
                "--rationale",
                "-",
            ],
            b"check prose\n",
        )
        .trim_end()
        .to_string();
    repo.jj(&["describe", "-m", "base revision"]);
    let base = repo.commit_id();

    repo.jj(&["new", &base, "-m", "A"]);
    retitle_node(&repo.root, &decision, "A refinement");
    repo.jj(&["describe", "-m", "A refines the decision"]);
    let a = repo.commit_id();

    repo.jj(&["new", &base, "-m", "B"]);
    retitle_node(&repo.root, &decision, "B refinement");
    repo.jj(&["describe", "-m", "B refines the decision"]);
    let b = repo.commit_id();

    repo.jj(&["new", &a, &b, "-m", "conflicted merge"]);
    let path = format!(".deccy/nodes/{decision}.json");
    let listed = repo.jj_read(&["resolve", "--list"]);
    contains(&listed, &path);
    let markers = fs::read(node_path_at(&repo.root, &decision)).expect("conflicted node bytes");
    assert!(
        markers.windows(7).any(|window| window == b"<<<<<<<"),
        "jj materialised a same-region conflict"
    );
    (decision, path, base, a)
}

#[cfg(unix)]
#[test]
fn jj_conflicted_record_is_refused_then_valid_after_jj_resolve() {
    let Some(jj) = find_tool("jj") else {
        eprintln!("skipping jj conflict fixture: jj is not on PATH");
        return;
    };
    let dir = TempDir::new().expect("TempDir");
    let repo = JjRepo::new(dir.path(), &jj);
    let (decision, path, _base, _a) = conflict_base(&repo);

    let output = repo.deccy(&["validate"]).output().expect("validate");
    assert_eq!(code(&output), 1, "a conflict fails validation: {output:?}");
    assert!(output.stderr.is_empty(), "a report is not a refusal");
    assert_conflict_report(&out(&output), &path);
    let json = repo
        .deccy(&["--json", "validate"])
        .output()
        .expect("validate json");
    let envelope = assert_failed_validate_json(&json, 1, &[&path, "conflicted"]);
    let report = envelope["report"]
        .as_array()
        .expect("report")
        .iter()
        .map(|line| line.as_str().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    absent(&report, "json is not strict");
    absent(&report, "parse");

    let status = repo.deccy_ok(&["status"]);
    assert_conflicted_status(&status, &path);
    assert_count(&status, "dangling", 0);
    assert_count(&status, "stale", 0);
    let status_json = repo
        .deccy(&["--json", "status"])
        .output()
        .expect("status json");
    let envelope = json_success(&status_json, "status");
    assert_eq!(envelope["conflicted"], json!(1), "{envelope}");
    assert_eq!(envelope["broken"], json!(0), "{envelope}");
    assert_eq!(envelope["dangling"], json!(0), "{envelope}");
    assert_eq!(envelope["stale"], json!(0), "{envelope}");

    let merge = repo
        .deccy(&["validate", "--merge"])
        .output()
        .expect("validate --merge");
    assert_human_refusal(&merge, &["conflicted", &path, "resolve it first"]);
    absent(&err(&merge), "json is not strict");
    absent(&err(&merge), "parse");

    // A real resolution by jj puts the record back in the store; deccy wrote nothing.
    repo.jj(&["resolve", "--tool=:ours", "--", &path]);
    let after = repo.deccy_ok(&["validate"]);
    assert_eq!(
        after, "valid 0 problems\n",
        "the record parses normally again"
    );
    let _ = decision;
}

/// The same shape on git: a three-stage unmerged index entry is a conflict even before the file
/// is parsed. Setup commands are the fixture's own; only `deccy` is under test.
#[cfg(unix)]
#[test]
fn git_unmerged_index_is_refused_then_valid_after_resolution() {
    let Some(git) = find_tool("git") else {
        eprintln!("skipping git conflict fixture: git is not on PATH");
        return;
    };
    let dir = TempDir::new().expect("TempDir");
    let repo = GitRepo::new(dir.path(), &git);
    repo.git(&["init", "-q"]);
    assert!(
        repo.deccy_ok(&["init"])
            .lines()
            .any(|line| line.trim() == "vcs git"),
        "init sees git"
    );
    let decision = repo
        .deccy_stdin(
            &[
                "new",
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                "Base decision",
                "--rationale",
                "-",
            ],
            b"base prose\n",
        )
        .trim_end()
        .to_string();
    assert_id(&decision);
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "base revision"]);
    let base = repo.head();

    repo.git(&["checkout", "-qb", "A"]);
    retitle_node(&repo.root, &decision, "A refinement");
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "A refines the decision"]);
    let a = repo.head();

    repo.git(&["checkout", "-qb", "B", &base]);
    retitle_node(&repo.root, &decision, "B refinement");
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "B refines the decision"]);

    let mut command = repo.command();
    let merge = command
        .args(["merge", "-q", "--no-edit", "A"])
        .output()
        .expect("merge A into B");
    assert!(
        !merge.status.success(),
        "a same-region merge really conflicts: {merge:?}"
    );
    let path = format!(".deccy/nodes/{decision}.json");
    assert!(
        !repo.git(&["ls-files", "-u"]).is_empty(),
        "git reports an unmerged index entry"
    );
    contains(&repo.git(&["ls-files", "-u"]), &path);
    let markers = fs::read(node_path_at(&repo.root, &decision)).expect("conflicted node bytes");
    assert!(
        markers.windows(7).any(|window| window == b"<<<<<<<"),
        "git materialised a same-region conflict"
    );

    let output = repo.deccy(&["validate"]).output().expect("validate");
    assert_eq!(code(&output), 1, "a conflict fails validation: {output:?}");
    assert!(output.stderr.is_empty(), "a report is not a refusal");
    assert_conflict_report(&out(&output), &path);
    let status = repo.deccy_ok(&["status"]);
    assert_conflicted_status(&status, &path);
    let merge_output = repo
        .deccy(&["validate", "--merge"])
        .output()
        .expect("validate --merge");
    assert_human_refusal(&merge_output, &["conflicted", &path, "resolve it first"]);
    absent(&err(&merge_output), "json is not strict");
    absent(&err(&merge_output), "parse");

    repo.git(&["checkout", "--ours", "--", &path]);
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "resolve conflict"]);
    assert!(repo.git(&["ls-files", "-u"]).is_empty(), "index resolved");
    assert_eq!(repo.deccy_ok(&["validate"]), "valid 0 problems\n");
    let _ = a;
}

// ---------------------------- history, review lines and a process-level read-only subprocess audit

#[cfg(unix)]
#[test]
fn jj_explain_credits_the_third_change_that_touched_the_file() {
    let Some(jj) = find_tool("jj") else {
        eprintln!("skipping jj explain fixture: jj is not on PATH");
        return;
    };
    let dir = TempDir::new().expect("TempDir");
    let repo = JjRepo::new(dir.path(), &jj);
    repo.jj(&["git", "init"]);
    repo.deccy_ok(&["init"]);
    fs::create_dir_all(repo.root.join("src")).expect("source dir");
    fs::write(repo.root.join("src/owned.rs"), b"first content\n").expect("claim");
    repo.deccy_stdin(
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Owner",
            "--claim",
            "src/owned.rs",
            "--rationale",
            "-",
        ],
        b"prose\n",
    );
    repo.jj(&["describe", "-m", "first touched the claim"]);
    let first = repo.change_id();

    repo.jj(&["new", "-m", "second, unrelated"]);
    fs::write(repo.root.join("unrelated.txt"), b"unrelated\n").expect("unrelated file");
    repo.jj(&["describe", "-m", "second, unrelated"]);
    let second = repo.change_id();

    repo.jj(&["new", "-m", "third, touches it"]);
    fs::write(repo.root.join("src/owned.rs"), b"third content\n").expect("touch the claim");
    repo.jj(&["describe", "-m", "third touched the claim"]);
    let third = repo.change_id();
    let third_commit = repo.commit_id();
    assert_ne!(first, second);
    assert_ne!(second, third);

    let text = repo.deccy_ok(&["explain", "src/owned.rs"]);
    contains(&text, &third);
    contains(&text, &third_commit);
    contains(&text, "third touched the claim");
    absent(&text, &first);
    absent(&text, &second);

    let json = repo
        .deccy(&["--json", "explain", "src/owned.rs"])
        .output()
        .expect("explain json");
    let envelope = json_success(&json, "explain");
    assert_eq!(envelope["change"], json!(third_commit), "{envelope}");
    assert_eq!(envelope["change_id"], json!(third), "{envelope}");
}

#[cfg(unix)]
#[test]
fn merge_authored_is_a_review_line_not_a_problem_on_jj_and_git() {
    let dir = TempDir::new().expect("TempDir");

    if let Some(jj) = find_tool("jj") {
        let root = dir.path().join("jj");
        fs::create_dir_all(&root).expect("jj repo dir");
        let repo = JjRepo::new(&root, &jj);
        let (_base, a, b, id, _base_bytes, _refined) = jj_branches(&repo);
        repo.jj(&["new", &b, &a, "-m", "hand merge"]);
        retitle_node(&repo.root, &id, "Hand resolution");
        repo.jj(&["describe", "-m", "hand resolution"]);
        assert_eq!(
            repo.node_bytes(&id),
            fs::read(node_path_at(&repo.root, &id)).expect("working record")
        );
        let output = repo
            .deccy(&["validate", "--merge"])
            .output()
            .expect("validate --merge");
        assert_eq!(code(&output), 0, "a review line is not a fault: {output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        contains(&out(&output), "merge-authored, review it");
        assert_summary(&out(&output), 0);
        let json = repo
            .deccy(&["--json", "validate", "--merge"])
            .output()
            .expect("validate --merge json");
        let envelope = json_success(&json, "validate");
        assert_eq!(envelope["problems"], json!(0), "{envelope}");
        let report = envelope["report"].as_array().expect("report");
        assert!(
            report
                .iter()
                .any(|line| line.as_str().unwrap_or_default().contains("merge-authored")),
            "{envelope}"
        );
    } else {
        eprintln!("skipping jj merge-authored fixture: jj is not on PATH");
    }

    if let Some(git) = find_tool("git") {
        let root = dir.path().join("git");
        fs::create_dir_all(&root).expect("git repo dir");
        let repo = GitRepo::new(&root, &git);
        let (_base, a, b, id, _base_bytes, _refined) = git_branches(&repo);
        repo.git(&["merge", "-q", "--no-edit", "refine"]);
        retitle_node(&repo.root, &id, "Hand resolution");
        repo.git(&["add", ".deccy"]);
        repo.git(&["commit", "-q", "--amend", "--no-edit"]);
        assert_eq!(repo.head_parents(), vec![b, a], "amend kept both parents");
        let output = repo
            .deccy(&["validate", "--merge"])
            .output()
            .expect("validate --merge");
        assert_eq!(code(&output), 0, "a review line is not a fault: {output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        contains(&out(&output), "merge-authored, review it");
        assert_summary(&out(&output), 0);
        let json = repo
            .deccy(&["--json", "validate", "--merge"])
            .output()
            .expect("validate --merge json");
        let envelope = json_success(&json, "validate");
        assert_eq!(envelope["problems"], json!(0), "{envelope}");
        let report = envelope["report"].as_array().expect("report");
        assert!(
            report
                .iter()
                .any(|line| line.as_str().unwrap_or_default().contains("merge-authored")),
            "{envelope}"
        );
    } else {
        eprintln!("skipping git merge-authored fixture: git is not on PATH");
    }
}

/// Put a logging shim first on PATH. Every VCS process these verbs spawn has to come through it,
/// so the observed argv — not just the source — is the evidence for the read-only audit.
#[cfg(unix)]
fn spy_path(dir: &Path, tool: &str) -> OsString {
    use std::os::unix::fs::PermissionsExt;

    let bin = dir.join("spy-bin");
    fs::create_dir_all(&bin).expect("spy bin");
    let script = bin.join(tool);
    fs::write(
        &script,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$DECCY_SPY_LOG\"\nexec \"$DECCY_SPY_REAL\" \"$@\"\n",
    )
    .expect("write spy script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod spy");
    let mut path = OsString::from(bin.as_os_str());
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    path
}

#[cfg(unix)]
fn spy_calls(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .expect("spy log")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(unix)]
#[test]
fn every_jj_process_from_the_three_verbs_is_read_only_and_ignores_the_working_copy() {
    let Some(jj) = find_tool("jj") else {
        eprintln!("skipping jj subprocess audit: jj is not on PATH");
        return;
    };
    let dir = TempDir::new().expect("TempDir");
    let repo = JjRepo::new(dir.path(), &jj);
    let (_base, a, b, _id, _base_bytes, _refined) = jj_branches(&repo);
    repo.jj(&["new", &b, &a, "-m", "clean merge"]);

    let log = repo.root.join("jj-spy.log");
    let path = spy_path(&repo.root, "jj");
    let cases: &[&[&str]] = &[
        &["status"],
        &["validate"],
        &["validate", "--merge"],
        &["explain", "src/owned.rs"],
    ];
    for args in cases {
        let output = repo
            .deccy(args)
            .env("PATH", &path)
            .env("DECCY_SPY_LOG", &log)
            .env("DECCY_SPY_REAL", &jj)
            .output()
            .expect("spied deccy");
        assert_eq!(code(&output), 0, "deccy {args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "deccy {args:?}: {output:?}");
    }

    let calls = spy_calls(&log);
    assert!(!calls.is_empty(), "the verbs really asked the oracle");
    assert!(
        calls.iter().any(|call| call.starts_with("log ")),
        "current revision, parents, base and file history: {calls:?}"
    );
    assert!(
        calls.iter().any(|call| call.starts_with("resolve --list")),
        "conflicts question: {calls:?}"
    );
    assert!(
        calls.iter().any(|call| call.starts_with("file list ")),
        "node files at a revision: {calls:?}"
    );
    assert!(
        calls.iter().any(|call| call.starts_with("file show ")),
        "one node at a revision: {calls:?}"
    );
    for call in &calls {
        let words: Vec<&str> = call.split_whitespace().collect();
        assert!(
            words.contains(&"--ignore-working-copy"),
            "every jj call carries the read-only flag: {call}"
        );
        assert!(
            matches!(words.first().copied(), Some("log" | "resolve" | "file")),
            "only read-only jj subcommands: {call}"
        );
        if words.first() == Some(&"resolve") {
            assert_eq!(words.get(1), Some(&"--list"), "never resolve: {call}");
        }
    }
}

#[cfg(unix)]
#[test]
fn every_git_process_from_the_three_verbs_is_read_only_plumbing() {
    let Some(git) = find_tool("git") else {
        eprintln!("skipping git subprocess audit: git is not on PATH");
        return;
    };
    let dir = TempDir::new().expect("TempDir");
    let repo = GitRepo::new(dir.path(), &git);
    let (_base, _a, _b, _id, _base_bytes, _refined) = git_branches(&repo);
    repo.git(&["merge", "-q", "--no-edit", "refine"]);

    let log = repo.root.join("git-spy.log");
    let path = spy_path(&repo.root, "git");
    let cases: &[&[&str]] = &[
        &["status"],
        &["validate"],
        &["validate", "--merge"],
        &["explain", "src/owned.rs"],
    ];
    for args in cases {
        let output = repo
            .deccy(args)
            .env("PATH", &path)
            .env("DECCY_SPY_LOG", &log)
            .env("DECCY_SPY_REAL", &git)
            .output()
            .expect("spied deccy");
        assert_eq!(code(&output), 0, "deccy {args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "deccy {args:?}: {output:?}");
    }

    let calls = spy_calls(&log);
    for expected in [
        "rev-parse ",
        "ls-files -u",
        "rev-list --parents",
        "merge-base ",
        "ls-tree -r",
        "show ",
        "log -1 ",
    ] {
        assert!(
            calls.iter().any(|call| call.starts_with(expected)),
            "{expected:?} missing from observed git calls: {calls:?}"
        );
    }
    for call in &calls {
        let words: Vec<&str> = call.split_whitespace().collect();
        assert!(
            matches!(
                words.first().copied(),
                Some(
                    "rev-parse"
                        | "ls-files"
                        | "rev-list"
                        | "merge-base"
                        | "ls-tree"
                        | "show"
                        | "log"
                )
            ),
            "only read-only git plumbing: {call}"
        );
    }
}
