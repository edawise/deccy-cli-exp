//! `deccy link <connector> [--tail ID]… [--head ID]… [--clear END]… [--repin]`: replace one or both
//! ends of a connector, empty an end with `--clear tail`/`--clear head`, or re-assert every pin at
//! its target's current digest.
//!
//! Everything that can be refused is decided before the first byte is written: clear values are
//! checked against the two end names and the other flags first, the connector id is resolved
//! against the ids on disk, the node is read and must be a connector, every named end is resolved
//! and pinned at its target's current §4 digest, a self-pin is refused, and — only when an end is
//! actually being replaced with ids — the resulting ends are checked for a cycle over head ends,
//! tail ends or a mix of both. An end may be left empty (`--tail` and `--head` name only the ends
//! being replaced; `--clear` writes one as empty), so a skeleton connector gains its ends one at a
//! time and a connector may end up with no ends at all. Clearing introduces no edge, so it cannot
//! close a cycle or create a self-pin. `--repin` changes no edges either, so a cycle already in the
//! store is not one this command could create and cannot block it; naming both `--repin` and
//! `--clear` is refused because they would write the same end differently. Only then is the record
//! rebuilt, validated and published.
//!
//! Pins always carry a concrete digest. `--repin` recomputes each existing pin from the target's
//! canonical record plus that target's rationale bytes — the same value `graph` reports and
//! `new` writes — so a human re-checking a stale connector is a deliberate act. New ends are
//! pinned the same way, deduplicated and sorted by id; an end that was not named keeps its pins
//! (or is re-pinned too under `--repin`).
//!
//! The shared writer is deliberately not used: it would rewrite the connector's rationale file
//! before its record, while `link` changes only the record. A local atomic writer publishes just
//! that one file. All helpers stay inside this module; no shared machinery changes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use crate::canonical;
use crate::flags::{Alias, Flags};
use crate::graph::Graph;
use crate::ids;
use crate::record::{Kind, Pin, Record};
use crate::refusal::Refusal;
use crate::store;
use crate::Reply;

/// `link` takes repeatable end ids, repeatable ends to clear and the three universal switches.
const VALUED: &[&str] = &["tail", "head", "clear"];
const SWITCHES: &[&str] = &["repin", "help", "json"];

/// Short spellings for this verb's flags; help reads the same table.
pub const SHORT: &[Alias] = &[
    Alias::valued("-T", "tail"),
    Alias::valued("-H", "head"),
    Alias::switch("-r", "repin"),
    Alias::switch("-h", "help"),
    Alias::switch("-j", "json"),
];

/// A decided write: the connector id and the exact record bytes to publish.
struct Prepared {
    id: String,
    bytes: String,
}

/// Parse argv, decide the new record and publish it. No refusal can happen after the write.
pub fn run(args: &[String]) -> Result<Reply, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    if flags.has("help") {
        return Ok(Reply::help("link").line(
            "usage: deccy link <connector> [--tail ID]... [--head ID]... [--clear END]... [--repin]",
        ));
    }

    let mut positionals = flags.positionals().iter();
    let prefix = match positionals.next() {
        Some(prefix) => prefix.as_str(),
        None => {
            return Err(Refusal::new("link needs a connector id").with_evidence(
                "usage: deccy link <connector> [--tail ID]... [--head ID]... [--repin]",
            ))
        }
    };
    if let Some(extra) = positionals.next() {
        return Err(Refusal::new("link takes one connector id")
            .with_evidence(format!("unexpected: {extra:?}"))
            .with_evidence("write each end as --tail ID or --head ID"));
    }

    let tails = flags.values("tail");
    let heads = flags.values("head");
    let clears = flags.values("clear");
    let cleared = check_clears(&clears, &tails, &heads, flags.has("repin"))?;
    let prepared = prepare(
        Path::new("."),
        prefix,
        &tails,
        &heads,
        flags.has("repin"),
        &cleared,
    )?;
    publish_record(Path::new("."), &prepared.id, prepared.bytes.as_bytes())?;

    Ok(Reply::new("link")
        .line(format!("id {}", prepared.id))
        .fact("id", Value::String(prepared.id)))
}

