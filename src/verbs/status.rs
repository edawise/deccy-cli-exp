//! `deccy status`: a read-only report of everything derivable from the store, plus the one thing
//! a VCS can answer — what the current revision does not yet have, or has that the working tree
//! no longer does.
//!
//! This verb is always a report: even a store that `validate` rejects is answered at exit 0.
//! Every category has a whole count line (`<key> <n>`) and its evidence below it; the VCS section
//! is the last part, and with no repository it is exactly one `vcs none` line. A history query
//! that cannot be answered is printed as evidence, never turned into an invented diff and never
//! promoted to a refusal.

use std::collections::BTreeMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::Path;

use serde_json::json;

use crate::flags::{Alias, Flags, COMMON};
use crate::graph::Graph;
use crate::refusal::Refusal;
use crate::store;
use crate::vcs::{self, Backend, Oracle};
use crate::Reply;

/// `status` takes no valued flags; `--help` and `--json` are the two switches it accepts.
const VALUED: &[&str] = &[];
const SWITCHES: &[&str] = &["help", "json"];

/// Short spellings for this verb's flags; help reads the same table.
pub const SHORT: &[Alias] = COMMON;

/// The store-relative prefix every node file at a revision carries.
const NODE_PREFIX: &str = ".deccy/nodes";

/// The three-way comparison of node files between the current revision and the working tree.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VcsDiff {
    revision: String,
    added: Vec<String>,
    changed: Vec<String>,
    dropped: Vec<String>,
}

/// Answer with every count, every detail line and the VCS section, in that order.
pub fn run(args: &[String]) -> Result<Reply, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    if flags.has("help") {
        return Ok(Reply::help("status").line("usage: deccy status [--json]"));
    }
    if let Some(extra) = flags.positionals().first() {
        return Err(Refusal::new("status takes no arguments")
            .with_evidence(format!("unexpected: {extra:?}"))
            .with_evidence("usage: deccy status [--json]"));
    }

    let root = Path::new(".");
    let path = match env::var_os("PATH") {
        Some(path) => path,
        None => OsString::new(),
    };
    // The conflict question comes first: a marker-filled record is refused as a conflict before
    // graph ever tries to read it. A failure here is evidence in this report, never a refusal.
    let oracle = vcs::open(root, &path)?;
    let (conflicts, conflict_error) = match oracle.as_ref() {
        Some(oracle) => match oracle.conflicts() {
            Ok(conflicts) => (conflicts, None),
            Err(error) => (Vec::new(), Some(error)),
        },
        None => (Vec::new(), None),
    };
    let graph = Graph::load_with_conflicts(root, &conflicts)?;
    let backend = oracle
        .as_ref()
        .map(Oracle::backend)
        .unwrap_or(Backend::None);

    let mut reply = Reply::new("status");
    for (key, count) in counts(&graph) {
        reply = reply
            .line(format!("{key} {count}"))
            .fact(json_key(key), json!(count));
    }
    for line in details(&graph) {
        reply = reply.line(line);
    }
    Ok(append_vcs(reply, root, &path, backend, conflict_error))
}

/// Human keys spell a compound with a hyphen; the JSON envelope spells it with an underscore.
/// The count itself is identical in both forms.
fn json_key(key: &str) -> &str {
    match key {
        "no-rationale" => "no_rationale",
        "missing-claims" => "missing_claims",
        "missing-rationales" => "missing_rationales",
        other => other,
    }
}

