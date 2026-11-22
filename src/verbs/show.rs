//! `deccy show <id> [--rationale] [--json]`: the record or the prose, never a re-rendering.
//!
//! Human mode is a byte-exact passthrough. The record is read with [`store::read_record_bytes`]
//! and printed as it lies on disk, so a hand-reformatted file is shown exactly as hand-reformatted
//! and a whitespace change cannot make `show` disagree with the file. Prose is read from the
//! record's pointer as bytes, with no UTF-8 or extension assumption: `.md`, `.txt`, a binary blob
//! and an empty file are all the same pointer, and their bytes are what the reader sees.
//!
//! The one shared seam is [`Reply::raw_bytes`]: records and prose, UTF-8 or not, all go through it
//! unchanged in human mode, and nothing is written to the store. Under `--json` the record is a
//! parsed `record` fact and prose is a `rationale` string fact. Prose that cannot be a string is
//! refused there, naming the rationale, because a JSON envelope cannot carry arbitrary bytes.
//!
//! Every id is resolved through [`ids::resolve`] against the ids actually on disk, and every
//! pointer is checked as a normalised path whose components are not symlinks, so no read can
//! escape the store root.

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::canonical;
use crate::flags::{Alias, Flags};
use crate::ids;
use crate::record;
use crate::refusal::Refusal;
use crate::store;
use crate::Reply;

/// `show` has no valued flags; these three switches are all it accepts.
const VALUED: &[&str] = &[];
const SWITCHES: &[&str] = &["rationale", "help", "json"];

/// Short spellings for this verb's flags; help reads the same table.
pub const SHORT: &[Alias] = &[
    Alias::switch("-r", "rationale"),
    Alias::switch("-h", "help"),
    Alias::switch("-j", "json"),
];

/// Parse argv and answer either in the JSON envelope or with the exact bytes on disk.
pub fn run(args: &[String]) -> Result<Reply, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    if flags.has("help") {
        return Ok(Reply::help("show").line("usage: deccy show <id> [--rationale] [--json]"));
    }
    apply(
        Path::new("."),
        flags.positionals(),
        flags.has("rationale"),
        flags.has("json"),
    )
}

/// Resolve, read and answer. Kept separate from argv syntax so a test can point it at an isolated
/// store root. Nothing here writes: every refusal leaves the tree byte-identical.
fn apply(
    root: &Path,
    positionals: &[String],
    rationale: bool,
    json: bool,
) -> Result<Reply, Refusal> {
    let prefix = match positionals {
        [one] => one.as_str(),
        [] => {
            return Err(Refusal::new("show needs a node id")
                .with_evidence("usage: deccy show <id> [--rationale] [--json]"))
        }
        [_, extra, ..] => {
            return Err(Refusal::new("show takes one node id")
                .with_evidence(format!("unexpected: {extra:?}"))
                .with_evidence("usage: deccy show <id> [--rationale] [--json]"))
        }
    };

    check_store_dirs(root, &[store::DIR, store::NODES])?;
    let on_disk = store::ids(root)?;
    let items: Vec<(String, ())> = on_disk.into_iter().map(|id| (id, ())).collect();
    let (id, _) = ids::resolve(prefix, &items)?;
    let bytes = store::read_record_bytes(root, id)?;

    if json {
        let value = canonical::parse(&bytes)?;
        let mut reply = Reply::new("show").fact("record", value.clone());
        if rationale {
            let pointer = pointer_of(&value, id)?;
            let prose = read_rationale(root, &pointer, id)?;
            let text = std::str::from_utf8(&prose).map_err(|error| {
                Refusal::new(format!("node {id} has rationale that is not UTF-8"))
                    .with_evidence(format!("rationale pointer: {pointer}"))
                    .with_evidence(format!(
                        "utf-8 error at byte {}: {error}",
                        error.valid_up_to()
                    ))
                    .with_evidence(
                        "a JSON fact carries a string; use `show` without --json for bytes",
                    )
            })?;
            reply = reply.fact("rationale", Value::String(text.to_string()));
        }
        return Ok(reply);
    }

    // Human prose is a byte passthrough whatever those bytes are: both UTF-8 and non-UTF-8
    // records and prose use the shared raw-bytes seam, so broken pipes and write errors are
    // handled by the same envelope as every other verb.
    if !rationale {
        return Ok(Reply::new("show").raw_bytes(bytes));
    }
    let value = canonical::parse(&bytes)?;
    let pointer = pointer_of(&value, id)?;
    Ok(Reply::new("show").raw_bytes(read_rationale(root, &pointer, id)?))
}

