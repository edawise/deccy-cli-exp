//! `deccy claim <id> [<path>…] [--create] [--refresh] [--release <path>…]`: snapshot or drop one
//! node's file ownership.
//!
//! As in `new`, there are two phases. [`prepare`] resolves the id, checks every named path's kind,
//! normalisation and ownership (including symlinked aliases into `.deccy/`), checks that every
//! `--release` path really belongs to this node, snapshots nothing and writes nothing. [`commit`]
//! then creates only the empty files `--create` approved, snapshots every claim, builds the final
//! record and publishes it last. Any later failure removes exactly the files this run created.
//!
//! `--refresh` adds every path already in the record to the snapshot list; it re-hashes the bytes
//! that are actually on disk, which is how drift is cleared. `--release` subtracts named claims
//! before publication; the file itself is never removed.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};

use serde_json::{Map as JsonMap, Value};

use crate::flags::{Alias, Flags};
use crate::graph::Graph;
use crate::ids;
use crate::record;
use crate::refusal::Refusal;
use crate::store;
use crate::Reply;

/// `claim` takes many positional paths and one repeatable value flag; the rest are switches.
const VALUED: &[&str] = &["release"];
const SWITCHES: &[&str] = &["create", "refresh", "help", "json"];

/// Short spellings for this verb's flags; help reads the same table.
pub const SHORT: &[Alias] = &[
    Alias::switch("-c", "create"),
    Alias::switch("-f", "refresh"),
    Alias::valued("-r", "release"),
    Alias::switch("-h", "help"),
    Alias::switch("-j", "json"),
];

/// One claim decided in [`prepare`]. `create` is true only for an absent regular-file path whose
/// parent already exists and whose key passed every other check while `--create` was set.
struct ClaimPlan {
    text: String,
    relative: PathBuf,
    create: bool,
}

/// The original node, the final claim set with releases applied, and the paths to snapshot.
struct Prepared {
    id: String,
    node: store::Node,
    claims: BTreeMap<String, String>,
    plans: Vec<ClaimPlan>,
}

fn io_refusal(action: &str, path: &Path, error: &io::Error) -> Refusal {
    Refusal::new(format!("could not {action} {}", path.display()))
        .with_evidence(format!("path: {}", path.display()))
        .with_evidence(format!("cause: {error}"))
}

fn kind_refusal(text: &str, kind: &str) -> Refusal {
    Refusal::new(format!(
        "claim path {text:?} is a {kind}, not a regular file"
    ))
    .with_evidence(format!("path: {text:?}"))
    .with_evidence(format!("found kind: {kind}"))
}

/// A claim path is relative and made of ordinary components; an absolute path, `.` or `..` could
/// name something outside the working directory, which is never allowed.
fn relative_path(text: &str) -> Result<PathBuf, Refusal> {
    let path = Path::new(text);
    let components: Vec<Component<'_>> = path.components().collect();
    if components.is_empty()
        || components
            .iter()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(
            Refusal::new(format!("claim path {text:?} is not a relative path"))
                .with_evidence(format!("path: {text:?}"))
                .with_evidence("paths are relative to the working directory and never leave it"),
        );
    }
    Ok(path.to_path_buf())
}