/// The human keys are hyphenated where the JSON facts use underscores; the values are identical.
fn counts(graph: &Graph) -> Vec<(&'static str, usize)> {
    let decisions = graph
        .nodes
        .values()
        .filter(|info| info.record.kind == crate::record::Kind::Decision)
        .count();
    let connectors = graph
        .nodes
        .values()
        .filter(|info| info.record.kind == crate::record::Kind::Connector)
        .count();
    let collisions = graph
        .claim_owners
        .values()
        .filter(|owners| owners.len() > 1)
        .count();

    let mut counts = vec![
        ("nodes", graph.nodes.len()),
        ("decisions", decisions),
        ("connectors", connectors),
        ("stale", graph.stale.len()),
        ("drift", graph.drift.len()),
        ("collisions", collisions),
        ("orphans", graph.orphans.len()),
        ("no-rationale", graph.no_rationale.len()),
        ("missing-claims", graph.missing_claims.len()),
        ("missing-rationales", graph.missing_rationales.len()),
        ("unpinned", graph.unpinned.len()),
        ("dangling", graph.dangling.len()),
        ("cycles", graph.cycles.len()),
        ("broken", graph.broken.len()),
    ];
    // Keep the no-conflict report byte-for-byte unchanged; the new count appears only when the
    // oracle actually refused a node file as conflicted.
    if !graph.conflicted.is_empty() {
        counts.push(("conflicted", graph.conflicted.len()));
    }
    counts
}

/// Every problem carries its own evidence: a stale pin shows both eight-character digests, a
/// drift shows the path and both digests, and a collision names its path and every full id.
fn details(graph: &Graph) -> Vec<String> {
    let mut lines = Vec::new();
    for stale in &graph.stale {
        lines.extend(stale.lines());
    }
    for drift in &graph.drift {
        lines.push(drift.line());
    }
    for conflicted in &graph.conflicted {
        lines.push(conflicted.message());
    }
    for problem in &graph.problems {
        lines.push(problem.render());
    }
    for id in &graph.orphans {
        lines.push(format!("orphan {id}"));
    }
    for id in &graph.no_rationale {
        lines.push(format!("no-rationale {id}"));
    }
    lines
}

/// No repository means one `vcs none` line and no history facts at all. A repository adds its
/// name, the current revision, and a line per node that differs from that revision.
fn append_vcs(
    reply: Reply,
    root: &Path,
    path: &OsStr,
    backend: Backend,
    conflict_error: Option<Refusal>,
) -> Reply {
    let name = backend.as_str();
    let mut reply = reply.line(format!("vcs {name}")).fact("vcs", json!(name));
    if backend == Backend::None {
        return reply;
    }
    if let Some(error) = conflict_error {
        let reason = flatten(&error);
        return reply
            .line(format!("vcs unreadable {reason}"))
            .fact("vcs_error", json!(reason));
    }

    match vcs_diff(root, path) {
        Ok(diff) => {
            reply = reply
                .line(format!("revision {}", abbreviate(&diff.revision)))
                .fact("revision", json!(diff.revision));
            for path in &diff.added {
                reply = reply.line(format!("added {path}"));
            }
            for path in &diff.changed {
                reply = reply.line(format!("changed {path}"));
            }
            for path in &diff.dropped {
                reply = reply.line(format!("dropped {path}"));
            }
            reply
                .fact("added", json!(diff.added))
                .fact("changed", json!(diff.changed))
                .fact("dropped", json!(diff.dropped))
        }
        Err(error) => {
            let reason = flatten(&error);
            reply
                .line(format!("vcs unreadable {reason}"))
                .fact("vcs_error", json!(reason))
        }
    }
}

/// Ask the oracle for the current revision's node files, then compare them with the node files
/// actually on disk. Both sides are keyed by the same store-relative path.
fn vcs_diff(root: &Path, path: &OsStr) -> Result<VcsDiff, Refusal> {
    let oracle: Oracle = match vcs::open(root, path)? {
        Some(oracle) => oracle,
        None => return Err(Refusal::new("no VCS to compare with the working tree")),
    };
    let head = oracle.head()?;
    let committed = files_at(&oracle, &head.revision)?;
    let working = working_node_files(root)?;

    let mut paths: BTreeMap<String, ()> = BTreeMap::new();
    for path in committed.keys().chain(working.keys()) {
        paths.insert(path.clone(), ());
    }
    let mut added = Vec::new();
    let mut changed = Vec::new();
    let mut dropped = Vec::new();
    for path in paths.keys() {
        match (committed.get(path), working.get(path)) {
            (None, Some(_)) => added.push(path.clone()),
            (Some(_), None) => dropped.push(path.clone()),
            (Some(was), Some(is)) if was != is => changed.push(path.clone()),
            _ => {}
        }
    }

    Ok(VcsDiff {
        revision: head.revision,
        added,
        changed,
        dropped,
    })
}

