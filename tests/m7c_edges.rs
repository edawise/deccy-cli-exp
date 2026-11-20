//! Milestone 7c contract: `link`, `show` and `list`, observed at the process boundary.
//!
//! Everything here goes through the built `deccy` binary: flags, the human envelope, the JSON
//! envelope, exit codes and the exact bytes on stdout. Files are read where the contract is about
//! the store itself — a pin carries a concrete digest, a refusal writes nothing, and `show` prints
//! the record or prose exactly as stored.
//!
//! Independent digests are recomputed here from §4 with `blake3` directly and a private compact
//! canonical encoder — never by calling a deccy library function. Every test owns one `TempDir`
//! and builds its fixtures with `deccy init` / `deccy new`; the repository's own `.deccy/` is never
//! touched. Hand-written record bytes are deliberate only where the point is the bytes themselves:
//! a reformatted record for `show`, an unparseable one for `list`, and a retitled one to make a pin
//! stale without asking another verb group to do it.
//!
//! Fact keys pinned here:
//!   `show --json`             -> `record` (the record object on disk); with `--rationale`, also
//!                                `rationale` (a UTF-8 prose string). The raw-byte contract is
//!                                human mode; the JSON prose fact is a string.
//!   `list --json`             -> `nodes`, an array of objects with exactly `id`, `kind`, `type`,
//!                                `digest8`, `title`; `digest8` is the first 8 chars of §4's digest.
//!   `link --json`             -> no required facts beyond `{"ok":true,"verb":"link"}`.
//!   any refusal under --json  -> exactly `{"ok":false,"error":…,"evidence":[…]}` on stdout.
//!
//! The CLI has no explicit "clear this end" flag, so the empty-end refusal is pinned through the
//! two spellings that can express nothing: `--tail` with no value and `--tail=` (likewise `--head`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;

const UNKNOWN_ID: &str = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";
/// Two seeded ids whose first eight characters agree; found by the §3 seeded-candidate formula.
const AMBIGUOUS_FIRST_SEED: &str = "m7c-amb-62178";
const AMBIGUOUS_SECOND_SEED: &str = "m7c-amb-82259";
const AMBIGUOUS_PREFIX: &str = "wvxymvlm";
const BROKEN_ID: &str = "kkkkkkkkyyyyyyyyyyyyyyyyyyyyyyyy";

// ---------------------------------------------------------------- helpers: process boundary

fn deccy(dir: &TempDir) -> Command {
    let mut command = Command::cargo_bin("deccy").expect("binary built by cargo");
    command.current_dir(dir.path());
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

fn code(output: &Output) -> i32 {
    output
        .status
        .code()
        .unwrap_or_else(|| panic!("process terminated by a signal: {output:?}"))
}

/// Exact stdout bytes of a success, with a silent stderr.
fn stdout(output: &Output) -> Vec<u8> {
    assert_eq!(code(output), 0, "a success exits 0: {output:?}");
    assert!(output.stderr.is_empty(), "a success says nothing on stderr");
    output.stdout.clone()
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8(stdout(output)).expect("stdout is UTF-8")
}

fn one_line(output: &Output) -> String {
    let text = stdout_text(output);
    assert!(
        text.ends_with('\n'),
        "a human fact is newline-terminated: {text:?}"
    );
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1, "expected one fact: {text:?}");
    lines[0].to_string()
}

/// Human refusals are `deccy: <reason>` on stderr, exit 1 and no stdout. Needles are matched
/// case-insensitively so the contract is the named thing, not a particular capitalisation.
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
    let text = format!("{} {:?}", envelope["error"], evidence).to_lowercase();
    for needle in needles {
        assert!(
            text.contains(&needle.to_lowercase()),
            "{needle:?} missing from {envelope}"
        );
    }
    envelope
}

/// Every refusal in this file is checked in both envelopes, and callers compare a whole-tree
/// snapshot around it. Global `--json` is byte-identical to the after-verb form (m6).
fn assert_refusal(dir: &TempDir, args: &[&str], needles: &[&str]) {
    let human = run(dir, args);
    human_refusal(&human, needles);
    let mut json_args = vec!["--json"];
    json_args.extend_from_slice(args);
    let json = run(dir, &json_args);
    json_refusal(&json, needles);
}

fn assert_refusal_unchanged(
    dir: &TempDir,
    args: &[&str],
    needles: &[&str],
    before: &[(String, Vec<u8>)],
) {
    assert_refusal(dir, args, needles);
    assert_eq!(
        snapshot(dir.path()),
        *before,
        "a refusal writes nothing: {args:?}"
    );
}

// ---------------------------------------------------------------- helpers: files on disk

