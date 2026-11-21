//! The decision graph is a pure function of the files under `.deccy/`.
//!
//! Every record is read from `nodes/<id>.json`, its prose from the pointer the record itself
//! carries, and each digest is recomputed from the canonical record plus those bytes — never from
//! a stored status flag and never from a file's mtime. From that one load the graph derives claim
//! ownership, stale and unpinned ends, dangling ids, content drift, missing files, cycles over
//! both connector ends, broken entries, orphans and rationale-less nodes.
//!
//! Reports and problems are separate categories: [`crate::record::Record`] accepts a hand-written
//! `"current"` pin so it can be read, and this module reports it, but staleness and drift are
//! normal work items for `status`, not structural faults for `validate`. A bad node file becomes a
//! [`Broken`] entry and the walk carries on, so one unparseable record never hides another
//! finding. The optional conflict list is an *input*: a caller that can see a VCS passes the
//! paths it reports as conflicted, and those records are refused as [`Conflicted`] without being
//! read at all. `Graph::load` stays the pure, no-VCS entry point.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::canonical;
use crate::ids;
use crate::record::{Kind, Pin, Record};
use crate::refusal::Refusal;
use crate::store;

/// Everything derivable from one read of the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graph {
    /// The nodes whose records could be read, keyed by their file id.
    pub nodes: BTreeMap<String, NodeInfo>,
    /// Path → every node id that claims it, sorted.
    pub claim_owners: BTreeMap<String, Vec<String>>,
    /// Connectors with at least one pin whose `at` differs from the target's digest.
    pub stale: Vec<Stale>,
    /// Hand-written `"current"` pins, reported by both `status` and `validate`.
    pub unpinned: Vec<Unpinned>,
    /// Pins to an id no node file provides.
    pub dangling: Vec<Dangling>,
    /// Claimed files whose bytes no longer match the recorded hash.
    pub drift: Vec<Drift>,
    /// Simple cycles over head and tail ends, rotated to a stable canonical start.
    pub cycles: Vec<Cycle>,
    /// Unreadable records and stray names in `nodes/`.
    pub broken: Vec<Broken>,
    /// Node files the VCS reports as conflicted; their bytes are never read or parsed.
    pub conflicted: Vec<Conflicted>,
    /// Claimed files that are absent or cannot be read as regular files.
    pub missing_claims: Vec<MissingClaim>,
    /// Rationale pointers whose files are absent or cannot be read.
    pub missing_rationales: Vec<MissingRationale>,
    /// Nodes with no connection of their own: a decision no connector end names, or a connector
    /// with no ends at all. Claims are what a node touches, not what it is wired to, so owning a
    /// file does not connect a decision and does not empty a connector.
    pub orphans: Vec<String>,
    /// Nodes whose rationale pointer is `null`; a status category, never a problem.
    pub no_rationale: Vec<String>,
    /// The structural list `validate` reports: no stale, drift, orphan or no-rationale entries.
    pub problems: Vec<Problem>,
}

/// One node that loaded successfully. `digest` is the node digest of `record`'s canonical form
/// plus `rationale` bytes; it is recomputed on every load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeInfo {
    pub id: String,
    pub record: Record,
    pub digest: String,
    /// The pointer from the record, not the prose itself.
    pub rationale: Option<String>,
    pub claims: BTreeMap<String, String>,
}

/// One connector whose pin is behind a target's current digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stale {
    pub connector: String,
    pub pins: Vec<StalePin>,
}

impl Stale {
    /// One summary line, then one eight-character digest comparison per stale pin.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("connector {}", self.connector)];
        for pin in &self.pins {
            lines.push(format!(
                "  {} {} expects {} has {}",
                pin.end,
                pin.id,
                abbreviate(&pin.expects),
                abbreviate(&pin.has)
            ));
        }
        lines
    }
}

/// One stale pin, with the digest the connector records and the digest the target has now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StalePin {
    pub id: String,
    pub end: &'static str,
    pub expects: String,
    pub has: String,
}

/// One `"current"` pin: a human wrote it, so `deccy` must re-assert the check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unpinned {
    pub connector: String,
    pub id: String,
    pub end: &'static str,
}

impl Unpinned {
    pub fn line(&self) -> String {
        format!("unpinned {} {} {}", self.connector, self.end, self.id)
    }
}

/// One pin to an id no node file provides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dangling {
    pub connector: String,
    pub id: String,
    pub end: &'static str,
}

impl Dangling {
    pub fn line(&self) -> String {
        format!("dangling {} {} {}", self.connector, self.end, self.id)
    }
}

/// One claim whose artifact moved; `expected` is recorded and `has` is hashed from disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drift {
    pub id: String,
    pub path: String,
    pub expected: String,
    pub has: String,
}

