//! `deccy describe <id> [--title T] [--type T]`: rewrite one or both one-line metadata fields of
//! a record and nothing else.
//!
//! The id is resolved against the ids actually on disk (exact wins, an eight-character minimum,
//! ambiguity names its candidates). Both values are checked before the node is read and before
//! any byte is written: a blank or multi-line field is a refusal, not a field to repair. The
//! record is then rebuilt in memory with only those fields changed and validated before it is
//! published, so claims, prose and every pin keep their bytes and only the requested line moves.
//!
//! The node digest is content-defined: rewriting the pretty file changes it because a field
//! changed, not because this verb re-indented the JSON.

use std::path::Path;

use serde_json::Value;

use crate::flags::{Alias, Flags};
use crate::ids;
use crate::refusal::Refusal;
use crate::store;
use crate::Reply;

/// `describe` accepts two value flags and the two universal switches.
const VALUED: &[&str] = &["title", "type"];
const SWITCHES: &[&str] = &["help", "json"];

/// Short spellings for this verb's flags; help reads the same table.
pub const SHORT: &[Alias] = &[
    Alias::valued("-T", "title"),
    Alias::valued("-t", "type"),
    Alias::switch("-h", "help"),
    Alias::switch("-j", "json"),
];

/// One flag value must be a non-empty single line; the named flag is in every refusal.
fn check_value(flag: &str, value: &str) -> Result<(), Refusal> {
    if value.is_empty() {
        return Err(Refusal::new(format!("flag --{flag} is empty"))
            .with_evidence(format!("write --{flag} <value> with a non-empty value"))
            .with_evidence("an empty field is a refusal, not an absence"));
    }
    if value.chars().any(|character| character.is_control()) {
        return Err(Refusal::new(format!("flag --{flag} is not a single line"))
            .with_evidence(format!("value: {value:?}"))
            .with_evidence("one line means no newline, carriage return or control character"));
    }
    Ok(())
}

/// Turn one argv into the facts this verb reports: the resolved id and the fields now on disk.
pub fn run(args: &[String]) -> Result<Reply, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    if flags.has("help") {
        return Ok(
            Reply::help("describe").line("usage: deccy describe <id> [--title T] [--type T]")
        );
    }

    let mut positionals = flags.positionals().iter();
    let prefix = match positionals.next() {
        Some(prefix) => prefix,
        None => {
            return Err(Refusal::new("describe needs a node id")
                .with_evidence("usage: deccy describe <id> [--title T] [--type T]"))
        }
    };
    if let Some(extra) = positionals.next() {
        return Err(Refusal::new("describe takes one node id")
            .with_evidence(format!("unexpected: {extra:?}"))
            .with_evidence("usage: deccy describe <id> [--title T] [--type T]"));
    }

    // Both values are checked before the store is touched, so an invalid edit is write-free.
    let title = match flags.value("title") {
        Some(value) => {
            check_value("title", value)?;
            Some(value.to_string())
        }
        None => None,
    };
    let kind_type = match flags.value("type") {
        Some(value) => {
            check_value("type", value)?;
            Some(value.to_string())
        }
        None => None,
    };
    if title.is_none() && kind_type.is_none() {
        return Err(Refusal::new("describe needs a field to change")
            .with_evidence("write --title <T> or --type <T>, or both")
            .with_evidence("title and type are the only fields this verb edits"));
    }

    let node = apply(Path::new("."), prefix, title, kind_type)?;

    Ok(Reply::new("describe")
        .line(format!("id {}", node.record.id))
        .line(format!("title {}", node.record.title))
        .line(format!("type {}", node.record.kind_type))
        .fact("id", Value::String(node.record.id.clone()))
        .fact("title", Value::String(node.record.title.clone()))
        .fact("type", Value::String(node.record.kind_type.clone())))
}