fn snapshot_at(base: &Path, relative: &str, out: &mut Vec<(String, Vec<u8>)>) {
    let directory = if relative.is_empty() {
        base.to_path_buf()
    } else {
        base.join(relative)
    };
    for entry in fs::read_dir(&directory).expect("read_dir") {
        let entry = entry.expect("entry");
        let name = entry.file_name().into_string().expect("utf-8 file name");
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

fn record_bytes(dir: &TempDir, id: &str) -> Vec<u8> {
    fs::read(node_path(dir, id)).expect("read record")
}

fn record(dir: &TempDir, id: &str) -> Value {
    serde_json::from_slice(&record_bytes(dir, id)).expect("a record is strict JSON")
}

fn must_init(dir: &TempDir) {
    let output = run(dir, &["init"]);
    let _ = stdout_text(&output);
    assert!(nodes_dir(dir).is_dir(), "init made .deccy/nodes");
    assert!(
        dir.path().join(".deccy").join("rationale").is_dir(),
        "init made .deccy/rationale"
    );
}

fn assert_id(id: &str) {
    assert_eq!(id.len(), 32, "an id is 32 characters: {id:?}");
    assert!(
        id.bytes().all(|byte| (b'k'..=b'z').contains(&byte)),
        "an id is reverse hex k..z: {id:?}"
    );
}

fn must_new(dir: &TempDir, args: &[&str]) -> String {
    let id = one_line(&run(dir, args));
    assert_id(&id);
    assert!(
        node_path(dir, &id).is_file(),
        "the printed id names the record"
    );
    id
}

fn must_new_stdin(dir: &TempDir, args: &[&str], stdin: &[u8]) -> String {
    let id = one_line(&run_stdin(dir, args, stdin));
    assert_id(&id);
    assert!(
        node_path(dir, &id).is_file(),
        "the printed id names the record"
    );
    id
}

fn must_new_env(dir: &TempDir, args: &[&str], env: &[(&str, &str)]) -> String {
    let id = one_line(&run_env(dir, args, env));
    assert_id(&id);
    assert!(
        node_path(dir, &id).is_file(),
        "the printed id names the record"
    );
    id
}

fn new_decision(dir: &TempDir, title: &str) -> String {
    must_new(
        dir,
        &[
            "new", "--kind", "decision", "--type", "text", "--title", title,
        ],
    )
}

/// Two nodes plus a connector pinned at their current digests, with single-word titles so list's
/// five columns can be checked by `split_whitespace`.
fn two_end_fixture(dir: &TempDir) -> (String, String, String) {
    must_init(dir);
    let tail = new_decision(dir, "Tail");
    let head = must_new_stdin(
        dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Head",
            "--rationale",
            "-",
        ],
        b"the head target's prose\n",
    );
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

/// Two real nodes whose ids share an eight-character prefix, built with the frozen seed rule.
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
    assert_eq!(
        &first[..8],
        AMBIGUOUS_PREFIX,
        "the seeded prefix really collides"
    );
    assert_eq!(&second[..8], AMBIGUOUS_PREFIX);
    assert_ne!(first, second);
    (first, second)
}

// ---------------------------------------------------------------- helpers: independent hashes

/// `BLAKE3("deccy-blob\n" || bytes)` — only used to check the node hasher's golden.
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
fn node_digest(value: &Value, rationale: &[u8]) -> String {
    let bytes = canonical(value);
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"deccy-node\n");
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes.as_bytes());
    hasher.update(rationale);
    hasher.finalize().to_hex().to_string()
}

/// Recompute a target's current digest from the two files on disk, exactly as §4 defines it.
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

fn pins(value: &Value, end: &str) -> Vec<(String, String)> {
    value[end]
        .as_array()
        .unwrap_or_else(|| panic!("{end} is an array: {value}"))
        .iter()
        .map(|pin| {
            (
                pin["id"].as_str().expect("pin id").to_string(),
                pin["at"].as_str().expect("pin digest").to_string(),
            )
        })
        .collect()
}

/// Both ends are non-empty, sorted by id, and every pin is a concrete current digest.
fn assert_pins_current(dir: &TempDir, connector: &str) {
    let value = record(dir, connector);
    assert_eq!(value["kind"].as_str(), Some("connector"));
    for end in ["head", "tail"] {
        let ends = pins(&value, end);
        assert!(!ends.is_empty(), "a connector needs a {end} end");
        let mut ids: Vec<String> = ends.iter().map(|(id, _)| id.clone()).collect();
        let sorted = ids.clone();
        ids.sort();
        assert_eq!(ids, sorted, "{end} pins are sorted by id");
        for (id, at) in ends {
            assert_hash(&at);
            assert_ne!(at, "current", "deccy writes concrete digests");
            assert_eq!(at, current_digest(dir, &id), "{end} pin is current");
        }
    }
}

// ---------------------------------------------------------------- helpers: staleness from bytes

/// Change one target's title in its record file directly, so the stale state is created entirely
/// from bytes this test owns — no other verb group is involved.
fn retitle_record_on_disk(dir: &TempDir, id: &str, title: &str) {
    let mut value = record(dir, id);
    value["title"] = Value::String(title.to_string());
    fs::write(node_path(dir, id), canonical(&value).as_bytes()).expect("write retitled record");
    assert_eq!(record(dir, id)["title"].as_str(), Some(title));
}

/// Number of pins whose recorded digest differs from the target's independently recomputed
/// current digest. Staleness is a function of the two files on disk, not of any verb's report.
fn stale_pin_count(dir: &TempDir, connector: &str) -> usize {
    let value = record(dir, connector);
    ["head", "tail"]
        .iter()
        .flat_map(|end| pins(&value, end))
        .filter(|(id, at)| at != &current_digest(dir, id))
        .count()
}

