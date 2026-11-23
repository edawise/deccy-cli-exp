//! The store is two plain, diffable files per node: a record under `nodes/<id>.json` and, when
//! the record points at one, its prose under `rationale/<id><ext>` (any name and any extension).
//! `format` is the one other file in the layout; there is no index, no log and no VCS state.
//!
//! `init` claims `.deccy` with one exclusive `mkdir`: that is the whole lock. Nothing is read
//! from a VCS here, and no VCS is configured. A second `init` names the directory it could not
//! claim and a remedy, and touches nothing on disk.
//!
//! Every published file goes through a temp file in its **own** directory, a data flush, a
//! rename and a directory flush. A reader therefore sees either the old bytes or the complete
//! new ones, never a partial `<id>.json`, and a failure leaves no `.tmp-…` file behind. The
//! rationale is published before the record that points at it; only after the record rename is
//! an obsolete rationale removed, so a failed write cannot leave a record pointing at a file
//! that no longer exists.
//!
//! Node ids are validated before any path is built from them, rationale pointers come from the
//! record's own checked path rule, and every IO failure becomes a [`Refusal`] naming the path
//! and the cause. Nothing in this module panics.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::canonical;
use crate::ids;
use crate::record::{self, Record};
use crate::refusal::Refusal;

/// The store directory, claimed once by `init`.
pub const DIR: &str = ".deccy";
/// Where records live, one `<id>.json` per node.
pub const NODES: &str = "nodes";
/// Where prose lives, named and extended by whoever wrote it.
pub const RATIONALE: &str = "rationale";
/// The format marker, written once by `init`.
pub const FORMAT: &str = "format";
/// The exact bytes of the format marker — one line, with a trailing newline.
pub const FORMAT_LINE: &str = "deccy-cli-exp 1\n";

/// One node: its record and the bytes its rationale pointer names, if it has one.
/// `None` means "no pointer"; a pointer to an empty file reads as `Some(Vec::new())`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub record: Record,
    pub rationale: Option<Vec<u8>>,
}

/// A refusal carrying the operation, the path and the underlying cause.
fn io_refusal(action: &str, path: &Path, error: &io::Error) -> Refusal {
    Refusal::new(format!("could not {action} {}", path.display()))
        .with_evidence(format!("path: {}", path.display()))
        .with_evidence(format!("cause: {error}"))
}

/// A refusal for a path whose *kind* is wrong, naming both the path and the kind found.
fn kind_refusal(path: &Path, kind: &str) -> Refusal {
    Refusal::new(format!(
        "{} is a {kind}, not a regular file",
        path.display()
    ))
    .with_evidence(format!("path: {}", path.display()))
    .with_evidence(format!("found kind: {kind}"))
    .with_evidence("a store file and a claimed file are both plain regular files")
}

/// A refusal that names an id nobody may use as a file name. No caller builds a path first.
fn id_refusal(id: &str, error: &Refusal) -> Refusal {
    Refusal::new(format!("{id:?} is not a node id"))
        .with_evidence(format!("id check: {}", error.reason))
        .with_evidence("ids are 32 reverse-hex characters (alphabet k..z)")
        .with_evidence("no store path is built from an invalid id")
}

/// Check an id before it can become a component of any path.
fn check_id(id: &str) -> Result<(), Refusal> {
    ids::decode(id)
        .map(|_| ())
        .map_err(|error| id_refusal(id, &error))
}

fn deccy_dir(root: &Path) -> PathBuf {
    root.join(DIR)
}

fn nodes_dir(root: &Path) -> PathBuf {
    deccy_dir(root).join(NODES)
}

/// The one path a record is published at. Callers validate the id first; this function only
/// assembles the layout path, because the frozen boundary returns a `PathBuf`, not a `Result`.
pub fn node_path(root: &Path, id: &str) -> PathBuf {
    nodes_dir(root).join(format!("{id}.json"))
}

/// Flush the directory entry for `path`, so a create, rename or removal is durable as well as
/// atomic. Mirrors the style ancestor's `sync_dir_entry`/`sync_parent` pair.
fn sync_parent(path: &Path) -> io::Result<()> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    File::open(parent)?.sync_all()
}

fn sync_directory(directory: &Path) -> io::Result<()> {
    File::open(directory)?.sync_all()
}

/// Temp names are hidden, scoped to the destination's own directory (so rename cannot cross a
/// filesystem boundary) and unique across processes and within one process. The counter also
/// makes two temp files in one directory distinguishable in a test or after a crash.
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Test-only seam for the sequence above. A test that needs to know which temp names will be
/// tried pins its own thread's counter to a base it owns; sibling tests keep using the global
/// counter and cannot move a pinned test's names. No `unsafe`, no dependency, and no effect on
/// non-test builds.
#[cfg(test)]
mod temp_sequence {
    use std::cell::Cell;

    thread_local! {
        static PINNED: Cell<Option<u64>> = Cell::new(None);
    }

    /// Pin this thread's next temp sequence to `base` until the guard is dropped.
    pub(super) struct Pin {
        base: u64,
    }

    impl Pin {
        pub(super) fn at(base: u64) -> Self {
            PINNED.with(|slot| slot.set(Some(base)));
            Self { base }
        }

        /// Rewind to `base`, e.g. so the write under test retries the names just occupied.
        pub(super) fn rewind(&self) {
            PINNED.with(|slot| slot.set(Some(self.base)));
        }
    }

    impl Drop for Pin {
        fn drop(&mut self) {
            PINNED.with(|slot| slot.set(None));
        }
    }

    pub(super) fn next() -> u64 {
        PINNED.with(|slot| match slot.get() {
            Some(sequence) => {
                slot.set(Some(sequence.wrapping_add(1)));
                sequence
            }
            None => super::TEMP_SEQUENCE.fetch_add(1, super::Ordering::Relaxed),
        })
    }
}