/// Resolve, load, change and publish. This is the whole write path, kept separate from argv syntax
/// so a test can hand it an isolated store root.
fn apply(
    root: &Path,
    prefix: &str,
    title: Option<String>,
    kind_type: Option<String>,
) -> Result<store::Node, Refusal> {
    let on_disk = store::ids(root)?;
    let items: Vec<(String, ())> = on_disk.into_iter().map(|id| (id, ())).collect();
    let (id, _) = ids::resolve(prefix, &items)?;

    let mut node = store::read_node(root, id)?;
    if node.record.id != id {
        return Err(Refusal::new(format!(
            "node file {id} holds a record for {}",
            node.record.id
        ))
        .with_evidence(format!("file: {}", store::node_path(root, id).display()))
        .with_evidence("refusing to publish a record under another id's name"));
    }

    if let Some(value) = title {
        node.record.title = value;
    }
    if let Some(value) = kind_type {
        node.record.kind_type = value;
    }

    // A validating writer: refuse an unwritable record before the first byte is published.
    node.record.validate()?;
    node.record.pretty()?;
    store::write_node(root, &node)?;
    Ok(node)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::record::{Kind, Record};
    use crate::store::Node;

    const ID: &str = "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp";

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn refusal<T>(result: Result<T, Refusal>) -> Refusal {
        match result {
            Ok(_) => panic!("expected a refusal"),
            Err(error) => error,
        }
    }

    fn node() -> Node {
        let record = Record::new(
            BTreeMap::from([("src/a.rs".to_string(), "a".repeat(64))]),
            ID,
            Kind::Decision,
            "text",
            None,
            "Before",
            vec![],
            vec![],
        )
        .expect("valid record");
        Node {
            record,
            rationale: None,
        }
    }

    #[test]
    fn a_field_value_must_be_named_non_empty_and_single_line() {
        check_value("title", "A title").expect("one line");
        for (flag, value, needle) in [
            ("title", "", "empty"),
            ("type", "", "empty"),
            ("title", "two\nlines", "single line"),
            ("type", "a\r\nb", "single line"),
        ] {
            let error = refusal(check_value(flag, value));
            let text = format!("{error}");
            assert!(text.contains(&format!("--{flag}")), "{text}");
            assert!(text.contains(needle), "{text}");
        }
    }

    #[test]
    fn help_is_an_answer_without_touching_the_store() {
        let reply = run(&args(&["describe", "--help"])).expect("help");
        let text = crate::render_reply(reply, false).expect("render help");
        assert_eq!(text, "usage: deccy describe <id> [--title T] [--type T]\n");
    }

    #[test]
    fn no_change_and_a_bad_value_refuse_before_writing() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        store::write_node(root, &node()).expect("write node");
        let before = fs::read(store::node_path(root, ID)).expect("record bytes");

        for arguments in [
            args(&[ID]),
            args(&[ID, "--title", ""]),
            args(&[ID, "--type", "two\nlines"]),
            args(&[ID, "--bogus", "x"]),
        ] {
            let error = refusal(run(&arguments));
            assert!(
                format!("{error}").len() > 7,
                "a refusal names what went wrong: {error}"
            );
            assert_eq!(
                fs::read(store::node_path(root, ID)).expect("record after refusal"),
                before,
                "no write for {arguments:?}"
            );
        }
    }

    #[test]
    fn only_the_named_field_moves_on_disk() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        store::write_node(root, &node()).expect("write node");
        let before = fs::read(store::node_path(root, ID)).expect("before");

        let written = apply(root, ID, Some("After".to_string()), None).expect("describe");
        assert_eq!(written.record.title, "After");

        let after = fs::read(store::node_path(root, ID)).expect("after");
        let before_text = String::from_utf8(before).expect("UTF-8");
        let after_text = String::from_utf8(after).expect("UTF-8");
        let before_lines: Vec<&str> = before_text.lines().collect();
        let after_lines: Vec<&str> = after_text.lines().collect();
        assert_eq!(before_lines.len(), after_lines.len());
        let differences: Vec<(&str, &str)> = before_lines
            .iter()
            .zip(after_lines.iter())
            .filter(|(left, right)| left != right)
            .map(|(left, right)| (*left, *right))
            .collect();
        assert_eq!(differences.len(), 1, "one line moved: {differences:?}");
        assert!(differences[0].0.contains("\"title\":"), "{differences:?}");
    }
}
