//! `deccy new`: generate a node and write its record, with every refusal decided before the
//! first byte is written.
//!
//! The verb has two phases. [`prepare`] parses flags, checks the ends the kind can carry, resolves
//! every tail/head prefix against the ids on disk, snapshots existing claim files, checks each
//! claim's kind and ownership, reads the optional prose, draws the id and dry-builds the record.
//! Nothing in that phase writes. [`commit`] then creates the files `--create` asked for, hashes
//! every claim, builds the real record and hands it to [`store::write_node`], which publishes the
//! rationale before the record that points at it.
//!
//! A pin is always the target node's current digest as [`crate::graph`] computes it — the canonical
//! record plus that node's rationale bytes. `"current"` is never written by `deccy`; it is only a
//! marker a human may hand-write so `status` and `validate` can report it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::flags::{Alias, Flags};
use crate::graph::Graph;
use crate::ids;
use crate::record::{self, Kind, Pin, Record};
use crate::refusal::Refusal;
use crate::store;
use crate::Reply;

/// The flags `new` accepts: three required values, three repeatable values, one switch for making
/// absent claim files, and the two universal switches.
const VALUED: &[&str] = &[
    "kind",
    "type",
    "title",
    "claim",
    "tail",
    "head",
    "rationale",
];
const SWITCHES: &[&str] = &["create", "help", "json"];

/// Short spellings for this verb's flags; help reads the same table. `-d` and `-c` are presets
/// that set the `kind` value, so `-k decision` and `-d` end up as the same fact.
pub const SHORT: &[Alias] = &[
    Alias::valued("-k", "kind"),
    Alias::preset("-d", "kind", "decision"),
    Alias::preset("-c", "kind", "connector"),
    Alias::valued("-t", "type"),
    Alias::valued("-T", "title"),
    Alias::valued("-p", "claim"),
    Alias::valued("-r", "rationale"),
    Alias::switch("-C", "create"),
    Alias::switch("-h", "help"),
    Alias::switch("-j", "json"),
];

/// The one spelling `deccy` chooses for prose when it has to; any other name under `rationale/`
/// is equally valid once a record points at it.
fn rationale_pointer(id: &str) -> String {
    format!("rationale/{id}.md")
}

/// Everything [`prepare`] decided: no IO is left but creating the `--create` files and publishing
/// the node.
struct Prepared {
    id: String,
    kind: Kind,
    kind_type: String,
    title: String,
    head: Vec<Pin>,
    tail: Vec<Pin>,
    claims: Vec<ClaimPlan>,
    rationale: Option<Vec<u8>>,
}

/// One claim as written by the user. `create` is set only for an absent regular-file path that
/// passed every other check while `--create` was in force.
struct ClaimPlan {
    text: String,
    relative: PathBuf,
    create: bool,
}

/// Turn one argv into the one fact `new` prints: a bare id in human mode, the `id` fact in JSON.
pub fn run(args: &[String]) -> Result<Reply, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    if flags.has("help") {
        return Ok(Reply::help("new").line(
            "usage: deccy new --kind K --type T --title T [--claim P]... [--create] [--tail ID]... [--head ID]... [--rationale FILE|-]",
        ));
    }
    let root = Path::new(".");
    let id = commit(root, prepare(root, args)?)?;
    Ok(Reply::new("new")
        .line(id.clone())
        .fact("id", Value::String(id)))
}

/// A refusal for a path whose kind is not the regular file a claim must name.
fn kind_refusal(text: &str, kind: &str) -> Refusal {
    Refusal::new(format!(
        "claim path {text:?} is a {kind}, not a regular file"
    ))
    .with_evidence(format!("path: {text:?}"))
    .with_evidence(format!("found kind: {kind}"))
}

/// The IO failures here are ordinary refusals: the path and the cause are always named.
fn io_refusal(action: &str, path: &Path, error: &io::Error) -> Refusal {
    Refusal::new(format!("could not {action} {}", path.display()))
        .with_evidence(format!("path: {}", path.display()))
        .with_evidence(format!("cause: {error}"))
}

/// A required value must be present and non-empty; its flag is named either way.
fn required<'a>(flags: &'a Flags, name: &str) -> Result<&'a str, Refusal> {
    match flags.value(name) {
        Some(value) if !value.is_empty() => Ok(value),
        Some(_) => Err(Refusal::new(format!("flag --{name} is empty"))
            .with_evidence(format!("write --{name} <value> with a non-empty value"))),
        None => Err(Refusal::new(format!("missing required flag --{name}"))
            .with_evidence("new needs --kind, --type and --title")),
    }
}

