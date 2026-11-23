//! `deccy remove <id>`: delete one node's record, its prose and every file the node claims.
//!
//! Removal is destructive, so every reason to refuse is decided before the first byte is
//! deleted. The id is resolved against the ids on disk, the record is read strictly and checked
//! against its file name, and the graph is loaded: an unreadable record could hide a reference,
//! a connector may still name this node at either end, and another readable node may share its
//! rationale pointer, or another readable node may claim one of the same paths. Two nodes
//! claiming one path is a `validate` collision, and removal must not resolve a collision by
//! deleting the file. Those are the only refusals this verb decides, in that order. Only when
//! all four checks pass does the store remove the node.
//!
//! The store pre-flights every claim path and deletes the claims first, then the prose and
//! finally the record. Claim-path refusals therefore come from `store::remove_node` and happen
//! after this verb's four checks: a connector still names the node, an unreadable sibling
//! record could hide a reference, another readable node points at the same rationale, or another
//! readable node claims the same path. The record stays until the end so an interrupted removal
//! can be retried with the same command.
//!
//! The documented way to keep an artifact is to release the claim first:
//! `deccy claim <id> --release <path>` before removing. There is no flag to keep claims and no
//! `--force`. Removal deletes by path with no hash check, so a claim whose file has drifted since
//! it was recorded is deleted too. The reply reports what the record said just before it was
//! deleted, plus one `deleted <path>` line per path this run actually unlinked.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use crate::canonical;
use crate::flags::{Alias, Flags};
use crate::graph::Graph;
use crate::ids;
use crate::record::{Kind, Record};
use crate::refusal::Refusal;
use crate::store;
use crate::Reply;

/// `remove` takes no value flags and the two universal switches.
const VALUED: &[&str] = &[];
const SWITCHES: &[&str] = &["help", "json"];

/// Short spellings for this verb's flags; help reads the same table.
pub const SHORT: &[Alias] = &[Alias::switch("-h", "help"), Alias::switch("-j", "json")];

/// One connector end that still names the node being removed.
struct NamingPin {
    connector: String,
    end: &'static str,
    id: String,
}

/// Parse argv, decide every refusal and delete the node. Nothing is written on a refusal.
pub fn run(args: &[String]) -> Result<Reply, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    if flags.has("help") {
        return Ok(Reply::help("remove").line("usage: deccy remove <id>"));
    }

    let mut positionals = flags.positionals().iter();
    let prefix = match positionals.next() {
        Some(prefix) => prefix,
        None => {
            return Err(
                Refusal::new("remove needs a node id").with_evidence("usage: deccy remove <id>")
            )
        }
    };
    if let Some(extra) = positionals.next() {
        return Err(Refusal::new("remove takes one node id")
            .with_evidence(format!("unexpected: {extra:?}"))
            .with_evidence("usage: deccy remove <id>"));
    }

    let removed = apply(Path::new("."), prefix)?;
    let prose = match removed.rationale.as_deref() {
        Some(pointer) => format!("prose {pointer}"),
        None => "prose none".to_string(),
    };
    let rationale = match removed.rationale.as_deref() {
        Some(pointer) => Value::String(pointer.to_string()),
        None => Value::Null,
    };
    let deleted = Value::Array(removed.deleted.iter().cloned().map(Value::String).collect());

    let mut reply = Reply::new("remove")
        .line(format!("id {}", removed.id))
        .line(format!("title {}", removed.title))
        .line(prose);
    for path in &removed.deleted {
        reply = reply.line(format!("deleted {path}"));
    }

    Ok(reply
        .fact("id", Value::String(removed.id))
        .fact("title", Value::String(removed.title))
        .fact("rationale", rationale)
        .fact("deleted", deleted))
}

