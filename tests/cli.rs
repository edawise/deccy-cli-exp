//! Milestone 9 contract: `tests/cli.rs`, the end-to-end journeys of PLAN.md §8.
//!
//! One test per scenario, each in its own `TempDir`. Every command goes through the built
//! `deccy` binary (`Command::cargo_bin`), and files are read from disk wherever a journey needs
//! to pin bytes: a pin before and after a refused `link`, a record restored into a collision,
//! a created empty file, or a conflict's marker-filled record. The per-verb gates already own the
//! unit-level flag, envelope and refusal cases; this file only walks several verbs in one store.
//!
//! The first eight journeys need no VCS and insist on `.jj/` and `.git/` being absent. The merge
//! and conflict journeys build their own git repository with an isolated config and author
//! identity, and skip only when the `git` binary is genuinely missing from `PATH`. Nothing here
//! touches this repository's `.git`, `.jj` or `.deccy`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Output};

use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;

const EMPTY_BLOB_HASH: &str = "b6aa9f3c176c3240c3f6eba3f3880e00d157e0d0c4388b7685e06faaccbfa630";
const UNKNOWN: &str = "kkkkkkkkxxxxxxxxxxxxxxxxxxxxxxxx";
const BROKEN: &str = "kkkkkkkkyyyyyyyyyyyyyyyyyyyyyyyy";

// ---------------------------------------------------------------- process boundary