// ---------------------------------------------------------------- the independent hasher itself

#[test]
fn the_independent_node_hasher_matches_a_published_golden() {
    assert_eq!(
        blob_hash(b""),
        "b6aa9f3c176c3240c3f6eba3f3880e00d157e0d0c4388b7685e06faaccbfa630"
    );
    assert_eq!(
        node_digest(&json!({ "a": 1, "b": 2 }), b""),
        "e29de431d90d7655a51676ccd9f8a772f152935f870fffc1979e3523e6be72c2"
    );
}

// ---------------------------------------------------------------- link --repin

#[test]
fn link_repin_refreshes_pins_after_a_title_edit_and_clears_stale() {
    let dir = TempDir::new().expect("TempDir");
    let (connector, tail, _head) = two_end_fixture(&dir);
    assert_pins_current(&dir, &connector);
    assert_eq!(
        stale_pin_count(&dir, &connector),
        0,
        "a fresh connector is not stale"
    );

    let old_pin = pins(&record(&dir, &connector), "tail")[0].1.clone();
    retitle_record_on_disk(&dir, &tail, "Refined tail title");
    let new_digest = current_digest(&dir, &tail);
    assert_ne!(
        old_pin, new_digest,
        "a title edit moves the target's digest"
    );
    assert_eq!(
        pins(&record(&dir, &connector), "tail")[0].1,
        old_pin,
        "the connector was not silently re-pinned"
    );
    assert_eq!(
        stale_pin_count(&dir, &connector),
        1,
        "the tail pin is now stale"
    );

    let output = run(&dir, &["link", &connector, "--repin"]);
    let _ = stdout(&output);
    assert_pins_current(&dir, &connector);
    assert_eq!(
        pins(&record(&dir, &connector), "tail")[0].1,
        new_digest,
        "the tail pin carries the target's independently recomputed current digest"
    );
    assert_eq!(
        stale_pin_count(&dir, &connector),
        0,
        "no pin is stale after --repin"
    );
}

// ---------------------------------------------------------------- link: replacing ends

#[test]
fn link_replaces_ends_with_sorted_concrete_pins() {
    let dir = TempDir::new().expect("TempDir");
    let (connector, tail, head) = two_end_fixture(&dir);
    let first = new_decision(&dir, "Alpha");
    let second = new_decision(&dir, "Beta");
    let (low, high) = if first < second {
        (first.clone(), second.clone())
    } else {
        (second.clone(), first.clone())
    };

    let output = run(&dir, &["link", &connector, "--tail", &high, "--tail", &low]);
    let _ = stdout(&output);
    let value = record(&dir, &connector);
    let tail_ids: Vec<String> = pins(&value, "tail").into_iter().map(|(id, _)| id).collect();
    assert_eq!(
        tail_ids,
        vec![low.clone(), high.clone()],
        "ends are sorted by id"
    );
    assert_eq!(
        pins(&value, "head")[0].0,
        head,
        "an untouched end keeps its pin"
    );
    assert_pins_current(&dir, &connector);
    assert!(
        !pins(&value, "tail").iter().any(|(id, _)| id == &tail),
        "the old tail was replaced, not kept beside the new ends"
    );

    let new_head = new_decision(&dir, "Gamma");
    let json = run(&dir, &["--json", "link", &connector, "--head", &new_head]);
    let envelope = json_success(&json, "link");
    assert!(
        envelope.get("id").is_none() || envelope["id"].as_str() == Some(connector.as_str()),
        "no surprising id fact: {envelope}"
    );
    let value = record(&dir, &connector);
    assert_eq!(pins(&value, "head")[0].0, new_head);
    assert_pins_current(&dir, &connector);
}

#[test]
fn link_refuses_to_leave_either_end_empty_before_any_write() {
    let dir = TempDir::new().expect("TempDir");
    let (connector, _tail, _head) = two_end_fixture(&dir);
    let before = snapshot(dir.path());

    for flag in ["--tail", "--head"] {
        let missing = vec!["link", connector.as_str(), flag];
        assert_refusal_unchanged(&dir, &missing, &[flag], &before);
        let empty = format!("{flag}=");
        let args = vec!["link", connector.as_str(), empty.as_str()];
        assert_refusal_unchanged(&dir, &args, &[], &before);
    }
}

// ---------------------------------------------------------------- link: refusals

#[test]
fn link_refuses_a_decision_and_a_self_pin_before_any_write() {
    let dir = TempDir::new().expect("TempDir");
    let (connector, tail, _head) = two_end_fixture(&dir);
    let before = snapshot(dir.path());

    for args in [
        vec!["link", &tail, "--tail", &connector],
        vec!["link", &tail, "--head", &connector],
        vec!["link", &tail, "--repin"],
    ] {
        assert_refusal_unchanged(&dir, &args, &["connector", "decision"], &before);
    }
    for args in [
        vec!["link", &connector, "--tail", &connector],
        vec!["link", &connector, "--head", &connector],
    ] {
        assert_refusal_unchanged(&dir, &args, &["self", connector.as_str()], &before);
    }
}

