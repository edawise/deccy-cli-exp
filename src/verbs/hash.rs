//! `deccy hash [<path>]... [--json]`: the claim digest a script needs, printed and nothing else.
//!
//! The value is exactly [`canonical::blob_digest`] — `BLAKE3("deccy-blob\n" ‖ bytes)` — which is
//! what `claim` stores and `status` compares. A script can therefore precompute or check an
//! ownership hash with the same tool that will later disagree with it, instead of re-implementing
//! the domain prefix and hoping it stays the same.
//!
//! No paths, or a single `-`, reads stdin; a file path is read once and hashed as named. Human
//! output is `hex  path` per source, sha256sum-shaped, and the stdin-alone case prints the bare
//! hex so `$(deccy hash -)` is the digest. The path is printed verbatim, so a path containing
//! whitespace is ambiguous in human mode; `--json` carries exactly one `{path, hash}` object per
//! source and is the form to parse.
//!
//! This verb never reads or writes the store: it needs no `.deccy/`, no VCS and no cwd, and an
//! empty store is not an error because there is nothing to load. Only bytes exist here.

use std::fs;
use std::io::{self, Read};
use std::path::Path;

use serde_json::{json, Value};

use crate::canonical;
use crate::flags::{Alias, Flags, COMMON};
use crate::refusal::Refusal;
use crate::Reply;

/// `hash` has no valued flags; `--help` and `--json` are the two switches it accepts.
const VALUED: &[&str] = &[];
const SWITCHES: &[&str] = &["help", "json"];

/// Short spellings for this verb's flags; help reads the same table.
pub const SHORT: &[Alias] = COMMON;

/// The spelling that names stdin, in argv and in the JSON facts alike.
const STDIN: &str = "-";

/// One hashed source: the spelling the caller used, and the digest of the bytes it named.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Hashed {
    source: String,
    digest: String,
}

/// Parse argv, then answer with one digest per source.
pub fn run(args: &[String]) -> Result<Reply, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    if flags.has("help") {
        return Ok(Reply::help("hash").line("usage: deccy hash [<path>]... [--json]"));
    }
    let positionals = flags.positionals();
    let mut stdin = io::stdin().lock();
    let hashed = apply(positionals, &mut stdin)?;
    Ok(answer(hashed, stdin_alone(positionals)))
}

/// Whether the answer is stdin's alone, which prints the digest with no path beside it. Every
/// other shape — one file, many files, or a mix of files and `-` — names its source per line.
fn stdin_alone(positionals: &[String]) -> bool {
    positionals.is_empty() || (positionals.len() == 1 && positionals[0] == STDIN)
}

/// Hash every named source, or stdin when nothing was named. A refusal before the first byte is
/// read leaves nothing printed: the whole answer is built, then rendered once.
fn apply(positionals: &[String], stdin: &mut dyn Read) -> Result<Vec<Hashed>, Refusal> {
    if positionals
        .iter()
        .filter(|path| path.as_str() == STDIN)
        .count()
        > 1
    {
        return Err(Refusal::new("stdin can only be read once")
            .with_evidence("`-` names stdin, and it was asked for more than once")
            .with_evidence("usage: deccy hash [<path>]... [--json]"));
    }
    let sources: Vec<&str> = if positionals.is_empty() {
        vec![STDIN]
    } else {
        positionals.iter().map(String::as_str).collect()
    };
    let mut hashed = Vec::with_capacity(sources.len());
    for source in sources {
        let bytes = read_source(source, stdin)?;
        hashed.push(Hashed {
            source: source.to_string(),
            digest: canonical::blob_digest(&bytes),
        });
    }
    Ok(hashed)
}