/// Resolve existing components (so an alias of `.deccy` cannot hide the store), keep absent ones
/// verbatim (so `--create` can be checked), and refuse any path that leaves the working directory.
fn resolved_claim_path(root: &Path, text: &str) -> Option<PathBuf> {
    let mut resolved = fs::canonicalize(root).ok()?;
    for part in Path::new(text).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => {
                let next = resolved.join(name);
                resolved = match fs::canonicalize(&next) {
                    Ok(path) => path,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => next,
                    Err(_) => return None,
                };
            }
            Component::ParentDir => {
                if !resolved.pop() {
                    return None;
                }
                if let Ok(parent) = fs::canonicalize(&resolved) {
                    resolved = parent;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(resolved)
}

fn claim_resolves_inside_store(root: &Path, text: &str) -> bool {
    let Some(claim) = resolved_claim_path(root, text) else {
        return false;
    };
    let Ok(store_root) = fs::canonicalize(root.join(store::DIR)) else {
        return false;
    };
    claim.starts_with(store_root)
}

fn store_claim_refusal(text: &str) -> Refusal {
    Refusal::new(format!(
        "claim path {text:?} is inside the store's {} directory",
        store::DIR
    ))
    .with_evidence(format!("path: {text:?}"))
    .with_evidence("a claim names an artifact, not one of the store's own files")
    .with_evidence(
        "the store's own files are not artifacts: claiming them would hash bookkeeping deccy owns",
    )
    .with_evidence(format!("choose a claim path outside {}", store::DIR))
}

/// Apply the store rule to every source of a claim: a positional path, a claim carried in the
/// record and revisited by `--refresh`, and a path named by `--release`. This runs in [`prepare`]
/// before any write, so a hand-written store claim is refused by name rather than re-snapshotted.
fn check_store_containment(root: &Path, text: &str) -> Result<(), Refusal> {
    if claim_resolves_inside_store(root, text) {
        return Err(store_claim_refusal(text));
    }
    Ok(())
}

/// Check a claim path from the root outwards with `symlink_metadata`, so neither the file nor any
/// parent can redirect a snapshot or a `--create` write. Its bytes are hashed later in [`publish`].
fn inspect_claim(root: &Path, text: &str, create: bool) -> Result<ClaimPlan, Refusal> {
    record::check_claim_key(text)
        .map_err(|error| error.with_evidence(format!("claim: {text:?}")))?;
    let relative = relative_path(text)?;
    let components: Vec<Component<'_>> = relative.components().collect();

    let mut current = root.to_path_buf();
    for (index, part) in components.iter().enumerate() {
        let Component::Normal(name) = part else {
            return Err(
                Refusal::new(format!("claim path {text:?} has a non-ordinary component"))
                    .with_evidence(format!("path: {text:?}")),
            );
        };
        current.push(name);
        let last = index + 1 == components.len();
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(kind_refusal(text, "symlink"));
                }
                if last {
                    if metadata.is_dir() {
                        return Err(kind_refusal(text, "directory"));
                    }
                    if !metadata.is_file() {
                        return Err(kind_refusal(text, "special file"));
                    }
                    return Ok(ClaimPlan {
                        text: text.to_string(),
                        relative,
                        create: false,
                    });
                }
                if !metadata.is_dir() {
                    return Err(Refusal::new(format!(
                        "claim path {text:?} has a parent that is not a directory"
                    ))
                    .with_evidence(format!("parent: {}", current.display())));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if !last {
                    return Err(Refusal::new(format!(
                        "claim path {text:?} has an absent parent directory"
                    ))
                    .with_evidence(format!("absent parent: {}", current.display()))
                    .with_evidence("--create never invents a directory"));
                }
                if !create {
                    return Err(Refusal::new(format!("claim path {text:?} does not exist"))
                        .with_evidence(format!("path: {text:?}"))
                        .with_evidence("write --create to make an empty file first"));
                }
                let parent = match current.parent() {
                    Some(parent) => parent,
                    None => root,
                };
                let parent_meta = fs::symlink_metadata(parent)
                    .map_err(|error| io_refusal("inspect the parent of", parent, &error))?;
                if parent_meta.file_type().is_symlink() {
                    return Err(kind_refusal(text, "symlink parent"));
                }
                if !parent_meta.is_dir() {
                    return Err(Refusal::new(format!(
                        "claim path {text:?} has a parent that is not a directory"
                    ))
                    .with_evidence(format!("parent: {}", parent.display()))
                    .with_evidence("--create never invents a directory"));
                }
                return Ok(ClaimPlan {
                    text: text.to_string(),
                    relative,
                    create: true,
                });
            }
            Err(error) => return Err(io_refusal("inspect", &current, &error)),
        }
    }
    Err(Refusal::new("claim path is empty").with_evidence("a claim names one whole file"))
}