#[test]
fn link_refuses_unknown_and_ambiguous_end_ids_before_any_write() {
    let dir = TempDir::new().expect("TempDir");
    let (first, second) = ambiguous_fixture(&dir);
    let connector = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Pins one decision",
            "--tail",
            &first,
            "--head",
            &second,
        ],
    );
    let before = snapshot(dir.path());

    assert_refusal_unchanged(
        &dir,
        &["link", &connector, "--tail", UNKNOWN_ID],
        &[UNKNOWN_ID],
        &before,
    );
    assert_refusal_unchanged(
        &dir,
        &["link", &connector, "--head", AMBIGUOUS_PREFIX],
        &[AMBIGUOUS_PREFIX, "ambiguous"],
        &before,
    );
}

#[test]
fn link_refuses_a_tail_cycle_before_any_write() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let leaf = new_decision(&dir, "Leaf");
    let back = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Back",
            "--tail",
            &leaf,
            "--head",
            &leaf,
        ],
    );
    let front = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Front",
            "--tail",
            &back,
            "--head",
            &leaf,
        ],
    );
    let before = snapshot(dir.path());

    // front -> back already; making back's tail point at front closes a tail-only cycle.
    assert_refusal_unchanged(
        &dir,
        &["link", &back, "--tail", &front],
        &["cycle"],
        &before,
    );
}

#[test]
fn link_refuses_a_head_cycle_before_any_write() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let leaf = new_decision(&dir, "Leaf");
    let back = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Back",
            "--head",
            &leaf,
            "--tail",
            &leaf,
        ],
    );
    let front = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Front",
            "--head",
            &back,
            "--tail",
            &leaf,
        ],
    );
    let before = snapshot(dir.path());

    assert_refusal_unchanged(
        &dir,
        &["link", &back, "--head", &front],
        &["cycle"],
        &before,
    );
}

#[test]
fn link_refuses_a_cycle_over_mixed_ends_before_any_write() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let leaf = new_decision(&dir, "Leaf");
    let back = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Back",
            "--tail",
            &leaf,
            "--head",
            &leaf,
        ],
    );
    let front = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Front",
            "--head",
            &back,
            "--tail",
            &leaf,
        ],
    );
    let before = snapshot(dir.path());

    // back's new tail reaches front, whose head reaches back: tail then head.
    assert_refusal_unchanged(
        &dir,
        &["link", &back, "--tail", &front],
        &["cycle"],
        &before,
    );
}

// ---------------------------------------------------------------- show

#[test]
fn show_writes_the_record_file_bytes_verbatim() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let id = new_decision(&dir, "Raw record");
    let written = record_bytes(&dir, &id);
    let value: Value = serde_json::from_slice(&written).expect("a record is strict JSON");

    // Reformat the file into bytes no pretty-printer inside deccy would emit. The digest is
    // content-defined, so the node is still parseable and still the same version.
    let compact = serde_json::to_vec(&value).expect("compact fixture");
    assert_ne!(
        compact, written,
        "the fixture really has non-canonical bytes"
    );
    fs::write(node_path(&dir, &id), &compact).expect("write reformatted record");

    let output = run(&dir, &["show", &id]);
    assert_eq!(
        stdout(&output),
        compact,
        "show is a byte-for-byte passthrough"
    );
}

#[test]
fn show_rationale_writes_exact_prose_bytes_including_non_utf8_and_an_empty_file() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let prose = b"first line\n\xff\xfe raw bytes \x00\n";
    fs::write(dir.path().join("raw.bin"), prose).expect("write non-UTF-8 prose source");
    let raw_id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Raw prose",
            "--rationale",
            "raw.bin",
        ],
    );
    let pointer = record(&dir, &raw_id)["rationale"]
        .as_str()
        .expect("a rationale pointer")
        .to_string();
    assert_eq!(
        fs::read(dir.path().join(".deccy").join(&pointer)).expect("pointer file"),
        prose.to_vec()
    );
    let output = run(&dir, &["show", &raw_id, "--rationale"]);
    assert_eq!(
        stdout(&output),
        prose.to_vec(),
        "prose is passed through byte for byte"
    );

    fs::write(dir.path().join("empty.bin"), b"").expect("write an empty prose source");
    let empty_id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Empty prose",
            "--rationale",
            "empty.bin",
        ],
    );
    let output = run(&dir, &["show", &empty_id, "--rationale"]);
    assert_eq!(
        stdout(&output),
        Vec::<u8>::new(),
        "an empty prose file prints nothing"
    );
}

#[test]
fn show_rationale_on_a_null_pointer_refuses_by_name() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let id = new_decision(&dir, "No prose");
    assert_eq!(record(&dir, &id)["rationale"], Value::Null);
    let before = snapshot(dir.path());

    assert_refusal_unchanged(
        &dir,
        &["show", &id, "--rationale"],
        &[id.as_str(), "rationale"],
        &before,
    );
}

#[test]
fn show_refuses_unknown_and_ambiguous_ids_before_any_write() {
    let dir = TempDir::new().expect("TempDir");
    let (first, second) = ambiguous_fixture(&dir);
    let before = snapshot(dir.path());

    assert_refusal_unchanged(&dir, &["show", UNKNOWN_ID], &[UNKNOWN_ID], &before);
    assert_refusal_unchanged(
        &dir,
        &["show", AMBIGUOUS_PREFIX],
        &[
            AMBIGUOUS_PREFIX,
            "ambiguous",
            first.as_str(),
            second.as_str(),
        ],
        &before,
    );
}