fn deccy(dir: &TempDir) -> Command {
    let mut command = Command::cargo_bin("deccy").expect("binary built by cargo");
    command.current_dir(dir.path());
    command.env_remove("DECCY_ID_SEED");
    command.env_remove("EDITOR");
    command.env_remove("VISUAL");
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

fn run_env(dir: &TempDir, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = deccy(dir);
    command.args(args);
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().expect("run deccy with overrides")
}

fn run_stdin_env(dir: &TempDir, args: &[&str], stdin: &[u8], env: &[(&str, &str)]) -> Output {
    let mut command = deccy(dir);
    command.args(args).write_stdin(stdin.to_vec());
    for (key, value) in env {
        command.env(key, value);
    }
    command
        .output()
        .expect("run deccy with stdin and overrides")
}

fn code(output: &Output) -> i32 {
    output
        .status
        .code()
        .unwrap_or_else(|| panic!("process terminated by a signal: {output:?}"))
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

fn ok(output: &Output) -> String {
    assert_eq!(code(output), 0, "a success exits 0: {output:?}");
    assert!(output.stderr.is_empty(), "a success is silent: {output:?}");
    stdout_text(output)
}

fn one_line(output: &Output) -> String {
    let text = ok(output);
    assert!(
        text.ends_with('\n'),
        "a fact is newline-terminated: {text:?}"
    );
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1, "expected one fact: {text:?}");
    lines[0].to_string()
}

/// A human refusal: exit 1, nothing on stdout, `deccy: …` on stderr with indented evidence.
fn refusal(output: &Output, needles: &[&str]) -> String {
    assert_eq!(code(output), 1, "a refusal exits 1: {output:?}");
    assert!(
        output.stdout.is_empty(),
        "no stdout on a refusal: {output:?}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.starts_with("deccy: "),
        "a refusal starts with `deccy: `: {stderr:?}"
    );
    assert!(
        stderr.lines().skip(1).all(|line| line.starts_with("  ")),
        "evidence is indented: {stderr:?}"
    );
    assert!(!stderr.contains("panicked"), "no panic: {stderr:?}");
    let lower = stderr.to_lowercase();
    for needle in needles {
        assert!(
            lower.contains(&needle.to_lowercase()),
            "{needle:?} missing from {stderr:?}"
        );
    }
    stderr
}

/// Exactly one newline-terminated JSON object on stdout.
fn one_json(output: &Output) -> Value {
    let bytes = &output.stdout;
    assert_eq!(bytes.last(), Some(&b'\n'), "envelope is newline-terminated");
    assert_eq!(
        bytes.iter().filter(|&&byte| byte == b'\n').count(),
        1,
        "one JSON object on stdout: {:?}",
        String::from_utf8_lossy(bytes)
    );
    serde_json::from_slice(bytes).expect("stdout is one JSON object")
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

/// A whole count fact (`<key> <n>`), with no decoration.
fn count(text: &str, key: &str, n: usize) {
    let expected = format!("{key} {n}");
    assert!(
        text.lines().any(|line| line.trim() == expected),
        "{expected:?} missing from report:\n{text}"
    );
}

fn summary(text: &str, problems: usize) {
    let expected = format!(
        "{} {problems} problems",
        if problems == 0 { "valid" } else { "invalid" }
    );
    assert!(
        text.lines().any(|line| line.trim() == expected),
        "{expected:?} missing from report:\n{text}"
    );
}

// ---------------------------------------------------------------- files on disk

fn node_path(dir: &TempDir, id: &str) -> PathBuf {
    dir.path()
        .join(".deccy")
        .join("nodes")
        .join(format!("{id}.json"))
}

fn record_bytes(dir: &TempDir, id: &str) -> Vec<u8> {
    fs::read(node_path(dir, id)).expect("read node record")
}

fn record(dir: &TempDir, id: &str) -> Value {
    serde_json::from_slice(&record_bytes(dir, id)).expect("a record is strict JSON")
}

fn write_file(dir: &TempDir, relative: &str, bytes: &[u8]) {
    let path = dir.path().join(relative);
    fs::create_dir_all(path.parent().expect("a parent")).expect("create parents");
    fs::write(path, bytes).expect("write file");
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

fn snapshot_at(base: &Path, relative: &str, out: &mut Vec<(String, Vec<u8>)>) {
    let directory = if relative.is_empty() {
        base.to_path_buf()
    } else {
        base.join(relative)
    };
    for entry in fs::read_dir(&directory).expect("read_dir") {
        let entry = entry.expect("entry");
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
fn snapshot(dir: &TempDir) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    snapshot_at(dir.path(), "", &mut out);
    out.sort_by(|left, right| left.0.cmp(&right.0));
    out
}

/// `BLAKE3("deccy-blob\n" || bytes)` from §4, independent of any deccy library function.
fn blob_hash(bytes: &[u8]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"deccy-blob\n");
    hasher.update(bytes);
    hasher.finalize().to_hex().to_string()
}

fn assert_id(id: &str) {
    assert_eq!(id.len(), 32, "an id is 32 characters: {id:?}");
    assert!(
        id.bytes().all(|byte| (b'k'..=b'z').contains(&byte)),
        "an id is reverse hex k..z: {id:?}"
    );
}

fn must_init(dir: &TempDir) {
    let text = ok(&run(dir, &["init"]));
    assert!(
        text.lines().any(|line| line.trim() == "vcs none"),
        "a bare TempDir has no VCS: {text:?}"
    );
}

fn must_new(dir: &TempDir, args: &[&str]) -> String {
    let id = one_line(&run(dir, args));
    assert_id(&id);
    assert!(node_path(dir, &id).is_file(), "the id names a record");
    id
}

fn must_new_stdin(dir: &TempDir, args: &[&str], stdin: &[u8]) -> String {
    let id = one_line(&run_stdin(dir, args, stdin));
    assert_id(&id);
    assert!(node_path(dir, &id).is_file(), "the id names a record");
    id
}

fn decision(dir: &TempDir, title: &str) -> String {
    must_new(
        dir,
        &[
            "new", "--kind", "decision", "--type", "text", "--title", title,
        ],
    )
}

fn connector(dir: &TempDir, title: &str, tail: &str, head: &str) -> String {
    must_new(
        dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            title,
            "--tail",
            tail,
            "--head",
            head,
        ],
    )
}

/// The `digest8` `list` publishes for one node: a user-visible version of the target's digest.
fn digest8(dir: &TempDir, id: &str) -> String {
    let envelope = one_json(&run(dir, &["--json", "list"]));
    envelope["nodes"]
        .as_array()
        .expect("nodes is an array")
        .iter()
        .find(|node| node["id"].as_str() == Some(id))
        .expect("the node is listed")["digest8"]
        .as_str()
        .expect("digest8 is a string")
        .to_string()
}

// ================================================================ 1. author and drift

#[test]
fn author_and_drift_repin_a_stale_connector() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    let tail = must_new_stdin(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Tail target",
            "--rationale",
            "-",
        ],
        b"the prose that was checked\n",
    );
    let head = decision(&dir, "Head target");
    let check = connector(&dir, "Check both", &tail, &head);

    let fresh = ok(&run(&dir, &["status"]));
    count(&fresh, "stale", 0);
    count(&fresh, "nodes", 3);
    summary(&ok(&run(&dir, &["validate"])), 0);

    let old = record(&dir, &check)["tail"][0]["at"]
        .as_str()
        .expect("a concrete tail pin")
        .to_string();
    let old8 = &old[..8];

    // A user refines the tail's prose with the verb, not by rewriting the store's files.
    write_file(&dir, "refined.txt", b"the prose after review\n");
    ok(&run(&dir, &["rationale", &tail, "--file", "refined.txt"]));
    let new8 = digest8(&dir, &tail);
    assert_ne!(old8, new8, "editing prose moves the target's digest");

    let stale = ok(&run(&dir, &["status"]));
    count(&stale, "stale", 1);
    contains(&stale, &check);
    contains(&stale, &tail);
    contains(&stale, &format!("expects {old8}"));
    contains(&stale, &format!("has {new8}"));

    // Staleness is a work item, not a structural problem.
    summary(&ok(&run(&dir, &["validate"])), 0);

    ok(&run(&dir, &["link", &check, "--repin"]));
    let fresh_again = ok(&run(&dir, &["status"]));
    count(&fresh_again, "stale", 0);
    assert!(
        record(&dir, &check)["tail"][0]["at"]
            .as_str()
            .expect("a re-pinned digest")
            .starts_with(new8.as_str()),
        "the pin now names the target's current digest"
    );
    summary(&ok(&run(&dir, &["validate"])), 0);
}

// ================================================================ 2. claim drift

#[test]
fn claim_drift_is_reported_then_refreshed() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let original = b"the artifact as recorded\n";
    write_file(&dir, "src/owned.rs", original);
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
    count(&ok(&run(&dir, &["status"])), "drift", 0);

    let expected = record(&dir, &owner)["claims"]["src/owned.rs"]
        .as_str()
        .expect("recorded hash")
        .to_string();
    assert_eq!(expected, blob_hash(original));

    let edited = b"edited by somebody else\n";
    fs::write(dir.path().join("src/owned.rs"), edited).expect("drift the claim");
    let has = blob_hash(edited);
    let (old8, new8) = (&expected[..8], &has[..8]);

    let report = ok(&run(&dir, &["status"]));
    count(&report, "drift", 1);
    contains(&report, "src/owned.rs");
    contains(&report, &format!("expected {old8}"));
    contains(&report, &format!("has {new8}"));

    // `validate` is the well-formedness question: drift does not fail it.
    summary(&ok(&run(&dir, &["validate"])), 0);

    ok(&run(&dir, &["claim", &owner, "--refresh"]));
    count(&ok(&run(&dir, &["status"])), "drift", 0);
    assert_eq!(
        record(&dir, &owner)["claims"]["src/owned.rs"]
            .as_str()
            .expect("refreshed hash"),
        has,
        "refresh re-snapshots the bytes actually on disk"
    );
}