fn files_at(oracle: &Oracle, revision: &str) -> Result<BTreeMap<String, Vec<u8>>, Refusal> {
    let mut files = BTreeMap::new();
    for file in oracle.node_files(revision)? {
        files.insert(file.path, file.bytes);
    }
    Ok(files)
}

/// The readable regular files under `.deccy/nodes/`, keyed like the oracle's node files. A stray
/// file is still a file: status reports it as added rather than pretending the tree is clean.
fn working_node_files(root: &Path) -> Result<BTreeMap<String, Vec<u8>>, Refusal> {
    let directory = root.join(store::DIR).join(store::NODES);
    let entries = fs::read_dir(&directory).map_err(|error| {
        Refusal::new(format!("could not list {}", directory.display()))
            .with_evidence(format!("path: {}", directory.display()))
            .with_evidence(format!("cause: {error}"))
    })?;
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                return Err(Refusal::new(format!(
                    "could not read an entry in {}",
                    directory.display()
                ))
                .with_evidence(format!("cause: {error}")))
            }
        };
        let name = match entry.file_name().into_string() {
            Ok(name) => name,
            Err(name) => {
                return Err(Refusal::new("a node file name is not UTF-8")
                    .with_evidence(format!("name: {}", name.to_string_lossy())))
            }
        };
        if !name.ends_with(".json") {
            continue;
        }
        let metadata = match fs::symlink_metadata(entry.path()) {
            Ok(metadata) => metadata,
            Err(error) => {
                return Err(
                    Refusal::new(format!("could not inspect {}", entry.path().display()))
                        .with_evidence(format!("cause: {error}")),
                )
            }
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            continue;
        }
        let bytes = match fs::read(entry.path()) {
            Ok(bytes) => bytes,
            Err(error) => {
                return Err(
                    Refusal::new(format!("could not read {}", entry.path().display()))
                        .with_evidence(format!("cause: {error}")),
                )
            }
        };
        files.insert(format!("{NODE_PREFIX}/{name}"), bytes);
    }
    Ok(files)
}

/// The first eight characters of a revision id, safe on an unexpectedly short id too.
fn abbreviate(revision: &str) -> String {
    revision.chars().take(8).collect()
}