/// The `rationale` field of a parsed record: `null` means there is nothing to show. A missing or
/// wrongly typed field is a refusal naming both the id and the field, never a guessed absence.
fn pointer_of(value: &Value, id: &str) -> Result<String, Refusal> {
    let field = value.get("rationale").ok_or_else(|| {
        Refusal::new(format!("node {id} has no rationale field"))
            .with_evidence("rationale: field is missing")
            .with_evidence("a record always carries rationale: null when unwritten")
    })?;
    let pointer = match field {
        Value::String(text) => text.clone(),
        Value::Null => {
            return Err(Refusal::new(format!("node {id} has no rationale to show"))
                .with_evidence("rationale: null")
                .with_evidence("write the prose with `deccy rationale` before showing it"))
        }
        other => {
            return Err(
                Refusal::new(format!("node {id} has a rationale that is not a path"))
                    .with_evidence(format!("rationale: {other}"))
                    .with_evidence("a rationale is a path string or null"),
            )
        }
    };
    record::check_rationale_path(&pointer)
        .map_err(|error| error.with_evidence(format!("node: {id}")))?;
    Ok(pointer)
}

/// Read the bytes a normalised pointer names. Every component from `.deccy/` down to the file is
/// inspected with `symlink_metadata`, so an alias cannot redirect the read outside the store.
fn read_rationale(root: &Path, pointer: &str, id: &str) -> Result<Vec<u8>, Refusal> {
    let mut path = root.join(store::DIR);
    let parts: Vec<&str> = pointer.split('/').collect();
    for (index, part) in parts.iter().enumerate() {
        path.push(part);
        let metadata = fs::symlink_metadata(&path).map_err(|error| {
            Refusal::new(format!("could not inspect rationale for node {id}"))
                .with_evidence(format!("rationale pointer: {pointer}"))
                .with_evidence(format!("path: {}", path.display()))
                .with_evidence(format!("cause: {error}"))
        })?;
        if metadata.file_type().is_symlink() {
            return Err(Refusal::new(format!(
                "rationale for node {id} is a symlink, not a regular file"
            ))
            .with_evidence(format!("rationale pointer: {pointer}"))
            .with_evidence(format!("path: {}", path.display()))
            .with_evidence("show never follows a symlink out of the store root"));
        }
        if index + 1 == parts.len() {
            if !metadata.is_file() {
                return Err(
                    Refusal::new(format!("rationale for node {id} is not a regular file"))
                        .with_evidence(format!("rationale pointer: {pointer}"))
                        .with_evidence(format!("path: {}", path.display())),
                );
            }
        } else if !metadata.is_dir() {
            return Err(Refusal::new(format!(
                "rationale for node {id} has a parent that is not a directory"
            ))
            .with_evidence(format!("rationale pointer: {pointer}"))
            .with_evidence(format!("path: {}", path.display())));
        }
    }
    fs::read(&path).map_err(|error| {
        Refusal::new(format!("could not read rationale for node {id}"))
            .with_evidence(format!("rationale pointer: {pointer}"))
            .with_evidence(format!("path: {}", path.display()))
            .with_evidence(format!("cause: {error}"))
    })
}