#[cfg(not(test))]
fn next_temp_sequence() -> u64 {
    TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
fn next_temp_sequence() -> u64 {
    temp_sequence::next()
}

fn temp_path(directory: &Path, label: &str) -> PathBuf {
    let sequence = next_temp_sequence();
    directory.join(format!(".tmp-{}-{sequence}-{label}", std::process::id()))
}

/// Write fresh bytes into a temp file and flush the file's data before it is published.
fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Publish `bytes` at `path`: temp file beside the destination, flush, rename, flush the
/// directory. The temp file is removed on every failure before the rename; after the rename it
/// no longer exists. A temp name that already exists belongs to someone else and is never
/// truncated or removed — a fresh name is tried instead.
fn atomic_write(path: &Path, bytes: &[u8], label: &str) -> Result<(), Refusal> {
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    for _ in 0..64 {
        let temp = temp_path(directory, label);
        match write_synced(&temp, bytes) {
            Ok(()) => {
                if let Err(error) = fs::rename(&temp, path) {
                    let _ = fs::remove_file(&temp);
                    return Err(io_refusal("publish", path, &error));
                }
                return sync_parent(path)
                    .map_err(|error| io_refusal("sync the directory holding", path, &error));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Err(io_refusal("write the temporary file for", &temp, &error));
            }
        }
    }
    Err(Refusal::new(format!(
        "could not find a free temp file name in {}",
        directory.display()
    ))
    .with_evidence("64 candidate names were already taken")
    .with_evidence("no destination file was changed"))
}

/// The pieces of the layout we created ourselves, tracked so a failed `init` removes only its
/// own work. A directory that was already there when we looked is never removed.
#[derive(Default)]
struct Created {
    nodes: bool,
    rationale: bool,
    format: bool,
}

/// Create `.deccy/nodes/`, `.deccy/rationale/` and `format`. `.deccy` itself must not exist:
/// the exclusive `create_dir` in [`init`] is the lock, so a second `init` cannot adopt a store.
fn build_layout(deccy: &Path, created: &mut Created) -> Result<(), Refusal> {
    let nodes = deccy.join(NODES);
    fs::create_dir(&nodes).map_err(|error| io_refusal("create", &nodes, &error))?;
    created.nodes = true;
    sync_parent(&nodes).map_err(|error| io_refusal("sync the parent of", &nodes, &error))?;

    let rationale = deccy.join(RATIONALE);
    fs::create_dir(&rationale).map_err(|error| io_refusal("create", &rationale, &error))?;
    created.rationale = true;
    sync_parent(&rationale)
        .map_err(|error| io_refusal("sync the parent of", &rationale, &error))?;

    let format = deccy.join(FORMAT);
    created.format = true;
    atomic_write(&format, FORMAT_LINE.as_bytes(), "format")?;
    sync_directory(deccy).map_err(|error| io_refusal("sync", deccy, &error))?;
    sync_parent(deccy).map_err(|error| io_refusal("sync the parent of", deccy, &error))
}

/// Best-effort rollback after a failed layout build. The `.deccy` directory is removed only
/// because this very call created it with the exclusive claim; everything inside is removed
/// deepest-first and only if we recorded making it.
fn rollback_layout(deccy: &Path, created: &Created) {
    if created.format {
        let _ = fs::remove_file(deccy.join(FORMAT));
    }
    if created.rationale {
        let _ = fs::remove_dir(deccy.join(RATIONALE));
    }
    if created.nodes {
        let _ = fs::remove_dir(deccy.join(NODES));
    }
    let _ = fs::remove_dir(deccy);
}

/// Create the store layout at `root`, or refuse without changing a thing on disk.
///
/// The exclusive `mkdir` of `.deccy` is the lock: `AlreadyExists` means somebody else owns it,
/// whether it is a finished store, a file or a half-built tree. No VCS is read or configured.
pub fn init(root: &Path) -> Result<(), Refusal> {
    let deccy = deccy_dir(root);
    if let Err(error) = fs::create_dir(&deccy) {
        if error.kind() == io::ErrorKind::AlreadyExists {
            return Err(Refusal::new(format!("{} already exists", deccy.display()))
                .with_evidence(format!("path: {}", deccy.display()))
                .with_evidence("remove, move or reuse the existing .deccy before init")
                .with_evidence("init never adopts a store it did not create"));
        }
        return Err(io_refusal("create", &deccy, &error));
    }
    let mut created = Created::default();
    if let Err(error) = build_layout(&deccy, &mut created) {
        rollback_layout(&deccy, &created);
        return Err(error);
    }
    Ok(())
}

/// Read a regular file's bytes, or `None` when it is absent. Symlinks, directories and other
/// non-files are refused by kind: their contents are never treated as record or prose bytes.
fn read_regular_opt(path: &Path) -> Result<Option<Vec<u8>>, Refusal> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_refusal("inspect", path, &error)),
    };
    if metadata.file_type().is_symlink() {
        return Err(kind_refusal(path, "symlink"));
    }
    if metadata.is_dir() {
        return Err(kind_refusal(path, "directory"));
    }
    if !metadata.is_file() {
        return Err(kind_refusal(path, "special file"));
    }
    fs::read(path)
        .map(Some)
        .map_err(|error| io_refusal("read", path, &error))
}

/// Read a regular file's bytes, refusing a missing path by name.
fn read_regular(path: &Path) -> Result<Vec<u8>, Refusal> {
    read_regular_opt(path)?.ok_or_else(|| {
        Refusal::new(format!("no file at {}", path.display()))
            .with_evidence(format!("path: {}", path.display()))
            .with_evidence("the path must exist and be a regular file")
    })
}

/// Refuse an existing destination that is not a file we can replace by rename. Absent is fine.
fn check_destination_file(path: &Path) -> Result<(), Refusal> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(kind_refusal(path, "symlink"));
            }
            if metadata.is_dir() {
                return Err(kind_refusal(path, "directory"));
            }
            if !metadata.is_file() {
                return Err(kind_refusal(path, "special file"));
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_refusal("inspect", path, &error)),
    }
}

/// The record bytes exactly as they are on disk, with no parsing and no rewriting.
pub fn read_record_bytes(root: &Path, id: &str) -> Result<Vec<u8>, Refusal> {
    check_id(id)?;
    read_regular(&node_path(root, id))
}

/// Read a record strictly and then its rationale through the record's pointer.
/// A pointer with no file is a refusal naming both the pointer and the path.
pub fn read_node(root: &Path, id: &str) -> Result<Node, Refusal> {
    check_id(id)?;
    let path = node_path(root, id);
    let bytes = read_record_bytes(root, id)?;
    let value = canonical::parse(&bytes)
        .map_err(|error| error.with_evidence(format!("record: {}", path.display())))?;
    let record = Record::from_value(&value)
        .map_err(|error| error.with_evidence(format!("record: {}", path.display())))?;
    let rationale =
        match record.rationale.as_deref() {
            None => None,
            Some(pointer) => {
                let prose_path = deccy_dir(root).join(pointer);
                Some(read_regular(&prose_path).map_err(|error| {
                    error.with_evidence(format!("rationale pointer: {pointer}"))
                })?)
            }
        };
    Ok(Node { record, rationale })
}

/// A rationale pointer and its bytes must agree: no absent bytes for a pointer, and no orphan
/// bytes without one. `null` is not an empty second spelling of a prose file.
fn check_rationale_pair(node: &Node) -> Result<(), Refusal> {
    match (&node.record.rationale, &node.rationale) {
        (Some(pointer), Some(_)) => record::check_rationale_path(pointer)
            .map_err(|error| error.with_evidence(format!("node: {}", node.record.id))),
        (None, None) => Ok(()),
        (Some(pointer), None) => Err(Refusal::new(format!(
            "node {} points at {pointer} but carries no rationale bytes",
            node.record.id
        ))
        .with_evidence(format!("pointer: {pointer}"))
        .with_evidence("write the prose with the record, or clear the pointer")),
        (None, Some(_)) => Err(Refusal::new(format!(
            "node {} carries rationale bytes but has no pointer",
            node.record.id
        ))
        .with_evidence("a null rationale means there is no prose file")
        .with_evidence("set a rationale pointer, or drop the bytes")),
    }
}

/// The pointer of a record already on disk, if there is one. An unreadable or malformed existing
/// record is refused rather than overwritten: we do not destroy state we cannot interpret.
fn existing_pointer(root: &Path, id: &str) -> Result<Option<String>, Refusal> {
    let path = node_path(root, id);
    let Some(bytes) = read_regular_opt(&path)? else {
        return Ok(None);
    };
    let value = canonical::parse(&bytes)
        .map_err(|error| error.with_evidence(format!("record: {}", path.display())))?;
    let record = Record::from_value(&value)
        .map_err(|error| error.with_evidence(format!("record: {}", path.display())))?;
    Ok(record.rationale)
}