/// A path owned by another node is a takeover, whether claimed, re-snapshotted or refreshed. Both
/// the path and every owner are named in the refusal.
fn check_owner(graph: &Graph, path: &str, id: &str) -> Result<(), Refusal> {
    if let Some(owners) = graph.claim_owners.get(path) {
        let others: Vec<&String> = owners.iter().filter(|owner| owner.as_str() != id).collect();
        if let Some(first) = others.first() {
            let mut refusal =
                Refusal::new(format!("claim path {path:?} is already owned by {first}"))
                    .with_evidence(format!("path: {path:?}"));
            for owner in &others {
                refusal = refusal.with_evidence(format!("owner: {owner}"));
            }
            return Err(
                refusal.with_evidence("release the claim from its owner before claiming it here")
            );
        }
    }
    Ok(())
}

/// Validate everything, decide everything, write nothing.
fn prepare(root: &Path, args: &[String]) -> Result<Prepared, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    let mut positionals = flags.positionals().iter();
    let prefix =
        match positionals.next() {
            Some(prefix) => prefix,
            None => return Err(Refusal::new("claim needs a node id").with_evidence(
                "usage: deccy claim <id> [<path>]... [--create] [--refresh] [--release <path>]...",
            )),
        };
    let paths: Vec<&str> = positionals.map(String::as_str).collect();
    let releases = flags.values("release");
    let refresh = flags.has("refresh");
    if paths.is_empty() && releases.is_empty() && !refresh {
        return Err(Refusal::new("claim needs something to do")
            .with_evidence("write a path, --refresh or --release <path>")
            .with_evidence("a bare claim <id> changes nothing"));
    }

    let on_disk = store::ids(root)?;
    let items: Vec<(String, ())> = on_disk.into_iter().map(|id| (id, ())).collect();
    let (id, _) = ids::resolve(prefix, &items)?;
    let node = store::read_node(root, id)?;
    if node.record.id != id {
        return Err(Refusal::new(format!(
            "node file {id} holds a record for {}",
            node.record.id
        ))
        .with_evidence(format!("file: {}", store::node_path(root, id).display()))
        .with_evidence("refusing to publish a record under another id's name"));
    }
    let graph = Graph::load(root)?;

    let release_set: BTreeSet<&str> = releases.iter().copied().collect();
    let mut claims = node.record.claims.clone();
    for path in &release_set {
        record::check_claim_key(path)
            .map_err(|error| error.with_evidence(format!("release: {path:?}")))?;
        check_store_containment(root, path)?;
        if claims.remove(*path).is_none() {
            return Err(Refusal::new(format!("node {id} does not claim {path:?}"))
                .with_evidence(format!("path: {path:?}"))
                .with_evidence("--release names a claim this node already owns"));
        }
    }

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut plans = Vec::new();
    for text in &paths {
        if release_set.contains(text) {
            return Err(Refusal::new(format!(
                "claim path {text:?} is named both to claim and to release"
            ))
            .with_evidence(format!("path: {text:?}"))
            .with_evidence("write the two operations as separate commands"));
        }
        if !seen.insert((*text).to_string()) {
            continue;
        }
        check_owner(&graph, text, id)?;
        check_store_containment(root, text)?;
        plans.push(inspect_claim(root, text, flags.has("create"))?);
    }

    if refresh {
        // Every claim already present is re-snapshotted, except one released in this command.
        for text in node.record.claims.keys() {
            if release_set.contains(text.as_str()) || !seen.insert(text.clone()) {
                continue;
            }
            check_owner(&graph, text, id)?;
            check_store_containment(root, text)?;
            plans.push(inspect_claim(root, text, false)?);
        }
    }

    // Dry-build with placeholder hashes: a malformed old record is refused here, before --create
    // can make a file. The real hashes are filled in by publish.
    let mut dry = claims.clone();
    for plan in &plans {
        dry.insert(plan.text.clone(), "0".repeat(64));
    }
    let mut record = node.record.clone();
    record.claims = dry;
    record
        .validate()
        .map_err(|error| error.with_evidence(format!("node: {id}")))?;
    record.pretty()?;

    Ok(Prepared {
        id: id.to_string(),
        node,
        claims,
        plans,
    })
}

