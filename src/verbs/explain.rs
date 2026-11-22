//! `deccy explain <path>`: which node owns a file, and — when history is readable — which change
//! last touched it.
//!
//! Ownership comes from the graph's claim index, never from a path prefix: zero owners and several
//! owners are both refusals naming the path (and, for several owners, every full id). The oracle
//! is asked only for the file's own history: in `jj` the newest revision in `files(path)`; in
//! `git` the newest commit touching that path. HEAD is not enough — an unrelated later change
//! must not be credited with the file. With no repository there is no `vcs` fact, no `change`
//! line and no invented history.
//!
//! The file-history question is answered by [`crate::vcs::Oracle::last_change`], so no verb builds
//! a `jj` or `git` command of its own. This verb only renders the answer; a query that fails is
//! printed as evidence, never promoted into a refusal of the ownership answer.

use std::env;
use std::ffi::OsString;
use std::path::Path;

use serde_json::json;

use crate::flags::{Alias, Flags, COMMON};
use crate::graph::Graph;
use crate::refusal::Refusal;
use crate::vcs;
use crate::Reply;

/// `explain` takes one path positional; `--help` and `--json` are its switches.
const VALUED: &[&str] = &[];
const SWITCHES: &[&str] = &["help", "json"];

/// Short spellings for this verb's flags; help reads the same table.
pub const SHORT: &[Alias] = COMMON;

/// Resolve the path to exactly one owner, then add file history if a VCS is readable.
pub fn run(args: &[String]) -> Result<Reply, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    if flags.has("help") {
        return Ok(Reply::help("explain").line("usage: deccy explain <path> [--json]"));
    }
    let path = match flags.positionals() {
        [] => {
            return Err(Refusal::new("explain needs a path")
                .with_evidence("usage: deccy explain <path> [--json]")
                .with_evidence("a claim path names one whole file"));
        }
        [one] => one.as_str(),
        [_, extra, ..] => {
            return Err(Refusal::new("explain takes one path")
                .with_evidence(format!("unexpected: {extra:?}"))
                .with_evidence("usage: deccy explain <path> [--json]"));
        }
    };

    explain(Path::new("."), path)
}

/// Resolve one path against one store root; the public verb always uses the working directory.
fn explain(root: &Path, path: &str) -> Result<Reply, Refusal> {
    let graph = Graph::load(root)?;
    let owners = graph.claim_owners.get(path).map(Vec::as_slice);
    match owners {
        None | Some([]) => Err(no_owner(path)),
        Some([only]) => answer(only, path, root),
        Some(many) => Err(many_owners(path, many)),
    }
}

fn no_owner(path: &str) -> Refusal {
    Refusal::new(format!("no owner for path {path:?}"))
        .with_evidence(format!("path: {path}"))
        .with_evidence("no node claims this path, so there is no decision to explain")
        .with_evidence("claim the file from its node, or name a claimed path")
}

fn many_owners(path: &str, owners: &[String]) -> Refusal {
    let mut refusal = Refusal::new(format!("path {path:?} has {} owners", owners.len()))
        .with_evidence(format!("path: {path}"));
    for owner in owners {
        refusal = refusal.with_evidence(format!("owner: {owner}"));
    }
    refusal.with_evidence("release the extra claims until one node owns this path")
}

/// The answer is always the owner. History is added only when a repository can be read, and a
/// history query that fails is printed as evidence rather than becoming a refusal.
fn answer(owner: &str, path: &str, root: &Path) -> Result<Reply, Refusal> {
    let mut reply = Reply::new("explain")
        .line(format!("path {path}"))
        .line(format!("node {owner}"))
        .fact("path", json!(path))
        .fact("node", json!(owner));

    let env_path = match env::var_os("PATH") {
        Some(path) => path,
        None => OsString::new(),
    };
    let oracle = match vcs::open(root, &env_path)? {
        Some(oracle) => oracle,
        None => return Ok(reply),
    };

    let name = oracle.backend().as_str();
    reply = reply.line(format!("vcs {name}")).fact("vcs", json!(name));
    match oracle.last_change(path) {
        Ok(Some(change)) => {
            reply = reply
                .line(format!("change {} {}", change.revision, change.description))
                .fact("change", json!(change.revision))
                .fact("description", json!(change.description));
            // jj has a stable change id alongside its commit id; keep both vocabularies visible.
            if let Some(change_id) = change.change_id.as_deref() {
                reply = reply
                    .line(format!("change-id {change_id}"))
                    .fact("change_id", json!(change_id));
            }
            Ok(reply)
        }
        Ok(None) => Ok(reply),
        Err(error) => {
            let reason = flatten(&error);
            Ok(reply
                .line(format!("vcs unreadable {reason}"))
                .fact("vcs_error", json!(reason)))
        }
    }
}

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

    use super::*;
    use crate::record::{Kind, Record};
    use crate::store::{self, Node};

    const FIRST: &str = "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp";
    const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn owner(id: &str, path: &str) -> Node {
        let record = Record::new(
            BTreeMap::from([(path.to_string(), HASH.to_string())]),
            id,
            Kind::Decision,
            "text",
            None,
            format!("Owner {id}"),
            vec![],
            vec![],
        )
        .expect("valid record");
        Node {
            record,
            rationale: None,
        }
    }

    #[test]
    fn help_is_an_answer_and_a_missing_path_is_refused_by_name() {
        let reply = run(&args(&["--help"])).expect("help");
        let text = crate::render_reply(reply, false).expect("render help");
        assert_eq!(text, "usage: deccy explain <path> [--json]\n");
        let error = match run(&args(&[])) {
            Ok(_) => panic!("a path is required"),
            Err(error) => error,
        };
        assert!(format!("{error}").contains("path"), "{error}");
    }

    #[test]
    fn zero_and_several_owners_refuse_with_every_full_id() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        fs::create_dir_all(root.join("src")).expect("claim directory");
        store::write_node(root, &owner(FIRST, "src/a.rs")).expect("write");
        fs::write(root.join("src/b.rs"), b"b\n").expect("unowned file");
        let error = match explain(root, "src/b.rs") {
            Ok(_) => panic!("a file with no owner must refuse"),
            Err(error) => error,
        };
        let text = format!("{error}");
        assert!(text.contains("src/b.rs"), "{text}");
        assert!(text.to_lowercase().contains("owner"), "{text}");

        let second = "pouvsykppxynykyovrslllkzyvvkzqmp";
        store::write_node(root, &owner(second, "src/a.rs")).expect("second owner");
        let error = match explain(root, "src/a.rs") {
            Ok(_) => panic!("two owners must refuse"),
            Err(error) => error,
        };
        let text = format!("{error}");
        assert!(text.contains("src/a.rs"), "{text}");
        assert!(text.contains(FIRST), "{text}");
        assert!(text.contains(second), "{text}");
    }

    #[test]
    fn a_bare_store_answer_carries_the_owner_and_no_history_facts() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        fs::create_dir_all(root.join("src")).expect("claim directory");
        fs::write(root.join("src/a.rs"), b"a\n").expect("claim file");
        store::write_node(root, &owner(FIRST, "src/a.rs")).expect("write");
        let reply = answer(FIRST, "src/a.rs", root).expect("answer");
        let json = crate::render_reply(reply, true).expect("json");
        let value: Value = serde_json::from_str(&json).expect("envelope");
        assert_eq!(value["node"], json!(FIRST));
        assert_eq!(value["path"], json!("src/a.rs"));
        if vcs::open(root, &OsString::new()).expect("detect").is_none() {
            assert!(value.get("vcs").is_none());
            assert!(value.get("change").is_none());
        }
    }
}
