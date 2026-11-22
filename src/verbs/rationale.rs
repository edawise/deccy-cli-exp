//! `deccy rationale <id> [--file P|-] [--path P]`: write or re-point one node's prose.
//!
//! There are three modes. `--file` (where `-` means stdin) takes those bytes verbatim — never
//! parsed, never re-rendered — and passes them to [`store::write_node`], which publishes the
//! prose first and the record last. `--path` alone points at a file that already exists; its
//! bytes go unchanged through the same writer, so the record is published last here too. That
//! re-point goes through [`store::write_node`], which removes the obsolete rationale file once
//! the record has been replaced, as the store's own rule requires. With neither flag, `$EDITOR`
//! runs on the target file, which is created empty first if absent; a failed editor or a failure
//! to publish rolls that creation back.
//!
//! Every path is checked before the first write: the pointer must be a normalised path inside
//! `rationale/`, no component may be a symlink, and the source must be a relative regular file.
//! A refusal therefore leaves the whole tree byte-identical.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::flags::{Alias, Flags};
use crate::ids;
use crate::record;
use crate::refusal::Refusal;
use crate::store;
use crate::Reply;

/// `rationale` accepts a source, a pointer, and the two universal switches.
const VALUED: &[&str] = &["file", "path"];
const SWITCHES: &[&str] = &["help", "json"];

/// Short spellings for this verb's flags; help reads the same table.
pub const SHORT: &[Alias] = &[
    Alias::valued("-f", "file"),
    Alias::valued("-p", "path"),
    Alias::switch("-h", "help"),
    Alias::switch("-j", "json"),
];

fn io_refusal(action: &str, path: &Path, error: &io::Error) -> Refusal {
    Refusal::new(format!("could not {action} {}", path.display()))
        .with_evidence(format!("path: {}", path.display()))
        .with_evidence(format!("cause: {error}"))
}

/// The spelling used when a node has no pointer and no `--path` was given. `.md` is a default,
/// not a format: any name or extension under `rationale/` is equally valid.
fn default_pointer(id: &str) -> String {
    format!("rationale/{id}.md")
}

fn target_path(root: &Path, pointer: &str) -> PathBuf {
    root.join(store::DIR).join(pointer)
}

/// A source is relative and made only of ordinary components: no absolute path, no `.` and no
/// `..`, so reading it cannot lead outside the working directory.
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

/// Check a rationale destination from the store root outwards. A symlink in any existing
/// component is refused before it can redirect a write, and the final component must either be a
/// regular file or (only when allowed) absent. Missing parent directories are never invented.
fn check_target(root: &Path, pointer: &str, allow_absent: bool) -> Result<(), Refusal> {
    record::check_rationale_path(pointer)
        .map_err(|error| error.with_evidence(format!("rationale pointer: {pointer:?}")))?;
    let mut current = root.to_path_buf();
    let parts: Vec<&str> = std::iter::once(store::DIR)
        .chain(pointer.split('/'))
        .collect();
    for (index, part) in parts.iter().enumerate() {
        current.push(part);
        let last = index + 1 == parts.len();
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(Refusal::new(format!(
                        "rationale path {pointer:?} follows a symlink at {}",
                        current.display()
                    ))
                    .with_evidence(format!("path: {pointer:?}"))
                    .with_evidence(format!("symlink: {}", current.display()))
                    .with_evidence("deccy never writes prose through a symlink"));
                }
                if last {
                    if metadata.is_dir() {
                        return Err(Refusal::new(format!(
                            "rationale path {pointer:?} is a directory, not a regular file"
                        ))
                        .with_evidence(format!("path: {pointer:?}"))
                        .with_evidence(format!("directory: {}", current.display())));
                    }
                    if !metadata.is_file() {
                        return Err(Refusal::new(format!(
                            "rationale path {pointer:?} is not a regular file"
                        ))
                        .with_evidence(format!("path: {pointer:?}")));
                    }
                } else if !metadata.is_dir() {
                    return Err(Refusal::new(format!(
                        "rationale path {pointer:?} has a parent that is not a directory"
                    ))
                    .with_evidence(format!("parent: {}", current.display())));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if last && allow_absent {
                    return Ok(());
                }
                return Err(Refusal::new(if last {
                    format!("rationale path {pointer:?} does not exist")
                } else {
                    format!("rationale path {pointer:?} has an absent parent directory")
                })
                .with_evidence(format!("path: {pointer:?}"))
                .with_evidence(format!("missing: {}", current.display()))
                .with_evidence(if last {
                    "use --file to write prose at that path"
                } else {
                    "deccy never invents a directory under .deccy/"
                }));
            }
            Err(error) => return Err(io_refusal("inspect rationale path", &current, &error)),
        }
    }
    Ok(())
}