/// Remove only the empty files this run created. An existing claim never enters `created`.
fn rollback_created(paths: &[PathBuf]) {
    for path in paths {
        let _ = fs::remove_file(path);
    }
}

fn publish(root: &Path, prepared: &Prepared, created: &mut Vec<PathBuf>) -> Result<Value, Refusal> {
    let mut claims = prepared.claims.clone();
    for plan in &prepared.plans {
        let path = root.join(&plan.relative);
        if plan.create {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => created.push(path.clone()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(io_refusal("create claim", &path, &error)),
            }
        }
        let hash = store::snapshot_claim(&path)
            .map_err(|error| error.with_evidence(format!("claim: {}", plan.text)))?;
        claims.insert(plan.text.clone(), hash);
    }

    let mut record = prepared.node.record.clone();
    record.claims = claims.clone();
    record
        .validate()
        .map_err(|error| error.with_evidence(format!("node: {}", prepared.id)))?;
    record.pretty()?;
    let mut node = prepared.node.clone();
    node.record = record;
    store::write_node(root, &node)?;

    let mut object = JsonMap::new();
    for (path, hash) in &claims {
        object.insert(path.clone(), Value::String(hash.clone()));
    }
    Ok(Value::Object(object))
}

fn commit(root: &Path, prepared: Prepared) -> Result<Value, Refusal> {
    let mut created = Vec::new();
    let result = publish(root, &prepared, &mut created);
    if result.is_err() {
        rollback_created(&created);
    }
    result
}