/// Validate clear values and conflicting flags, returning the distinct ends to empty.
/// A repeated `--clear tail` is one clear, not two writes.
fn check_clears<'a>(
    clears: &[&'a str],
    tails: &[&str],
    heads: &[&str],
    repin: bool,
) -> Result<BTreeSet<&'a str>, Refusal> {
    let mut cleared = BTreeSet::new();
    for &value in clears {
        if value != "tail" && value != "head" {
            return Err(Refusal::new(format!("--clear {value} is not an end"))
                .with_evidence("values: tail head")
                .with_evidence("nothing was written"));
        }
        cleared.insert(value);
    }
    for &end in clears {
        let named = if end == "tail" { tails } else { heads };
        if !named.is_empty() {
            return Err(
                Refusal::new(format!("--clear {end} and --{end} name the same end"))
                    .with_evidence("write one or the other")
                    .with_evidence("nothing was written"),
            );
        }
        // `--repin` names every end, so any clear is a same-end conflict with it.
        if repin {
            return Err(
                Refusal::new(format!("--clear {end} and --repin name the same end"))
                    .with_evidence("write one or the other")
                    .with_evidence("nothing was written"),
            );
        }
    }
    Ok(cleared)
}

/// Resolve, validate and decide the record with the given ends marked for clearing. This function
/// performs no writes at all, so every refusal here leaves the store byte-identical.
fn prepare(
    root: &Path,
    prefix: &str,
    tails: &[&str],
    heads: &[&str],
    repin: bool,
    cleared: &BTreeSet<&str>,
) -> Result<Prepared, Refusal> {
    for (flag, values) in [("--tail", tails), ("--head", heads)] {
        if values.iter().any(|value| value.is_empty()) {
            return Err(Refusal::new(format!("flag {flag} is empty"))
                .with_evidence(format!("write {flag} <ID> with a node id"))
                .with_evidence("a connector end may not be left empty"));
        }
    }
    if tails.is_empty() && heads.is_empty() && cleared.is_empty() && !repin {
        return Err(Refusal::new("link needs an end to change or --repin")
            .with_evidence("write --tail ID, --head ID or --repin")
            .with_evidence("link never republishes a record for no reason"));
    }

    check_store_dirs(root)?;
    let on_disk = store::ids(root)?;
    let items: Vec<(String, ())> = on_disk.into_iter().map(|id| (id, ())).collect();
    let (id, _) = ids::resolve(prefix, &items)?;

    let mut record = load_connector(root, id)?;
    let graph = Graph::load(root)?;

    let new_heads = if cleared.contains("head") {
        Vec::new()
    } else if heads.is_empty() {
        if repin {
            repin_ends(&record.head, &graph, "head")?
        } else {
            record.head.clone()
        }
    } else {
        resolve_ends(heads, &items, &graph, "head")?
    };
    let new_tails = if cleared.contains("tail") {
        Vec::new()
    } else if tails.is_empty() {
        if repin {
            repin_ends(&record.tail, &graph, "tail")?
        } else {
            record.tail.clone()
        }
    } else {
        resolve_ends(tails, &items, &graph, "tail")?
    };

    // A connector pinning itself is never an AND-set worth writing, and it is also a cycle. It
    // gets its own named refusal before the cycle check so the remedy is unambiguous.
    for pin in new_heads.iter().chain(new_tails.iter()) {
        if pin.id == id {
            return Err(Refusal::new(format!("connector {id} cannot pin itself"))
                .with_evidence(format!("self-pin: {id}"))
                .with_evidence("choose a different end node"));
        }
    }
    // An end may be left empty: a skeleton connector has none, `link` fills one end at a time,
    // and `--clear` empties one again. An empty end is not refused — `graph` reports a connector
    // with both ends empty as an orphan, which is a status category rather than a malformed record.
    // Only a command that replaces an end with ids can create a cycle. `--clear` writes no ids and
    // `--repin` rewrites digests in the existing pins and never rewrites an edge, so a cycle already
    // in the store must not refuse either. The self-pin check above still applies to the ends that
    // survive.
    if !tails.is_empty() || !heads.is_empty() {
        if let Some(cycle) = find_cycle(id, &graph, &new_heads, &new_tails) {
            return Err(Refusal::new(format!(
                "new ends would close a cycle: {}",
                cycle.join(" -> ")
            ))
            .with_evidence("head and tail ends are both edges when looking for a cycle")
            .with_evidence(format!("connector: {id}"))
            .with_evidence("remove the closing end before linking it"));
        }
    }

    record.head = new_heads;
    record.tail = new_tails;
    // A hand-written "current" end is legible to the graph but is not something `deccy` writes.
    record.validate()?;
    let bytes = record.pretty()?;
    Ok(Prepared {
        id: id.to_string(),
        bytes,
    })
}