/// A cannot-answer is evidence in a report, not a panic and not a refusal.
fn flatten(error: &Refusal) -> String {
    let mut text = error.reason.clone();
    for line in &error.evidence {
        text.push_str("; ");
        text.push_str(line);
    }
    text
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use serde_json::Value;
    use tempfile::TempDir;

    use crate::vcs::NodeFile;

    use super::*;
    use crate::graph::Graph;
    use crate::record::{Kind, Record};
    use crate::store::{self, Node};

    const FIRST: &str = "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp";
    const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn node(id: &str, kind: Kind, claim: Option<&str>) -> Node {
        let claims = match claim {
            Some(path) => BTreeMap::from([(path.to_string(), HASH.to_string())]),
            None => BTreeMap::new(),
        };
        let (head, tail) = match kind {
            Kind::Decision => (vec![], vec![]),
            Kind::Connector => (
                vec![crate::record::Pin::new(FIRST, HASH)],
                vec![crate::record::Pin::new(FIRST, HASH)],
            ),
        };
        let record = Record::new(
            claims,
            id,
            kind,
            "text",
            None,
            format!("Node {id}"),
            head,
            tail,
        )
        .expect("valid record");
        Node {
            record,
            rationale: None,
        }
    }

    #[test]
    fn help_is_an_answer_and_arguments_are_refused_by_name() {
        let reply = run(&args(&["--help"])).expect("help");
        let text = crate::render_reply(reply, false).expect("render help");
        assert_eq!(text, "usage: deccy status [--json]\n");
        let error = match run(&args(&["extra"])) {
            Ok(_) => panic!("status takes no arguments"),
            Err(error) => error,
        };
        assert!(format!("{error}").contains("extra"), "{error}");
    }

    #[test]
    fn every_count_has_one_human_key_and_one_json_fact() {
        let temp = TempDir::new().expect("TempDir");
        store::init(temp.path()).expect("init");
        store::write_node(temp.path(), &node(FIRST, Kind::Decision, None)).expect("write");
        let graph = Graph::load(temp.path()).expect("load");

        let reply = run(&args(&["--help"])).expect("help");
        let _ = reply;
        let facts = counts(&graph);
        let mut built = Reply::new("status");
        for (key, count) in &facts {
            built = built
                .line(format!("{key} {count}"))
                .fact(json_key(key), json!(count));
        }
        let text = crate::render_reply(built, false).expect("human");
        assert_eq!(text.lines().count(), facts.len());
        for (key, count) in &facts {
            assert!(text.lines().any(|line| line == format!("{key} {count}")));
        }
        let json = crate::render_reply(
            facts
                .iter()
                .fold(Reply::new("status"), |reply, (key, count)| {
                    reply.fact(json_key(key), json!(count))
                }),
            true,
        )
        .expect("json");
        let value: Value = serde_json::from_str(&json).expect("one envelope");
        for (key, count) in facts {
            assert_eq!(value[json_key(key)], json!(count), "{value}");
        }
    }

    #[test]
    fn details_name_the_pin_the_drift_and_the_collision() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        fs::write(root.join("shared.rs"), b"shared\n").expect("claim file");
        store::write_node(root, &node(FIRST, Kind::Decision, Some("shared.rs"))).expect("owner");
        let other = "pouvsykppxynykyovrslllkzyvvkzqmp";
        store::write_node(root, &node(other, Kind::Decision, Some("shared.rs"))).expect("collider");
        fs::write(root.join("shared.rs"), b"moved\n").expect("drift");

        let graph = Graph::load(root).expect("load");
        let text = details(&graph).join("\n");
        assert!(text.contains("shared.rs"));
        assert!(text.contains(FIRST));
        assert!(text.contains(other));
        assert!(text.contains("expected"));
        assert!(text.contains("has "));
    }

    #[test]
    fn details_name_the_conflict_instead_of_a_parse_error() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        store::write_node(root, &node(FIRST, Kind::Decision, None)).expect("write");
        fs::write(store::node_path(root, FIRST), b"<<<<<<< conflict\n")
            .expect("marker-filled record");
        let path = format!(".deccy/nodes/{FIRST}.json");
        let graph = Graph::load_with_conflicts(root, &[path.clone()]).expect("load");

        let text = details(&graph).join("\n");
        assert!(text.contains(&format!("node {path} is conflicted; resolve it first")));
        assert!(!text.to_lowercase().contains("json is not strict"));
        assert!(graph.broken.is_empty(), "a conflict is not broken");
        assert!(
            counts(&graph).contains(&("conflicted", 1)),
            "status counts the conflict"
        );
    }

    #[test]
    fn working_files_use_the_oracles_own_path_spelling() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        store::write_node(root, &node(FIRST, Kind::Decision, None)).expect("write");
        let files = working_node_files(root).expect("files");
        assert_eq!(
            files.keys().cloned().collect::<Vec<_>>(),
            vec![format!("{NODE_PREFIX}/{FIRST}.json")]
        );
        let _: NodeFile = NodeFile {
            path: format!("{NODE_PREFIX}/{FIRST}.json"),
            bytes: Vec::new(),
        };
    }
}
