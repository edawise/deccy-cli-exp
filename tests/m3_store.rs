//! Milestone 3: the store is two plain files per node, behind `deccy::store`.
//!
//! Everything here works inside a fresh `TempDir`: no test reads the process working directory and
//! no test touches the repository's own `.deccy/`. The refusal helpers never require `T: Debug`,
//! because `Node` is not part of that contract.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use deccy::canonical::{blob_digest, parse as parse_json};
use deccy::record::{Kind, Pin, Record};
use deccy::refusal::Refusal;
use deccy::store::{self, Node};
use tempfile::TempDir;

const A: &str = "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp";
const B: &str = "zvynlyossromryrnolqmnryrsowlmpuz";
const C: &str = "qonutznvlyssluxyzysswxltlztxlwro";
const D: &str = "tyownrszynztqnquoyvrkskpuqqzloyy";

/// `unwrap_err` would need `T: Debug`; the frozen API does not promise that for `Node`.
trait RefusalResult<T> {
    fn refusal(self) -> Refusal;
}

impl<T> RefusalResult<T> for Result<T, Refusal> {
    fn refusal(self) -> Refusal {
        match self {
            Ok(_) => panic!("expected a refusal"),
            Err(error) => error,
        }
    }
}

trait OrPanic<T> {
    fn or_panic(self, context: &str) -> T;
}

impl<T, E: std::fmt::Display> OrPanic<T> for Result<T, E> {
    fn or_panic(self, context: &str) -> T {
        match self {
            Ok(value) => value,
            Err(error) => panic!("{context}: {error}"),
        }
    }
}

fn tempdir() -> TempDir {
    TempDir::new().or_panic("make a TempDir")
}

fn deccy_dir(root: &Path) -> PathBuf {
    root.join(store::DIR)
}

fn refusal_text(error: &Refusal) -> String {
    format!("{}\n{}", error.reason, error.evidence.join("\n"))
}

/// A refusal must name the offending thing and render in the house style.
fn assert_refusal_names(error: &Refusal, needle: &str) {
    assert!(
        error.to_string().starts_with("deccy: "),
        "bad refusal rendering: {error}"
    );
    let all = refusal_text(error);
    assert!(
        all.contains(needle),
        "refusal did not name {needle:?}: {error}"
    );
}

fn assert_refusal_kind(error: &Refusal, path: &Path, kind_words: &[&str]) {
    assert_refusal_names(error, &path.display().to_string());
    let lower = refusal_text(error).to_lowercase();
    assert!(
        kind_words.iter().any(|word| lower.contains(word)),
        "refusal did not name the kind ({kind_words:?}): {error}"
    );
}

/// Sorted entry names of one directory; a leftover temp file would show up here.
fn names(dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(dir)
        .or_panic(&format!("read_dir {}", dir.display()))
        .map(|entry| {
            entry
                .or_panic("directory entry")
                .file_name()
                .into_string()
                .unwrap_or_else(|name| panic!("non-UTF-8 entry {name:?}"))
        })
        .collect();
    found.sort();
    found
}

/// Full tree of paths → bytes (files) or `None` (directories), for "left untouched" checks.
fn tree(base: &Path, at: &Path, out: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
    for entry in fs::read_dir(at).or_panic(&format!("read_dir {}", at.display())) {
        let entry = entry.or_panic("directory entry");
        let path = entry.path();
        let relative = path
            .strip_prefix(base)
            .or_panic("strip_prefix")
            .to_path_buf();
        let kind = entry.file_type().or_panic("file_type");
        if kind.is_dir() {
            out.insert(relative, None);
            tree(base, &path, out);
        } else if kind.is_file() {
            out.insert(relative, Some(fs::read(&path).or_panic("read file")));
        } else {
            panic!("unexpected file type at {}", path.display());
        }
    }
}

fn snapshot_tree(base: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    tree(base, base, &mut out);
    out
}

fn kind_str(kind: &Kind) -> &'static str {
    match kind {
        Kind::Decision => "decision",
        Kind::Connector => "connector",
    }
}

fn pin_pairs(pins: &[Pin]) -> Vec<(&str, &str)> {
    pins.iter()
        .map(|pin| (pin.id.as_str(), pin.at.as_str()))
        .collect()
}