impl Drift {
    pub fn line(&self) -> String {
        format!(
            "drift {} expected {} has {}",
            self.path,
            abbreviate(&self.expected),
            abbreviate(&self.has)
        )
    }
}

/// One simple cycle; `ids` starts at the smallest id and does not repeat it at the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cycle {
    pub ids: Vec<String>,
}

impl Cycle {
    /// `a -> b -> c -> a`, with the closing id repeated only in the rendered form.
    pub fn message(&self) -> String {
        let mut parts = self.ids.clone();
        if let Some(first) = self.ids.first() {
            parts.push(first.clone());
        }
        parts.join(" -> ")
    }

    pub fn line(&self) -> String {
        format!("cycle {}", self.message())
    }
}

/// One file in `nodes/` that is not a readable node record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Broken {
    /// The id for `<id>.json`, or the stray file's name as it appears in `nodes/`.
    pub name: String,
    pub reason: String,
}

impl Broken {
    pub fn line(&self) -> String {
        format!("broken {} {}", self.name, self.reason)
    }
}

/// A node file the VCS says is still conflicted. It is refused as a conflict, not counted as
/// broken: its marker-filled bytes are not a record, and deccy never resolves a conflict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflicted {
    pub id: String,
    /// The repo-relative path the VCS reported.
    pub path: String,
}

impl Conflicted {
    pub fn message(&self) -> String {
        format!("node {} is conflicted; resolve it first", self.path)
    }

    pub fn line(&self) -> String {
        format!("conflicted {} {}", self.id, self.message())
    }
}

/// One recorded claim whose path is not a readable file under the store root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingClaim {
    pub id: String,
    pub path: String,
    pub reason: String,
}

impl MissingClaim {
    pub fn line(&self) -> String {
        format!("claim {} missing {}", self.id, self.path)
    }
}

/// One rationale pointer whose file is not readable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingRationale {
    pub id: String,
    pub path: String,
    pub reason: String,
}

impl MissingRationale {
    pub fn line(&self) -> String {
        format!("rationale {} missing {}", self.id, self.path)
    }
}

/// One structural finding for `validate`: `<code>` plus a one-line message and evidence lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: String,
    pub message: String,
    pub evidence: Vec<String>,
}

impl Problem {
    fn new(code: &'static str, message: impl Into<String>, evidence: Vec<String>) -> Problem {
        Problem {
            code: code.to_string(),
            message: message.into(),
            evidence,
        }
    }

    /// `<code>: <message>`, then two-space-indented evidence, with no trailing newline.
    pub fn render(&self) -> String {
        let mut out = format!("{}: {}", self.code, self.message);
        for line in &self.evidence {
            out.push_str("\n  ");
            out.push_str(line);
        }
        out
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.render())
    }
}

impl Graph {
    /// Load every node under `.deccy/nodes/` and derive every report in one deterministic pass.
    ///
    /// A file that is not a readable record is counted as broken and skipped; a stray name is
    /// broken too. Neither stops the walk: all other nodes and all other findings are still
    /// reported. Only an unreadable `nodes/` directory itself is a refusal.
    pub fn load(root: &Path) -> Result<Graph, Refusal> {
        Self::load_with_conflicts(root, &[])
    }