// ================================================================ 3. collision

#[test]
fn two_claims_on_one_path_fail_validate_without_disturbing_anything_else() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    write_file(&dir, "src/shared.rs", b"shared\n");

    let first = must_new(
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
            "src/shared.rs",
        ],
    );
    let first_bytes = record_bytes(&dir, &first);

    // `claim` rightly refuses a takeover, so build the post-merge shape the way a VCS merge
    // would: release the path, author a second owner with the verb, then restore the first
    // record beside it. Both records were written by `deccy`; only their co-location is a fixture.
    ok(&run(&dir, &["claim", &first, "--release", "src/shared.rs"]));
    let second = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Second owner",
            "--claim",
            "src/shared.rs",
        ],
    );
    let second_bytes = record_bytes(&dir, &second);
    fs::write(node_path(&dir, &first), &first_bytes).expect("restore the first owner's record");

    let before = snapshot(&dir);
    let output = run(&dir, &["validate"]);
    assert_eq!(code(&output), 1, "a collision fails validate: {output:?}");
    assert!(output.stderr.is_empty(), "a report is not a refusal");
    let text = stdout_text(&output);
    contains(&text, "collision");
    contains(&text, "src/shared.rs");
    contains(&text, &first);
    contains(&text, &second);
    summary(&text, 1);
    assert_eq!(snapshot(&dir), before, "validate only reads the store");

    let status = ok(&run(&dir, &["status"]));
    count(&status, "collisions", 1);
    count(&status, "nodes", 2);
    count(&status, "broken", 0);
    count(&status, "drift", 0);
    assert_eq!(
        record_bytes(&dir, &first),
        first_bytes,
        "first record intact"
    );
    assert_eq!(
        record_bytes(&dir, &second),
        second_bytes,
        "second record intact"
    );
    assert_eq!(
        fs::read(dir.path().join("src/shared.rs")).expect("claimed file"),
        b"shared\n",
        "the artifact itself is untouched"
    );
}

// ================================================================ 4. cycle

#[test]
fn a_cycling_link_is_refused_before_any_byte_is_written() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let leaf = decision(&dir, "Leaf");
    let back = connector(&dir, "Back", &leaf, &leaf);
    let front = connector(&dir, "Front", &back, &leaf);
    let back_path = node_path(&dir, &back);
    let back_bytes = fs::read(&back_path).expect("the connector's record");
    let before = snapshot(&dir);

    // front already reaches back; making back's head reach front closes the loop.
    let output = run(&dir, &["link", &back, "--head", &front]);
    let stderr = refusal(&output, &["cycle", &back]);
    contains(&stderr, &front);
    assert_eq!(
        fs::read(&back_path).expect("record after refusal"),
        back_bytes,
        "the connector is byte-identical"
    );
    assert_eq!(
        snapshot(&dir),
        before,
        "nothing anywhere in the store moved"
    );
    summary(&ok(&run(&dir, &["validate"])), 0);
}

// ================================================================ 5. bad docs

#[test]
fn one_unparseable_record_does_not_hide_the_other_problems() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    write_file(&dir, "gone.rs", b"was here\n");
    let owner = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Owner of a vanished file",
            "--claim",
            "gone.rs",
        ],
    );
    fs::remove_file(dir.path().join("gone.rs")).expect("remove the claimed file");

    let good = decision(&dir, "Good target");
    let check = connector(&dir, "Check", &good, &good);
    let mut altered = record(&dir, &check);
    altered["head"] = json!([{ "id": UNKNOWN, "at": "a".repeat(64) }]);
    fs::write(
        node_path(&dir, &check),
        serde_json::to_vec_pretty(&altered).unwrap(),
    )
    .expect("hand-write a dangling end");

    fs::write(node_path(&dir, BROKEN), b"{ this record never parses\n")
        .expect("write an unparseable record");

    let output = run(&dir, &["validate"]);
    assert_eq!(
        code(&output),
        1,
        "structural problems fail validate: {output:?}"
    );
    assert!(output.stderr.is_empty(), "a report is not a refusal");
    let text = stdout_text(&output);
    summary(&text, 3);
    contains(&text, "broken");
    contains(&text, BROKEN);
    contains(&text, "dangling");
    contains(&text, UNKNOWN);
    contains(&text, "missing_claim");
    contains(&text, "gone.rs");
    contains(&text, &owner);

    let status = ok(&run(&dir, &["status"]));
    count(&status, "broken", 1);
    count(&status, "dangling", 1);
    count(&status, "missing-claims", 1);
    count(&status, "nodes", 3);
    assert!(
        !status
            .lines()
            .any(|line| line.trim_start().starts_with("orphan ") && line.contains(BROKEN)),
        "the broken file is counted as broken, not as a readable orphan"
    );
}

// ================================================================ 6. determinism