fn assert_same_record(expected: &Record, actual: &Record) {
    assert_eq!(expected.id, actual.id);
    assert_eq!(kind_str(&expected.kind), kind_str(&actual.kind));
    assert_eq!(expected.kind_type, actual.kind_type);
    assert_eq!(expected.rationale, actual.rationale);
    assert_eq!(expected.title, actual.title);
    assert_eq!(expected.claims, actual.claims);
    assert_eq!(pin_pairs(&expected.head), pin_pairs(&actual.head));
    assert_eq!(pin_pairs(&expected.tail), pin_pairs(&actual.tail));
}

fn node(id: &str, pointer: Option<&str>, rationale: Option<&[u8]>) -> Node {
    let record = Record::new(
        BTreeMap::new(),
        id.to_string(),
        Kind::Decision,
        "text",
        pointer.map(str::to_string),
        format!("Decision {id}"),
        vec![],
        vec![],
    )
    .or_panic("make record");
    Node {
        record,
        rationale: rationale.map(<[u8]>::to_vec),
    }
}

const FORMAT_BYTES: &str = "deccy-cli-exp 1\n";

#[test]
fn init_creates_exactly_the_three_directories_and_the_format_file() {
    let temp = tempdir();
    let root = temp.path();

    assert_eq!(store::DIR, ".deccy");
    assert_eq!(store::NODES, "nodes");
    assert_eq!(store::RATIONALE, "rationale");
    assert_eq!(store::FORMAT, "format");
    assert_eq!(store::FORMAT_LINE, FORMAT_BYTES);

    store::init(root).or_panic("init");

    let deccy = deccy_dir(root);
    assert!(deccy.is_dir(), "{} is not a directory", deccy.display());
    assert!(deccy.join(store::NODES).is_dir());
    assert!(deccy.join(store::RATIONALE).is_dir());
    assert_eq!(names(root), vec![store::DIR.to_string()]);
    assert_eq!(
        names(&deccy),
        vec![
            store::FORMAT.to_string(),
            store::NODES.to_string(),
            store::RATIONALE.to_string(),
        ]
    );
    assert_eq!(
        fs::read(deccy.join(store::FORMAT)).or_panic("read format"),
        store::FORMAT_LINE.as_bytes().to_vec()
    );
}

#[test]
fn init_twice_refuses_naming_deccy_and_the_remedy_and_leaves_the_store_untouched() {
    let temp = tempdir();
    let root = temp.path();
    store::init(root).or_panic("first init");
    let before = snapshot_tree(root);

    let error = store::init(root).refusal();
    let text = refusal_text(&error);
    let lower = text.to_lowercase();
    assert!(lower.contains(store::DIR), "no .deccy in {text}");
    assert!(
        lower.contains("remove")
            || lower.contains("delete")
            || lower.contains("move")
            || lower.contains("reuse")
            || lower.contains("rm "),
        "no remedy in {text}"
    );

    assert_eq!(
        snapshot_tree(root),
        before,
        "the refused init changed the store"
    );
    assert_eq!(
        fs::read(deccy_dir(root).join(store::FORMAT)).or_panic("read format"),
        FORMAT_BYTES.as_bytes().to_vec()
    );
}

#[test]
fn init_refuses_a_file_named_deccy_and_leaves_vcs_directories_untouched() {
    let temp = tempdir();
    let root = temp.path();
    fs::write(deccy_dir(root), b"not a store").or_panic("write .deccy file");
    fs::create_dir(root.join(".git")).or_panic("create .git");
    fs::write(root.join(".git/config"), b"[core]\n").or_panic("git config");
    fs::create_dir(root.join(".jj")).or_panic("create .jj");
    fs::write(root.join(".jj/marker"), b"jj").or_panic("jj marker");
    let before = snapshot_tree(root);

    let error = store::init(root).refusal();
    assert_refusal_names(&error, &deccy_dir(root).display().to_string());
    assert_eq!(
        snapshot_tree(root),
        before,
        "the refused init changed something"
    );
    assert_eq!(
        fs::read(deccy_dir(root)).or_panic("read .deccy file"),
        b"not a store".to_vec()
    );
}