/// Remove a rationale the new record no longer points at, after the new record is published.
/// A missing file is already the state we want; any other failure is a refusal naming it.
fn remove_old_rationale(root: &Path, pointer: &str) -> Result<(), Refusal> {
    let path = deccy_dir(root).join(pointer);
    match fs::remove_file(&path) {
        Ok(()) => sync_parent(&path)
            .map_err(|error| io_refusal("sync the directory holding", &path, &error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_refusal("remove old rationale", &path, &error)),
    }
}

/// Publish a node: rationale first, record last, each through a temp file and rename.
///
/// A failed rationale write cannot create or touch a record. An obsolete rationale is removed
/// only once the record that used to point at it has been replaced. The id is validated before
/// any path is built from it.
pub fn write_node(root: &Path, node: &Node) -> Result<(), Refusal> {
    check_id(&node.record.id)?;
    node.record
        .validate()
        .map_err(|error| error.with_evidence(format!("node: {}", node.record.id)))?;
    check_rationale_pair(node)?;

    let old_pointer = existing_pointer(root, &node.record.id)?;
    let pretty = node.record.pretty()?;

    if let (Some(pointer), Some(bytes)) =
        (node.record.rationale.as_deref(), node.rationale.as_deref())
    {
        let prose_path = deccy_dir(root).join(pointer);
        check_destination_file(&prose_path)?;
        atomic_write(&prose_path, bytes, "rationale")?;
    }

    atomic_write(
        &node_path(root, &node.record.id),
        pretty.as_bytes(),
        "record",
    )?;

    if let Some(old) = old_pointer {
        if Some(old.as_str()) != node.record.rationale.as_deref() {
            remove_old_rationale(root, &old)?;
        }
    }
    Ok(())
}

// The store keeps its own claim-path helpers instead of sharing the verb's: the input here is
// a recorded claim key, not an argv path, so a refusal must name the node and use the store's
// wording (the verb's wording is about claiming, not removing). The house style already prefers
// per-module helpers over shared machinery, so both modules state their own path rules locally.

/// A claim path is relative and made of ordinary components. An absolute path, `.`, `..` or a
/// drive prefix could name something outside the working directory, which is never allowed.
fn relative_claim_path(id: &str, text: &str) -> Result<PathBuf, Refusal> {
    let path = Path::new(text);
    let components: Vec<Component<'_>> = path.components().collect();
    let drive = matches!(
        components.first(),
        Some(Component::Normal(name)) if name.to_string_lossy().ends_with(':')
    );
    if components.is_empty()
        || drive
        || components
            .iter()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(claim_rule_refusal(
            id,
            text,
            format!("claim path {text:?} is not a relative path"),
            "a claim path is relative to the working directory and never leaves it",
        ));
    }
    Ok(path.to_path_buf())
}

/// Resolve existing components (so an alias of `.deccy` cannot hide the store) and keep absent
/// ones verbatim. A missing path is not a refusal; it is already the desired state at unlink time.
fn resolved_claim_path(root: &Path, relative: &Path) -> Option<PathBuf> {
    let mut resolved = fs::canonicalize(root).ok()?;
    for part in relative.components() {
        let Component::Normal(name) = part else {
            return None;
        };
        let next = resolved.join(name);
        resolved = match fs::canonicalize(&next) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => next,
            Err(_) => return None,
        };
    }
    Some(resolved)
}

/// Whether a recorded claim resolves inside `.deccy/`, including through a symlinked parent.
fn claim_resolves_inside_store(root: &Path, relative: &Path) -> bool {
    let Some(claim) = resolved_claim_path(root, relative) else {
        return false;
    };
    let Ok(store_root) = fs::canonicalize(deccy_dir(root)) else {
        return false;
    };
    claim.starts_with(store_root)
}

/// The four evidence lines every recorded-claim-path refusal shares, ending with the remedy.
fn claim_rule_refusal(id: &str, text: &str, reason: String, detail: &str) -> Refusal {
    Refusal::new(reason)
        .with_evidence(format!("node: {id}"))
        .with_evidence(format!("path: {text:?}"))
        .with_evidence(detail.to_string())
        .with_evidence(format!(
            "release it first with deccy claim {id} --release {text}"
        ))
}

/// A wrong kind for a recorded claim: the reason names the path, the evidence names what was
/// found and the way to keep the artifact. `found` differs from `kind` for a symlinked parent,
/// which is the same symlink refusal but names the component that was actually found.
fn claim_kind_refusal(id: &str, text: &str, kind: &str, found: &str) -> Refusal {
    claim_rule_refusal(
        id,
        text,
        format!("claim path {text:?} is a {kind}, not a regular file"),
        &format!("found kind: {found}"),
    )
}

/// Unexpected IO while inspecting a claim is still a refusal about that node and that key.
fn claim_inspection_refusal(id: &str, text: &str, error: &io::Error) -> Refusal {
    claim_rule_refusal(
        id,
        text,
        format!("could not inspect claim path {text:?}"),
        &format!("cause: {error}"),
    )
}

/// Check one recorded claim key with `symlink_metadata` from the root outwards, so neither the
/// file nor any parent can redirect an unlink. Absence is fine; the path is never opened.
fn check_claim_path(root: &Path, id: &str, text: &str) -> Result<PathBuf, Refusal> {
    let relative = relative_claim_path(id, text)?;
    if claim_resolves_inside_store(root, &relative) {
        return Err(claim_rule_refusal(
            id,
            text,
            format!(
                "claim path {text:?} is inside the store's {} directory",
                DIR
            ),
            "the store's own files are not artifacts",
        ));
    }

    let path = root.join(&relative);
    // Defer `NotADirectory`: a symlinked parent must be named as such before this becomes a
    // generic inspection error. An absent path is simply tolerated.
    let mut blocked = None;
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) if error.kind() == io::ErrorKind::NotADirectory => {
            blocked = Some(error);
            None
        }
        Err(error) => return Err(claim_inspection_refusal(id, text, &error)),
    };
    if metadata
        .as_ref()
        .is_some_and(|metadata| metadata.file_type().is_symlink())
    {
        return Err(claim_kind_refusal(id, text, "symlink", "symlink"));
    }

    let parts: Vec<Component<'_>> = relative.components().collect();
    let mut current = root.to_path_buf();
    for part in &parts[..parts.len() - 1] {
        let Component::Normal(name) = part else {
            return Err(claim_inspection_refusal(
                id,
                text,
                &io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a non-ordinary claim component",
                ),
            ));
        };
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(claim_kind_refusal(id, text, "symlink", "symlink parent"))
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(claim_inspection_refusal(id, text, &error)),
        }
    }

    if let Some(error) = blocked {
        return Err(claim_inspection_refusal(id, text, &error));
    }
    match metadata {
        Some(metadata) if metadata.is_dir() => {
            Err(claim_kind_refusal(id, text, "directory", "directory"))
        }
        Some(metadata) if !metadata.is_file() => {
            Err(claim_kind_refusal(id, text, "special file", "special file"))
        }
        _ => Ok(path),
    }
}

/// What a removal left behind: the id, the title it had, the rationale pointer it held, and the
/// claim paths this call actually unlinked.
pub struct Removed {
    pub id: String,
    pub title: String,
    pub rationale: Option<String>,
    /// Claim paths this call actually unlinked, sorted. A claim whose file was already absent is
    /// not listed: the reply names what this run did, not what it found missing.
    pub deleted: Vec<String>,
}

/// Remove one file, tolerating its absence, and flush the directory that held it. `true` means
/// this call unlinked it, so a caller can report exactly what it did rather than what it found.
fn remove_file_and_sync(path: &Path) -> Result<bool, Refusal> {
    match fs::remove_file(path) {
        Ok(()) => {
            sync_parent(path)
                .map_err(|error| io_refusal("sync the directory holding", path, &error))?;
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io_refusal("remove", path, &error)),
    }
}