/// Read `-` as stdin, or read a relative regular file component by component with
/// `symlink_metadata`, so a symlinked parent cannot smuggle bytes in from outside the store root.
fn read_source(root: &Path, source: &str) -> Result<Vec<u8>, Refusal> {
    if source == "-" {
        let mut bytes = Vec::new();
        io::stdin().read_to_end(&mut bytes).map_err(|error| {
            Refusal::new("could not read rationale from stdin")
                .with_evidence(format!("cause: {error}"))
        })?;
        return Ok(bytes);
    }

    let relative = relative_path(source, "rationale source")?;
    let components: Vec<Component<'_>> = relative.components().collect();
    let mut current = root.to_path_buf();
    for (index, part) in components.iter().enumerate() {
        let Component::Normal(name) = part else {
            return Err(Refusal::new(format!(
                "rationale source {source:?} has a non-ordinary component"
            ))
            .with_evidence(format!("path: {source:?}")));
        };
        current.push(name);
        let metadata = fs::symlink_metadata(&current)
            .map_err(|error| io_refusal("inspect rationale source", &current, &error))?;
        if metadata.file_type().is_symlink() {
            return Err(Refusal::new(format!(
                "rationale source {source:?} is a symlink, not a regular file"
            ))
            .with_evidence(format!("path: {source:?}"))
            .with_evidence(format!("symlink: {}", current.display())));
        }
        if index + 1 == components.len() {
            if metadata.is_dir() {
                return Err(Refusal::new(format!(
                    "rationale source {source:?} is a directory, not a regular file"
                ))
                .with_evidence(format!("path: {source:?}"))
                .with_evidence(format!("directory: {}", current.display())));
            }
            if !metadata.is_file() {
                return Err(Refusal::new(format!(
                    "rationale source {source:?} is not a regular file"
                ))
                .with_evidence(format!("path: {source:?}")));
            }
            return fs::read(&current)
                .map_err(|error| io_refusal("read rationale source", &current, &error));
        }
        if !metadata.is_dir() {
            return Err(Refusal::new(format!(
                "rationale source {source:?} has a parent that is not a directory"
            ))
            .with_evidence(format!("parent: {}", current.display())));
        }
    }
    Err(Refusal::new("rationale source is empty").with_evidence("write --file <path> or --file -"))
}

/// Change only the pointer in the in-memory record and prove it is still writable. Called before
/// any mode writes, so an unwritable record never leaves a prose file behind.
fn prepare_record(node: &store::Node, pointer: &str) -> Result<String, Refusal> {
    let mut record = node.record.clone();
    record.rationale = Some(pointer.to_string());
    record
        .validate()
        .map_err(|error| error.with_evidence(format!("node: {}", node.record.id)))?;
    record.pretty()
}

fn reply(id: &str, pointer: &str) -> Reply {
    Reply::new("rationale")
        .line(format!("id {id}"))
        .line(format!("rationale {pointer}"))
        .fact("id", Value::String(id.to_string()))
        .fact("rationale", Value::String(pointer.to_string()))
}