#[test]
fn node_path_is_root_deccy_nodes_id_json() {
    let temp = tempdir();
    let root = temp.path();
    let expected = root
        .join(store::DIR)
        .join(store::NODES)
        .join(format!("{A}.json"));
    assert_eq!(store::node_path(root, A), expected);
    assert!(store::node_path(root, A).starts_with(root));
    assert_eq!(
        store::node_path(root, A)
            .extension()
            .and_then(|ext| ext.to_str()),
        Some("json")
    );
    assert_ne!(store::node_path(root, A), store::node_path(root, B));
}

#[test]
fn write_then_read_a_node_without_rationale_writes_only_the_record() {
    let temp = tempdir();
    let root = temp.path();
    store::init(root).or_panic("init");

    let expected = node(A, None, None);
    let pretty = expected.record.pretty().or_panic("pretty");
    store::write_node(root, &expected).or_panic("write");

    let record_path = store::node_path(root, A);
    assert_eq!(
        fs::read(&record_path).or_panic("read record file"),
        pretty.as_bytes().to_vec(),
        "the record file must be exactly record.pretty()"
    );
    assert_eq!(
        store::read_record_bytes(root, A).or_panic("read_record_bytes"),
        pretty.as_bytes().to_vec()
    );

    // The bytes on disk are a complete, strict record — not a truncated rename target.
    let value = parse_json(pretty.as_bytes()).or_panic("parse record");
    let reparsed = Record::from_value(&value).or_panic("from_value");
    assert_same_record(&expected.record, &reparsed);

    assert_eq!(
        names(&deccy_dir(root).join(store::NODES)),
        vec![format!("{A}.json")]
    );
    assert!(names(&deccy_dir(root).join(store::RATIONALE)).is_empty());

    let read = store::read_node(root, A).or_panic("read_node");
    assert_same_record(&expected.record, &read.record);
    assert_eq!(read.rationale, None);
    assert_eq!(
        fs::read(deccy_dir(root).join(store::FORMAT)).or_panic("read format"),
        FORMAT_BYTES.as_bytes().to_vec()
    );
}

#[test]
fn rationale_bytes_survive_byte_for_byte_non_utf8_and_empty() {
    let temp = tempdir();
    let root = temp.path();
    store::init(root).or_panic("init");

    let prose = [0x00u8, 0xff, 0x80, b'\n', 0xfe, 0x7f];
    let binary_pointer = format!("rationale/{A}.bin");
    let binary = node(A, Some(&binary_pointer), Some(&prose));
    store::write_node(root, &binary).or_panic("write binary rationale");

    // No extension at all: the rationale's name and extension are the author's choice.
    let bare_pointer = format!("rationale/{B}");
    let empty: [u8; 0] = [];
    let bare = node(B, Some(&bare_pointer), Some(&empty));
    store::write_node(root, &bare).or_panic("write empty rationale");

    let read = store::read_node(root, A).or_panic("read binary node");
    assert_same_record(&binary.record, &read.record);
    assert_eq!(read.rationale, Some(prose.to_vec()));
    assert_eq!(
        fs::read(deccy_dir(root).join(&binary_pointer)).or_panic("read prose file"),
        prose.to_vec()
    );

    let read = store::read_node(root, B).or_panic("read empty node");
    assert_same_record(&bare.record, &read.record);
    assert_eq!(
        read.rationale,
        Some(Vec::new()),
        "an empty file is Some(b\"\")"
    );
    assert!(deccy_dir(root).join(&bare_pointer).is_file());
    assert_eq!(
        fs::read(deccy_dir(root).join(&bare_pointer)).or_panic("read empty prose"),
        Vec::<u8>::new()
    );
}