/// Check the directories a verb assembles itself before any path under them is read. The graph
/// and store check the final file; this refuses an alias in the directories above it.
fn check_store_dirs(root: &Path, names: &[&str]) -> Result<(), Refusal> {
    let mut current = root.to_path_buf();
    for name in names {
        current.push(name);
        let metadata = fs::symlink_metadata(&current).map_err(|error| {
            Refusal::new(format!("could not inspect {}", current.display()))
                .with_evidence(format!("path: {}", current.display()))
                .with_evidence(format!("cause: {error}"))
        })?;
        if metadata.file_type().is_symlink() {
            return Err(Refusal::new(format!(
                "{} is a symlink, not a store directory",
                current.display()
            ))
            .with_evidence(format!("path: {}", current.display()))
            .with_evidence("show never follows a symlink out of the store root"));
        }
        if !metadata.is_dir() {
            return Err(
                Refusal::new(format!("{} is not a directory", current.display()))
                    .with_evidence(format!("path: {}", current.display())),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use serde_json::{json, Value};
    use tempfile::TempDir;

    use super::*;
    use crate::record::{Kind, Record};
    use crate::store::Node;

    const ID: &str = "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp";

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn decision(pointer: Option<&str>) -> Node {
        let record = Record::new(
            BTreeMap::new(),
            ID,
            Kind::Decision,
            "text",
            pointer.map(str::to_string),
            "Show me",
            vec![],
            vec![],
        )
        .expect("valid record");
        Node {
            record,
            rationale: None,
        }
    }

    fn refusal<T>(result: Result<T, Refusal>) -> Refusal {
        match result {
            Ok(_) => panic!("expected a refusal"),
            Err(error) => error,
        }
    }

    fn store_with_record(bytes: &[u8]) -> TempDir {
        let temp = TempDir::new().expect("TempDir");
        store::init(temp.path()).expect("init");
        fs::write(store::node_path(temp.path(), ID), bytes).expect("record bytes");
        temp
    }

    #[test]
    fn help_is_an_answer_without_a_store() {
        let reply = run(&args(&["--help"])).expect("help");
        let text = crate::render_reply(reply, false).expect("render help");
        assert_eq!(text, "usage: deccy show <id> [--rationale] [--json]\n");
    }

    #[test]
    fn valid_utf8_bytes_go_through_the_raw_seam_unchanged() {
        let reformatted = b"{\n\"title\":\"Odd spacing\",\"id\":\"ktvsvszpzoxlzrsoqpvsuztsstmyvqvp\",\"kind\":\"decision\",\"type\":\"text\",\"rationale\":null,\"claims\":{}}\n";
        let temp = store_with_record(reformatted);
        let positionals = vec![ID.to_string()];
        let reply = apply(temp.path(), &positionals, false, false).expect("show");
        let bytes = crate::render_payload(reply, false).expect("human bytes");
        assert_eq!(bytes, reformatted, "show is a byte passthrough");
    }

    #[test]
    fn utf8_and_non_utf8_prose_take_the_same_raw_bytes_seam() {
        for prose in [
            b"first line\n\xff\xfe raw bytes \x00\n".to_vec(),
            b"plain prose\n".to_vec(),
        ] {
            let reply = Reply::new("show").raw_bytes(prose.clone());
            assert_eq!(
                crate::render_payload(reply, false).expect("human bytes"),
                prose,
                "the same seam prints every byte as it lies on disk"
            );
        }
    }

    #[test]
    fn prose_bytes_are_read_through_the_pointer_without_transcoding() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        let pointer = format!("rationale/{ID}.bin");
        let prose = [b'a', 0xff, 0x00, b'z'];
        fs::write(root.join(store::DIR).join(&pointer), prose).expect("prose file");
        let mut node = decision(Some(&pointer));
        node.rationale = Some(prose.to_vec());
        store::write_node(root, &node).expect("record");

        assert_eq!(
            read_rationale(root, &pointer, ID).expect("prose bytes"),
            prose.to_vec()
        );
        let positionals = vec![ID.to_string()];
        let reply = apply(root, &positionals, true, false).expect("show rationale");
        assert_eq!(
            crate::render_payload(reply, false).expect("human bytes"),
            prose,
            "non-UTF-8 prose reaches stdout byte-exactly through Reply::raw_bytes"
        );
    }

    #[test]
    fn json_carries_the_parsed_record_and_a_string_rationale() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        let pointer = format!("rationale/{ID}.md");
        let prose = b"json prose\n";
        let mut node = decision(Some(&pointer));
        node.rationale = Some(prose.to_vec());
        store::write_node(root, &node).expect("write node");

        let positionals = vec![ID.to_string()];
        let reply = apply(root, &positionals, false, true).expect("json show");
        let text = crate::render_reply(reply, true).expect("render json");
        let value: Value = serde_json::from_str(&text).expect("one JSON object");
        assert_eq!(
            value["record"],
            node.record.to_value().expect("record value")
        );
        assert!(value.get("rationale").is_none());

        let reply = apply(root, &positionals, true, true).expect("json show rationale");
        let text = crate::render_reply(reply, true).expect("render json");
        let value: Value = serde_json::from_str(&text).expect("one JSON object");
        assert_eq!(value["rationale"], json!("json prose\n"));
    }

    #[test]
    fn a_null_pointer_refuses_by_id_and_field_name_and_an_ambiguous_id_lists_both() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        store::write_node(root, &decision(None)).expect("write node");
        let positionals = vec![ID.to_string()];
        let error = refusal(apply(root, &positionals, true, false));
        let text = format!("{error}");
        assert!(text.contains(ID), "{text}");
        assert!(text.to_lowercase().contains("rationale"), "{text}");

        let other = "ktvsvszppppppppppppppppppppppppp";
        let mut second = decision(None);
        second.record.id = other.to_string();
        store::write_node(root, &second).expect("write second");
        let positionals = vec!["ktvsvszp".to_string()];
        let error = refusal(apply(root, &positionals, false, false));
        let text = format!("{error}");
        assert!(text.contains("ambiguous"), "{text}");
        assert!(text.contains(ID), "{text}");
        assert!(text.contains(other), "{text}");
    }

    #[test]
    fn a_symlinked_pointer_is_refused_before_the_file_is_read() {
        #[cfg(unix)]
        {
            let temp = TempDir::new().expect("TempDir");
            let root = temp.path();
            store::init(root).expect("init");
            let pointer = format!("rationale/{ID}.md");
            let outside = temp.path().join("outside.md");
            fs::write(&outside, b"outside").expect("outside file");
            std::os::unix::fs::symlink(&outside, root.join(store::DIR).join(&pointer))
                .expect("symlink pointer");
            let node = decision(Some(&pointer));
            fs::write(
                store::node_path(root, ID),
                node.record.pretty().expect("pretty"),
            )
            .expect("record");
            let error = refusal(read_rationale(root, &pointer, ID));
            assert!(format!("{error}").contains("symlink"), "{error}");
        }
    }
}