/// One full authoring session under a seed; two fresh stores must publish identical bytes.
#[cfg(test)]
fn seeded_session(dir: &TempDir, seed: &str) -> (Vec<String>, String, String) {
    must_init(dir);
    let env = [("DECCY_ID_SEED", seed)];
    write_file(dir, "note.md", b"deterministic prose\n");

    let first = one_line(&run_stdin_env(
        dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Seeded one",
            "--rationale",
            "-",
        ],
        b"seeded prose\n",
        &env,
    ));
    let second = one_line(&run_env(
        dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Seeded two",
        ],
        &env,
    ));
    let check = one_line(&run_env(
        dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Seeded check",
            "--tail",
            &first,
            "--head",
            &second,
        ],
        &env,
    ));

    ok(&run_env(
        dir,
        &["describe", &first, "--title", "Seeded refinement"],
        &env,
    ));
    ok(&run_env(
        dir,
        &["rationale", &second, "--file", "note.md"],
        &env,
    ));
    ok(&run_env(dir, &["link", &check, "--repin"], &env));

    let list = ok(&run(dir, &["list"]));
    let status = ok(&run(dir, &["status"]));
    (vec![first, second, check], list, status)
}

#[test]
fn a_seed_reproduces_a_whole_authoring_session_in_the_same_order() {
    let first_dir = TempDir::new().expect("first TempDir");
    let second_dir = TempDir::new().expect("second TempDir");
    let seed = "m9-journey-determinism";

    let (first_ids, first_list, first_status) = seeded_session(&first_dir, seed);
    let (second_ids, second_list, second_status) = seeded_session(&second_dir, seed);

    assert_eq!(first_ids, second_ids, "ids come out in the same order");
    assert_eq!(first_list, second_list, "list, digests and titles agree");
    assert_eq!(first_status, second_status, "both reports agree");
    assert_eq!(first_ids.len(), 3);
    assert_ne!(first_ids[0], first_ids[1]);
    for id in &first_ids {
        assert_id(id);
        assert!(
            node_path(&second_dir, id).is_file(),
            "the second store holds the same record"
        );
    }
}

// ================================================================ 7. skeleton and orphan

#[test]
fn a_skeleton_is_valid_then_rationale_and_a_pointer_clear_both_counts() {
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
            "Unfinished skeleton",
        ],
    );
    assert_eq!(
        entries(&dir.path().join(".deccy/nodes")),
        vec![format!("{id}.json")],
        "new writes exactly one file for a skeleton"
    );
    assert!(
        entries(&dir.path().join(".deccy/rationale")).is_empty(),
        "no rationale file exists yet"
    );
    assert_eq!(record(&dir, &id)["rationale"], Value::Null);
    summary(&ok(&run(&dir, &["validate"])), 0);

    let before = ok(&run(&dir, &["status"]));
    count(&before, "nodes", 1);
    count(&before, "no-rationale", 1);
    count(&before, "orphans", 1);
    contains(&before, &format!("orphan {id}"));
    contains(&before, &format!("no-rationale {id}"));

    write_file(&dir, "note.md", b"why this decision exists\n");
    ok(&run(&dir, &["rationale", &id, "--file", "note.md"]));
    let pointer = format!("rationale/{id}.md");
    assert_eq!(record(&dir, &id)["rationale"], json!(pointer));
    assert_eq!(
        fs::read(dir.path().join(".deccy").join(&pointer)).expect("new prose"),
        b"why this decision exists\n",
        "the pointer names a real file with the source bytes"
    );

    // §5 defines an orphan by connection, not by ownership: a decision is connected when a
    // connector end names it, and claims are what it touches rather than what it is wired to.
    // Writing prose cannot by itself make it non-orphan; a connector end is the CLI's way to
    // point at it. The connector's own ends connect it, so it is not itself orphaned.
    write_file(&dir, "probe.rs", b"claimed by the connector\n");
    let check = must_new_stdin(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Uses the skeleton",
            "--tail",
            &id,
            "--head",
            &id,
            "--claim",
            "probe.rs",
            "--rationale",
            "-",
        ],
        b"why the connector is needed\n",
    );
    let after = ok(&run(&dir, &["status"]));
    count(&after, "nodes", 2);
    count(&after, "no-rationale", 0);
    count(&after, "orphans", 0);
    assert_eq!(
        record(&dir, &check)["tail"][0]["id"]
            .as_str()
            .expect("the connector's tail pin"),
        id,
        "something now points at the formerly orphaned node"
    );
    summary(&ok(&run(&dir, &["validate"])), 0);
}

#[test]
fn a_connector_skeleton_is_an_orphan_until_link_fills_both_ends() {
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
            "The premise",
        ],
    );
    let head = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "The conclusion",
        ],
    );
    let check = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Not wired yet",
        ],
    );
    assert_eq!(record(&dir, &check)["head"], json!([]));
    assert_eq!(record(&dir, &check)["tail"], json!([]));
    // A connector with no ends is a skeleton, not a malformed record.
    summary(&ok(&run(&dir, &["validate"])), 0);
    let before = ok(&run(&dir, &["status"]));
    count(&before, "orphans", 3);
    contains(&before, &format!("orphan {check}"));

    // One end is enough to connect the connector, and it names the node at that end; the other
    // decision is still a stray.
    ok(&run(&dir, &["link", &check, "--tail", &tail]));
    let half = ok(&run(&dir, &["status"]));
    count(&half, "orphans", 1);
    absent(&half, &format!("orphan {check}"));
    contains(&half, &format!("orphan {head}"));

    ok(&run(&dir, &["link", &check, "--head", &head]));
    let after = ok(&run(&dir, &["status"]));
    count(&after, "orphans", 0);
    assert_eq!(
        record(&dir, &check)["head"][0]["id"]
            .as_str()
            .expect("head pin"),
        head
    );
    assert_eq!(
        record(&dir, &check)["tail"][0]["id"]
            .as_str()
            .expect("tail pin"),
        tail
    );
    summary(&ok(&run(&dir, &["validate"])), 0);
}