    /// Load the store with a list of repo-relative paths the VCS reports as conflicted. This is
    /// still a pure function of its arguments: callers supply plain strings, and graph never asks
    /// a VCS. A node whose file is listed is skipped before any read; pins to it are neither
    /// dangling nor stale, exactly as for a broken node, but it is not counted as broken.
    pub fn load_with_conflicts(root: &Path, conflicts: &[String]) -> Result<Graph, Refusal> {
        let directory = root.join(store::DIR).join(store::NODES);
        let entries = fs::read_dir(&directory).map_err(|error| {
            Refusal::new(format!("could not list {}", directory.display()))
                .with_evidence(format!("path: {}", directory.display()))
                .with_evidence(format!("cause: {error}"))
        })?;

        let conflicted_paths: BTreeSet<String> = conflicts
            .iter()
            .map(|path| path.trim_start_matches("./").to_string())
            .filter(|path| !path.is_empty())
            .collect();
        let mut candidates: Vec<String> = Vec::new();
        let mut broken: Vec<Broken> = Vec::new();
        let mut conflicted: Vec<Conflicted> = Vec::new();
        // Conflicted and broken files both provide an id, but neither has a usable digest.
        let mut unparsed_ids: BTreeSet<String> = BTreeSet::new();
        for (index, entry) in entries.enumerate() {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    broken.push(Broken {
                        name: format!("entry #{index}"),
                        reason: format!("could not read a nodes/ entry: {error}"),
                    });
                    continue;
                }
            };
            let name = match entry.file_name().into_string() {
                Ok(name) => name,
                Err(name) => {
                    broken.push(Broken {
                        name: name.to_string_lossy().into_owned(),
                        reason: "a node file name is not UTF-8".to_string(),
                    });
                    continue;
                }
            };
            match node_id_from_file_name(&name) {
                Some(id) => candidates.push(id),
                None => broken.push(Broken {
                    name,
                    reason: "not a <32-character reverse-hex id>.json node file".to_string(),
                }),
            }
        }
        candidates.sort();

        let mut nodes: BTreeMap<String, NodeInfo> = BTreeMap::new();
        let mut missing_rationales: Vec<MissingRationale> = Vec::new();
        for id in &candidates {
            let path = format!("{}/{}/{}.json", store::DIR, store::NODES, id);
            if conflicted_paths.contains(&path) {
                unparsed_ids.insert(id.clone());
                conflicted.push(Conflicted {
                    id: id.clone(),
                    path,
                });
                continue;
            }
            let loaded = load_node(root, id);
            match loaded {
                Ok((node, missing)) => {
                    if let Some(missing) = missing {
                        missing_rationales.push(missing);
                    }
                    nodes.insert(id.clone(), node);
                }
                Err(reason) => {
                    unparsed_ids.insert(id.clone());
                    broken.push(Broken {
                        name: id.clone(),
                        reason,
                    });
                }
            }
        }

        let mut claim_owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (id, node) in &nodes {
            for path in node.claims.keys() {
                claim_owners
                    .entry(path.clone())
                    .or_default()
                    .push(id.clone());
            }
        }
        for owners in claim_owners.values_mut() {
            owners.sort();
            owners.dedup();
        }

        let mut drift: Vec<Drift> = Vec::new();
        let mut drifted_paths: BTreeSet<String> = BTreeSet::new();
        let mut missing_claims: Vec<MissingClaim> = Vec::new();
        for (id, node) in &nodes {
            for (path, expected) in &node.claims {
                // A collision still describes one file: status reports one drift per path, with
                // the sorted-first owner named. The collision problem names all owners.
                if !drifted_paths.insert(path.clone()) {
                    continue;
                }
                match claim_hash(root, path) {
                    Ok(has) => {
                        if has != *expected {
                            drift.push(Drift {
                                id: id.clone(),
                                path: path.clone(),
                                expected: expected.clone(),
                                has,
                            });
                        }
                    }
                    Err(reason) => missing_claims.push(MissingClaim {
                        id: id.clone(),
                        path: path.clone(),
                        reason,
                    }),
                }
            }
        }

        let mut stale_pins_by_connector: BTreeMap<String, Vec<StalePin>> = BTreeMap::new();
        let mut unpinned: Vec<Unpinned> = Vec::new();
        let mut dangling: Vec<Dangling> = Vec::new();
        let mut referenced: BTreeSet<String> = BTreeSet::new();
        for (connector, node) in &nodes {
            if node.record.kind != Kind::Connector {
                continue;
            }
            for end in ["head", "tail"] {
                let pins: &[Pin] = if end == "head" {
                    &node.record.head
                } else {
                    &node.record.tail
                };
                for pin in pins {
                    referenced.insert(pin.id.clone());
                    let target = nodes.get(&pin.id);
                    if pin.at == "current" {
                        // A hand-written marker is reported, but it is not evidence that the
                        // target exists; the existence check below still applies.
                        unpinned.push(Unpinned {
                            connector: connector.clone(),
                            id: pin.id.clone(),
                            end,
                        });
                    } else if let Some(target) = target {
                        if target.digest != pin.at {
                            stale_pins_by_connector
                                .entry(connector.clone())
                                .or_default()
                                .push(StalePin {
                                    id: pin.id.clone(),
                                    end,
                                    expects: pin.at.clone(),
                                    has: target.digest.clone(),
                                });
                        }
                    }
                    // A broken target still has a file: it is not dangling, and it cannot be
                    // compared until the record is fixed. The broken problem is the report;
                    // other pins are still checked. A `current` pin to an absent id is both
                    // unpinned and dangling, and never stale.
                    if target.is_none() && !unparsed_ids.contains(&pin.id) {
                        dangling.push(Dangling {
                            connector: connector.clone(),
                            id: pin.id.clone(),
                            end,
                        });
                    }
                }
            }
        }
        let mut stale: Vec<Stale> = Vec::new();
        for (connector, mut pins) in stale_pins_by_connector {
            pins.sort_by(|left, right| {
                left.end.cmp(right.end).then_with(|| left.id.cmp(&right.id))
            });
            stale.push(Stale { connector, pins });
        }

        let cycles = find_cycles(&nodes);
        // A node is connected either by being named or by naming; each kind has only one of those
        // ways. A decision is the target of a connector end and never has ends itself, so it is
        // orphaned when no end names it. A connector carries its connection in its own record, so
        // it is orphaned when both ends are empty — nothing points at a root connector, and a
        // root connector is the goal of the graph, not a stray.
        let orphans: Vec<String> = nodes
            .iter()
            .filter(|(id, node)| match node.record.kind {
                Kind::Decision => !referenced.contains(*id),
                Kind::Connector => node.record.head.is_empty() && node.record.tail.is_empty(),
            })
            .map(|(id, _)| id.clone())
            .collect();
        let no_rationale: Vec<String> = nodes
            .iter()
            .filter(|(_, node)| node.record.rationale.is_none())
            .map(|(id, _)| id.clone())
            .collect();

        broken.sort_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then_with(|| left.reason.cmp(&right.reason))
        });
        conflicted.sort_by(|left, right| left.path.cmp(&right.path));
        unpinned.sort_by(|left, right| {
            left.connector
                .cmp(&right.connector)
                .then_with(|| left.end.cmp(right.end))
                .then_with(|| left.id.cmp(&right.id))
        });
        dangling.sort_by(|left, right| {
            left.connector
                .cmp(&right.connector)
                .then_with(|| left.end.cmp(right.end))
                .then_with(|| left.id.cmp(&right.id))
        });
        drift.sort_by(|left, right| {
            left.id
                .cmp(&right.id)
                .then_with(|| left.path.cmp(&right.path))
        });
        missing_claims.sort_by(|left, right| {
            left.id
                .cmp(&right.id)
                .then_with(|| left.path.cmp(&right.path))
        });
        missing_rationales.sort_by(|left, right| {
            left.id
                .cmp(&right.id)
                .then_with(|| left.path.cmp(&right.path))
        });

        let mut problems = Vec::new();
        for entry in &conflicted {
            problems.push(Problem::new(
                "conflicted",
                entry.message(),
                vec![
                    format!("node file: {}", entry.path),
                    "deccy never resolves conflicts; the record must be settled by its owner"
                        .to_string(),
                ],
            ));
        }
        for entry in &broken {
            problems.push(Problem::new(
                "broken",
                format!("node {} is broken", entry.name),
                vec![entry.reason.clone(), format!("name: {}", entry.name)],
            ));
        }
        for (path, owners) in &claim_owners {
            if owners.len() > 1 {
                problems.push(Problem::new(
                    "collision",
                    format!("path {path} is claimed by {} nodes", owners.len()),
                    owners.clone(),
                ));
            }
        }
        for entry in &dangling {
            problems.push(Problem::new(
                "dangling",
                format!("connector {} pins unknown id {}", entry.connector, entry.id),
                vec![entry.end.to_string()],
            ));
        }
        for cycle in &cycles {
            problems.push(Problem::new("cycle", cycle.message(), Vec::new()));
        }
        for entry in &missing_claims {
            problems.push(Problem::new(
                "missing_claim",
                format!("node {} is missing claim {}", entry.id, entry.path),
                vec![format!("path: {}", entry.path), entry.reason.clone()],
            ));
        }
        for entry in &missing_rationales {
            problems.push(Problem::new(
                "missing_rationale",
                format!("node {} is missing rationale {}", entry.id, entry.path),
                vec![format!("path: {}", entry.path), entry.reason.clone()],
            ));
        }
        for entry in &unpinned {
            problems.push(Problem::new(
                "unpinned",
                format!(
                    "connector {} has an unpinned {} end",
                    entry.connector, entry.end
                ),
                vec![
                    format!("{} pin {}", entry.end, entry.id),
                    "deccy never writes \"current\"; re-pin this end with link --repin".to_string(),
                ],
            ));
        }

        Ok(Graph {
            nodes,
            claim_owners,
            stale,
            unpinned,
            dangling,
            drift,
            cycles,
            broken,
            conflicted,
            missing_claims,
            missing_rationales,
            orphans,
            no_rationale,
            problems,
        })
    }
}