/// Delete one node's claims, its prose and finally its record.
///
/// Every claim path is pre-flighted before the first unlink; then the claims go in sorted order,
/// the prose, and the record last. The record is read as bytes and parsed strictly, but neither
/// prose nor claim contents are ever read. The id is checked before any path is built, and the
/// usual id, parse and id/file-name refusals keep their order.
///
/// The record's continued existence means the removal is incomplete, so a failed or interrupted
/// removal can be retried with the same command and converges: the retry re-reads the record,
/// tolerates what is already gone and finishes the rest. Deleting the record first would make a
/// mid-flight failure unrecoverable through the tool (the retry would refuse with no matching
/// id); record-last leaves at worst a record whose claims or prose are already gone, visible as
/// `missing_claims` / `missing_rationale` and fixed by that same retry.
///
/// Every unlink tolerates `NotFound`, because an already-absent file is the state we want, and
/// syncs the parent directory. No other node is consulted.
pub fn remove_node(root: &Path, id: &str) -> Result<Removed, Refusal> {
    check_id(id)?;

    let path = node_path(root, id);
    let bytes = read_regular(&path)?;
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

    // A hand-written or legacy record can name paths that `check_claim_key` permits but removal
    // must never follow. Decide all of them now: a refusal on the last key leaves the first
    // claim, the prose and the record byte-identical.
    for key in record.claims.keys() {
        check_claim_path(root, id, key)?;
    }

    let mut deleted = Vec::new();
    for key in record.claims.keys() {
        if remove_file_and_sync(&root.join(key))? {
            deleted.push(key.clone());
        }
    }
    if let Some(pointer) = record.rationale.as_deref() {
        remove_file_and_sync(&deccy_dir(root).join(pointer))?;
    }
    remove_file_and_sync(&path)?;

    Ok(Removed {
        id: record.id,
        title: record.title,
        rationale: record.rationale,
        deleted,
    })
}

/// Refuse a file in `nodes/` whose name is not exactly `<valid id>.json`, naming the file.
fn stray_node_file(name: &str, directory: &Path) -> Refusal {
    Refusal::new(format!("stray file {name:?} in {}", directory.display()))
        .with_evidence(format!("file: {name:?}"))
        .with_evidence("node files are named <32-character reverse-hex id>.json")
        .with_evidence("remove the file, or rename it to a valid node id")
}

/// Every node id present on disk, sorted, with strays refused by name.
pub fn ids(root: &Path) -> Result<Vec<String>, Refusal> {
    let directory = nodes_dir(root);
    let entries =
        fs::read_dir(&directory).map_err(|error| io_refusal("list", &directory, &error))?;
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| io_refusal("read an entry in", &directory, &error))?;
        let name = entry.file_name();
        let name = match name.to_str() {
            Some(name) => name,
            None => {
                return Err(Refusal::new(format!(
                    "non-UTF-8 node file name in {}",
                    directory.display()
                ))
                .with_evidence(format!("name: {:?}", entry.file_name()))
                .with_evidence("node files are named <32-character reverse-hex id>.json"))
            }
        };
        let Some(id) = name.strip_suffix(".json") else {
            return Err(stray_node_file(name, &directory));
        };
        if ids::decode(id).is_err() {
            return Err(stray_node_file(name, &directory));
        }
        found.push(id.to_string());
    }
    found.sort();
    Ok(found)
}