#[test]
fn show_json_carries_the_record_and_the_rationale_fact() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let prose = b"json prose\n";
    let id = must_new_stdin(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "JSON prose",
            "--rationale",
            "-",
        ],
        prose,
    );

    let output = run(&dir, &["--json", "show", &id]);
    let envelope = json_success(&output, "show");
    assert_eq!(
        envelope["record"],
        record(&dir, &id),
        "the record is a JSON value"
    );

    let output = run(&dir, &["--json", "show", &id, "--rationale"]);
    let envelope = json_success(&output, "show");
    assert_eq!(
        envelope["rationale"].as_str(),
        Some(std::str::from_utf8(prose).expect("UTF-8 prose")),
        "the prose is a string fact under --json"
    );
    if let Some(value) = envelope.get("record") {
        assert_eq!(
            *value,
            record(&dir, &id),
            "a record fact still matches the file"
        );
    }
}

#[test]
fn show_json_rationale_refuses_non_utf8_prose_by_name_and_pointer() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("raw.bin"), b"\xff\xfe not UTF-8\n").expect("non-UTF-8 prose source");
    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Raw",
            "--rationale",
            "raw.bin",
        ],
    );
    let pointer = record(&dir, &id)["rationale"]
        .as_str()
        .expect("a rationale pointer")
        .to_string();
    let before = snapshot(dir.path());

    for args in [
        vec!["--json", "show", id.as_str(), "--rationale"],
        vec!["show", "--json", id.as_str(), "--rationale"],
    ] {
        let output = run(&dir, &args);
        let envelope = json_refusal(&output, &["not utf-8", "rationale", pointer.as_str()]);
        assert_eq!(envelope["ok"], json!(false));
        assert!(
            !output.stdout.contains(&0xff),
            "no raw byte leaks into the JSON envelope: {:?}",
            output.stdout
        );
    }
    assert_eq!(snapshot(dir.path()), before, "a refusal writes nothing");
}

// ---------------------------------------------------------------- list

#[test]
fn list_prints_exactly_five_sorted_columns_for_two_nodes_and_a_connector() {
    let dir = TempDir::new().expect("TempDir");
    let (connector, tail, head) = two_end_fixture(&dir);

    let output = run(&dir, &["list"]);
    let text = stdout_text(&output);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "one line per node: {text:?}");

    let mut ids = Vec::new();
    for line in &lines {
        let columns: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(columns.len(), 5, "id kind type digest8 title: {line:?}");
        let id = columns[0];
        ids.push(id.to_string());
        let value = record(&dir, id);
        assert_eq!(columns[1], value["kind"].as_str().expect("kind"));
        assert_eq!(columns[2], value["type"].as_str().expect("type"));
        assert_eq!(columns[4], value["title"].as_str().expect("title"));
        let digest = current_digest(&dir, id);
        assert_eq!(
            columns[3],
            &digest[..8],
            "digest8 is the first eight hash chars"
        );
    }
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(ids, sorted, "list is sorted deterministically by id");
    for id in [&connector, &tail, &head] {
        assert!(ids.iter().any(|listed| listed == id), "{id} is listed");
    }
    assert_eq!(
        stdout(&run(&dir, &["list"])),
        text.as_bytes().to_vec(),
        "two runs agree byte for byte"
    );
}

#[test]
fn an_empty_store_lists_nothing_and_exits_zero() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);

    let human = run(&dir, &["list"]);
    assert_eq!(code(&human), 0);
    assert!(human.stdout.is_empty(), "no lines for no nodes");
    assert!(human.stderr.is_empty());

    let json = run(&dir, &["--json", "list"]);
    let envelope = json_success(&json, "list");
    assert!(
        envelope["nodes"]
            .as_array()
            .expect("nodes is an array")
            .is_empty(),
        "the JSON array is empty: {envelope}"
    );
}

#[test]
fn list_does_not_hide_good_nodes_because_one_record_is_unparseable() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let good = new_decision(&dir, "Good");
    fs::write(node_path(&dir, BROKEN_ID), b"{\n  \"id\": \n").expect("write a broken record");

    let human = run(&dir, &["list"]);
    let text = stdout_text(&human);
    assert!(
        text.lines()
            .any(|line| line.split_whitespace().next() == Some(good.as_str())),
        "the good node is still listed: {text:?}"
    );
    assert!(
        !text.contains(BROKEN_ID),
        "a broken file is not a listed node"
    );
    for line in text.lines() {
        assert_eq!(
            line.split_whitespace().count(),
            5,
            "no problem report in list: {line:?}"
        );
    }

    let json = run(&dir, &["--json", "list"]);
    let envelope = json_success(&json, "list");
    let nodes = envelope["nodes"].as_array().expect("nodes is an array");
    let listed: Vec<&str> = nodes
        .iter()
        .map(|node| node["id"].as_str().expect("node id"))
        .collect();
    assert!(
        listed.contains(&good.as_str()),
        "the JSON list keeps the good node"
    );
    assert!(
        !listed.contains(&BROKEN_ID),
        "the broken file is not a node"
    );
}