/// The id in `<id>.json`, when that is exactly a valid node file name.
fn node_id_from_file_name(name: &str) -> Option<String> {
    let id = name.strip_suffix(".json")?;
    if ids::decode(id).is_ok() {
        Some(id.to_string())
    } else {
        None
    }
}

/// Read one record and the prose its pointer names. A missing pointer file is not a refusal:
/// the node still loads with empty rationale bytes, and the caller records the missing file.
fn load_node(root: &Path, id: &str) -> Result<(NodeInfo, Option<MissingRationale>), String> {
    let bytes = store::read_record_bytes(root, id).map_err(|error| flatten(&error))?;
    let value = canonical::parse(&bytes).map_err(|error| flatten(&error))?;
    let record = Record::from_value(&value).map_err(|error| flatten(&error))?;
    if record.id != id {
        return Err(format!(
            "record id {} does not match node file {id}",
            record.id
        ));
    }

    let pointer = record.rationale.clone();
    let mut missing = None;
    let rationale_bytes = match pointer.as_deref() {
        None => None,
        Some(pointer) => match read_rationale(root, pointer) {
            Ok(bytes) => Some(bytes),
            Err(reason) => {
                missing = Some(MissingRationale {
                    id: id.to_string(),
                    path: pointer.to_string(),
                    reason,
                });
                None
            }
        },
    };

    let digest = record
        .digest(rationale_bytes.as_deref().unwrap_or(&[]))
        .map_err(|error| flatten(&error))?;
    let info = NodeInfo {
        id: id.to_string(),
        claims: record.claims.clone(),
        record,
        digest,
        rationale: pointer,
    };
    Ok((info, missing))
}