/// Snapshot a whole file as `BLAKE3("deccy-blob\n" ‖ file bytes)`.
///
/// Missing, symlinked and non-regular paths are refused by name and kind: the hash must always
/// describe bytes that really are there, never an absence or a pointer that can move.
pub fn snapshot_claim(path: &Path) -> Result<String, Refusal> {
    let metadata =
        fs::symlink_metadata(path).map_err(|error| io_refusal("inspect", path, &error))?;
    if metadata.file_type().is_symlink() {
        return Err(kind_refusal(path, "symlink"));
    }
    if metadata.is_dir() {
        return Err(kind_refusal(path, "directory"));
    }
    if !metadata.is_file() {
        return Err(kind_refusal(path, "special file"));
    }
    let mut file = File::open(path).map_err(|error| io_refusal("open", path, &error))?;
    let opened = file
        .metadata()
        .map_err(|error| io_refusal("inspect the open file", path, &error))?;
    if !opened.file_type().is_file() {
        return Err(kind_refusal(path, "special file"));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| io_refusal("read", path, &error))?;
    Ok(canonical::blob_digest(&bytes))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    use tempfile::TempDir;

    use super::*;
    use crate::record::Kind;

    const ID: &str = "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp";
    const SIBLING: &str = "zvynlyossromryrnolqmnryrsowlmpuz";

    fn rationale_dir(root: &Path) -> PathBuf {
        deccy_dir(root).join(RATIONALE)
    }

    fn node(id: &str, pointer: Option<&str>, rationale: Option<&[u8]>) -> Node {
        let record = Record::new(
            BTreeMap::new(),
            id,
            Kind::Decision,
            "text",
            pointer.map(str::to_string),
            format!("Decision {id}"),
            vec![],
            vec![],
        )
        .expect("valid record");
        Node {
            record,
            rationale: rationale.map(<[u8]>::to_vec),
        }
    }

    fn refusal<T>(result: Result<T, Refusal>) -> Refusal {
        match result {
            Ok(_) => panic!("expected a refusal"),
            Err(error) => error,
        }
    }

    fn names(directory: &Path) -> Vec<String> {
        let mut found: Vec<String> = fs::read_dir(directory)
            .expect("read_dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .into_string()
                    .expect("utf-8 name")
            })
            .collect();
        found.sort();
        found
    }

    fn has_temp(directory: &Path) -> bool {
        names(directory)
            .iter()
            .any(|name| name.starts_with(".tmp-"))
    }

    /// A decision with claims: the digests are arbitrary valid hashes, because removal checks
    /// the keys' paths rather than re-hashing the artifacts.
    fn claimed_node(
        id: &str,
        pointer: Option<&str>,
        rationale: Option<&[u8]>,
        claims: &[&str],
    ) -> Node {
        let mut written = node(id, pointer, rationale);
        written.record.claims = claims
            .iter()
            .map(|key| (key.to_string(), canonical::blob_digest(key.as_bytes())))
            .collect();
        written
    }

    /// A hand-written six-field record on disk, built the way the broken-record fixtures are:
    /// `Record::new` still checks the key, so `../x`, `/abs` and `.deccy/...` are all legal keys
    /// that only the removal path can refuse. The prose is written beside it so it can be
    /// compared before and after a refusal.
    fn handwrite_record(
        root: &Path,
        id: &str,
        claims: &[&str],
        pointer: &str,
        prose: &[u8],
    ) -> Vec<u8> {
        let record = claimed_node(id, Some(pointer), Some(prose), claims).record;
        let bytes = record.pretty().expect("pretty record").into_bytes();
        fs::write(node_path(root, id), &bytes).expect("hand-written record");
        fs::write(deccy_dir(root).join(pointer), prose).expect("hand-written prose");
        bytes
    }

    /// Every claim-path refusal has the same four evidence lines in the same order: the node,
    /// the key as written, the kind/rule found, and the way to keep the artifact.
    fn assert_claim_refusal(error: &Refusal, reason: String, key: &str, id: &str, detail: &str) {
        assert_eq!(error.reason, reason);
        assert_eq!(
            error.evidence,
            vec![
                format!("node: {id}"),
                format!("path: {key:?}"),
                detail.to_string(),
                format!("release it first with deccy claim {id} --release {key}"),
            ]
        );
    }

    #[test]
    fn format_is_exactly_one_line_and_init_claims_deccy_exclusively() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");
        assert_eq!(
            fs::read(deccy_dir(root).join(FORMAT)).expect("read format"),
            FORMAT_LINE.as_bytes().to_vec()
        );
        assert_eq!(FORMAT_LINE, "deccy-cli-exp 1\n");
        assert_eq!(names(root), vec![DIR.to_string()]);
        assert_eq!(
            names(&deccy_dir(root)),
            vec![FORMAT.to_string(), NODES.to_string(), RATIONALE.to_string()]
        );

        let error = refusal(init(root));
        let text = format!("{}\n{}", error.reason, error.evidence.join("\n"));
        assert!(text.contains(DIR), "{error}");
        assert!(text.contains("remove"), "{error}");
        assert_eq!(names(root), vec![DIR.to_string()]);
        assert_eq!(
            fs::read(deccy_dir(root).join(FORMAT)).expect("format unchanged"),
            FORMAT_LINE.as_bytes().to_vec()
        );
    }

    #[test]
    fn temp_names_are_hidden_scoped_and_unique() {
        let temp = TempDir::new().expect("TempDir");
        let directory = temp.path();
        let first = temp_path(directory, "rationale");
        let second = temp_path(directory, "record");
        assert_eq!(first.parent(), Some(directory));
        let first_name = first
            .file_name()
            .and_then(|name| name.to_str())
            .expect("name");
        assert!(first_name.starts_with(".tmp-"), "{first_name}");
        assert!(first_name.ends_with("-rationale"), "{first_name}");
        assert!(first_name.contains(&std::process::id().to_string()));
        assert_ne!(first, second);

        init(temp.path()).expect("init");
        // Called from here so the counter above cannot make the sequence depend on test order.
        write_node(temp.path(), &node(ID, None, None)).expect("write");
        assert!(!has_temp(&nodes_dir(temp.path())));
        assert!(!has_temp(&rationale_dir(temp.path())));
    }

    #[test]
    fn a_failed_write_removes_its_temp_file() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let pointer = format!("rationale/{ID}.md");
        fs::create_dir(deccy_dir(root).join(&pointer)).expect("blocking directory");
        let error = refusal(write_node(root, &node(ID, Some(&pointer), Some(b"prose"))));
        assert!(format!("{error}").contains(&pointer), "{error}");
        assert!(!has_temp(&rationale_dir(root)));
        assert!(!has_temp(&nodes_dir(root)));
        assert_eq!(names(&nodes_dir(root)), Vec::<String>::new());

        // A rename failure (the record destination is a directory) also cleans up its temp.
        let other = "zvynlyossromryrnolqmnryrsowlmpuz";
        fs::create_dir(node_path(root, other)).expect("blocking record directory");
        let _ = refusal(write_node(root, &node(other, None, None)));
        assert!(!has_temp(&nodes_dir(root)));
    }

    #[test]
    fn a_failed_record_write_leaves_an_existing_record_untouched_and_no_new_temp() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let original = node(ID, None, None);
        write_node(root, &original).expect("first write");
        let record_path = node_path(root, ID);
        let original_bytes = fs::read(&record_path).expect("record before");

        // Occupy the 64 consecutive temp names the record writer would try. They are foreign
        // files: the writer must neither truncate nor remove them, and must refuse before any
        // destination is touched. This is a deterministic stand-in for a failed record write
        // against a record that already exists.
        const BASE: u64 = 1_000_000;
        let directory = nodes_dir(root);
        let sequence = temp_sequence::Pin::at(BASE);
        let mut occupied = Vec::new();
        for _ in 0..64 {
            let path = temp_path(&directory, "record");
            fs::write(&path, b"someone else's temp").expect("occupy temp");
            occupied.push(path);
        }
        // Retry exactly the names just occupied, regardless of what other tests do.
        sequence.rewind();

        let mut replacement = node(ID, None, None);
        replacement.record.title = "A different title".to_string();
        let error = refusal(write_node(root, &replacement));
        let text = format!("{}\n{}", error.reason, error.evidence.join("\n"));
        assert!(text.contains("free temp file name"), "{error}");
        assert!(text.contains(&directory.display().to_string()), "{error}");

        assert_eq!(
            fs::read(&record_path).expect("record after failed write"),
            original_bytes,
            "an existing record must stay byte-identical"
        );
        assert_eq!(
            read_node(root, ID)
                .expect("record still readable")
                .record
                .title,
            original.record.title
        );
        for path in &occupied {
            assert_eq!(
                fs::read(path).expect("foreign temp untouched"),
                b"someone else's temp".to_vec()
            );
            fs::remove_file(path).expect("cleanup occupied temp");
        }
        assert!(!has_temp(&directory));
    }

    #[test]
    fn write_node_refuses_an_invalid_id_before_building_any_path() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        for bad in ["not-an-id", "../escape", &"a".repeat(32), &"z".repeat(31)] {
            let mut node = node(ID, None, None);
            // `Record::new` validates ids, so build the invalid record directly.
            node.record.id = bad.to_string();
            let error = refusal(write_node(root, &node));
            let text = format!("{}\n{}", error.reason, error.evidence.join("\n"));
            assert!(text.contains(bad), "{error}");
            assert!(text.contains("not a node id"), "{error}");
        }
        assert_eq!(names(&nodes_dir(root)), Vec::<String>::new());
        assert_eq!(names(&rationale_dir(root)), Vec::<String>::new());
        assert_eq!(names(root), vec![DIR.to_string()]);
    }

    #[test]
    fn record_and_rationale_written_in_one_call_are_consistent() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");
        let pointer = format!("rationale/{ID}.tla");
        let prose = [0u8, 0xff, b'\n', 0x7f];
        let written = node(ID, Some(&pointer), Some(&prose));
        let digest = written.record.digest(&prose).expect("digest");
        write_node(root, &written).expect("write");

        let read = read_node(root, ID).expect("read back");
        assert_eq!(read.record, written.record);
        assert_eq!(read.rationale, Some(prose.to_vec()));
        assert_eq!(
            read.record
                .digest(read.rationale.as_deref().unwrap_or(&[]))
                .expect("digest"),
            digest
        );
        assert_eq!(
            fs::read(deccy_dir(root).join(&pointer)).expect("prose file"),
            prose.to_vec()
        );
        assert_eq!(names(&rationale_dir(root)), vec![format!("{ID}.tla")]);
    }

    #[test]
    fn pointer_and_bytes_must_agree_before_anything_is_written() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");
        let pointer = format!("rationale/{ID}.md");

        let missing_bytes = node(ID, Some(&pointer), None);
        let error = refusal(write_node(root, &missing_bytes));
        assert!(format!("{error}").contains(&pointer), "{error}");
        let orphan_bytes = node(ID, None, Some(b"orphan"));
        assert!(write_node(root, &orphan_bytes).is_err());

        assert_eq!(names(&nodes_dir(root)), Vec::<String>::new());
        assert_eq!(names(&rationale_dir(root)), Vec::<String>::new());
    }

    #[test]
    fn read_node_parses_strictly_and_refuses_a_symlinked_rationale() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");
        let path = node_path(root, ID);
        fs::write(&path, b"{not json").expect("write bad record");
        assert!(refusal(read_node(root, ID)).reason.contains("strict JSON"));
        assert_eq!(
            read_record_bytes(root, ID).expect("bytes as on disk"),
            b"{not json".to_vec()
        );

        let pointer = format!("rationale/{ID}.md");
        let record = node(ID, Some(&pointer), None).record;
        fs::write(&path, record.pretty().expect("pretty")).expect("write pointer record");
        let outside = temp.path().join("outside.md");
        fs::write(&outside, b"prose").expect("outside file");
        std::os::unix::fs::symlink(&outside, deccy_dir(root).join(&pointer)).expect("symlink");
        let error = refusal(read_node(root, ID));
        assert!(format!("{error}").contains("symlink"), "{error}");
        assert!(format!("{error}").contains(&pointer), "{error}");
    }

    #[test]
    fn remove_node_deletes_record_and_prose_and_reports_what_it_removed() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let pointer = format!("rationale/{ID}.tla");
        let written = node(ID, Some(&pointer), Some(b"prose to delete"));
        write_node(root, &written).expect("write");
        let prose_path = deccy_dir(root).join(&pointer);
        assert!(node_path(root, ID).is_file());
        assert!(prose_path.is_file());
        assert_eq!(ids(root).expect("ids before"), vec![ID.to_string()]);

        let removed = remove_node(root, ID).expect("remove");
        assert_eq!(removed.id, ID);
        assert_eq!(removed.title, written.record.title);
        assert_eq!(removed.rationale, Some(pointer.clone()));

        assert!(!node_path(root, ID).exists(), "the record must be gone");
        assert!(!prose_path.exists(), "the prose must be gone");
        assert!(ids(root).expect("ids after").is_empty());
        let error = refusal(read_record_bytes(root, ID));
        assert!(
            format!("{error}").contains(&node_path(root, ID).display().to_string()),
            "{error}"
        );
    }

    #[test]
    fn remove_node_leaves_a_sibling_nodes_record_and_prose_bytes_unchanged() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let sibling = "zvynlyossromryrnolqmnryrsowlmpuz";
        let pointer = format!("rationale/{ID}.md");
        let sibling_pointer = format!("rationale/{sibling}.md");
        write_node(root, &node(ID, Some(&pointer), Some(b"victim prose"))).expect("write victim");
        write_node(
            root,
            &node(sibling, Some(&sibling_pointer), Some(b"sibling prose")),
        )
        .expect("write sibling");

        let sibling_record_path = node_path(root, sibling);
        let sibling_prose_path = deccy_dir(root).join(&sibling_pointer);
        let record_before = fs::read(&sibling_record_path).expect("sibling record before");
        let prose_before = fs::read(&sibling_prose_path).expect("sibling prose before");
        assert_ne!(
            record_before,
            fs::read(node_path(root, ID)).expect("victim record")
        );

        remove_node(root, ID).expect("remove");

        assert_eq!(
            fs::read(&sibling_record_path).expect("sibling record after"),
            record_before
        );
        assert_eq!(
            fs::read(&sibling_prose_path).expect("sibling prose after"),
            prose_before
        );
        assert_eq!(ids(root).expect("ids"), vec![sibling.to_string()]);
    }

    #[test]
    fn remove_node_without_a_rationale_returns_none_and_leaves_rationale_empty() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let written = node(ID, None, None);
        write_node(root, &written).expect("write");
        assert!(names(&rationale_dir(root)).is_empty());

        let removed = remove_node(root, ID).expect("remove");
        assert_eq!(removed.id, ID);
        assert_eq!(removed.title, written.record.title);
        assert_eq!(removed.rationale, None);

        assert!(!node_path(root, ID).exists());
        assert!(
            names(&rationale_dir(root)).is_empty(),
            "rationale/ must stay empty"
        );
    }

    #[test]
    fn remove_node_succeeds_when_its_prose_file_is_already_missing() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let pointer = format!("rationale/{ID}.md");
        let written = node(ID, Some(&pointer), Some(b"already deleted"));
        write_node(root, &written).expect("write");
        let prose_path = deccy_dir(root).join(&pointer);
        fs::remove_file(&prose_path).expect("delete prose first");
        assert!(!prose_path.exists());
        let _ = refusal(read_node(root, ID));

        let removed = remove_node(root, ID).expect("remove");
        assert_eq!(removed.id, ID);
        assert_eq!(removed.title, written.record.title);
        assert_eq!(removed.rationale, Some(pointer));
        assert!(!node_path(root, ID).exists());
        assert!(ids(root).expect("ids").is_empty());
    }

    #[test]
    fn remove_node_refuses_an_invalid_id_without_changing_the_listing() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let sibling = "zvynlyossromryrnolqmnryrsowlmpuz";
        let pointer = format!("rationale/{sibling}.md");
        write_node(root, &node(sibling, Some(&pointer), Some(b"keep"))).expect("write");
        let before = (
            names(root),
            names(&deccy_dir(root)),
            names(&nodes_dir(root)),
            names(&rationale_dir(root)),
        );

        let error = refusal(remove_node(root, "not-an-id"));
        assert!(error.reason.contains("not-an-id"), "{error}");
        assert!(error.reason.contains("not a node id"), "{error}");

        assert_eq!(
            (
                names(root),
                names(&deccy_dir(root)),
                names(&nodes_dir(root)),
                names(&rationale_dir(root)),
            ),
            before,
            "the refused removal changed the listing"
        );
    }

    #[test]
    fn remove_node_refuses_a_broken_record_naming_it_and_leaves_the_bytes() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let path = node_path(root, ID);
        let broken = b"{not json";
        fs::write(&path, broken).expect("write broken record");

        let error = refusal(remove_node(root, ID));
        let text = format!("{}\n{}", error.reason, error.evidence.join("\n"));
        assert!(
            text.contains(&format!("record: {}", path.display())),
            "the parse refusal must name the record path: {error}"
        );
        assert!(text.contains(&path.display().to_string()), "{error}");

        assert_eq!(
            fs::read(&path).expect("broken record still there"),
            broken.to_vec()
        );
        assert_eq!(names(&nodes_dir(root)), vec![format!("{ID}.json")]);
    }

    #[test]
    fn remove_node_refuses_a_json_non_record_naming_it_and_leaves_the_bytes() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let path = node_path(root, ID);
        let broken = br#"{"hello":"world"}"#;
        fs::write(&path, broken).expect("write non-record JSON");

        let error = refusal(remove_node(root, ID));
        let text = format!("{}\n{}", error.reason, error.evidence.join("\n"));
        assert!(
            text.contains(&format!("record: {}", path.display())),
            "a strict-JSON non-record must still name the record path: {error}"
        );
        assert_eq!(
            fs::read(&path).expect("non-record JSON still there"),
            broken.to_vec()
        );
        assert_eq!(names(&nodes_dir(root)), vec![format!("{ID}.json")]);
    }

    #[test]
    fn remove_node_refuses_a_record_under_another_ids_name_and_leaves_it() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let other = "zvynlyossromryrnolqmnryrsowlmpuz";
        let path = node_path(root, ID);
        let foreign = node(other, None, None).record.pretty().expect("pretty");
        fs::write(&path, foreign.as_bytes()).expect("write foreign record");

        let error = refusal(remove_node(root, ID));
        assert_eq!(
            error.reason,
            format!("node file {ID} holds a record for {other}")
        );
        let text = format!("{}\n{}", error.reason, error.evidence.join("\n"));
        assert!(
            text.contains(&format!("file: {}", path.display())),
            "{error}"
        );
        assert!(
            text.contains("refusing to delete a record under another id's name"),
            "{error}"
        );
        assert_eq!(
            fs::read(&path).expect("foreign record still there"),
            foreign.as_bytes().to_vec()
        );
    }

    // 1. Claims go, siblings stay.
    #[test]
    fn remove_node_deletes_claims_and_leaves_a_sibling_untouched() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let first = "notes/a.md";
        let second = "src/b.rs";
        let sibling_claim = "notes/sibling.md";
        fs::create_dir(root.join("notes")).expect("notes dir");
        fs::create_dir(root.join("src")).expect("src dir");
        let first_path = root.join(first);
        let second_path = root.join(second);
        let sibling_claim_path = root.join(sibling_claim);
        let first_bytes = b"first claim\n".to_vec();
        let second_bytes = b"second claim\n".to_vec();
        fs::write(&first_path, &first_bytes).expect("first claim");
        fs::write(&second_path, &second_bytes).expect("second claim");
        fs::write(&sibling_claim_path, b"sibling claim\n").expect("sibling claim");

        let pointer = format!("rationale/{ID}.md");
        let sibling_pointer = format!("rationale/{SIBLING}.md");
        // Delivery order is deliberately unsorted: the record's claim keys are a BTreeMap.
        write_node(
            root,
            &claimed_node(ID, Some(&pointer), Some(b"victim prose"), &[second, first]),
        )
        .expect("write victim");
        write_node(
            root,
            &claimed_node(
                SIBLING,
                Some(&sibling_pointer),
                Some(b"sibling prose"),
                &[sibling_claim],
            ),
        )
        .expect("write sibling");

        let sibling_record_path = node_path(root, SIBLING);
        let sibling_prose_path = deccy_dir(root).join(&sibling_pointer);
        let sibling_record_bytes = fs::read(&sibling_record_path).expect("sibling record before");
        let sibling_prose_bytes = fs::read(&sibling_prose_path).expect("sibling prose before");
        let sibling_claim_bytes = fs::read(&sibling_claim_path).expect("sibling claim before");

        let removed = remove_node(root, ID).expect("remove");
        assert_eq!(
            removed.deleted,
            vec![first.to_string(), second.to_string()],
            "deleted names only what this run unlinked, sorted"
        );
        assert!(!first_path.exists(), "the first claim must be gone");
        assert!(!second_path.exists(), "the second claim must be gone");
        assert!(!node_path(root, ID).exists(), "the record must be gone");
        assert!(
            !deccy_dir(root).join(&pointer).exists(),
            "the prose must be gone"
        );
        assert_eq!(ids(root).expect("ids after"), vec![SIBLING.to_string()]);
        assert_eq!(
            fs::read(&sibling_record_path).expect("sibling record after"),
            sibling_record_bytes
        );
        assert_eq!(
            fs::read(&sibling_prose_path).expect("sibling prose after"),
            sibling_prose_bytes
        );
        assert_eq!(
            fs::read(&sibling_claim_path).expect("sibling claim after"),
            sibling_claim_bytes
        );
    }

    // 2. Already-absent claim: absence is tolerated and is not reported as deleted.
    #[test]
    fn remove_node_reports_only_the_claim_that_was_still_present() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let live = "a-live.md";
        let gone = "z-gone.md";
        fs::write(root.join(live), b"live bytes").expect("live claim");
        fs::write(root.join(gone), b"gone bytes").expect("gone claim");
        fs::remove_file(root.join(gone)).expect("delete the second claim first");

        let pointer = format!("rationale/{ID}.md");
        write_node(
            root,
            &claimed_node(ID, Some(&pointer), Some(b"prose"), &[live, gone]),
        )
        .expect("write");

        let removed = remove_node(root, ID).expect("remove");
        assert_eq!(removed.deleted, vec![live.to_string()]);
        assert!(!root.join(live).exists());
        assert!(!root.join(gone).exists());
        assert!(!node_path(root, ID).exists(), "the record must be gone");
        assert!(
            !deccy_dir(root).join(&pointer).exists(),
            "the prose must be gone"
        );
        assert!(ids(root).expect("ids after").is_empty());
    }

    // 3. A `..` claim key is legal to parse but never legal to unlink.
    #[test]
    fn remove_node_refuses_a_parent_escape_claim_before_unlinking_anything() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path().join("workspace");
        fs::create_dir(&root).expect("workspace");
        init(&root).expect("init");

        let escape = "../outside.md";
        let valid = "notes/keep.md";
        let outside = temp.path().join("outside.md");
        fs::create_dir(root.join("notes")).expect("notes dir");
        let outside_bytes = b"outside the working directory\n".to_vec();
        let valid_bytes = b"keep me\n".to_vec();
        fs::write(&outside, &outside_bytes).expect("outside file");
        fs::write(root.join(valid), &valid_bytes).expect("second claim");

        let pointer = format!("rationale/{ID}.md");
        let prose = b"prose to keep";
        let record_bytes = handwrite_record(&root, ID, &[escape, valid], &pointer, prose);

        let error = refusal(remove_node(&root, ID));
        assert_claim_refusal(
            &error,
            format!("claim path {escape:?} is not a relative path"),
            escape,
            ID,
            "a claim path is relative to the working directory and never leaves it",
        );
        assert_eq!(
            fs::read(&outside).expect("outside file after"),
            outside_bytes
        );
        assert_eq!(
            fs::read(root.join(valid)).expect("second claim after"),
            valid_bytes
        );
        assert_eq!(
            fs::read(node_path(&root, ID)).expect("record after refusal"),
            record_bytes
        );
        assert_eq!(
            fs::read(deccy_dir(&root).join(&pointer)).expect("prose after refusal"),
            prose.to_vec()
        );
    }

    // 4. An absolute key is refused by its spelling, without opening or statting the target.
    #[test]
    fn remove_node_refuses_an_absolute_claim_without_touching_its_target() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let target = temp.path().join("absolute-target.md");
        let absolute = target.to_str().expect("utf-8 absolute path");
        let target_bytes = b"an absolute path names this exact file\n".to_vec();
        fs::write(&target, &target_bytes).expect("absolute target");

        let pointer = format!("rationale/{ID}.md");
        let prose = b"prose to keep";
        let record_bytes = handwrite_record(root, ID, &[absolute], &pointer, prose);

        let error = refusal(remove_node(root, ID));
        assert_claim_refusal(
            &error,
            format!("claim path {absolute:?} is not a relative path"),
            absolute,
            ID,
            "a claim path is relative to the working directory and never leaves it",
        );
        assert_eq!(fs::read(&target).expect("target after"), target_bytes);
        assert_eq!(
            fs::read(node_path(root, ID)).expect("record after refusal"),
            record_bytes
        );
        assert_eq!(
            fs::read(deccy_dir(root).join(&pointer)).expect("prose after refusal"),
            prose.to_vec()
        );
    }

    // 5. A directory key names something that is not an artifact file.
    #[test]
    fn remove_node_refuses_a_directory_claim_and_leaves_the_directory_intact() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let directory = "notes/dir";
        let inside = "notes/dir/inside.txt";
        fs::create_dir(root.join("notes")).expect("notes dir");
        fs::create_dir(root.join(directory)).expect("claimed directory");
        fs::write(root.join(inside), b"inside the directory\n").expect("file inside");

        let pointer = format!("rationale/{ID}.md");
        let prose = b"prose to keep";
        let record_bytes = handwrite_record(root, ID, &[directory], &pointer, prose);

        let error = refusal(remove_node(root, ID));
        assert_claim_refusal(
            &error,
            format!("claim path {directory:?} is a directory, not a regular file"),
            directory,
            ID,
            "found kind: directory",
        );
        assert!(root.join(directory).is_dir(), "the directory must remain");
        assert_eq!(
            fs::read(root.join(inside)).expect("file inside after"),
            b"inside the directory\n".to_vec()
        );
        assert_eq!(
            fs::read(node_path(root, ID)).expect("record after refusal"),
            record_bytes
        );
        assert_eq!(
            fs::read(deccy_dir(root).join(&pointer)).expect("prose after refusal"),
            prose.to_vec()
        );
    }

    // 6. Both a symlinked file and a symlinked parent are refused, with their distinct kinds.
    #[test]
    fn remove_node_refuses_symlinked_claims_without_touching_their_targets() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let pointer = format!("rationale/{ID}.md");
        let prose = b"prose to keep";
        let prose_bytes = prose.to_vec();

        let link_key = "linked.md";
        let target = temp.path().join("target.md");
        let target_bytes = b"symlink target\n".to_vec();
        fs::write(&target, &target_bytes).expect("symlink target");
        std::os::unix::fs::symlink(&target, root.join(link_key)).expect("symlink claim");
        let record_bytes = handwrite_record(root, ID, &[link_key], &pointer, prose);

        let error = refusal(remove_node(root, ID));
        assert_claim_refusal(
            &error,
            format!("claim path {link_key:?} is a symlink, not a regular file"),
            link_key,
            ID,
            "found kind: symlink",
        );
        assert!(fs::symlink_metadata(root.join(link_key))
            .expect("link after refusal")
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(&target).expect("target after"), target_bytes);
        assert_eq!(
            fs::read(node_path(root, ID)).expect("record after refusal"),
            record_bytes
        );
        assert_eq!(
            fs::read(deccy_dir(root).join(&pointer)).expect("prose after refusal"),
            prose_bytes
        );

        // The parent symlink gets the same reason but names the kind it actually found.
        let real = root.join("real");
        fs::create_dir(&real).expect("real parent");
        let real_file = real.join("file.md");
        let real_bytes = b"file behind a symlinked parent\n".to_vec();
        fs::write(&real_file, &real_bytes).expect("file behind alias");
        std::os::unix::fs::symlink(&real, root.join("alias")).expect("parent symlink");
        let parent_key = "alias/file.md";
        let record_bytes = handwrite_record(root, ID, &[parent_key], &pointer, prose);

        let error = refusal(remove_node(root, ID));
        assert_claim_refusal(
            &error,
            format!("claim path {parent_key:?} is a symlink, not a regular file"),
            parent_key,
            ID,
            "found kind: symlink parent",
        );
        assert!(fs::symlink_metadata(root.join("alias"))
            .expect("parent link after refusal")
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(&real_file).expect("real file after"), real_bytes);
        assert_eq!(
            fs::read(node_path(root, ID)).expect("record after refusal"),
            record_bytes
        );
        assert_eq!(
            fs::read(deccy_dir(root).join(&pointer)).expect("prose after refusal"),
            prose_bytes
        );
    }

    // 7. A claim into .deccy/ is refused and the node it names stays readable.
    #[test]
    fn remove_node_refuses_a_claim_inside_the_store_and_leaves_the_target_readable() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let sibling_pointer = format!("rationale/{SIBLING}.md");
        write_node(
            root,
            &node(SIBLING, Some(&sibling_pointer), Some(b"sibling prose")),
        )
        .expect("write target node");
        let target_path = node_path(root, SIBLING);
        let target_bytes = fs::read(&target_path).expect("target record before");

        let store_key = format!(".deccy/nodes/{SIBLING}.json");
        let pointer = format!("rationale/{ID}.md");
        let prose = b"prose to keep";
        let record_bytes = handwrite_record(root, ID, &[store_key.as_str()], &pointer, prose);

        let error = refusal(remove_node(root, ID));
        assert_claim_refusal(
            &error,
            format!("claim path {store_key:?} is inside the store's .deccy directory"),
            &store_key,
            ID,
            "the store's own files are not artifacts",
        );
        assert_eq!(
            fs::read(&target_path).expect("target record after"),
            target_bytes
        );
        assert_eq!(
            read_node(root, SIBLING)
                .expect("target still readable")
                .record
                .id,
            SIBLING
        );
        assert_eq!(
            fs::read(node_path(root, ID)).expect("record after refusal"),
            record_bytes
        );
        assert_eq!(
            fs::read(deccy_dir(root).join(&pointer)).expect("prose after refusal"),
            prose.to_vec()
        );
    }

    // 8. Pre-flight is over every claim before the first unlink: the safe key sorts first.
    #[test]
    fn remove_node_checks_all_claims_before_unlinking_the_safe_one() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let safe = "a-safe.md";
        let directory = "z-directory";
        assert!(
            safe < directory,
            "the safe key must sort before the directory"
        );
        fs::create_dir(root.join(directory)).expect("claimed directory");
        let inside = "z-directory/inside.txt";
        fs::write(root.join(inside), b"inside\n").expect("file inside");
        let safe_bytes = b"safe claim, unlinked only if every check passes\n".to_vec();
        fs::write(root.join(safe), &safe_bytes).expect("safe claim");

        let pointer = format!("rationale/{ID}.md");
        let prose = b"prose to keep";
        let record_bytes = handwrite_record(root, ID, &[directory, safe], &pointer, prose);

        let error = refusal(remove_node(root, ID));
        assert_claim_refusal(
            &error,
            format!("claim path {directory:?} is a directory, not a regular file"),
            directory,
            ID,
            "found kind: directory",
        );
        assert_eq!(
            fs::read(root.join(safe)).expect("safe claim after"),
            safe_bytes
        );
        assert_eq!(
            fs::read(root.join(inside)).expect("file inside after"),
            b"inside\n".to_vec()
        );
        assert_eq!(
            fs::read(deccy_dir(root).join(&pointer)).expect("prose after refusal"),
            prose.to_vec()
        );
        assert_eq!(
            fs::read(node_path(root, ID)).expect("record after refusal"),
            record_bytes,
            "the record must stay: its continued existence means the removal is incomplete"
        );
    }

    // 9. A successful multi-claim removal leaves no record and no litter behind.
    #[test]
    fn remove_node_unlinks_every_claim_and_leaves_no_record_or_temp_file() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let claims = ["notes/a.md", "notes/c.md", "src/b.rs"];
        fs::create_dir(root.join("notes")).expect("notes dir");
        fs::create_dir(root.join("src")).expect("src dir");
        for claim in claims {
            fs::write(root.join(claim), claim.as_bytes()).expect("claim file");
        }

        let pointer = format!("rationale/{ID}.md");
        write_node(
            root,
            &claimed_node(ID, Some(&pointer), Some(b"prose"), &claims),
        )
        .expect("write");
        assert!(!has_temp(&nodes_dir(root)));

        let removed = remove_node(root, ID).expect("remove");
        assert_eq!(
            removed.deleted,
            claims
                .iter()
                .map(|claim| claim.to_string())
                .collect::<Vec<_>>(),
            "the reply names the paths this run unlinked, sorted"
        );
        assert!(!has_temp(&nodes_dir(root)), "no .tmp- file in nodes/");
        assert_eq!(names(&nodes_dir(root)), Vec::<String>::new());
        assert!(ids(root).expect("ids after").is_empty());
        assert!(!node_path(root, ID).exists(), "the record must be gone");
        assert!(
            !deccy_dir(root).join(&pointer).exists(),
            "the prose must be gone"
        );
        for claim in claims {
            assert!(!root.join(claim).exists(), "{claim} must be gone");
        }
    }

    #[test]
    fn remove_node_leaves_no_temp_file_in_nodes_after_success() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        init(root).expect("init");

        let pointer = format!("rationale/{ID}.md");
        write_node(root, &node(ID, Some(&pointer), Some(b"prose"))).expect("write");
        assert!(!has_temp(&nodes_dir(root)));

        remove_node(root, ID).expect("remove");

        assert!(
            !has_temp(&nodes_dir(root)),
            "removal left a .tmp- file in nodes/"
        );
        assert_eq!(names(&nodes_dir(root)), Vec::<String>::new());
    }
}