#[test]
fn a_missing_rationale_pointer_is_refused_by_path_and_the_record_stays_readable() {
    let temp = tempdir();
    let root = temp.path();
    store::init(root).or_panic("init");

    let pointer = format!("rationale/{C}.md");
    let written = node(C, Some(&pointer), None);
    let pretty = written.record.pretty().or_panic("pretty");
    fs::create_dir_all(deccy_dir(root).join(store::NODES)).or_panic("nodes dir");
    fs::write(store::node_path(root, C), pretty.as_bytes()).or_panic("write pointer only");
    assert!(!deccy_dir(root).join(&pointer).exists());

    let error = store::read_node(root, C).refusal();
    assert_refusal_names(&error, &pointer);
    assert_refusal_names(&error, &format!("{C}.md"));
    assert_refusal_names(
        &error,
        &deccy_dir(root).join(&pointer).display().to_string(),
    );
    assert_eq!(
        store::read_record_bytes(root, C).or_panic("read_record_bytes"),
        pretty.as_bytes().to_vec(),
        "the pointer is readable even though its rationale is missing"
    );
}

#[test]
fn rewriting_a_node_replaces_both_files_without_leaving_a_stale_rationale() {
    let temp = tempdir();
    let root = temp.path();
    store::init(root).or_panic("init");
    let rationale_dir = deccy_dir(root).join(store::RATIONALE);

    let old_pointer = format!("rationale/{A}.md");
    let new_pointer = format!("rationale/{A}.txt");
    let old_path = deccy_dir(root).join(&old_pointer);
    let new_path = deccy_dir(root).join(&new_pointer);

    store::write_node(root, &node(A, Some(&old_pointer), Some(b"old prose")))
        .or_panic("first write");
    assert_eq!(
        fs::read(&old_path).or_panic("old prose"),
        b"old prose".to_vec()
    );

    let replacement = node(A, Some(&new_pointer), Some(b"new prose"));
    let replacement_bytes = replacement.record.pretty().or_panic("new pretty");
    store::write_node(root, &replacement).or_panic("rewrite");

    let read = store::read_node(root, A).or_panic("read after rewrite");
    assert_same_record(&replacement.record, &read.record);
    assert_eq!(read.rationale, Some(b"new prose".to_vec()));
    assert_eq!(
        store::read_record_bytes(root, A).or_panic("read_record_bytes"),
        replacement_bytes.as_bytes().to_vec()
    );
    assert!(
        !old_path.exists(),
        "the old rationale must not be left behind"
    );
    assert_eq!(
        fs::read(&new_path).or_panic("new prose"),
        b"new prose".to_vec()
    );
    assert_eq!(names(&rationale_dir), vec![format!("{A}.txt")]);

    // Dropping the pointer must drop the prose too: null is not an empty second spelling.
    let bare = node(A, None, None);
    store::write_node(root, &bare).or_panic("drop the pointer");
    let read = store::read_node(root, A).or_panic("read after dropping prose");
    assert_same_record(&bare.record, &read.record);
    assert_eq!(read.rationale, None);
    assert!(!new_path.exists());
    assert!(names(&rationale_dir).is_empty());
}

#[test]
fn a_failed_rationale_write_cannot_create_a_record() {
    let temp = tempdir();
    let root = temp.path();
    store::init(root).or_panic("init");

    let pointer = format!("rationale/{A}.md");
    // A directory at the rationale path makes the rationale write fail before the record is due.
    fs::create_dir(deccy_dir(root).join(&pointer)).or_panic("blocking directory");
    let blocked = node(A, Some(&pointer), Some(b"never written"));
    let error = store::write_node(root, &blocked).refusal();
    assert_refusal_names(&error, &pointer);

    assert!(
        !store::node_path(root, A).exists(),
        "no half record was created"
    );
    assert!(
        names(&deccy_dir(root).join(store::NODES)).is_empty(),
        "no record or temp record was created"
    );
    let _ = store::read_node(root, A).refusal();
}