/// Read a rationale pointer's bytes, refusing anything that is not a regular file.
fn read_rationale(root: &Path, pointer: &str) -> Result<Vec<u8>, String> {
    let path = root.join(store::DIR).join(pointer);
    let metadata = fs::symlink_metadata(&path)
        .map_err(|error| format!("could not inspect {}: {error}", path.display()))?;
    if metadata.file_type().is_symlink() {
        return Err(format!(
            "{} is a symlink, not a regular file",
            path.display()
        ));
    }
    if !metadata.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    fs::read(&path).map_err(|error| format!("could not read {}: {error}", path.display()))
}

/// Read a claimed path as a regular file and hash it by content, never by name or mtime.
///
/// Every component is checked from the root outwards with `symlink_metadata`, which inspects the
/// entry itself instead of its target. A symlinked parent is therefore refused before the walk
/// can leave the root, no canonical target is ever used as the path to read, and the final open is
/// left to `snapshot_claim`'s own regular-file rules. Since each component is a plain name and no
/// symlink is followed, every step stays inside the root; the explicit prefix check keeps that
/// containment invariant close to the walk.
fn claim_hash(root: &Path, claim: &str) -> Result<String, String> {
    let relative = Path::new(claim);
    if relative.as_os_str().is_empty() || !relative.components().all(is_normal) {
        return Err(format!(
            "claim path {claim:?} is not a relative whole-file path"
        ));
    }

    let mut resolved: PathBuf = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(format!("claim path {claim:?} has a non-ordinary component"));
        };
        resolved.push(name);
        if !resolved.starts_with(root) {
            return Err(format!(
                "claim path {claim:?} resolves outside the store root at {}",
                resolved.display()
            ));
        }
        let metadata = fs::symlink_metadata(&resolved).map_err(|error| {
            format!(
                "could not inspect {} on claim path {claim:?}: {error}",
                resolved.display()
            )
        })?;
        if metadata.file_type().is_symlink() {
            return Err(format!(
                "{} on claim path {claim:?} is a symlink; claim paths may not follow symlinks",
                resolved.display()
            ));
        }
    }

    store::snapshot_claim(&resolved).map_err(|error| flatten(&error))
}

fn is_normal(component: Component<'_>) -> bool {
    matches!(component, Component::Normal(_))
}

/// A refusal as one non-empty line: its reason plus its evidence.
fn flatten(error: &Refusal) -> String {
    let mut out = error.reason.clone();
    for line in &error.evidence {
        out.push_str("; ");
        out.push_str(line);
    }
    out
}

/// The first eight characters of a digest, safe on a short or non-ASCII string too.
fn abbreviate(hash: &str) -> String {
    hash.chars().take(8).collect()
}

/// Every simple cycle, rotated so the smallest id starts it, then sorted by id list.
fn find_cycles(nodes: &BTreeMap<String, NodeInfo>) -> Vec<Cycle> {
    let mut adjacency: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (id, node) in nodes {
        let mut targets = BTreeSet::new();
        for pin in node.record.head.iter().chain(node.record.tail.iter()) {
            if nodes.contains_key(&pin.id) {
                targets.insert(pin.id.clone());
            }
        }
        adjacency.insert(id.clone(), targets);
    }

    let mut unique: BTreeSet<Vec<String>> = BTreeSet::new();
    for start in nodes.keys() {
        let mut path = vec![start.clone()];
        walk_cycles(start, start, &adjacency, &mut path, &mut unique);
    }
    unique.into_iter().map(|ids| Cycle { ids }).collect()
}