/// The `$EDITOR` mode. The target's old bytes are remembered so a failed editor or a failed
/// publication can put them back (or remove the file, when this run created it).
fn edit(root: &Path, node: &store::Node, id: &str, pointer: &str) -> Result<Reply, Refusal> {
    let editor = match env::var_os("EDITOR") {
        Some(editor) if !editor.is_empty() => editor,
        Some(_) => {
            return Err(Refusal::new("EDITOR is empty")
                .with_evidence("set $EDITOR to the program that should write the rationale"))
        }
        None => {
            return Err(Refusal::new("EDITOR is not set")
                .with_evidence("set $EDITOR to write prose, or pass --file or --path"))
        }
    };
    let path = target_path(root, pointer);
    let original = match fs::symlink_metadata(&path) {
        Ok(_) => {
            Some(fs::read(&path).map_err(|error| io_refusal("read rationale", &path, &error))?)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(io_refusal("inspect rationale", &path, &error)),
    };
    let created = match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(_) => original.is_none(),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && original.is_some() => false,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(Refusal::new(format!(
                "rationale path {pointer:?} appeared while reading it"
            ))
            .with_evidence(format!("path: {}", path.display()))
            .with_evidence("retry the command"));
        }
        Err(error) => return Err(io_refusal("create rationale", &path, &error)),
    };

    let restore = || {
        if created {
            let _ = fs::remove_file(&path);
        } else if let Some(bytes) = &original {
            let _ = fs::write(&path, bytes);
        }
    };

    let status = Command::new(&editor)
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let edited = match status {
        Ok(status) if status.success() => fs::read(&path)
            .map_err(|error| io_refusal("read the prose $EDITOR wrote", &path, &error)),
        Ok(status) => Err(Refusal::new(format!("EDITOR failed for node {id}"))
            .with_evidence(format!("EDITOR: {}", editor.to_string_lossy()))
            .with_evidence(format!("exit status: {status}"))
            .with_evidence("no pointer was published")),
        Err(error) => Err(Refusal::new(format!("could not run EDITOR for node {id}"))
            .with_evidence(format!("EDITOR: {}", editor.to_string_lossy()))
            .with_evidence(format!("cause: {error}"))),
    };
    let bytes = match edited {
        Ok(bytes) => bytes,
        Err(error) => {
            restore();
            return Err(error);
        }
    };

    let mut next = node.clone();
    next.record.rationale = Some(pointer.to_string());
    next.rationale = Some(bytes);
    if let Err(error) = store::write_node(root, &next) {
        restore();
        return Err(error);
    }
    Ok(reply(id, pointer))
}

/// Turn one argv into the id and pointer this verb reported.
pub fn run(args: &[String]) -> Result<Reply, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    if flags.has("help") {
        return Ok(
            Reply::help("rationale").line("usage: deccy rationale <id> [--file P|-] [--path P]")
        );
    }

    let mut positionals = flags.positionals().iter();
    let prefix = match positionals.next() {
        Some(prefix) => prefix,
        None => {
            return Err(Refusal::new("rationale needs a node id")
                .with_evidence("usage: deccy rationale <id> [--file P|-] [--path P]"))
        }
    };
    if let Some(extra) = positionals.next() {
        return Err(Refusal::new("rationale takes one node id")
            .with_evidence(format!("unexpected: {extra:?}"))
            .with_evidence("usage: deccy rationale <id> [--file P|-] [--path P]"));
    }

    let root = Path::new(".");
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

    let pointer = match flags.value("path") {
        Some(path) => path.to_string(),
        None => node
            .record
            .rationale
            .clone()
            .unwrap_or_else(|| default_pointer(id)),
    };

    if let Some(source) = flags.value("file") {
        // All checks, including reading the source bytes, precede the first write.
        check_target(root, &pointer, true)?;
        let bytes = read_source(root, source)?;
        prepare_record(&node, &pointer)?;
        let mut next = node.clone();
        next.record.rationale = Some(pointer.clone());
        next.rationale = Some(bytes);
        store::write_node(root, &next)?;
        return Ok(reply(id, &pointer));
    }

    if flags.value("path").is_some() {
        repoint(root, &node, &pointer)?;
        return Ok(reply(id, &pointer));
    }

    check_target(root, &pointer, true)?;
    prepare_record(&node, &pointer)?;
    edit(root, &node, id, &pointer)
}