#[test]
fn link_repin_recomputes_a_prose_target_and_leaves_the_connectors_own_prose_alone() {
    let dir = TempDir::new().expect("TempDir");
    let (connector, _tail, head) = two_end_fixture(&dir);

    // A target with prose: changing the prose alone must move the independently recomputed
    // digest, and --repin must write that new value into the connector's pin.
    let pointer = record(&dir, &head)["rationale"]
        .as_str()
        .expect("the head target points at prose")
        .to_string();
    let prose_path = dir.path().join(".deccy").join(&pointer);
    fs::write(&prose_path, b"reviewer edited the head target\n").expect("edit target prose");
    let head_digest = current_digest(&dir, &head);

    // Give the connector its own prose by hand. --repin publishes only the record, so these
    // bytes must survive unchanged even though the connector's own digest moves with them.
    let conn_pointer = format!("rationale/{connector}.md");
    let conn_prose = b"reviewer edited the connector's own prose\n";
    let conn_prose_path = dir.path().join(".deccy").join(&conn_pointer);
    fs::write(&conn_prose_path, conn_prose).expect("connector prose");
    let mut value = record(&dir, &connector);
    value["rationale"] = json!(conn_pointer);
    fs::write(node_path(&dir, &connector), canonical(&value).as_bytes())
        .expect("point the connector at its prose");

    let output = run(&dir, &["link", &connector, "--repin"]);
    let _ = stdout(&output);

    assert_eq!(
        fs::read(&conn_prose_path).expect("prose after repin"),
        conn_prose.to_vec(),
        "link publishes only the record, never the connector's rationale"
    );
    assert_eq!(record(&dir, &connector)["rationale"], json!(conn_pointer));
    assert_pins_current(&dir, &connector);
    assert!(
        pins(&record(&dir, &connector), "head")
            .iter()
            .any(|(id, at)| id == &head && at == &head_digest),
        "the prose-only edit is re-pinned at the independently recomputed digest"
    );
}

#[test]
fn link_collapses_repeated_end_ids_and_leaves_the_other_end_and_claims_alone() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let leaf = new_decision(&dir, "Leaf");
    let head = new_decision(&dir, "Head");
    let extra = new_decision(&dir, "Extra");
    fs::write(dir.path().join("tracked.txt"), b"owned content\n").expect("claim source");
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
            "--claim",
            "tracked.txt",
            "--tail",
            &leaf,
            "--head",
            &head,
        ],
    );
    let before = record(&dir, &connector);

    let output = run(
        &dir,
        &[
            "link", &connector, "--tail", &extra, "--tail", &leaf, "--tail", &extra, "--tail",
            &leaf,
        ],
    );
    let _ = stdout(&output);

    let after = record(&dir, &connector);
    let tail_ids: Vec<String> = pins(&after, "tail").into_iter().map(|(id, _)| id).collect();
    let mut expected = vec![leaf.clone(), extra.clone()];
    expected.sort();
    assert_eq!(
        tail_ids, expected,
        "repeated ids collapse into one pin each"
    );
    assert_eq!(
        pins(&after, "head"),
        pins(&before, "head"),
        "the other end is untouched"
    );
    assert_eq!(after["claims"], before["claims"], "claims are untouched");

    let bytes = record_bytes(&dir, &connector);
    let text = String::from_utf8(bytes).expect("pretty record is UTF-8");
    assert!(
        !text.contains("\n\n"),
        "no blank lines in the published record"
    );
    for (id, _) in pins(&after, "tail")
        .iter()
        .chain(pins(&after, "head").iter())
    {
        assert!(
            text.lines()
                .any(|line| line.contains(&format!("\"id\": \"{id}\""))),
            "one pin per line for {id}: {text}"
        );
    }
    assert_pins_current(&dir, &connector);
}

#[test]
fn link_repin_does_not_refuse_a_cycle_that_already_existed() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let leaf = new_decision(&dir, "Leaf");
    let one = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "One",
            "--tail",
            &leaf,
            "--head",
            &leaf,
        ],
    );
    let two = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Two",
            "--tail",
            &leaf,
            "--head",
            &leaf,
        ],
    );

    // Hand-write the closing ends: link itself rightly refuses to create a cycle. The cycle is
    // already in the store before --repin is asked to change any digest, not any end.
    let mut value = record(&dir, &one);
    value["tail"] = json!([{"id": two, "at": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]);
    fs::write(node_path(&dir, &one), canonical(&value).as_bytes()).expect("hand-written cycle end");
    let mut value = record(&dir, &two);
    value["head"] = json!([{"id": one, "at": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]);
    fs::write(node_path(&dir, &two), canonical(&value).as_bytes()).expect("hand-written cycle end");

    let check = run(&dir, &["validate", "--json"]);
    assert_eq!(
        code(&check),
        1,
        "the fixture really has a structural problem"
    );
    assert!(
        String::from_utf8_lossy(&check.stdout).contains("cycle"),
        "the pre-existing cycle is reported by validate"
    );

    // A cycle elsewhere is not a reason to refuse a link that cannot reach it.
    let other_leaf = new_decision(&dir, "Other leaf");
    let other = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Other",
            "--tail",
            &leaf,
            "--head",
            &leaf,
        ],
    );
    let output = run(&dir, &["link", &other, "--tail", &other_leaf]);
    let _ = stdout(&output);

    let output = run(&dir, &["link", &one, "--repin"]);
    assert_eq!(
        code(&output),
        0,
        "--repin rewrites no ends, so a pre-existing cycle cannot be a new one: {:?}",
        output
    );
    assert!(output.stderr.is_empty(), "no refusal on stderr: {output:?}");
    assert_pins_current(&dir, &one);
}