/// Read `-` as stdin, or read one named file. A directory is refused by name instead of surfacing
/// a platform `EISDIR`, and an absent path is refused rather than hashed as an absence.
fn read_source(source: &str, stdin: &mut dyn Read) -> Result<Vec<u8>, Refusal> {
    if source == STDIN {
        let mut bytes = Vec::new();
        stdin.read_to_end(&mut bytes).map_err(|error| {
            Refusal::new("could not read stdin").with_evidence(format!("cause: {error}"))
        })?;
        return Ok(bytes);
    }

    let path = Path::new(source);
    let metadata = fs::metadata(path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => Refusal::new(format!("{source:?} does not exist"))
            .with_evidence(format!("path: {source:?}"))
            .with_evidence(
                "a path is hashed only when its bytes exist; deccy never hashes an absence",
            ),
        _ => io_refusal("inspect", path, &error),
    })?;
    if metadata.is_dir() {
        return Err(
            Refusal::new(format!("{source:?} is a directory, not a file"))
                .with_evidence(format!("path: {source:?}"))
                .with_evidence(
                    "name the files inside the directory instead; a directory has no bytes",
                ),
        );
    }
    fs::read(path).map_err(|error| io_refusal("read", path, &error))
}

fn io_refusal(action: &str, path: &Path, error: &io::Error) -> Refusal {
    Refusal::new(format!("could not {action} {}", path.display()))
        .with_evidence(format!("path: {}", path.display()))
        .with_evidence(format!("cause: {error}"))
}