/// A user path is relative and made of ordinary components: no absolute path, no `.`, no `..`,
/// so neither a claim nor a rationale source can lead outside the working directory.
fn relative_path(text: &str, what: &str) -> Result<PathBuf, Refusal> {
    let path = Path::new(text);
    let components: Vec<Component<'_>> = path.components().collect();
    if components.is_empty()
        || components
            .iter()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(
            Refusal::new(format!("{what} {text:?} is not a relative path"))
                .with_evidence(format!("path: {text:?}"))
                .with_evidence("paths are relative to the working directory and never leave it"),
        );
    }
    Ok(path.to_path_buf())
}

/// Resolve a claim path without writing: existing components are canonicalised (so a symlinked
/// alias cannot hide `.deccy`), missing components are appended verbatim (so an absent `--create`
/// leaf can be checked too), and `..` works from the resolved path. `None` means the path leaves
/// the working directory or cannot be resolved; the claim checks that follow report it by name.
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

/// A claim names an artifact, never the store's own bookkeeping. Resolving first catches
/// `.deccy`, `.deccy/...`, `./.deccy/...`, `..` traversals and aliases that land in the store.
fn claim_resolves_inside_store(root: &Path, text: &str) -> bool {
    let Some(claim) = resolved_claim_path(root, text) else {
        return false;
    };
    let Ok(store_root) = fs::canonicalize(root.join(store::DIR)) else {
        return false;
    };
    claim.starts_with(store_root)
}

/// The refusal for a claim that would hash or create the very files `new` is about to publish.
fn store_claim_refusal(text: &str) -> Refusal {
    Refusal::new(format!(
        "claim path {text:?} is inside the store's {} directory",
        store::DIR
    ))
    .with_evidence(format!("path: {text:?}"))
    .with_evidence("a claim names an artifact, not one of the store's own files")
    .with_evidence(
        "the store's own files are not artifacts: claiming them would hash or create the record and prose `new` is about to write",
    )
    .with_evidence(format!("choose a claim path outside {}", store::DIR))
}

/// Check a claim path from the root outwards with `symlink_metadata`, so a symlinked parent can
/// never redirect a claim or a `--create` write. The file itself is reported by kind here; its
/// bytes are hashed later in [`commit`].
fn inspect_claim(root: &Path, text: &str, create: bool) -> Result<ClaimPlan, Refusal> {
    record::check_claim_key(text)
        .map_err(|error| error.with_evidence(format!("claim: {text:?}")))?;
    let relative = relative_path(text, "claim path")?;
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

/// Read prose from `-` (stdin) or from a relative regular file, refusing a missing source by name.
fn rationale_bytes(root: &Path, source: &str) -> Result<Vec<u8>, Refusal> {
    if source == "-" {
        let mut bytes = Vec::new();
        io::stdin().read_to_end(&mut bytes).map_err(|error| {
            Refusal::new("could not read rationale from stdin")
                .with_evidence(format!("cause: {error}"))
        })?;
        return Ok(bytes);
    }
    let relative = relative_path(source, "rationale source")?;
    let path = root.join(relative);
    let metadata = fs::symlink_metadata(&path)
        .map_err(|error| io_refusal("inspect rationale source", &path, &error))?;
    if metadata.file_type().is_symlink() {
        return Err(Refusal::new(format!(
            "rationale source {source:?} is a symlink, not a regular file"
        ))
        .with_evidence(format!("path: {source:?}")));
    }
    if metadata.is_dir() {
        return Err(Refusal::new(format!(
            "rationale source {source:?} is a directory, not a regular file"
        ))
        .with_evidence(format!("path: {source:?}")));
    }
    if !metadata.is_file() {
        return Err(
            Refusal::new(format!("rationale source {source:?} is not a regular file"))
                .with_evidence(format!("path: {source:?}")),
        );
    }
    fs::read(&path).map_err(|error| io_refusal("read rationale source", &path, &error))
}

/// Resolve one prefix among the ids on disk and pin it at that node's current digest. A broken
/// record or a missing rationale has no trustworthy digest to pin, so it refuses naming the id.
fn pin_for(prefix: &str, items: &[(String, ())], graph: &Graph) -> Result<Pin, Refusal> {
    let (id, _) = ids::resolve(prefix, items)?;
    if let Some(broken) = graph.broken.iter().find(|entry| entry.name == id) {
        return Err(Refusal::new(format!(
            "node {id} cannot be pinned because its record is broken"
        ))
        .with_evidence(broken.reason.clone())
        .with_evidence(format!("prefix: {prefix:?}")));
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
            .with_evidence(format!("prefix: {prefix:?}"))
            .with_evidence("pin a node whose record can be read")),
    }
}

