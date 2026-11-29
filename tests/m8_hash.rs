//! `deccy hash` contract: the blob digest a script can compare against a claim, observed at the
//! process boundary.
//!
//! Every expected digest is recomputed here with the `blake3` crate alone, around the same
//! `deccy-blob\n` domain prefix, and `claim` is then asked for the same value: if the verb and the
//! store's own claim hashing ever drift apart, one of these tests fails. Nothing in this file
//! imports `deccy`.
//!
//! `hash` is a pure function of bytes, so most tests run in an empty `TempDir` with no `.deccy/`,
//! no `jj` and no `git`: needing a store to reach a hash would defeat the verb's purpose.

use std::fs;
use std::process::Output;

use assert_cmd::Command;
use serde_json::Value;
use tempfile::TempDir;

/// BLAKE3("deccy-blob\n" ‖ ∅), recomputed independently; the digest `claim --create` records.
const EMPTY_BLOB_HASH: &str = "b6aa9f3c176c3240c3f6eba3f3880e00d157e0d0c4388b7685e06faaccbfa630";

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

fn code(output: &Output) -> i32 {
    output
        .status
        .code()
        .unwrap_or_else(|| panic!("process terminated by a signal: {output:?}"))
}

fn ok(output: &Output) -> String {
    assert_eq!(code(output), 0, "a success exits 0: {output:?}");
    assert!(output.stderr.is_empty(), "a success is silent: {output:?}");
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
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
    for needle in needles {
        assert!(
            stderr.contains(needle),
            "{needle:?} missing from {stderr:?}"
        );
    }
    stderr
}

/// Exactly one newline-terminated JSON object on stdout.
fn one_json(output: &Output) -> Value {
    assert_eq!(code(output), 0, "a JSON answer exits 0: {output:?}");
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

/// The one digest these tests expect, computed with `blake3` alone.
fn blob(bytes: &[u8]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"deccy-blob\n");
    hasher.update(bytes);
    hasher.finalize().to_hex().to_string()
}