/// The human form is one fact per line, `hex  path`; the JSON form carries the same entries under
/// `hashes`, so a script never parses the human spelling.
fn answer(hashed: Vec<Hashed>, stdin_alone: bool) -> Reply {
    let mut reply = Reply::new("hash");
    let mut values = Vec::with_capacity(hashed.len());
    for item in hashed {
        reply = reply.line(if stdin_alone {
            item.digest.clone()
        } else {
            format!("{}  {}", item.digest, item.source)
        });
        values.push(json!({"path": item.source, "hash": item.digest}));
    }
    reply.fact("hashes", Value::Array(values))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use serde_json::{json, Value};
    use tempfile::TempDir;

    use super::*;

    /// The empty-file digest under the blob domain, recomputed here with the `blake3` crate alone.
    const EMPTY_BLOB_HASH: &str =
        "b6aa9f3c176c3240c3f6eba3f3880e00d157e0d0c4388b7685e06faaccbfa630";

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn independent(bytes: &[u8]) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"deccy-blob\n");
        hasher.update(bytes);
        hasher.finalize().to_hex().to_string()
    }

    fn refusal<T>(result: Result<T, Refusal>) -> Refusal {
        match result {
            Ok(_) => panic!("expected a refusal"),
            Err(error) => error,
        }
    }

    #[test]
    fn help_is_an_answer_and_unexpected_flags_are_refused_by_name() {
        let reply = run(&args(&["--help"])).expect("help");
        let text = crate::render_reply(reply, false).expect("render help");
        assert_eq!(text, "usage: deccy hash [<path>]... [--json]\n");

        let error = refusal(run(&args(&["--nope"])));
        assert!(format!("{error}").contains("--nope"), "{error}");
    }

    #[test]
    fn a_file_is_hashed_under_the_blob_domain_that_claim_writes() {
        let temp = TempDir::new().expect("TempDir");
        let path = temp.path().join("owned.rs");
        fs::write(&path, b"fn main() {}\n").expect("write file");

        let hashed = apply(
            &args(&[path.to_str().expect("utf-8 path")]),
            &mut Cursor::new([]),
        )
        .expect("apply");
        assert_eq!(hashed.len(), 1);
        assert_eq!(hashed[0].digest, independent(b"fn main() {}\n"));
        assert_eq!(hashed[0].digest, canonical::blob_digest(b"fn main() {}\n"));
        assert_eq!(hashed[0].source, path.to_str().expect("utf-8 path"));
    }

    #[test]
    fn no_path_reads_stdin_and_prints_the_bare_digest() {
        let hashed = apply(&[], &mut Cursor::new("hello\n")).expect("apply");
        assert_eq!(hashed[0].source, STDIN);
        assert_eq!(hashed[0].digest, independent(b"hello\n"));

        let reply = answer(hashed, stdin_alone(&[]));
        assert_eq!(
            crate::render_reply(reply, false).expect("human"),
            format!("{}\n", independent(b"hello\n"))
        );
    }

    #[test]
    fn an_empty_stdin_hashes_the_empty_file() {
        let hashed = apply(&args(&[STDIN]), &mut Cursor::new([])).expect("apply");
        assert_eq!(hashed[0].digest, EMPTY_BLOB_HASH);
        assert_eq!(hashed[0].digest, independent(b""));
    }

    #[test]
    fn every_named_source_gets_a_line_and_a_json_fact() {
        let temp = TempDir::new().expect("TempDir");
        let first = temp.path().join("a.txt");
        let second = temp.path().join("b.txt");
        fs::write(&first, b"a").expect("write a");
        fs::write(&second, b"b").expect("write b");
        let first = first.to_str().expect("utf-8 path").to_string();
        let second = second.to_str().expect("utf-8 path").to_string();

        let hashed = apply(
            &[first.clone(), STDIN.to_string(), second.clone()],
            &mut Cursor::new("s"),
        )
        .expect("apply");
        let reply = answer(hashed, false);
        let text = crate::render_reply(reply, false).expect("human");
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            [
                format!("{}  {first}", independent(b"a")),
                format!("{}  -", independent(b"s")),
                format!("{}  {second}", independent(b"b")),
            ]
        );

        let reply = answer(
            apply(&[first.clone(), second.clone()], &mut Cursor::new([])).expect("apply"),
            false,
        );
        let text = crate::render_reply(reply, true).expect("json");
        let value: Value = serde_json::from_str(&text).expect("one JSON object");
        assert_eq!(value["verb"], json!("hash"));
        assert_eq!(
            value["hashes"],
            json!([
                {"path": first, "hash": independent(b"a")},
                {"path": second, "hash": independent(b"b")},
            ])
        );
    }

    #[test]
    fn a_missing_path_and_a_directory_are_refused_by_name() {
        let temp = TempDir::new().expect("TempDir");
        let missing = temp.path().join("absent.txt");
        let missing = missing.to_str().expect("utf-8 path");
        let error = refusal(apply(&args(&[missing]), &mut Cursor::new([])));
        assert!(format!("{error}").contains("does not exist"), "{error}");
        assert!(error.evidence.iter().any(|line| line.contains(missing)));

        let directory = temp.path().to_str().expect("utf-8 path");
        let error = refusal(apply(&args(&[directory]), &mut Cursor::new([])));
        assert!(format!("{error}").contains("directory"), "{error}");
        assert!(error.evidence.iter().any(|line| line.contains("directory")));
    }

    #[test]
    fn stdin_asked_for_twice_is_refused_before_anything_is_read() {
        let error = refusal(apply(
            &args(&[STDIN, "file.txt", STDIN]),
            &mut Cursor::new("unused"),
        ));
        assert!(format!("{error}").contains("once"), "{error}");
        assert!(error.evidence.iter().any(|line| line.contains("stdin")));
    }

    #[test]
    fn the_same_bytes_under_a_different_path_share_one_digest() {
        let temp = TempDir::new().expect("TempDir");
        let first = temp.path().join("one.txt");
        let second = temp.path().join("two.txt");
        fs::write(&first, b"same").expect("write one");
        fs::write(&second, b"same").expect("write two");
        let hashed = apply(
            &[
                first.to_str().expect("utf-8").to_string(),
                second.to_str().expect("utf-8").to_string(),
            ],
            &mut Cursor::new([]),
        )
        .expect("apply");
        assert_eq!(hashed[0].digest, hashed[1].digest);
        assert_ne!(hashed[0].source, hashed[1].source);
    }
}