/// Read the connector strictly and check that the file's id is the record's id.
fn load_connector(root: &Path, id: &str) -> Result<Record, Refusal> {
    let bytes = store::read_record_bytes(root, id)?;
    let value = canonical::parse(&bytes)?;
    let record = Record::from_value(&value)?;
    if record.id != id {
        return Err(
            Refusal::new(format!("node file {id} holds a record for {}", record.id))
                .with_evidence(format!("file: {}", store::node_path(root, id).display()))
                .with_evidence("refusing to publish a record under another id's name"),
        );
    }
    match record.kind {
        Kind::Connector => Ok(record),
        Kind::Decision => Err(
            Refusal::new(format!("node {id} is a decision, not a connector"))
                .with_evidence("link needs a connector")
                .with_evidence("write `deccy new --kind connector` to make one"),
        ),
    }
}

/// Resolve one written prefix and pin it at the target's current digest. A broken record or a
/// missing rationale has no trustworthy digest, so it is refused naming the id and the reason.
fn pin_for(prefix: &str, items: &[(String, ())], graph: &Graph, end: &str) -> Result<Pin, Refusal> {
    let (id, _) = ids::resolve(prefix, items)?;
    if let Some(broken) = graph.broken.iter().find(|entry| entry.name == id) {
        return Err(Refusal::new(format!(
            "node {id} cannot be pinned because its record is broken"
        ))
        .with_evidence(broken.reason.clone())
        .with_evidence(format!("{end} prefix: {prefix:?}")));
    }
    if let Some(missing) = graph.missing_rationales.iter().find(|entry| entry.id == id) {
        return Err(Refusal::new(format!(
            "node {id} cannot be pinned because its rationale is missing"
        ))
        .with_evidence(format!("path: {}", missing.path))
        .with_evidence(missing.reason.clone()));
    }
    match graph.nodes.get(id) {
        Some(info) => Ok(Pin::new(id.to_string(), info.digest.clone())),
        None => Err(Refusal::new(format!("node {id} is not a readable record"))
            .with_evidence(format!("{end} prefix: {prefix:?}"))
            .with_evidence("pin a node whose record can be read")),
    }
}

/// Replace one end with the named nodes, deduplicated and sorted by id.
fn resolve_ends(
    values: &[&str],
    items: &[(String, ())],
    graph: &Graph,
    end: &str,
) -> Result<Vec<Pin>, Refusal> {
    let mut pins = Vec::new();
    let mut seen = BTreeSet::new();
    for prefix in values {
        let pin = pin_for(prefix, items, graph, end)?;
        if seen.insert(pin.id.clone()) {
            pins.push(pin);
        }
    }
    pins.sort();
    Ok(pins)
}

/// Re-pin an existing end: same ids, each digest recomputed from the target's two files now.
fn repin_ends(pins: &[Pin], graph: &Graph, end: &str) -> Result<Vec<Pin>, Refusal> {
    let mut fresh = Vec::new();
    for pin in pins {
        let items = vec![(pin.id.clone(), ())];
        fresh.push(pin_for(&pin.id, &items, graph, end)?);
    }
    fresh.sort();
    Ok(fresh)
}