fn is_hex64(text: &str) -> bool {
    text.len() == 64
        && text
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

#[test]
fn a_file_hashes_to_the_blob_digest_beside_its_path() {
    let dir = TempDir::new().expect("TempDir");
    fs::write(dir.path().join("owned.rs"), b"fn main() {}\n").expect("write file");

    let text = ok(&run(&dir, &["hash", "owned.rs"]));
    let line = text.strip_suffix('\n').expect("newline-terminated");
    let (digest, path) = line.split_once("  ").expect("`hex  path`");
    assert_eq!(path, "owned.rs");
    assert_eq!(digest, blob(b"fn main() {}\n"));
    assert!(
        is_hex64(digest),
        "{digest:?} is 64 lowercase hex characters"
    );
    assert_eq!(text.lines().count(), 1);
}

#[test]
fn stdin_alone_prints_the_bare_digest() {
    let dir = TempDir::new().expect("TempDir");

    let text = ok(&run_stdin(&dir, &["hash"], b"hello\n"));
    assert_eq!(text, format!("{}\n", blob(b"hello\n")));

    let explicit = ok(&run_stdin(&dir, &["hash", "-"], b"hello\n"));
    assert_eq!(explicit, text, "`-` spells stdin exactly as no path does");

    let empty = ok(&run_stdin(&dir, &["hash"], b""));
    assert_eq!(empty, format!("{EMPTY_BLOB_HASH}\n"));
}

#[test]
fn several_sources_keep_argv_order_including_stdin() {
    let dir = TempDir::new().expect("TempDir");
    fs::write(dir.path().join("a.txt"), b"a").expect("write a");
    fs::write(dir.path().join("b.txt"), b"b").expect("write b");

    let text = ok(&run_stdin(&dir, &["hash", "a.txt", "-", "b.txt"], b"s"));
    assert_eq!(
        text.lines().collect::<Vec<_>>(),
        [
            format!("{}  a.txt", blob(b"a")),
            format!("{}  -", blob(b"s")),
            format!("{}  b.txt", blob(b"b")),
        ]
    );
}

#[test]
fn json_carries_one_path_and_hash_per_source_wherever_the_switch_is_written() {
    let dir = TempDir::new().expect("TempDir");
    fs::write(dir.path().join("a.txt"), b"a").expect("write a");
    fs::write(dir.path().join("b.txt"), b"b").expect("write b");

    let before = run(&dir, &["--json", "hash", "a.txt", "b.txt"]);
    let after = run(&dir, &["hash", "--json", "a.txt", "b.txt"]);
    assert_eq!(
        before.stdout, after.stdout,
        "the switch means the same either side"
    );

    let envelope = one_json(&before);
    assert_eq!(envelope["ok"], Value::Bool(true));
    assert_eq!(envelope["verb"], Value::String("hash".to_string()));
    assert_eq!(
        envelope["hashes"],
        serde_json::json!([
            {"path": "a.txt", "hash": blob(b"a")},
            {"path": "b.txt", "hash": blob(b"b")},
        ])
    );

    let stdin = one_json(&run_stdin(&dir, &["--json", "hash"], b"piped"));
    assert_eq!(
        stdin["hashes"],
        serde_json::json!([{"path": "-", "hash": blob(b"piped")}])
    );
}

#[test]
fn the_hash_is_the_claim_digest_the_store_records() {
    let dir = TempDir::new().expect("TempDir");
    ok(&run(&dir, &["init"]));
    fs::write(dir.path().join("owned.rs"), b"owned bytes\n").expect("write file");

    let id = ok(&run(
        &dir,
        &[
            "new",
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Own a file",
            "--claim",
            "owned.rs",
        ],
    ));
    let id = id.trim();

    let shown = one_json(&run(&dir, &["--json", "show", id]));
    assert_eq!(
        shown["record"]["claims"]["owned.rs"],
        Value::String(blob(b"owned bytes\n")),
        "the store and the verb agree on what a claim of these bytes is"
    );

    let hashed = ok(&run(&dir, &["hash", "owned.rs"]));
    assert_eq!(
        hashed,
        format!(
            "{}  owned.rs\n",
            shown["record"]["claims"]["owned.rs"]
                .as_str()
                .expect("a claim hash")
        )
    );
}

#[test]
fn a_missing_path_and_a_directory_are_refused_by_name_with_nothing_printed() {
    let dir = TempDir::new().expect("TempDir");
    refusal(
        &run(&dir, &["hash", "absent.txt"]),
        &["does not exist", "absent.txt"],
    );
    refusal(&run(&dir, &["hash", "."]), &["directory"]);
}

#[test]
fn stdin_asked_for_twice_is_refused() {
    let dir = TempDir::new().expect("TempDir");
    refusal(
        &run_stdin(&dir, &["hash", "-", "-"], b"unused"),
        &["stdin", "once"],
    );
}

#[test]
fn used_with_no_store_at_all() {
    let dir = TempDir::new().expect("TempDir");
    assert!(!dir.path().join(".deccy").exists());
    assert!(!dir.path().join(".git").exists());
    assert!(!dir.path().join(".jj").exists());
    fs::write(dir.path().join("plain.txt"), b"plain").expect("write file");

    let text = ok(&run_stdin(&dir, &["hash", "plain.txt", "-"], b"stdin"));
    assert_eq!(
        text.lines().collect::<Vec<_>>(),
        [
            format!("{}  plain.txt", blob(b"plain")),
            format!("{}  -", blob(b"stdin")),
        ]
    );
    assert!(!dir.path().join(".deccy").exists(), "hash creates no store");
}

#[test]
fn help_names_the_usage_and_the_two_short_flags() {
    let dir = TempDir::new().expect("TempDir");
    let text = ok(&run(&dir, &["help", "hash"]));
    assert!(text.contains("deccy hash"), "{text}");
    assert!(text.contains("usage: deccy hash"), "{text}");
    assert!(text.contains("-h"), "{text}");
    assert!(text.contains("-j"), "{text}");

    let own = ok(&run(&dir, &["hash", "--help"]));
    assert!(own.contains("usage: deccy hash"), "{own}");
}