/// Validate everything and decide everything. This function performs no writes at all, including
/// no `--create` writes, so any refusal here leaves the working directory byte-identical.
fn prepare(root: &Path, args: &[String]) -> Result<Prepared, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    if let Some(extra) = flags.positionals().first() {
        return Err(Refusal::new("new takes no positional arguments")
            .with_evidence(format!("unexpected: {extra:?}"))
            .with_evidence(
                "flags are written --name <value>, --name=<value> or a declared short flag",
            ));
    }

    let kind_text = required(&flags, "kind")?;
    // `-k -d` and `--kind -c` spell the same presets as the standalone `-d` and `-c` flags.
    let kind_text = match kind_text {
        "-d" => "decision",
        "-c" => "connector",
        other => other,
    };
    let kind_type = required(&flags, "type")?;
    let title = required(&flags, "title")?;
    let kind = Kind::parse(kind_text)?;

    let heads = flags.values("head");
    let tails = flags.values("tail");
    if kind == Kind::Decision {
        for (flag, values) in [("--tail", &tails), ("--head", &heads)] {
            if !values.is_empty() {
                return Err(Refusal::new(format!("a decision cannot carry {flag} ends"))
                    .with_evidence(format!("offending flag: {flag}"))
                    .with_evidence("only connectors carry head and tail ends"));
            }
        }
    }

    let graph = Graph::load(root)?;
    let ids_on_disk = store::ids(root)?;
    let create = flags.has("create");

    let mut seen = BTreeSet::new();
    let mut claims = Vec::new();
    for text in flags.values("claim") {
        if !seen.insert(text) {
            continue;
        }
        if let Some(owners) = graph.claim_owners.get(text) {
            if let Some(owner) = owners.first() {
                let mut refusal =
                    Refusal::new(format!("claim path {text:?} is already owned by {owner}"))
                        .with_evidence(format!("path: {text:?}"));
                for owner in owners {
                    refusal = refusal.with_evidence(format!("owner: {owner}"));
                }
                return Err(refusal
                    .with_evidence("release the claim from its owner before claiming it here"));
            }
        }
        record::check_claim_key(text)
            .map_err(|error| error.with_evidence(format!("claim: {text:?}")))?;
        if claim_resolves_inside_store(root, text) {
            return Err(store_claim_refusal(text));
        }
        claims.push(inspect_claim(root, text, create)?);
    }

    let items: Vec<(String, ())> = ids_on_disk.iter().map(|id| (id.clone(), ())).collect();
    let mut head_pins = Vec::new();
    for prefix in heads {
        head_pins.push(pin_for(prefix, &items, &graph)?);
    }
    let mut tail_pins = Vec::new();
    for prefix in tails {
        tail_pins.push(pin_for(prefix, &items, &graph)?);
    }
    head_pins.sort();
    tail_pins.sort();

    let rationale = match flags.value("rationale") {
        None => None,
        Some(source) => Some(rationale_bytes(root, source)?),
    };

    let taken: BTreeSet<String> = ids_on_disk.into_iter().collect();
    let id = ids::new_id(|candidate| taken.contains(candidate))?;

    // Build once with empty claims as a dry run: a malformed title, type, pointer or pin is a
    // refusal here, before `--create` can make a file. The real claims are filled in on commit.
    let pointer = rationale.as_ref().map(|_| rationale_pointer(&id));
    let _ = Record::new(
        BTreeMap::new(),
        id.clone(),
        kind,
        kind_type,
        pointer,
        title,
        head_pins.clone(),
        tail_pins.clone(),
    )?;

    Ok(Prepared {
        id,
        kind,
        kind_type: kind_type.to_string(),
        title: title.to_string(),
        head: head_pins,
        tail: tail_pins,
        claims,
        rationale,
    })
}