#[test]
fn a_failed_rationale_write_leaves_an_existing_record_byte_identical() {
    let temp = tempdir();
    let root = temp.path();
    store::init(root).or_panic("init");

    let good_pointer = format!("rationale/{C}.md");
    let good = node(C, Some(&good_pointer), Some(b"good prose"));
    store::write_node(root, &good).or_panic("first write");
    let good_record = fs::read(store::node_path(root, C)).or_panic("read good record");

    let bad_pointer = format!("rationale/{C}.bad");
    fs::create_dir(deccy_dir(root).join(&bad_pointer)).or_panic("blocking directory");
    let replacement = node(C, Some(&bad_pointer), Some(b"bad prose"));
    let error = store::write_node(root, &replacement).refusal();
    assert_refusal_names(&error, &bad_pointer);

    assert_eq!(
        fs::read(store::node_path(root, C)).or_panic("read record after failure"),
        good_record,
        "a failed rewrite must not touch the complete record"
    );
    assert_eq!(
        names(&deccy_dir(root).join(store::NODES)),
        vec![format!("{C}.json")]
    );
    assert_eq!(
        fs::read(deccy_dir(root).join(&good_pointer)).or_panic("old prose"),
        b"good prose".to_vec()
    );

    // A later successful rewrite still lands both files and leaves no temp behind.
    let final_pointer = format!("rationale/{C}.txt");
    let final_node = node(C, Some(&final_pointer), Some(b"final prose"));
    let final_bytes = final_node.record.pretty().or_panic("final pretty");
    store::write_node(root, &final_node).or_panic("final write");
    assert_eq!(
        fs::read(store::node_path(root, C)).or_panic("final record"),
        final_bytes.as_bytes().to_vec()
    );
    assert_eq!(
        names(&deccy_dir(root).join(store::NODES)),
        vec![format!("{C}.json")],
        "the temp record file must be gone after a successful write"
    );
    assert_eq!(
        fs::read(deccy_dir(root).join(&final_pointer)).or_panic("final prose"),
        b"final prose".to_vec()
    );
    assert!(!deccy_dir(root).join(&good_pointer).exists());
    assert!(!deccy_dir(root).join(&bad_pointer).is_file());
}

#[test]
fn a_failed_record_write_never_exposes_a_partial_node() {
    let temp = tempdir();
    let root = temp.path();
    store::init(root).or_panic("init");

    // The record destination itself cannot be replaced by a file; the write must refuse and no
    // `<id>.json` file may appear. Whether an orphan rationale got written is not asserted.
    fs::create_dir(store::node_path(root, D)).or_panic("blocking record directory");
    let blocked = node(D, Some(&format!("rationale/{D}.md")), Some(b"prose"));
    let _ = store::write_node(root, &blocked).refusal();
    assert!(store::node_path(root, D).is_dir());
    assert!(!store::node_path(root, D).is_file());
    assert_eq!(
        names(&deccy_dir(root).join(store::NODES)),
        vec![format!("{D}.json")],
        "no temp node file was left behind"
    );
    let _ = store::read_node(root, D).refusal();
}

#[test]
fn read_node_parses_strictly_accepts_a_hand_written_pin_and_refuses_bad_ids() {
    let temp = tempdir();
    let root = temp.path();
    store::init(root).or_panic("init");
    let path = store::node_path(root, A);

    // The store's read path must go through the strict parser, not just serde_json::Value.
    let base = format!(
        r#"{{"claims":{{}},"id":"{A}","kind":"decision","rationale":null,"title":"T","type":"text"}}"#
    );
    let duplicate = base.replacen(
        &format!("\"id\":\"{A}\""),
        &format!("\"id\":\"{A}\",\"id\":\"{A}\""),
        1,
    );
    let float = base.replacen("\"claims\":{}", "\"claims\":{\"src/x\":0.5}", 1);
    let unknown = base.replacen(
        "\"type\":\"text\"",
        "\"type\":\"text\",\"supersedes\":[]",
        1,
    );
    assert_ne!(duplicate, base);
    assert_ne!(float, base);
    assert_ne!(unknown, base);

    let cases: [(&str, &[&str]); 3] = [
        (duplicate.as_str(), &["strict JSON", "duplicate key"]),
        (float.as_str(), &["strict JSON", "floating-point"]),
        (unknown.as_str(), &["unknown field", "supersedes"]),
    ];
    for (text, needles) in cases {
        fs::write(&path, text.as_bytes()).or_panic("write bad record");
        let error = store::read_node(root, A).refusal();
        for needle in needles {
            assert_refusal_names(&error, needle);
        }
    }
    // A bad record does not stop read_record_bytes from showing the bytes as they are.
    assert_eq!(
        store::read_record_bytes(root, A).or_panic("raw bytes"),
        unknown.as_bytes().to_vec()
    );

    // A human-written unpinned end is readable (the stricter writer refuses it).
    let mut connector = Record::new(
        BTreeMap::new(),
        A,
        Kind::Connector,
        "ears",
        None,
        "Check the store",
        vec![Pin::new(B, "a".repeat(64))],
        vec![Pin::new(C, "b".repeat(64))],
    )
    .or_panic("make connector");
    connector.head[0].at = "current".to_string();
    let value = connector.to_value().or_panic("connector value");
    let hand_written = serde_json::to_string(&value).or_panic("render connector");
    fs::write(&path, hand_written.as_bytes()).or_panic("write hand-written pin");
    let read = store::read_node(root, A).or_panic("read hand-written pin");
    assert_same_record(&connector, &read.record);
    assert_eq!(read.record.head[0].at, "current");
    assert_eq!(read.rationale, None);

    // A bad id is refused by name before any path is built from it, on both read paths.
    let invalid = "a".repeat(32);
    for bad in ["not-an-id", "../escape", invalid.as_str()] {
        for error in [
            store::read_node(root, bad).refusal(),
            store::read_record_bytes(root, bad).refusal(),
        ] {
            assert_refusal_names(&error, bad);
            assert_refusal_names(&error, "not a node id");
        }
    }
}