#[test]
fn link_repin_refreshes_both_ends_of_a_hand_written_cycle_without_changing_edges() {
    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let leaf = new_decision(&dir, "Leaf");
    let one = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "One",
            "--tail",
            &leaf,
            "--head",
            &leaf,
        ],
    );
    let two = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Two",
            "--tail",
            &leaf,
            "--head",
            &leaf,
        ],
    );

    // A cycle through two different ends, built by hand because link itself rightly refuses to
    // create it. Every pin is stale, so each --repin must rewrite both of its connector's ends.
    let stale = "a".repeat(64);
    let mut value = record(&dir, &one);
    value["tail"] = json!([{"id": two.as_str(), "at": stale.as_str()}]);
    value["head"] = json!([{"id": leaf.as_str(), "at": stale.as_str()}]);
    fs::write(node_path(&dir, &one), canonical(&value).as_bytes()).expect("first cycle end");
    let mut value = record(&dir, &two);
    value["tail"] = json!([{"id": leaf.as_str(), "at": stale.as_str()}]);
    value["head"] = json!([{"id": one.as_str(), "at": stale.as_str()}]);
    fs::write(node_path(&dir, &two), canonical(&value).as_bytes()).expect("second cycle end");
    let before = snapshot(dir.path());

    // Recompute each target immediately before its repin: repinning one connector moves that
    // connector's own digest, which is the value the other connector's pin is about to follow.
    for (name, connector, tail_target, head_target) in [
        ("one", one.as_str(), two.as_str(), leaf.as_str()),
        ("two", two.as_str(), leaf.as_str(), one.as_str()),
    ] {
        let want_tail = current_digest(&dir, tail_target);
        let want_head = current_digest(&dir, head_target);
        assert_ne!(want_tail, stale, "{name} tail starts stale");
        assert_ne!(want_head, stale, "{name} head starts stale");

        let output = run(&dir, &["link", connector, "--repin"]);
        let _ = stdout(&output);
        let after = record(&dir, connector);
        assert_eq!(
            pins(&after, "tail"),
            vec![(tail_target.to_string(), want_tail)],
            "{name} tail is pinned at the target's independently recomputed digest"
        );
        assert_eq!(
            pins(&after, "head"),
            vec![(head_target.to_string(), want_head)],
            "{name} head is pinned at the target's independently recomputed digest"
        );
    }

    // The cycle is still exactly the one that was hand-written: same ends, same ids.
    assert_eq!(pins(&record(&dir, &one), "tail")[0].0, two);
    assert_eq!(pins(&record(&dir, &two), "head")[0].0, one);
    let after = snapshot(dir.path());
    assert_eq!(before.len(), after.len(), "no file was added or removed");
    let changed: Vec<&str> = before
        .iter()
        .filter_map(|(path, bytes)| {
            let now = after
                .iter()
                .find(|(other, _)| other == path)
                .map(|(_, bytes)| bytes)
                .expect("path still exists");
            (now != bytes).then_some(path.as_str())
        })
        .collect();
    let one_path = format!(".deccy/nodes/{one}.json");
    let two_path = format!(".deccy/nodes/{two}.json");
    let mut expected = vec![one_path.as_str(), two_path.as_str()];
    expected.sort();
    assert_eq!(changed, expected, "only the two connector records moved");

    let check = run(&dir, &["validate", "--json"]);
    assert_eq!(
        code(&check),
        1,
        "the pre-existing cycle is still structural"
    );
    assert!(
        String::from_utf8_lossy(&check.stdout).contains("cycle"),
        "the cycle was not repaired away: {}",
        String::from_utf8_lossy(&check.stdout)
    );
}

#[test]
fn link_repin_refuses_a_preexisting_self_pin_before_any_write() {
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
            "Self",
            "--tail",
            &leaf,
            "--head",
            &leaf,
        ],
    );
    let mut value = record(&dir, &connector);
    value["tail"] = json!([{"id": connector.as_str(), "at": "b".repeat(64)}]);
    fs::write(node_path(&dir, &connector), canonical(&value).as_bytes())
        .expect("hand-written self pin");
    let before = snapshot(dir.path());

    assert_refusal_unchanged(
        &dir,
        &["link", connector.as_str(), "--repin"],
        &["self", connector.as_str()],
        &before,
    );
}