/// One id fact plus one fact per claim, in path order.
pub fn run(args: &[String]) -> Result<Reply, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    if flags.has("help") {
        return Ok(Reply::help("claim").line(
            "usage: deccy claim <id> [<path>]... [--create] [--refresh] [--release <path>]...",
        ));
    }

    let root = Path::new(".");
    let prepared = prepare(root, args)?;
    let id = prepared.id.clone();
    let claims = commit(root, prepared)?;
    let mut reply = Reply::new("claim").line(format!("id {id}"));
    if let Some(object) = claims.as_object() {
        for (path, hash) in object {
            if let Some(hash) = hash.as_str() {
                reply = reply.line(format!("claim {path} {hash}"));
            }
        }
    }
    Ok(reply.fact("id", Value::String(id)).fact("claims", claims))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::record::{Kind, Record};

    const ID: &str = "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp";
    const OTHER: &str = "zvynlyossromryrnolqmnryrsowlmpuz";

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn refusal<T>(result: Result<T, Refusal>) -> Refusal {
        match result {
            Ok(_) => panic!("expected a refusal"),
            Err(error) => error,
        }
    }

    fn write_node(root: &Path, id: &str, claims: BTreeMap<String, String>) {
        let record = Record::new(
            claims,
            id,
            Kind::Decision,
            "text",
            None,
            format!("Owner {id}"),
            vec![],
            vec![],
        )
        .expect("valid decision");
        store::write_node(
            root,
            &store::Node {
                record,
                rationale: None,
            },
        )
        .expect("write node");
    }

    fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(base: &Path, at: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(at).expect("read_dir") {
                let entry = entry.expect("entry");
                let name = entry.file_name().into_string().expect("utf-8 name");
                let relative = match at.strip_prefix(base).expect("inside root") {
                    empty if empty.as_os_str().is_empty() => name,
                    parent => format!("{}/{}", parent.display(), name),
                };
                if entry.file_type().expect("type").is_dir() {
                    walk(base, &entry.path(), out);
                } else {
                    out.insert(relative, fs::read(entry.path()).expect("file bytes"));
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    #[test]
    fn help_is_an_answer_and_a_bare_verb_refuses() {
        let reply = run(&args(&["claim", "--help"])).expect("help");
        let text = crate::render_reply(reply, false).expect("render help");
        assert!(text.starts_with("usage: deccy claim <id>"), "{text}");
        let error = refusal(run(&args(&["claim"])));
        assert!(format!("{error}").contains("something to do"), "{error}");
    }

    #[test]
    fn paths_are_checked_before_anything_is_written() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        write_node(root, ID, BTreeMap::new());
        let before = files(root);

        for arguments in [
            args(&[ID]),
            args(&[ID, "src/typo.rs"]),
            args(&[ID, "absent-parent/x.rs", "--create"]),
            args(&[ID, ".deccy/format"]),
            args(&[ID, ".deccy/generated.rs", "--create"]),
            args(&[ID, "--release", "absent.rs"]),
        ] {
            let error = refusal(prepare(root, &arguments));
            assert!(!format!("{error}").is_empty());
            assert_eq!(files(root), before, "no write for {arguments:?}");
        }
    }

    #[test]
    fn refresh_resnapshots_and_release_drops_one_claim() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        fs::create_dir(root.join("src")).expect("parent");
        fs::write(root.join("src/one.rs"), b"one\n").expect("first");
        fs::write(root.join("src/two.rs"), b"two\n").expect("second");
        let old = crate::canonical::blob_digest(b"old\n");
        write_node(
            root,
            ID,
            BTreeMap::from([
                ("src/one.rs".to_string(), old.clone()),
                ("src/two.rs".to_string(), old.clone()),
            ]),
        );
        fs::write(root.join("src/one.rs"), b"edited\n").expect("edit first");
        fs::write(root.join("src/two.rs"), b"edited\n").expect("edit second");

        let prepared = prepare(root, &args(&[ID, "--refresh"])).expect("prepare refresh");
        assert_eq!(prepared.plans.len(), 2);
        let value = commit(root, prepared).expect("commit refresh");
        let object = value.as_object().expect("claims object");
        assert_eq!(object.len(), 2);
        assert!(object
            .values()
            .all(|hash| hash.as_str() != Some(old.as_str())));

        let prepared =
            prepare(root, &args(&[ID, "--release", "src/one.rs"])).expect("prepare release");
        let value = commit(root, prepared).expect("commit release");
        assert_eq!(value.as_object().expect("object").len(), 1);
        let node = store::read_node(root, ID).expect("read node");
        assert!(node.record.claims.contains_key("src/two.rs"));
        assert!(!node.record.claims.contains_key("src/one.rs"));
    }

    #[test]
    fn another_nodes_claim_is_a_takeover_naming_the_owner() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        fs::write(root.join("shared.rs"), b"shared\n").expect("shared");
        let hash = store::snapshot_claim(&root.join("shared.rs")).expect("hash");
        write_node(root, ID, BTreeMap::from([("shared.rs".to_string(), hash)]));
        write_node(root, OTHER, BTreeMap::new());

        let error = refusal(prepare(root, &args(&[OTHER, "shared.rs"])));
        let text = format!("{error}");
        assert!(text.contains("shared.rs"), "{text}");
        assert!(text.contains(ID), "{text}");
        assert_eq!(files(root).len(), 4, "no file was added");
    }

    #[test]
    fn a_failed_publication_removes_only_the_created_file() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        fs::create_dir(root.join("src")).expect("parent");
        write_node(root, ID, BTreeMap::new());
        let prepared =
            prepare(root, &args(&[ID, "src/fresh.rs", "--create"])).expect("prepare create");
        assert!(prepared.plans.iter().any(|plan| plan.create));
        fs::remove_file(store::node_path(root, ID)).expect("free the record path");
        fs::create_dir(store::node_path(root, ID)).expect("block the record write");
        let before = files(root);

        assert!(
            commit(root, prepared).is_err(),
            "blocked publication refuses"
        );
        assert_eq!(files(root), before, "only this run's file was undone");
    }
}