#[test]
fn ids_lists_sorted_node_ids_and_refuses_a_stray_filename() {
    let temp = tempdir();
    let root = temp.path();
    store::init(root).or_panic("init");
    let nodes = deccy_dir(root).join(store::NODES);

    for id in [C, A, D] {
        store::write_node(root, &node(id, None, None)).or_panic("write node");
    }
    assert_eq!(store::ids(root).or_panic("ids"), vec![A, C, D]);

    let stray = "README.txt";
    fs::write(nodes.join(stray), b"not a record").or_panic("write stray file");
    let error = store::ids(root).refusal();
    assert_refusal_names(&error, stray);
}

#[test]
fn snapshot_claim_hashes_the_whole_file_and_changes_when_it_is_edited() {
    let temp = tempdir();
    let path = temp.path().join("artifact.bin");
    let bytes = b"first version\nsecond line";
    fs::write(&path, bytes).or_panic("write artifact");

    let first = store::snapshot_claim(&path).or_panic("snapshot");
    assert_eq!(first, blob_digest(bytes));
    assert!(deccy::canonical::is_hash(&first));

    fs::write(&path, b"edited").or_panic("edit artifact");
    let second = store::snapshot_claim(&path).or_panic("snapshot after edit");
    assert_ne!(
        second, first,
        "the digest must describe the bytes now there"
    );
    assert_eq!(second, blob_digest(b"edited"));
}

#[test]
fn snapshot_claim_hashes_an_empty_file() {
    let temp = tempdir();
    let path = temp.path().join("empty.bin");
    fs::write(&path, b"").or_panic("write empty file");
    assert_eq!(
        store::snapshot_claim(&path).or_panic("snapshot"),
        blob_digest(b"")
    );
}

#[test]
fn snapshot_claim_refuses_a_missing_path_by_name_without_creating_it() {
    let temp = tempdir();
    let missing = temp.path().join("absent.bin");
    assert!(!missing.exists());

    let error = store::snapshot_claim(&missing).refusal();
    assert_refusal_names(&error, &missing.display().to_string());
    assert!(
        !missing.exists(),
        "a failed snapshot must not invent a file"
    );
}

#[test]
fn snapshot_claim_refuses_a_symlink_by_kind() {
    let temp = tempdir();
    let target = temp.path().join("target.bin");
    let alias = temp.path().join("alias.bin");
    fs::write(&target, b"real bytes").or_panic("write target");
    std::os::unix::fs::symlink(&target, &alias).or_panic("symlink");

    let error = store::snapshot_claim(&alias).refusal();
    assert_refusal_kind(&error, &alias, &["symlink", "symbolic link"]);
}

#[test]
fn snapshot_claim_refuses_a_directory_by_kind() {
    let temp = tempdir();
    let folder = temp.path().join("folder");
    fs::create_dir(&folder).or_panic("create directory");

    let error = store::snapshot_claim(&folder).refusal();
    assert_refusal_kind(&error, &folder, &["directory"]);
}