/// Depth-first walk that only visits ids greater than `start`, so each cycle is found once from
/// its smallest member. A pin back to `start` closes a cycle; self-pins close a one-node cycle.
fn walk_cycles(
    start: &str,
    current: &str,
    adjacency: &BTreeMap<String, BTreeSet<String>>,
    path: &mut Vec<String>,
    unique: &mut BTreeSet<Vec<String>>,
) {
    let Some(targets) = adjacency.get(current) else {
        return;
    };
    for target in targets {
        if target == start {
            unique.insert(path.clone());
        } else if target.as_str() > start && !path.iter().any(|seen| seen == target) {
            path.push(target.clone());
            walk_cycles(start, target, adjacency, path, unique);
            path.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::canonical::{encode, node_digest};
    use crate::record::{Kind, Pin, Record};
    use crate::store::{self, Node};

    const A: &str = "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp"; // k…
    const B: &str = "pouvsykppxynykyovrslllkzyvvkzqmp"; // p…
    const C: &str = "qonutznvlyssluxyzysswxltlztxlwro"; // q…
    const D: &str = "tyownrszynztqnquoyvrkskpuqqzloyy"; // t…
    const E: &str = "zvynlyossromryrnolqmnryrsowlmpuz"; // z…
    const UNKNOWN: &str = "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk";
    const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn fixture() -> TempDir {
        let temp = TempDir::new().expect("TempDir");
        store::init(temp.path()).expect("init");
        temp
    }

    fn pointer(id: &str) -> String {
        format!("rationale/{id}.md")
    }

    fn decision(id: &str, claims: BTreeMap<String, String>, prose: Option<&[u8]>) -> Node {
        let record = Record::new(
            claims,
            id,
            Kind::Decision,
            "text",
            prose.map(|_| pointer(id)),
            format!("Decision {id}"),
            vec![],
            vec![],
        )
        .expect("valid decision");
        Node {
            record,
            rationale: prose.map(<[u8]>::to_vec),
        }
    }

    fn connector(id: &str, head: Vec<Pin>, tail: Vec<Pin>, prose: Option<&[u8]>) -> Node {
        let record = Record::new(
            BTreeMap::new(),
            id,
            Kind::Connector,
            "ears",
            prose.map(|_| pointer(id)),
            format!("Check {id}"),
            head,
            tail,
        )
        .expect("valid connector");
        Node {
            record,
            rationale: prose.map(<[u8]>::to_vec),
        }
    }

    fn write(root: &Path, node: &Node) {
        store::write_node(root, node).expect("write node");
    }

    fn claim(root: &Path, path: &str, bytes: &[u8]) -> String {
        let full = root.join(path);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("claim parent");
        }
        fs::write(&full, bytes).expect("write claim");
        store::snapshot_claim(&full).expect("snapshot claim")
    }

    fn one_claim(path: &str, hash: &str) -> BTreeMap<String, String> {
        BTreeMap::from([(path.to_string(), hash.to_string())])
    }

    fn codes(graph: &Graph) -> Vec<&str> {
        graph
            .problems
            .iter()
            .map(|problem| problem.code.as_str())
            .collect()
    }

    #[test]
    fn claim_owners_are_sorted_by_id_even_when_nodes_are_written_out_of_order() {
        let temp = fixture();
        let root = temp.path();
        let hash = claim(root, "src/shared.rs", b"shared\n");
        for id in [E, C, A, D] {
            let node = decision(id, one_claim("src/shared.rs", &hash), Some(b"prose\n"));
            write(root, &node);
        }

        let graph = Graph::load(root).expect("load");
        assert_eq!(
            graph.claim_owners["src/shared.rs"],
            vec![A.to_string(), C.to_string(), D.to_string(), E.to_string()]
        );
        let problem = graph
            .problems
            .iter()
            .find(|problem| problem.code == "collision")
            .expect("collision");
        assert_eq!(problem.evidence, graph.claim_owners["src/shared.rs"]);
        assert_eq!(codes(&graph), vec!["collision"]);
    }

    #[test]
    fn digests_are_recomputed_for_a_decision_and_a_connector_from_record_and_prose() {
        let temp = fixture();
        let root = temp.path();
        let target = decision(A, BTreeMap::new(), Some(b"decision prose\n"));
        let check = connector(
            C,
            vec![Pin::new(A, DIGEST)],
            vec![Pin::new(A, DIGEST)],
            Some(b"check prose\n"),
        );
        write(root, &target);
        write(root, &check);

        let graph = Graph::load(root).expect("load");
        for (id, node) in [(&A, &target), (&C, &check)] {
            let canonical = encode(&node.record.to_value().expect("to_value")).expect("encode");
            let prose = node.rationale.as_deref().unwrap_or(&[]);
            let independent = node_digest(&canonical, prose);
            assert_eq!(graph.nodes[*id].digest, independent);
            assert_eq!(
                graph.nodes[*id].record.digest(prose).expect("digest"),
                independent
            );
        }
    }

    #[test]
    fn a_broken_pin_target_does_not_hide_a_stale_pin_elsewhere() {
        let temp = fixture();
        let root = temp.path();
        let good = decision(A, BTreeMap::new(), Some(b"original\n"));
        write(root, &good);
        let before = Graph::load(root).expect("load").nodes[A].digest.clone();

        let broken = decision(B, BTreeMap::new(), Some(b"was here\n"));
        write(root, &broken);
        fs::write(store::node_path(root, B), b"{not json\n").expect("break target");

        let check = connector(
            C,
            vec![Pin::new(A, &before), Pin::new(B, &before)],
            vec![Pin::new(A, &before)],
            Some(b"check\n"),
        );
        write(root, &check);

        let mut edited = good;
        edited.record.title = "Edited decision".to_string();
        write(root, &edited);
        let after = Graph::load(root).expect("load").nodes[A].digest.clone();

        let graph = Graph::load(root).expect("load");
        assert_eq!(graph.broken.len(), 1);
        assert_eq!(graph.broken[0].name, B);
        assert!(
            graph.dangling.is_empty(),
            "a broken file still provides the id"
        );
        assert_eq!(graph.stale.len(), 1);
        assert_eq!(graph.stale[0].connector, C);
        assert_eq!(
            graph.stale[0].pins.len(),
            2,
            "both pins to the edited node are stale"
        );
        assert!(graph.stale[0].pins.iter().all(|pin| pin.id == A));
        assert!(graph.stale[0]
            .pins
            .iter()
            .all(|pin| pin.expects == before && pin.has == after));
        assert_eq!(codes(&graph), vec!["broken"]);
    }

    #[test]
    fn a_three_node_cycle_is_rotated_to_its_smallest_id() {
        let temp = fixture();
        let root = temp.path();
        let leaf = decision(D, BTreeMap::new(), Some(b"leaf\n"));
        write(root, &leaf);
        let first = connector(
            E,
            vec![Pin::new(B, DIGEST)],
            vec![Pin::new(D, DIGEST)],
            Some(b"one\n"),
        );
        let second = connector(
            C,
            vec![Pin::new(E, DIGEST)],
            vec![Pin::new(D, DIGEST)],
            Some(b"two\n"),
        );
        let third = connector(
            B,
            vec![Pin::new(C, DIGEST)],
            vec![Pin::new(D, DIGEST)],
            Some(b"three\n"),
        );
        write(root, &first);
        write(root, &second);
        write(root, &third);

        let graph = Graph::load(root).expect("load");
        assert_eq!(graph.cycles.len(), 1);
        assert_eq!(
            graph.cycles[0].ids,
            vec![B.to_string(), C.to_string(), E.to_string()]
        );
        assert_eq!(
            graph.cycles[0].line(),
            format!("cycle {B} -> {C} -> {E} -> {B}")
        );
        assert_eq!(codes(&graph), vec!["cycle"]);
    }

    #[test]
    fn an_orphan_without_a_rationale_is_a_status_category_only() {
        let temp = fixture();
        let root = temp.path();
        let node = decision(A, BTreeMap::new(), None);
        write(root, &node);

        let graph = Graph::load(root).expect("load");
        assert_eq!(graph.orphans, vec![A.to_string()]);
        assert_eq!(graph.no_rationale, vec![A.to_string()]);
        assert!(graph.problems.is_empty(), "neither category is malformed");
    }

    #[test]
    fn every_report_and_problem_list_is_identical_across_two_loads() {
        let temp = fixture();
        let root = temp.path();

        // Broken record and stray name.
        fs::write(store::node_path(root, B), b"{broken\n").expect("broken record");
        fs::write(
            root.join(store::DIR).join(store::NODES).join("notes.txt"),
            b"not a record",
        )
        .expect("stray file");

        // Collision plus drift and a missing claim.
        let shared = claim(root, "src/shared.rs", b"shared\n");
        for id in [A, C] {
            write(
                root,
                &decision(id, one_claim("src/shared.rs", &shared), Some(b"prose\n")),
            );
        }
        fs::write(root.join("src/shared.rs"), b"edited\n").expect("drift");
        write(
            root,
            &decision(D, one_claim("src/gone.rs", &shared), Some(b"gone\n")),
        );

        // A missing rationale and a rationale-less orphan.
        let missing_prose = decision(E, BTreeMap::new(), Some(b"prose that vanished\n"));
        write(root, &missing_prose);
        fs::remove_file(root.join(store::DIR).join(pointer(E))).expect("remove prose");
        write(
            root,
            &decision("kkkkkkkkwwwwwwwwwwwwwwwwwwwwwwww", BTreeMap::new(), None),
        );

        // Cycle, dangling end, stale pin and unpinned pin on one connector. X is a rationale-less
        // target; Y and Z pin each other in a two-node cycle.
        const X: &str = "kkkkkkkkyyyyyyyyyyyyyyyyyyyyyyyy";
        const Y: &str = "kkkkkkkkzzzzzzzzzzzzzzzzzzzzzzzz";
        const Z: &str = "kkkkkkkkxxxxxxxxxxxxxxxxxxxxxxxx";
        write(root, &decision(X, BTreeMap::new(), None));
        let mut hand = connector(
            Y,
            vec![Pin::new(UNKNOWN, DIGEST)],
            vec![
                Pin::new(UNKNOWN, DIGEST),
                Pin::new(Z, DIGEST),
                Pin::new(X, DIGEST),
            ],
            Some(b"check\n"),
        );
        hand.record.head[0].at = "current".to_string();
        fs::write(root.join(store::DIR).join(pointer(Y)), b"check\n").expect("hand-written prose");
        fs::write(
            store::node_path(root, Y),
            hand.record.pretty().expect("pretty"),
        )
        .expect("hand-written pins");
        write(
            root,
            &connector(
                Z,
                vec![Pin::new(Y, DIGEST)],
                vec![Pin::new(D, DIGEST)],
                Some(b"partner\n"),
            ),
        );

        let first = Graph::load(root).expect("first load");
        let second = Graph::load(root).expect("second load");
        assert_eq!(first, second);
        // Both pins from Y to UNKNOWN are dangling: the head's "current" marker does not
        // supply an id, and the tail's digest does not either.
        assert_eq!(
            codes(&first),
            vec![
                "broken",
                "broken",
                "collision",
                "dangling",
                "dangling",
                "cycle",
                "missing_claim",
                "missing_rationale",
                "unpinned"
            ]
        );
        assert!(!first.stale.is_empty());
        assert_eq!(first.drift.len(), 1);
        assert!(first
            .orphans
            .contains(&"kkkkkkkkwwwwwwwwwwwwwwwwwwwwwwww".to_string()));
        assert_eq!(codes(&first), codes(&second));
    }

    #[test]
    fn an_unreadable_claim_is_missing_not_drift() {
        let temp = fixture();
        let root = temp.path();
        let hash = claim(root, "src/dir.rs", b"was a file\n");
        fs::remove_file(root.join("src/dir.rs")).expect("remove claim");
        fs::create_dir(root.join("src/dir.rs")).expect("a directory at the claim path");
        write(
            root,
            &decision(A, one_claim("src/dir.rs", &hash), Some(b"prose\n")),
        );

        let graph = Graph::load(root).expect("load");
        assert_eq!(graph.missing_claims.len(), 1);
        assert!(graph.drift.is_empty());
        assert_eq!(codes(&graph), vec!["missing_claim"]);
    }

    #[test]
    fn unreadable_rationale_bytes_are_reported_without_broken_the_node() {
        let temp = fixture();
        let root = temp.path();
        let node = decision(A, BTreeMap::new(), Some(b"prose\n"));
        write(root, &node);
        let file = root.join(store::DIR).join(pointer(A));
        fs::remove_file(&file).expect("remove prose");
        fs::create_dir(&file).expect("a directory at the prose path");

        let graph = Graph::load(root).expect("load");
        assert_eq!(graph.nodes.len(), 1);
        assert_eq!(graph.missing_rationales.len(), 1);
        assert!(graph.no_rationale.is_empty());
        assert_eq!(codes(&graph), vec!["missing_rationale"]);
    }

    #[test]
    fn a_conflicted_node_is_refused_without_parsing_or_becoming_broken() {
        let temp = fixture();
        let root = temp.path();
        for id in [A, B] {
            write(root, &decision(id, BTreeMap::new(), Some(b"was here\n")));
            fs::write(store::node_path(root, id), b"<<<<<<< conflict\n")
                .expect("marker-filled record");
        }
        write(
            root,
            &connector(
                C,
                vec![Pin::new(A, DIGEST), Pin::new(B, DIGEST)],
                vec![Pin::new(A, DIGEST)],
                Some(b"check\n"),
            ),
        );

        let plain = Graph::load(root).expect("plain load");
        assert_eq!(plain.broken.len(), 2, "without a VCS both are broken");
        assert!(plain.conflicted.is_empty());

        let conflict_path = format!(".deccy/nodes/{A}.json");
        let graph = Graph::load_with_conflicts(root, &[conflict_path.clone()]).expect("load");
        assert_eq!(graph.nodes.len(), 1, "the conflicted record was not parsed");
        assert!(!graph.nodes.contains_key(A));
        assert_eq!(graph.conflicted.len(), 1);
        assert_eq!(graph.conflicted[0].id, A);
        assert_eq!(graph.conflicted[0].path, conflict_path);
        assert_eq!(
            graph.conflicted[0].message(),
            format!("node {conflict_path} is conflicted; resolve it first")
        );
        assert_eq!(
            graph.broken.len(),
            1,
            "only the unlisted marker file is broken"
        );
        assert_eq!(graph.broken[0].name, B);
        assert!(
            graph.dangling.is_empty(),
            "a conflict still provides the id"
        );
        assert!(graph.stale.is_empty(), "there is no digest to compare yet");
        assert_eq!(codes(&graph), vec!["conflicted", "broken"]);
        assert!(graph.problems[0]
            .render()
            .contains(&graph.conflicted[0].message()));
    }
}