#[cfg(unix)]
#[test]
fn show_non_utf8_prose_goes_through_the_shared_stdout_envelope_on_a_broken_pipe() {
    use std::os::fd::{FromRawFd, IntoRawFd};
    use std::os::unix::net::UnixStream;
    use std::process::Stdio;

    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("raw.bin"), b"\xff\xfe not UTF-8\n").expect("raw prose source");
    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Raw",
            "--rationale",
            "raw.bin",
        ],
    );

    // A reader gone before the first byte is the milestone-6 broken-pipe case. The UTF-8 path
    // goes through Reply::raw and keeps exit 0 with a silent stderr; the local byte writer does
    // not, which is the defect this assertion pins.
    let (writer, reader) = UnixStream::pair().expect("socket pair");
    drop(reader);
    let stdout = unsafe { Stdio::from(std::fs::File::from_raw_fd(writer.into_raw_fd())) };
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_deccy"))
        .current_dir(dir.path())
        .args(["show", id.as_str(), "--rationale"])
        .stdout(stdout)
        .stderr(Stdio::piped())
        .output()
        .expect("run deccy with a closed consumer");

    assert_eq!(
        code(&output),
        0,
        "a vanished consumer keeps the success code: {output:?}"
    );
    assert!(
        output.stderr.is_empty(),
        "a vanished consumer suppresses the payload: {output:?}"
    );
}

#[cfg(unix)]
#[test]
fn show_rationale_keeps_a_success_on_a_closed_reader_for_both_utf8_and_raw_prose() {
    use std::os::fd::{FromRawFd, IntoRawFd};
    use std::os::unix::net::UnixStream;
    use std::process::Stdio;

    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    let cases: [(&str, &[u8]); 2] = [
        ("utf8", b"plain prose\n"),
        ("raw", b"\xff\xfe raw bytes \x00\n"),
    ];
    for (title, prose) in cases {
        let source = format!("{title}.bin");
        fs::write(dir.path().join(&source), prose).expect("prose source");
        let id = must_new(
            &dir,
            &[
                "new",
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                title,
                "--rationale",
                source.as_str(),
            ],
        );
        let normal = run(&dir, &["show", id.as_str(), "--rationale"]);
        assert_eq!(
            stdout(&normal),
            prose.to_vec(),
            "{title}: the normal payload is exact"
        );

        let (writer, reader) = UnixStream::pair().expect("socket pair");
        drop(reader); // the consumer is gone before deccy writes a byte
        let stdout = unsafe { Stdio::from(std::fs::File::from_raw_fd(writer.into_raw_fd())) };
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_deccy"))
            .current_dir(dir.path())
            .args(["show", id.as_str(), "--rationale"])
            .stdout(stdout)
            .stderr(Stdio::piped())
            .output()
            .expect("run deccy with a closed consumer");
        assert_eq!(
            code(&output),
            0,
            "{title}: a suppressed success is still 0: {output:?}"
        );
        assert!(
            output.stderr.is_empty(),
            "{title}: no refusal on stderr: {output:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn show_rationale_on_a_read_only_stdout_is_a_refusal_at_one() {
    use std::fs::File;
    use std::process::Stdio;

    let dir = TempDir::new().expect("TempDir");
    must_init(&dir);
    fs::write(dir.path().join("raw.bin"), b"\xff prose\n").expect("prose source");
    let id = must_new(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Raw",
            "--rationale",
            "raw.bin",
        ],
    );

    // This is EBADF on fd 1, not EPIPE: a real write error must be its own refusal, not a
    // suppressed success.
    let read_only = File::open("/dev/null").expect("a read-only fd 1");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_deccy"))
        .current_dir(dir.path())
        .args(["show", id.as_str(), "--rationale"])
        .stdout(Stdio::from(read_only))
        .stderr(Stdio::piped())
        .output()
        .expect("run deccy with an unwritable stdout");
    assert_eq!(code(&output), 1, "a write error is a refusal: {output:?}");
    assert!(
        output.stdout.is_empty(),
        "no payload was written: {output:?}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("could not write to stdout"), "{stderr:?}");
    assert!(!stderr.contains("panicked"), "{stderr:?}");
}

#[test]
fn list_json_carries_an_array_of_objects_with_the_five_fields() {
    let dir = TempDir::new().expect("TempDir");
    let (connector, tail, head) = two_end_fixture(&dir);

    let output = run(&dir, &["--json", "list"]);
    let envelope = json_success(&output, "list");
    let nodes = envelope["nodes"].as_array().expect("nodes is an array");
    assert_eq!(nodes.len(), 3, "two decisions and a connector");

    for node in nodes {
        let mut keys: Vec<&str> = node
            .as_object()
            .expect("a listed node is an object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            vec!["digest8", "id", "kind", "title", "type"],
            "exactly the five listed fields: {node}"
        );
        let id = node["id"].as_str().expect("id");
        let value = record(&dir, id);
        assert_eq!(node["kind"].as_str(), value["kind"].as_str());
        assert_eq!(node["type"].as_str(), value["type"].as_str());
        assert_eq!(node["title"].as_str(), value["title"].as_str());
        let digest = current_digest(&dir, id);
        assert_eq!(node["digest8"].as_str(), Some(&digest[..8]));
    }
    for id in [&connector, &tail, &head] {
        assert!(
            nodes
                .iter()
                .any(|node| node["id"].as_str() == Some(id.as_str())),
            "{id} is in the JSON array"
        );
    }
}