/// Whether the proposed ends reach the connector again.
///
/// Head and tail are the same kind of edge here: an AND-set still means "this connector depends
/// on that node". Any new cycle must involve the connector, because no other node's ends change,
/// so a breadth-first walk from the connector back to itself is enough. Dangling ids have no
/// outgoing edges and cannot close a cycle.
fn find_cycle(connector: &str, graph: &Graph, head: &[Pin], tail: &[Pin]) -> Option<Vec<String>> {
    let mut adjacency: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (id, info) in &graph.nodes {
        let mut targets = Vec::new();
        if id == connector {
            for pin in head.iter().chain(tail.iter()) {
                targets.push(pin.id.clone());
            }
        } else {
            for pin in info.record.head.iter().chain(info.record.tail.iter()) {
                targets.push(pin.id.clone());
            }
        }
        adjacency.insert(id.clone(), targets);
    }

    let mut seen = BTreeSet::new();
    seen.insert(connector.to_string());
    let mut parent: BTreeMap<String, String> = BTreeMap::new();
    let mut queue = vec![connector.to_string()];
    while let Some(current) = queue.pop() {
        let targets = match adjacency.get(&current) {
            Some(targets) => targets.clone(),
            None => Vec::new(),
        };
        for target in targets {
            if target == connector {
                let mut path = vec![current.clone()];
                let mut cursor = current.clone();
                while let Some(previous) = parent.get(&cursor) {
                    path.push(previous.clone());
                    cursor = previous.clone();
                }
                path.reverse();
                path.push(connector.to_string());
                return Some(path);
            }
            if adjacency.contains_key(&target) && seen.insert(target.clone()) {
                parent.insert(target.clone(), current.clone());
                queue.push(target);
            }
        }
    }
    None
}

/// Refuse a symlinked directory before a path under it is read or written. The store checks the
/// final record file itself; these are the directories this verb assembles.
fn check_store_dirs(root: &Path) -> Result<(), Refusal> {
    // Both paths start at the root: `rationale/` is a sibling of `nodes/`, not a child of it.
    for names in [[store::DIR, store::NODES], [store::DIR, store::RATIONALE]] {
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
                .with_evidence("link never follows a symlink out of the store root"));
            }
            if !metadata.is_dir() {
                return Err(
                    Refusal::new(format!("{} is not a directory", current.display()))
                        .with_evidence(format!("path: {}", current.display())),
                );
            }
        }
    }
    Ok(())
}

/// Temp names are unique per process and attempt, and live beside the destination so the rename
/// cannot cross a filesystem. They are hidden, like the store's own atomic writer's temp files.
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Publish one record, and nothing else: a temp file in `nodes/`, flushed and renamed over the
/// record. A symlinked destination is refused before the rename, so the write cannot leave the
/// store through an alias. A failure removes only the temp file this call made.
fn publish_record(root: &Path, id: &str, bytes: &[u8]) -> Result<(), Refusal> {
    let directory: PathBuf = root.join(store::DIR).join(store::NODES);
    let destination = store::node_path(root, id);
    match fs::symlink_metadata(&destination) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(Refusal::new(format!(
                "{} is a symlink, not a record file",
                destination.display()
            ))
            .with_evidence(format!("path: {}", destination.display()))
            .with_evidence("link never writes through a symlink"));
        }
        Ok(metadata) if !metadata.is_file() => {
            return Err(
                Refusal::new(format!("{} is not a regular file", destination.display()))
                    .with_evidence(format!("path: {}", destination.display())),
            );
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_refusal("inspect", &destination, &error)),
    }

    for _ in 0..64 {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp = directory.join(format!(".tmp-link-{}-{sequence}", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&temp);
                    return Err(io_refusal("write the temporary record", &temp, &error));
                }
                drop(file);
                if let Err(error) = fs::rename(&temp, &destination) {
                    let _ = fs::remove_file(&temp);
                    return Err(io_refusal("publish", &destination, &error));
                }
                return File::open(&directory)
                    .and_then(|handle| handle.sync_all())
                    .map_err(|error| {
                        io_refusal("sync the directory holding", &destination, &error)
                    });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io_refusal("create the temporary record", &temp, &error)),
        }
    }
    Err(Refusal::new(format!(
        "could not find a free temp file name in {}",
        directory.display()
    ))
    .with_evidence("64 candidate names were already taken")
    .with_evidence("no record was changed"))
}