#[test]
fn a_root_connector_named_by_nothing_is_connected_by_its_own_ends() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    let goal = must_new(
        &dir,
        &[
            "new", "--kind", "decision", "--type", "text", "--title", "Goal",
        ],
    );
    let premise = must_new(
        &dir,
        &[
            "new", "--kind", "decision", "--type", "text", "--title", "Premise",
        ],
    );
    let root = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "review-criteria",
            "--title",
            "The top of the graph",
            "--tail",
            &premise,
            "--head",
            &goal,
        ],
    );

    let text = ok(&run(&dir, &["status"]));
    count(&text, "orphans", 0);
    absent(&text, &format!("orphan {root}"));
    summary(&ok(&run(&dir, &["validate"])), 0);
}

// ================================================================ 8. --create

#[test]
fn claim_create_makes_an_empty_file_that_drifts_until_refresh() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let id = decision(&dir, "Pending check");
    let path = "src/pending.rs";
    fs::create_dir(dir.path().join("src")).expect("--create needs the parent directory");

    ok(&run(&dir, &["claim", &id, path, "--create"]));
    let created = dir.path().join(path);
    assert!(created.is_file(), "--create made the file");
    assert_eq!(fs::read(&created).expect("created file"), Vec::<u8>::new());
    assert_eq!(blob_hash(b""), EMPTY_BLOB_HASH);
    assert_eq!(
        record(&dir, &id)["claims"][path]
            .as_str()
            .expect("recorded hash"),
        EMPTY_BLOB_HASH,
        "the hash describes the bytes that are really there"
    );
    count(&ok(&run(&dir, &["status"])), "drift", 0);

    let written = b"the check is implemented now\n";
    fs::write(&created, written).expect("write into the created file");
    let expected = EMPTY_BLOB_HASH;
    let has = blob_hash(written);
    let report = ok(&run(&dir, &["status"]));
    count(&report, "drift", 1);
    contains(&report, path);
    contains(&report, &format!("expected {}", &expected[..8]));
    contains(&report, &format!("has {}", &has[..8]));

    ok(&run(&dir, &["claim", &id, "--refresh"]));
    assert_eq!(
        record(&dir, &id)["claims"][path]
            .as_str()
            .expect("refreshed hash"),
        has
    );
    count(&ok(&run(&dir, &["status"])), "drift", 0);

    // The very same path, now absent again, is refused by name without --create.
    ok(&run(&dir, &["claim", &id, "--release", path]));
    fs::remove_file(&created).expect("remove the created file");
    let output = run(&dir, &["claim", &id, path]);
    refusal(&output, &[path]);
    assert!(!created.exists(), "a refused claim invents nothing");
    assert_eq!(record(&dir, &id)["claims"], json!({}));
    count(&ok(&run(&dir, &["status"])), "drift", 0);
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
        fs::create_dir_all(&home).expect("isolated git home");
        let config = root.join("gitconfig");
        fs::write(&config, "").expect("isolated global git config");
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

    /// A fixture command that must succeed; the fixture, never `deccy`, writes history.
    fn git(&self, args: &[&str]) -> String {
        let output = self.git_output(args);
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_string()
    }

    fn git_output(&self, args: &[&str]) -> Output {
        self.command().args(args).output().expect("run git fixture")
    }

    fn deccy(&self, args: &[&str]) -> Command {
        let mut command = Command::cargo_bin("deccy").expect("binary built by cargo");
        command
            .current_dir(&self.root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &self.config)
            .env("HOME", &self.home)
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
            .env_remove("DECCY_ID_SEED")
            .args(args);
        command
    }

    fn deccy_ok(&self, args: &[&str]) -> String {
        ok(&self.deccy(args).output().expect("run deccy in git repo"))
    }

    fn deccy_stdin(&self, args: &[&str], stdin: &[u8]) -> String {
        let output = self
            .deccy(args)
            .write_stdin(stdin.to_vec())
            .output()
            .expect("run deccy in git repo");
        ok(&output)
    }

    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }
}

// ================================================================ 9. merge, real VCS