/// Resolve, read, check the graph and remove. This is the whole destructive path, kept separate
/// from argv syntax so a test can hand it an isolated store root.
fn apply(root: &Path, prefix: &str) -> Result<store::Removed, Refusal> {
    let on_disk = store::ids(root)?;
    let items: Vec<(String, ())> = on_disk.into_iter().map(|id| (id, ())).collect();
    let (id, _) = ids::resolve(prefix, &items)?;

    let path = store::node_path(root, id);
    let bytes = store::read_record_bytes(root, id)?;
    let value = canonical::parse(&bytes)
        .map_err(|error| error.with_evidence(format!("record: {}", path.display())))?;
    let record = Record::from_value(&value)
        .map_err(|error| error.with_evidence(format!("record: {}", path.display())))?;
    if record.id != id {
        return Err(
            Refusal::new(format!("node file {id} holds a record for {}", record.id))
                .with_evidence(format!("file: {}", path.display()))
                .with_evidence("refusing to delete a record under another id's name"),
        );
    }

    let graph = Graph::load(root)?;
    if !graph.broken.is_empty() {
        let count = graph.broken.len();
        let reason = if count == 1 {
            "1 record is unreadable, so a reference could be hidden".to_string()
        } else {
            format!("{count} records are unreadable, so a reference could be hidden")
        };
        return Err(Refusal::new(reason).with_evidence("run deccy validate to name them"));
    }

    let mut names = Vec::new();
    let mut connectors = BTreeSet::new();
    for (connector, info) in &graph.nodes {
        if info.record.kind != Kind::Connector {
            continue;
        }
        for (end, pins) in [("head", &info.record.head), ("tail", &info.record.tail)] {
            for pin in pins {
                if pin.id == id {
                    connectors.insert(connector.clone());
                    names.push(NamingPin {
                        connector: connector.clone(),
                        end,
                        id: pin.id.clone(),
                    });
                }
            }
        }
    }
    if !names.is_empty() {
        names.sort_by(|left, right| {
            left.connector
                .cmp(&right.connector)
                .then_with(|| left.end.cmp(right.end))
                .then_with(|| left.id.cmp(&right.id))
        });
        let count = connectors.len();
        let noun = if count == 1 {
            "connector"
        } else {
            "connectors"
        };
        let mut refusal = Refusal::new(format!("node {id} is still named by {count} {noun}"));
        for name in &names {
            refusal = refusal.with_evidence(format!(
                "connector {} {} {}",
                name.connector, name.end, name.id
            ));
        }
        let first = &names[0];
        refusal = refusal
            .with_evidence(format!(
                "deccy link {} --{} <ids to keep>",
                first.connector, first.end
            ))
            .with_evidence(format!(
                "or deccy link {} --clear {}",
                first.connector, first.end
            ));
        return Err(refusal);
    }

    if let Some(pointer) = record.rationale.as_deref() {
        if let Some((other, _)) = graph
            .nodes
            .iter()
            .find(|(other, info)| *other != id && info.rationale.as_deref() == Some(pointer))
        {
            return Err(
                Refusal::new(format!("rationale {pointer} is also {other}'s reasoning"))
                    .with_evidence(format!("pointer: {pointer}"))
                    .with_evidence(format!("other node: {other}"))
                    .with_evidence(
                        "removing this node would delete prose another record points at",
                    ),
            );
        }
    }

    for path in record.claims.keys() {
        let others: Vec<&String> = match graph.claim_owners.get(path) {
            Some(owners) => owners.iter().filter(|owner| *owner != &id).collect(),
            None => continue,
        };
        if others.is_empty() {
            continue;
        }
        let count = others.len();
        let reason = if count == 1 {
            format!("claim path {path:?} is also claimed by {}", others[0])
        } else {
            format!("claim path {path:?} is also claimed by {count} nodes")
        };
        let mut refusal = Refusal::new(reason).with_evidence(format!("path: {path:?}"));
        for other in &others {
            refusal = refusal.with_evidence(format!("other node: {other}"));
        }
        return Err(refusal
            .with_evidence(format!(
                "release it first with deccy claim {} --release {path}",
                others[0]
            ))
            .with_evidence("or fix the collision deccy validate reports"));
    }

    store::remove_node(root, id)
}