/// Publish everything that was validated: make the `--create` files, snapshot every claim, build
/// the record with its new id, and let `store::write_node` write prose first and record last.
/// Every file this run creates is remembered so any later failure can undo exactly that work.
fn commit(root: &Path, prepared: Prepared) -> Result<String, Refusal> {
    let mut created = Vec::new();
    let published = publish(root, &prepared, &mut created);
    if published.is_err() {
        rollback_created(&created);
    }
    published
}

/// Remove only the empty files this run created. A claim that was already there never enters
/// `created`; `remove_file` cannot remove a directory or anything beyond the recorded path.
fn rollback_created(paths: &[PathBuf]) {
    for path in paths {
        let _ = fs::remove_file(path);
    }
}

fn publish(
    root: &Path,
    prepared: &Prepared,
    created: &mut Vec<PathBuf>,
) -> Result<String, Refusal> {
    let mut claims = BTreeMap::new();
    for claim in &prepared.claims {
        let path = root.join(&claim.relative);
        if claim.create {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => created.push(path.clone()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(io_refusal("create claim", &path, &error)),
            }
        }
        let hash = store::snapshot_claim(&path)
            .map_err(|error| error.with_evidence(format!("claim: {}", claim.text)))?;
        claims.insert(claim.text.clone(), hash);
    }

    let pointer = prepared
        .rationale
        .as_ref()
        .map(|_| rationale_pointer(&prepared.id));
    let record = Record::new(
        claims,
        prepared.id.clone(),
        prepared.kind,
        prepared.kind_type.clone(),
        pointer,
        prepared.title.clone(),
        prepared.head.clone(),
        prepared.tail.clone(),
    )?;
    let node = store::Node {
        record,
        rationale: prepared.rationale.clone(),
    };
    store::write_node(root, &node)?;
    Ok(prepared.id.clone())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    use tempfile::TempDir;

    use super::*;
    use crate::record::Kind;

    const FIRST: &str = "kkkkkkkkyyyyyyyyyyyyyyyyyyyyyyyy";
    const SECOND: &str = "kkkkkkkkzzzzzzzzzzzzzzzzzzzzzzzz";

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn decision(root: &Path, id: &str, claims: BTreeMap<String, String>) {
        let record = Record::new(
            claims,
            id,
            Kind::Decision,
            "text",
            None,
            "A target",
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
        .expect("write target");
    }

    /// The whole tree as sorted (relative path, bytes) pairs; directories carry a trailing `/`.
    fn snapshot(root: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
        fn walk(base: &Path, directory: &Path, out: &mut BTreeMap<String, Option<Vec<u8>>>) {
            for entry in fs::read_dir(directory).expect("read_dir") {
                let entry = entry.expect("entry");
                let name = entry.file_name().into_string().expect("utf-8 name");
                let prefix = directory.strip_prefix(base).expect("inside root");
                let relative = if prefix.as_os_str().is_empty() {
                    name
                } else {
                    format!("{}/{}", prefix.display(), name)
                };
                let metadata = fs::symlink_metadata(entry.path()).expect("symlink_metadata");
                if metadata.file_type().is_symlink() {
                    let target = fs::read_link(entry.path()).expect("read_link");
                    out.insert(relative, Some(target.to_string_lossy().as_bytes().to_vec()));
                } else if metadata.is_dir() {
                    out.insert(format!("{relative}/"), None);
                    walk(base, &entry.path(), out);
                } else {
                    out.insert(relative, Some(fs::read(entry.path()).expect("read file")));
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    #[test]
    fn the_accepted_flag_list_names_every_option() {
        let refusal = match run(&args(&["new", "--bogus"])) {
            Ok(_) => panic!("an unknown flag is refused"),
            Err(error) => error,
        };
        let text = format!("{}\n{}", refusal.reason, refusal.evidence.join("\n"));
        for flag in [
            "--claim",
            "--create",
            "--head",
            "--help",
            "--json",
            "--kind",
            "--rationale",
            "--tail",
            "--title",
            "--type",
        ] {
            assert!(text.contains(flag), "{flag:?} missing from {refusal}");
        }
        assert!(text.contains("flags here:"), "{refusal}");
    }

    #[test]
    fn the_default_rationale_spelling_is_normalised_and_holds_the_source_bytes() {
        let pointer = rationale_pointer(FIRST);
        assert_eq!(pointer, format!("rationale/{FIRST}.md"));
        record::check_rationale_path(&pointer).expect("default pointer is normalised");

        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        let prose = b"prose from a file\n";
        fs::write(root.join("note.txt"), prose).expect("write source");

        let arguments = args(&[
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "With prose",
            "--rationale",
            "note.txt",
        ]);
        let prepared = prepare(root, &arguments).expect("prepare");
        assert!(prepared.rationale.is_some(), "the bytes were read up front");
        let written_id = commit(root, prepared).expect("commit");
        let pointer = rationale_pointer(&written_id);
        let node = store::read_node(root, &written_id).expect("read node");
        assert_eq!(node.record.rationale.as_deref(), Some(pointer.as_str()));
        assert_eq!(node.rationale.as_deref(), Some(&prose[..]));
        assert_eq!(
            fs::read(root.join(".deccy").join(&pointer)).expect("prose bytes"),
            prose.to_vec()
        );
    }

    #[test]
    fn no_rationale_flag_leaves_the_rationale_directory_empty() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        let arguments = args(&[
            "--kind", "decision", "--type", "text", "--title", "Skeleton",
        ]);
        let prepared = prepare(root, &arguments).expect("prepare");
        assert!(prepared.rationale.is_none());
        commit(root, prepared).expect("commit");
        assert_eq!(
            fs::read_dir(root.join(".deccy").join(store::RATIONALE))
                .expect("rationale dir")
                .count(),
            0
        );
    }

    #[test]
    fn a_refusal_in_prepare_writes_nothing_at_all() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        decision(root, FIRST, BTreeMap::new());
        decision(root, SECOND, BTreeMap::new());
        fs::write(root.join("shared.rs"), b"shared\n").expect("shared file");
        decision(
            root,
            "zvynlyossromryrnolqmnryrsowlmpuz",
            BTreeMap::from([(
                "shared.rs".to_string(),
                crate::canonical::blob_digest(b"shared\n"),
            )]),
        );
        let before = snapshot(root);

        let refusals = [
            args(&[
                "--kind",
                "connector",
                "--type",
                "ears",
                "--title",
                "Ambiguous",
                "--tail",
                "kkkkkkkk",
            ]),
            args(&[
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                "Missing claim",
                "--claim",
                "absent.rs",
            ]),
            args(&[
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                "Owned claim",
                "--claim",
                "shared.rs",
            ]),
            args(&[
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                "Wrong ends",
                "--head",
                FIRST,
            ]),
            args(&[
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                "Missing prose",
                "--rationale",
                "absent.txt",
            ]),
            args(&[
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                "Two\nlines",
            ]),
        ];
        for arguments in refusals {
            assert!(prepare(root, &arguments).is_err(), "{arguments:?}");
            assert_eq!(snapshot(root), before, "no write for {arguments:?}");
        }
    }

    #[test]
    fn a_fresh_connector_has_no_stale_pins_in_the_graph() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        fs::write(root.join("note.txt"), b"head prose\n").expect("prose source");

        let make = |arguments: &[&str]| -> String {
            let prepared = prepare(root, &args(arguments)).expect("prepare");
            commit(root, prepared).expect("commit")
        };
        let tail = make(&["--kind", "decision", "--type", "text", "--title", "Tail"]);
        let head = make(&[
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Head",
            "--rationale",
            "note.txt",
        ]);
        let connector = make(&[
            "--kind",
            "connector",
            "--type",
            "ears",
            "--title",
            "Fresh check",
            "--tail",
            &tail,
            "--head",
            &head,
        ]);

        let graph = Graph::load(root).expect("load graph");
        assert!(
            graph.stale.is_empty(),
            "a brand-new connector is never stale: {:?}",
            graph.stale
        );
        assert!(graph.unpinned.is_empty(), "new never writes `current`");
        assert!(graph.dangling.is_empty());
        assert!(graph.cycles.is_empty());

        let node = store::read_node(root, &connector).expect("read connector");
        for pin in node.record.head.iter().chain(node.record.tail.iter()) {
            assert_ne!(pin.at, "current");
            assert_eq!(
                pin.at, graph.nodes[&pin.id].digest,
                "{} pins the target's current digest",
                pin.id
            );
        }
    }

    #[test]
    fn help_is_an_answer_without_touching_the_store() {
        let reply = run(&args(&["new", "--help"])).expect("help");
        let text = crate::render_reply(reply, false).expect("render help");
        assert!(text.starts_with("usage: deccy new --kind K"), "{text}");
        assert!(text.contains("--rationale FILE|-"), "{text}");
    }

    #[test]
    fn a_store_claim_is_refused_in_prepare_before_anything_is_created() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        let before = snapshot(root);

        for claim in [
            ".deccy",
            ".deccy/nodes/new.json",
            "./.deccy/nodes/new.json",
            ".deccy/./rationale/new.md",
            "fixture/../.deccy/nodes/new.json",
        ] {
            let arguments = args(&[
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                "Inside store",
                "--claim",
                claim,
                "--create",
            ]);
            let refusal = match prepare(root, &arguments) {
                Ok(_) => panic!("{claim:?} must be refused"),
                Err(error) => error,
            };
            let text = format!("{refusal}");
            assert!(text.contains(claim), "the path is named: {text}");
            assert!(
                text.to_lowercase().contains("not artifacts"),
                "the reason is named: {text}"
            );
            assert!(
                text.contains("record and prose"),
                "the overlap is named: {text}"
            );
            assert_eq!(snapshot(root), before, "no write for {claim:?}");
        }

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(".deccy", root.join("store-alias"))
                .expect("symlink alias to the store");
            let before_alias = snapshot(root);
            let claim = "store-alias/nodes/new.json";
            let arguments = args(&[
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                "Aliased store",
                "--claim",
                claim,
                "--create",
            ]);
            let refusal = match prepare(root, &arguments) {
                Ok(_) => panic!("{claim:?} must be refused"),
                Err(error) => error,
            };
            let text = format!("{refusal}");
            assert!(text.contains(claim), "the path is named: {text}");
            assert!(
                text.to_lowercase().contains("not artifacts"),
                "a resolved alias is refused too: {text}"
            );
            assert_eq!(snapshot(root), before_alias, "no write for {claim:?}");
        }
    }

    #[test]
    fn a_store_name_prefix_outside_the_store_is_still_a_claim_path() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        fs::create_dir(root.join(".deccy-old")).expect("a sibling directory");

        let arguments = args(&[
            "--kind",
            "decision",
            "--type",
            "text",
            "--title",
            "Outside store",
            "--claim",
            ".deccy-old/pending.rs",
            "--create",
        ]);
        let prepared = prepare(root, &arguments).expect("a prefix is not containment");
        assert!(prepared.claims.iter().any(|claim| claim.create));
    }

    #[test]
    fn a_failed_commit_removes_only_the_claim_files_this_run_created() {
        // Blocking either publication destination makes `write_node` refuse after `--create` has
        // already made a claim file, without writing any node of its own.
        for blocked in ["record", "rationale"] {
            let temp = TempDir::new().expect("TempDir");
            let root = temp.path();
            store::init(root).expect("init");
            fs::write(root.join("old.rs"), b"old bytes\n").expect("existing claim");
            fs::write(root.join("also-old.rs"), b"also old\n")
                .expect("existing claim under --create");
            fs::write(root.join("note.txt"), b"prose\n").expect("rationale source");

            let mut flags = vec![
                "--kind",
                "decision",
                "--type",
                "text",
                "--title",
                "Rollback",
                "--claim",
                "old.rs",
                "--claim",
                "also-old.rs",
                "--claim",
                "fresh.rs",
                "--create",
            ];
            if blocked == "rationale" {
                flags.extend(["--rationale", "note.txt"]);
            }
            let prepared = prepare(root, &args(&flags)).expect("prepare");
            assert_eq!(
                prepared.claims.iter().filter(|claim| claim.create).count(),
                1,
                "only fresh.rs belongs to this run"
            );
            if blocked == "record" {
                fs::create_dir(store::node_path(root, &prepared.id)).expect("block the record");
            } else {
                fs::create_dir(root.join(".deccy").join(rationale_pointer(&prepared.id)))
                    .expect("block the prose");
            }
            let before = snapshot(root);

            assert!(commit(root, prepared).is_err(), "{blocked} write refuses");
            assert_eq!(
                snapshot(root),
                before,
                "{blocked}: only this run's created claim was removed"
            );
            assert_eq!(
                fs::read(root.join("old.rs")).expect("old claim"),
                b"old bytes\n"
            );
            assert_eq!(
                fs::read(root.join("also-old.rs")).expect("claim that already existed"),
                b"also old\n"
            );
            assert!(!root.join("fresh.rs").exists(), "the new file was undone");
        }
    }
}