#[cfg(unix)]
#[test]
fn a_real_git_merge_journey_from_clean_to_discarded_to_hand_resolved() {
    let Some(git) = find_tool("git") else {
        eprintln!("skipping git merge journey: git is not on PATH");
        return;
    };
    let dir = TempDir::new().expect("TempDir");
    let repo = GitRepo::new(dir.path(), &git);
    repo.git(&["init", "-q"]);
    let init = repo.deccy_ok(&["init"]);
    assert!(
        init.lines().any(|line| line.trim() == "vcs git"),
        "init sees the real git repo: {init:?}"
    );

    fs::create_dir_all(repo.root.join("src")).expect("source dir");
    fs::write(repo.root.join("src/owned.rs"), b"base claim\n").expect("claimed file");
    let id = repo
        .deccy_stdin(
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
        )
        .trim_end()
        .to_string();
    assert_id(&id);
    let node = repo
        .root
        .join(".deccy")
        .join("nodes")
        .join(format!("{id}.json"));
    repo.git(&["add", ".deccy", "src"]);
    repo.git(&["commit", "-qm", "base revision"]);
    let base = repo.head();
    let base_bytes = fs::read(&node).expect("base node bytes");

    // Branch A refines the node; branch B leaves it alone. The merge follows A.
    repo.git(&["checkout", "-qb", "a-refines"]);
    repo.deccy_ok(&["describe", &id, "--title", "Refined by A"]);
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "A refines the title"]);
    let a_bytes = fs::read(&node).expect("A's node bytes");
    assert_ne!(a_bytes, base_bytes, "A really changed the record");
    assert_eq!(
        serde_json::from_slice::<Value>(&a_bytes).unwrap()["title"],
        "Refined by A"
    );

    repo.git(&["checkout", "-qb", "b-untouched", &base]);
    fs::write(repo.root.join("src/unrelated.rs"), b"unrelated\n").expect("unrelated file");
    repo.git(&["add", "src/unrelated.rs"]);
    repo.git(&["commit", "-qm", "B leaves the node alone"]);
    let b = repo.head();
    repo.git(&["checkout", "-q", &b]);
    repo.git(&["merge", "-q", "--no-edit", "a-refines"]);
    assert_eq!(fs::read(&node).expect("node after clean merge"), a_bytes);
    assert_eq!(
        repo.git(&["rev-list", "--parents", "-n1", "HEAD"])
            .split_whitespace()
            .count()
            - 1,
        2
    );
    let clean = repo
        .deccy(&["validate", "--merge"])
        .output()
        .expect("validate");
    assert_eq!(code(&clean), 0, "a clean merge: {clean:?}");
    assert!(
        clean.stdout.is_empty(),
        "a clean merge is silent: {clean:?}"
    );
    assert!(clean.stderr.is_empty(), "no refusal on stderr");
    let clean_merge = repo.head();

    // A second merge: A keeps its file, B refines the *other* field. Keeping A's file loses
    // B's refinement, which the oracle reports as discarding p₂ (B is the second parent).
    repo.git(&["checkout", "-qb", "a-keeps", &clean_merge]);
    let a_keeps = repo.head();
    repo.git(&["checkout", "-qb", "b-refines", &clean_merge]);
    repo.deccy_ok(&["describe", &id, "--type", "review-criteria"]);
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "B refines the type"]);
    let b_refines = repo.head();
    let b_bytes = fs::read(&node).expect("B's node bytes");
    assert_eq!(
        serde_json::from_slice::<Value>(&b_bytes).unwrap()["type"],
        "review-criteria"
    );

    repo.git(&["checkout", "-q", &a_keeps]);
    assert_eq!(fs::read(&node).expect("A's side of the merge"), a_bytes);
    repo.git(&["merge", "--no-commit", "--no-ff", &b_refines]);
    fs::write(&node, &a_bytes).expect("keep A's file in the merge commit");
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "merge keeps A's file"]);
    let parents: Vec<String> = repo
        .git(&["rev-list", "--parents", "-n1", "HEAD"])
        .split_whitespace()
        .skip(1)
        .map(str::to_string)
        .collect();
    assert_eq!(parents, vec![a_keeps.clone(), b_refines.clone()]);
    assert_eq!(fs::read(&node).expect("kept node"), a_bytes);
    assert_eq!(
        serde_json::from_slice::<Value>(&a_bytes).unwrap()["type"],
        "text",
        "B's type refinement is gone"
    );

    let discarded = repo
        .deccy(&["validate", "--merge"])
        .output()
        .expect("validate");
    assert_eq!(code(&discarded), 1, "a discarded refinement: {discarded:?}");
    assert!(discarded.stderr.is_empty(), "a report is not a refusal");
    let text = stdout_text(&discarded);
    contains(&text, "discards");
    contains(&text, "p₂");
    contains(&text, &format!(".deccy/nodes/{id}.json"));
    summary(&text, 1);

    // Resolve properly by hand: keep A's title and B's type in one record. The merge then
    // authored a node unlike either parent, which is a review warning, not a failed validate.
    let mut resolved: Value = serde_json::from_slice(&a_bytes).expect("A's record");
    resolved["type"] = json!("review-criteria");
    fs::write(
        &node,
        serde_json::to_vec_pretty(&resolved).expect("encode resolution"),
    )
    .expect("write the hand resolution");
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-q", "--amend", "--no-edit"]);
    let parents_after: Vec<String> = repo
        .git(&["rev-list", "--parents", "-n1", "HEAD"])
        .split_whitespace()
        .skip(1)
        .map(str::to_string)
        .collect();
    assert_eq!(
        parents_after, parents,
        "the hand resolution is still a merge"
    );

    let warned = repo
        .deccy(&["validate", "--merge"])
        .output()
        .expect("validate");
    assert_eq!(
        code(&warned),
        0,
        "a warning does not fail validate: {warned:?}"
    );
    let warned_text = stdout_text(&warned);
    contains(&warned_text, "merge-authored, review it");
    contains(&warned_text, &format!(".deccy/nodes/{id}.json"));
    summary(&warned_text, 0);
    absent(&warned_text, "discards");

    let plain = repo.deccy(&["validate"]).output().expect("validate");
    assert_eq!(code(&plain), 0, "plain validate agrees: {plain:?}");
    summary(&stdout_text(&plain), 0);
}