/// Re-point only: the named file already is the prose, so its own bytes are passed through to
/// `write_node` unchanged. The store then removes the obsolete rationale, as it always does when
/// a pointer moves.
fn repoint(root: &Path, node: &store::Node, pointer: &str) -> Result<(), Refusal> {
    check_target(root, pointer, false)?;
    let path = target_path(root, pointer);
    let bytes = fs::read(&path).map_err(|error| io_refusal("read rationale", &path, &error))?;
    prepare_record(node, pointer)?;
    let mut next = node.clone();
    next.record.rationale = Some(pointer.to_string());
    next.rationale = Some(bytes);
    store::write_node(root, &next)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::record::{Kind, Record};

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

    fn written_node(root: &Path, pointer: Option<&str>, prose: Option<&[u8]>) {
        let record = Record::new(
            BTreeMap::new(),
            ID,
            Kind::Decision,
            "text",
            pointer.map(str::to_string),
            "Prose",
            vec![],
            vec![],
        )
        .expect("valid record");
        store::write_node(
            root,
            &store::Node {
                record,
                rationale: prose.map(<[u8]>::to_vec),
            },
        )
        .expect("write node");
    }

    #[test]
    fn the_default_pointer_is_normalised_and_the_verb_help_is_an_answer() {
        let pointer = default_pointer(ID);
        assert_eq!(pointer, format!("rationale/{ID}.md"));
        record::check_rationale_path(&pointer).expect("normalised default");
        let reply = run(&args(&["rationale", "--help"])).expect("help");
        let text = crate::render_reply(reply, false).expect("render help");
        assert_eq!(
            text,
            "usage: deccy rationale <id> [--file P|-] [--path P]\n"
        );
    }

    #[test]
    fn a_destination_must_be_normalised_inside_rationale_without_symlinks() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        for pointer in [
            "rationale/../x",
            "rationale/./x.md",
            "rationale//x.md",
            "rationale/sub/../x.md",
            "/tmp/x",
            "x.md",
        ] {
            assert!(check_target(root, pointer, true).is_err(), "{pointer}");
        }
        check_target(root, &default_pointer(ID), true).expect("absent default is allowed");
        assert!(check_target(root, &default_pointer(ID), false).is_err());

        fs::write(target_path(root, &default_pointer(ID)), b"prose\n").expect("prose");
        check_target(root, &default_pointer(ID), false).expect("existing regular file");

        #[cfg(unix)]
        {
            let alias = root.join(store::DIR).join("link");
            std::os::unix::fs::symlink("rationale", &alias).expect("symlink parent");
            assert!(check_target(root, "link/x.md", false).is_err());
            assert!(check_target(root, &default_pointer(ID), true).is_ok());
        }
    }

    #[test]
    fn re_pointing_publishes_the_record_and_lets_the_store_drop_the_old_prose() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        let old = format!("rationale/{ID}.md");
        written_node(root, Some(&old), Some(b"old prose\n"));

        let new_pointer = "rationale/x.txt";
        fs::write(target_path(root, new_pointer), b"already there\n").expect("new prose");
        let original = store::read_node(root, ID).expect("read original node");
        repoint(root, &original, new_pointer).expect("re-point");

        assert!(
            !target_path(root, &old).exists(),
            "the store removes the old rationale when the pointer moves"
        );
        assert_eq!(
            fs::read(target_path(root, new_pointer)).expect("new prose"),
            b"already there\n"
        );
        let node = store::read_node(root, ID).expect("read node");
        assert_eq!(node.record.rationale.as_deref(), Some(new_pointer));
        assert_eq!(node.rationale.as_deref(), Some(&b"already there\n"[..]));

        // Refusals for an absent target change no byte, including the record.
        let before = fs::read(store::node_path(root, ID)).expect("record");
        assert!(refusal(repoint(root, &original, "rationale/absent.md"))
            .reason
            .contains("does not exist"));
        assert_eq!(
            fs::read(store::node_path(root, ID)).expect("record"),
            before
        );
    }

    #[test]
    fn a_source_must_be_a_relative_regular_file() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        fs::write(root.join("note.md"), b"prose\n").expect("source");
        fs::create_dir(root.join("dir")).expect("directory source");
        assert_eq!(read_source(root, "note.md").expect("bytes"), b"prose\n");
        for source in ["../note.md", "/tmp/note.md", "dir", "absent.md"] {
            let error = refusal(read_source(root, source));
            let text = format!("{error}");
            assert!(text.contains(source), "{source}: {text}");
        }
    }
}