fn io_refusal(action: &str, path: &Path, error: &io::Error) -> Refusal {
    Refusal::new(format!("could not {action} {}", path.display()))
        .with_evidence(format!("path: {}", path.display()))
        .with_evidence(format!("cause: {error}"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::record::Pin;
    use crate::store::Node;

    const LEAF: &str = "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp";
    const BACK: &str = "pouvsykppxynykyovrslllkzyvvkzqmp";
    const FRONT: &str = "qonutznvlyssluxyzysswxltlztxlwro";
    const OTHER: &str = "zvynlyossromryrnolqmnryrsowlmpuz";
    const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn decision(id: &str) -> Node {
        let record = Record::new(
            BTreeMap::new(),
            id,
            Kind::Decision,
            "text",
            None,
            "A leaf",
            vec![],
            vec![],
        )
        .expect("valid decision");
        Node {
            record,
            rationale: None,
        }
    }

    fn connector(id: &str, head: Vec<Pin>, tail: Vec<Pin>) -> Node {
        let record = Record::new(
            BTreeMap::new(),
            id,
            Kind::Connector,
            "ears",
            None,
            "A check",
            head,
            tail,
        )
        .expect("valid connector");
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

    fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        for entry in fs::read_dir(root.join(store::DIR).join(store::NODES)).expect("nodes dir") {
            let entry = entry.expect("entry");
            out.insert(
                entry.file_name().into_string().expect("utf-8 name"),
                fs::read(entry.path()).expect("record bytes"),
            );
        }
        out
    }

    #[test]
    fn help_is_an_answer_without_a_store() {
        let reply = run(&args(&["--help"])).expect("help");
        let text = crate::render_reply(reply, false).expect("render help");
        assert!(text.starts_with("usage: deccy link <connector>"), "{text}");
    }

    #[test]
    fn a_cycle_over_mixed_ends_is_refused_before_any_write() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        store::write_node(root, &decision(LEAF)).expect("leaf");
        // back -> leaf on both ends; front -> back on its head. Changing back's tail to front
        // closes back -> front -> back, crossing a tail edge and a head edge.
        store::write_node(
            root,
            &connector(
                BACK,
                vec![Pin::new(LEAF, DIGEST)],
                vec![Pin::new(LEAF, DIGEST)],
            ),
        )
        .expect("back");
        store::write_node(
            root,
            &connector(
                FRONT,
                vec![Pin::new(BACK, DIGEST)],
                vec![Pin::new(LEAF, DIGEST)],
            ),
        )
        .expect("front");
        let before = snapshot(root);

        let error = refusal(prepare(root, BACK, &[FRONT], &[], false, &BTreeSet::new()));
        assert!(format!("{error}").contains("cycle"), "{error}");
        assert_eq!(snapshot(root), before, "a cycle refusal writes nothing");
    }

    #[test]
    fn a_tail_only_cycle_and_a_self_pin_are_refused_before_any_write() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        store::write_node(root, &decision(LEAF)).expect("leaf");
        store::write_node(
            root,
            &connector(
                BACK,
                vec![Pin::new(LEAF, DIGEST)],
                vec![Pin::new(LEAF, DIGEST)],
            ),
        )
        .expect("back");
        store::write_node(
            root,
            &connector(
                FRONT,
                vec![Pin::new(LEAF, DIGEST)],
                vec![Pin::new(BACK, DIGEST)],
            ),
        )
        .expect("front");
        let before = snapshot(root);

        let error = refusal(prepare(root, BACK, &[FRONT], &[], false, &BTreeSet::new()));
        assert!(format!("{error}").contains("cycle"), "{error}");
        let error = refusal(prepare(root, BACK, &[BACK], &[], false, &BTreeSet::new()));
        assert!(
            format!("{error}").to_lowercase().contains("self"),
            "{error}"
        );
        assert_eq!(snapshot(root), before);
    }

    #[test]
    fn a_decision_cannot_have_its_ends_linked_and_empty_values_refuse() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        store::write_node(root, &decision(LEAF)).expect("leaf");
        store::write_node(
            root,
            &connector(
                BACK,
                vec![Pin::new(LEAF, DIGEST)],
                vec![Pin::new(LEAF, DIGEST)],
            ),
        )
        .expect("connector");
        let before = snapshot(root);

        let error = refusal(prepare(root, LEAF, &[BACK], &[], false, &BTreeSet::new()));
        let text = format!("{error}").to_lowercase();
        assert!(
            text.contains("decision") && text.contains("connector"),
            "{text}"
        );
        let error = refusal(prepare(root, BACK, &[""], &[], false, &BTreeSet::new()));
        assert!(format!("{error}").contains("--tail"), "{error}");
        let error = refusal(prepare(root, BACK, &[], &[""], false, &BTreeSet::new()));
        assert!(format!("{error}").contains("--head"), "{error}");
        assert_eq!(snapshot(root), before);
    }

    #[test]
    fn a_successful_link_publishes_only_the_connector_record() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        store::write_node(root, &decision(LEAF)).expect("leaf");
        store::write_node(root, &decision(OTHER)).expect("new end");
        let original = connector(
            BACK,
            vec![Pin::new(LEAF, DIGEST)],
            vec![Pin::new(LEAF, DIGEST)],
        );
        store::write_node(root, &original).expect("connector");
        let before = snapshot(root);

        let prepared =
            prepare(root, BACK, &[OTHER], &[], false, &BTreeSet::new()).expect("prepare");
        publish_record(root, &prepared.id, prepared.bytes.as_bytes()).expect("publish");

        let after = snapshot(root);
        assert_eq!(after.len(), before.len());
        for (name, bytes) in &after {
            if name == &format!("{BACK}.json") {
                continue;
            }
            assert_eq!(before.get(name), Some(bytes), "{name} changed");
        }
        let record = store::read_node(root, BACK).expect("read connector").record;
        let digest = Graph::load(root).expect("graph").nodes[OTHER]
            .digest
            .clone();
        assert_eq!(record.tail, vec![Pin::new(OTHER, digest)]);
        assert_eq!(record.head, vec![Pin::new(LEAF, DIGEST)]);
    }

    #[test]
    fn repin_recomputes_every_pin_at_the_targets_current_digest() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        store::write_node(root, &decision(LEAF)).expect("leaf");
        let mut other = decision(OTHER);
        other.record.title = "Edited after the pin".to_string();
        store::write_node(root, &other).expect("edited target");

        let stale = connector(
            BACK,
            vec![Pin::new(LEAF, DIGEST), Pin::new(OTHER, DIGEST)],
            vec![Pin::new(LEAF, DIGEST)],
        );
        store::write_node(root, &stale).expect("stale connector");
        let graph = Graph::load(root).expect("graph");
        let leaf_now = graph.nodes[LEAF].digest.clone();
        let other_now = graph.nodes[OTHER].digest.clone();
        assert_ne!(other_now, DIGEST);

        let prepared = prepare(root, BACK, &[], &[], true, &BTreeSet::new()).expect("prepare");
        publish_record(root, &prepared.id, prepared.bytes.as_bytes()).expect("publish");
        let record = store::read_node(root, BACK).expect("read").record;
        assert_eq!(
            record.head,
            vec![Pin::new(LEAF, leaf_now), Pin::new(OTHER, other_now)]
        );
        let graph = Graph::load(root).expect("graph after");
        assert!(
            graph.stale.is_empty(),
            "repin leaves no stale pin: {:?}",
            graph.stale
        );
    }
}