/// The literal §8 merge journey: A refines N while B leaves it alone (clean), then in a later
/// round A refines another value of the same field while B refines a different field. Keeping
/// A's file whole really loses B's work, so the merge is reported as `discards p₂`. A hand
/// resolution carrying both refinements is only a review warning.
#[cfg(unix)]
#[test]
fn a_real_git_merge_journey_of_both_sides_refining_n_then_hand_resolved() {
    let Some(git) = find_tool("git") else {
        eprintln!("skipping literal git merge journey: git is not on PATH");
        return;
    };
    let dir = TempDir::new().expect("TempDir");
    let repo = GitRepo::new(dir.path(), &git);
    repo.git(&["init", "-q"]);
    assert!(
        repo.deccy_ok(&["init"])
            .lines()
            .any(|line| line.trim() == "vcs git"),
        "init sees the real git repo"
    );

    // N is authored and committed on the main line.
    let id = repo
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
    assert_id(&id);
    let relative = format!(".deccy/nodes/{id}.json");
    let node = repo.root.join(&relative);
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "author N on the main line"]);
    let base = repo.head();
    let base_bytes = fs::read(&node).expect("base node bytes");
    let base_title = serde_json::from_slice::<Value>(&base_bytes).unwrap()["title"]
        .as_str()
        .expect("a title")
        .to_string();

    // Round one: A refines the `type` field; B does not touch N at all.
    repo.git(&["checkout", "-qb", "a-refines-type"]);
    repo.deccy_ok(&["describe", &id, "--type", "a-first-type"]);
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "A refines N's type"]);
    let a1_bytes = fs::read(&node).expect("A's first refinement");
    assert_ne!(a1_bytes, base_bytes, "A really changed N");
    assert_eq!(
        serde_json::from_slice::<Value>(&a1_bytes).unwrap()["type"],
        "a-first-type"
    );

    repo.git(&["checkout", "-qb", "b-untouched", &base]);
    write_file(&dir, "src/unrelated.rs", b"unrelated\n");
    repo.git(&["add", "src/unrelated.rs"]);
    repo.git(&["commit", "-qm", "B leaves N alone"]);
    assert_eq!(
        fs::read(&node).expect("B did not touch N"),
        base_bytes,
        "B's copy of N is the base"
    );

    repo.git(&["checkout", "-q", "b-untouched"]);
    repo.git(&["merge", "-q", "--no-edit", "a-refines-type"]);
    assert_eq!(
        fs::read(&node).expect("node after the first merge"),
        a1_bytes,
        "the clean merge follows A's refinement"
    );
    assert_eq!(
        repo.git(&["rev-list", "--parents", "-n1", "HEAD"])
            .split_whitespace()
            .count()
            - 1,
        2,
        "the first merge has two parents"
    );
    let clean = repo
        .deccy(&["validate", "--merge"])
        .output()
        .expect("validate");
    assert_eq!(code(&clean), 0, "a clean merge: {clean:?}");
    assert!(
        clean.stdout.is_empty() && clean.stderr.is_empty(),
        "a clean merge says nothing: {clean:?}"
    );
    let clean_merge = repo.head();

    // Round two: A changes `type` again; B refines `title` instead. Both really changed N.
    repo.git(&["checkout", "-qb", "a-again", &clean_merge]);
    repo.deccy_ok(&["describe", &id, "--type", "a-second-type"]);
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "A refines N's type again"]);
    let a2 = repo.head();
    let a2_bytes = fs::read(&node).expect("A's second refinement");
    assert_eq!(
        serde_json::from_slice::<Value>(&a2_bytes).unwrap()["type"],
        "a-second-type"
    );

    repo.git(&["checkout", "-qb", "b-title", &clean_merge]);
    let b_title = "B's refined title";
    repo.deccy_ok(&["describe", &id, "--title", b_title]);
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "B refines N's title"]);
    let b2 = repo.head();
    let b2_text = String::from_utf8(fs::read(&node).expect("B's refinement")).unwrap();
    contains(&b2_text, b_title);
    contains(&b2_text, "a-first-type");
    assert_ne!(a2, b2, "the two refinements are different commits");

    // Take A's file verbatim: the two fields are on adjacent lines, so git conflicts and
    // `checkout --ours` settles the record on A's bytes, exactly as §8 describes.
    repo.git(&["checkout", "-q", "a-again"]);
    assert_eq!(fs::read(&node).expect("A's side"), a2_bytes);
    let conflict = repo.git_output(&["merge", "--no-ff", "--no-commit", &b2]);
    assert!(
        !conflict.status.success(),
        "A's type and B's title conflict: {conflict:?}"
    );
    repo.git(&["checkout", "--ours", "--", &relative]);
    assert_eq!(
        fs::read(&node).expect("A's file kept by the merge"),
        a2_bytes,
        "the kept record is byte-for-byte A's"
    );
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-qm", "merge keeps A's whole file"]);
    let parents: Vec<String> = repo
        .git(&["rev-list", "--parents", "-n1", "HEAD"])
        .split_whitespace()
        .skip(1)
        .map(str::to_string)
        .collect();
    assert_eq!(
        parents,
        vec![a2.clone(), b2.clone()],
        "B is the second parent"
    );

    // B's work is genuinely absent from the kept file, not merely mentioned in a report line.
    let kept_text = String::from_utf8(fs::read(&node).expect("kept node")).unwrap();
    absent(&kept_text, b_title);
    assert_eq!(
        serde_json::from_slice::<Value>(&a2_bytes).unwrap()["title"],
        base_title,
        "A never touched the title"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(kept_text.as_bytes()).unwrap()["type"],
        "a-second-type"
    );

    let discarded = repo
        .deccy(&["validate", "--merge"])
        .output()
        .expect("validate");
    assert_eq!(code(&discarded), 1, "a discarded refinement: {discarded:?}");
    assert!(discarded.stderr.is_empty(), "a report is not a refusal");
    let text = stdout_text(&discarded);
    let has_line = |line: &str| {
        assert!(
            text.lines().any(|actual| actual == line),
            "exact line {line:?} missing from:\n{text}"
        );
    };
    has_line("discards_p2: discards p₂");
    has_line(&format!("  node {relative}"));
    has_line("invalid 1 problems");
    summary(&text, 1);
    absent(&text, "merge-authored");
    absent(&text, "discards p₁");

    // Resolve by hand with both refinements: A's `type` plus B's `title`. Neither parent has
    // both, so the table downgrades to a review warning without failing validate.
    let mut resolution: Value = serde_json::from_slice(&a2_bytes).expect("A's record");
    resolution["title"] = json!(b_title);
    let resolution_bytes = serde_json::to_vec_pretty(&resolution).expect("encode resolution");
    fs::write(&node, &resolution_bytes).expect("write the hand resolution");
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-q", "--amend", "--no-edit"]);
    let parents_after: Vec<String> = repo
        .git(&["rev-list", "--parents", "-n1", "HEAD"])
        .split_whitespace()
        .skip(1)
        .map(str::to_string)
        .collect();
    assert_eq!(
        parents_after, parents,
        "the hand resolution is still a merge"
    );
    assert_eq!(fs::read(&node).expect("resolved node"), resolution_bytes);

    let warned = repo
        .deccy(&["validate", "--merge"])
        .output()
        .expect("validate");
    assert_eq!(
        code(&warned),
        0,
        "a warning does not fail validate: {warned:?}"
    );
    assert!(warned.stderr.is_empty(), "a report is not a refusal");
    let warned_text = stdout_text(&warned);
    let has_warning_line = |line: &str| {
        assert!(
            warned_text.lines().any(|actual| actual == line),
            "exact line {line:?} missing from:\n{warned_text}"
        );
    };
    has_warning_line("merge_authored: merge-authored, review it");
    has_warning_line(&format!("  node {relative}"));
    has_warning_line("valid 0 problems");
    summary(&warned_text, 0);
    absent(&warned_text, "discards");

    let plain = repo.deccy(&["validate"]).output().expect("validate");
    assert_eq!(code(&plain), 0, "plain validate agrees: {plain:?}");
    summary(&stdout_text(&plain), 0);
}

