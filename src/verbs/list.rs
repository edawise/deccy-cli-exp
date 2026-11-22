//! `deccy list [--json]`: one line per readable node, `id  kind  type  digest8  title`,
//! sorted by id.
//!
//! The graph loader is the single source of truth here: it skips a record it cannot parse and
//! still reports every good one, and it recomputes each digest from the canonical record plus
//! that node's rationale bytes. `list` only projects five fields from that load — it never
//! filters on status, never reports problems (that is `validate`'s job) and never rewrites a
//! record. An empty store is an empty answer, not a refusal.
//!
//! The helpers below stay local to this verb: the shared modules own storage, parsing and the
//! graph, while the choice of columns and their JSON spelling belongs here.

use std::fs;
use std::path::Path;

use serde_json::{json, Value};

use crate::flags::{Alias, Flags, COMMON};
use crate::graph::Graph;
use crate::refusal::Refusal;
use crate::store;
use crate::Reply;

/// `list` has no valued flags; `--help` and `--json` are the two switches it accepts.
const VALUED: &[&str] = &[];
const SWITCHES: &[&str] = &["help", "json"];

/// Short spellings for this verb's flags; help reads the same table.
pub const SHORT: &[Alias] = COMMON;

/// One projected node. `digest8` is already abbreviated here so the human and JSON answers
/// cannot disagree about it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    id: String,
    kind: String,
    kind_type: String,
    digest8: String,
    title: String,
}

/// Parse argv, then answer with five columns per node or the same rows as a JSON fact.
pub fn run(args: &[String]) -> Result<Reply, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    if flags.has("help") {
        return Ok(Reply::help("list").line("usage: deccy list [--json]"));
    }
    if let Some(extra) = flags.positionals().first() {
        return Err(Refusal::new("list takes no arguments")
            .with_evidence(format!("unexpected: {extra:?}"))
            .with_evidence("usage: deccy list [--json]"));
    }
    rows(apply(Path::new("."))?)
}

/// Load the graph and project one row per parsed node, in id order.
fn apply(root: &Path) -> Result<Vec<Row>, Refusal> {
    check_store_dirs(root)?;
    let graph = Graph::load(root)?;
    Ok(graph
        .nodes
        .values()
        .map(|info| Row {
            id: info.id.clone(),
            kind: info.record.kind.as_str().to_string(),
            kind_type: info.record.kind_type.clone(),
            digest8: info.digest.chars().take(8).collect(),
            title: info.record.title.clone(),
        })
        .collect())
}

/// Refuse a symlinked store directory before following it: no node path may leave the store root
/// through an alias. The graph checks each final record file; this checks the directories above
/// it, which are the part a verb builds itself.
fn check_store_dirs(root: &Path) -> Result<(), Refusal> {
    let mut current = root.to_path_buf();
    for name in [store::DIR, store::NODES] {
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
            .with_evidence("list never follows a symlink out of the store root"));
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

/// The human form is one fact per line; the JSON form carries the very same rows under `nodes`.
fn rows(items: Vec<Row>) -> Result<Reply, Refusal> {
    let mut reply = Reply::new("list");
    let mut values = Vec::new();
    for row in items {
        reply = reply.line(format!(
            "{}  {}  {}  {}  {}",
            row.id, row.kind, row.kind_type, row.digest8, row.title
        ));
        values.push(json!({
            "id": row.id,
            "kind": row.kind,
            "type": row.kind_type,
            "digest8": row.digest8,
            "title": row.title,
        }));
    }
    reply = reply.fact("nodes", Value::Array(values));
    Ok(reply)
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

    const FIRST: &str = "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp";
    const SECOND: &str = "pouvsykppxynykyovrslllkzyvvkzqmp";
    const BROKEN: &str = "zzzzzzzzyyyyyyyyyyyyyyyyyyyyyyyy";
    const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn node(id: &str, kind: Kind, kind_type: &str, title: &str) -> Node {
        let (head, tail) = match kind {
            Kind::Decision => (vec![], vec![]),
            Kind::Connector => (
                vec![crate::record::Pin::new(FIRST, HASH)],
                vec![crate::record::Pin::new(FIRST, HASH)],
            ),
        };
        let record = Record::new(
            BTreeMap::new(),
            id,
            kind,
            kind_type,
            None,
            title,
            head,
            tail,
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

    #[test]
    fn help_is_an_answer_and_arguments_are_refused_by_name() {
        let reply = run(&args(&["--help"])).expect("help");
        let text = crate::render_reply(reply, false).expect("render help");
        assert_eq!(text, "usage: deccy list [--json]\n");
        let error = refusal(run(&args(&["extra"])));
        assert!(format!("{error}").contains("extra"), "{error}");
    }

    #[test]
    fn rows_are_sorted_by_id_and_carry_exactly_five_json_fields() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        store::write_node(root, &node(SECOND, Kind::Decision, "text", "Second"))
            .expect("write second");
        store::write_node(root, &node(FIRST, Kind::Connector, "ears", "First"))
            .expect("write first");

        let projected = apply(root).expect("apply");
        assert_eq!(projected.len(), 2);
        assert_eq!(projected[0].id, FIRST);
        assert_eq!(projected[1].id, SECOND);

        let reply = rows(projected.clone()).expect("rows");
        let text = crate::render_reply(reply, false).expect("render human");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        for (line, row) in lines.iter().zip(&projected) {
            let columns: Vec<&str> = line.split_whitespace().collect();
            assert_eq!(columns.len(), 5, "{line:?}");
            assert_eq!(columns[0], row.id);
            assert_eq!(columns[1], row.kind);
            assert_eq!(columns[2], row.kind_type);
            assert_eq!(columns[3], row.digest8);
            assert_eq!(columns[4].trim(), row.title);
        }

        let reply = rows(projected).expect("rows");
        let text = crate::render_reply(reply, true).expect("render json");
        let value: Value = serde_json::from_str(&text).expect("one JSON object");
        let nodes = value["nodes"].as_array().expect("nodes array");
        assert_eq!(nodes.len(), 2);
        for item in nodes {
            let mut keys: Vec<&str> = item
                .as_object()
                .expect("an object")
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort();
            assert_eq!(keys, ["digest8", "id", "kind", "title", "type"]);
        }
        assert_eq!(value["nodes"][0]["kind"], json!("connector"));
    }

    #[test]
    fn an_unparseable_record_is_skipped_without_hiding_a_good_node() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        store::write_node(root, &node(FIRST, Kind::Decision, "text", "Good")).expect("write good");
        fs::write(store::node_path(root, BROKEN), b"{\n  \"id\": \n").expect("break record");

        let projected = apply(root).expect("apply");
        assert_eq!(
            projected
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            [FIRST]
        );
        let reply = rows(projected).expect("rows");
        let text = crate::render_reply(reply, false).expect("human");
        assert!(!text.contains(BROKEN), "a broken file is not a listed node");
    }

    #[test]
    fn digest8_is_the_first_eight_characters_of_the_recomputed_digest() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        let item = node(FIRST, Kind::Decision, "text", "With prose");
        let digest = item.record.digest(b"").expect("digest");
        store::write_node(root, &item).expect("write");

        let projected = apply(root).expect("apply");
        assert_eq!(projected[0].digest8, digest[..8]);
        assert_eq!(projected[0].digest8.len(), 8);
    }
}