// ================================================================ 10. conflicted working copy

#[cfg(unix)]
#[test]
fn a_conflicted_node_is_named_as_a_conflict_instead_of_bad_json() {
    let Some(git) = find_tool("git") else {
        eprintln!("skipping git conflict journey: git is not on PATH");
        return;
    };
    let dir = TempDir::new().expect("TempDir");
    let repo = GitRepo::new(dir.path(), &git);
    repo.git(&["init", "-q"]);
    assert!(repo
        .deccy_ok(&["init"])
        .lines()
        .any(|line| line.trim() == "vcs git"));

    let id = repo
        .deccy_stdin(
            &[
                "new",
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                "Base title",
                "--rationale",
                "-",
            ],
            b"prose\n",
        )
        .trim_end()
        .to_string();
    let relative = format!(".deccy/nodes/{id}.json");
    let node = repo.root.join(&relative);
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "base"]);
    let base = repo.head();

    repo.git(&["checkout", "-qb", "a"]);
    repo.deccy_ok(&["describe", &id, "--title", "A's title"]);
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "A edits the title"]);

    repo.git(&["checkout", "-qb", "b", &base]);
    repo.deccy_ok(&["describe", &id, "--title", "B's title"]);
    repo.git(&["add", ".deccy"]);
    repo.git(&["commit", "-qm", "B edits the same title"]);

    let merge = repo.git_output(&["merge", "--no-edit", "a"]);
    assert!(
        !merge.status.success(),
        "same-region edits really conflict: {}",
        String::from_utf8_lossy(&merge.stdout)
    );
    let marked = fs::read(&node).expect("marker-filled record");
    let marked = String::from_utf8_lossy(&marked);
    assert!(marked.contains("<<<<<<<"), "the file has conflict markers");
    assert!(marked.contains("A's title") && marked.contains("B's title"));
    contains(&repo.git(&["ls-files", "-u"]), &relative);

    let output = repo.deccy(&["validate"]).output().expect("validate");
    assert_eq!(code(&output), 1, "a conflict fails validate: {output:?}");
    assert!(output.stderr.is_empty(), "a report is not a refusal");
    let text = stdout_text(&output);
    contains(&text, "conflicted");
    contains(&text, &relative);
    contains(&text, "resolve it first");
    absent(&text, "invalid json");
    absent(&text, "parse error");
    absent(&text, "not strict");

    let status = repo.deccy_ok(&["status"]);
    count(&status, "conflicted", 1);
    contains(&status, &relative);
}

// ================================================================ 11. no VCS

#[test]
fn a_bare_directory_authors_and_reports_everything_without_a_vcs() {
    let dir = TempDir::new().expect("TempDir");
    assert!(!dir.path().join(".jj").exists());
    assert!(!dir.path().join(".git").exists());

    must_init(&dir);
    write_file(&dir, "src/owned.rs", b"owned\n");
    let owner = must_new_stdin(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "No history needed",
            "--claim",
            "src/owned.rs",
            "--rationale",
            "-",
        ],
        b"this decision stands on its files\n",
    );
    let check = connector(&dir, "Check", &owner, &owner);
    ok(&run(&dir, &["claim", &owner, "--refresh"]));

    let status = ok(&run(&dir, &["status"]));
    count(&status, "nodes", 2);
    count(&status, "stale", 0);
    count(&status, "drift", 0);
    assert!(
        status.lines().any(|line| line.trim() == "vcs none"),
        "status names the absent VCS: {status:?}"
    );
    summary(&ok(&run(&dir, &["validate"])), 0);

    let output = run(&dir, &["validate", "--merge"]);
    refusal(&output, &["--merge", "vcs", ".jj", ".git"]);

    assert!(
        !dir.path().join(".jj").exists() && !dir.path().join(".git").exists(),
        "deccy never configures a VCS"
    );
    assert!(
        node_path(&dir, &owner).is_file(),
        "the graph is still on disk"
    );
    assert!(node_path(&dir, &check).is_file());
}
