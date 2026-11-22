//! `deccy validate`: every structural problem the graph reports, then one summary line.
//!
//! Drift, stale pins, orphans and rationale-less nodes are work items, not faults: they are never
//! counted here. A broken record is one problem and the walk carries on. `--merge` adds the §4
//! merge check between the current revision and its parents; `--since REV` runs the same table
//! against one named revision. Both need history: without a VCS they refuse by name, and asking
//! for both at once refuses before any query.
//!
//! Problems are a report, not a refusal: the JSON envelope carries `ok:false`, `problems`,
//! `summary` and `report`, but no `error`. A clean `--merge` says nothing at all in human mode;
//! the ordinary form always prints its one summary line.

use std::env;
use std::ffi::OsString;
use std::path::Path;

use serde_json::json;

use crate::flags::{Alias, Flags};
use crate::graph::Graph;
use crate::refusal::Refusal;
use crate::vcs::{self, Backend, Finding, Oracle, Severity};
use crate::Reply;

/// `since` names one revision; `merge` and the two universal switches are flags.
const VALUED: &[&str] = &["since"];
const SWITCHES: &[&str] = &["help", "json", "merge"];

/// Short spellings for this verb's flags; help reads the same table.
pub const SHORT: &[Alias] = &[
    Alias::switch("-m", "merge"),
    Alias::valued("-s", "since"),
    Alias::switch("-h", "help"),
    Alias::switch("-j", "json"),
];

/// A merge finding's message plus its evidence, one line each. Errors count as problems;
/// warnings are review lines and leave the verdict at `valid`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Report {
    lines: Vec<String>,
    problems: usize,
    summary: String,
}

/// Parse, ask the graph, optionally ask the oracle, then render one report and one verdict.
pub fn run(args: &[String]) -> Result<Reply, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    if flags.has("help") {
        return Ok(
            Reply::help("validate").line("usage: deccy validate [--merge | --since REV] [--json]")
        );
    }
    if let Some(extra) = flags.positionals().first() {
        return Err(Refusal::new("validate takes no path arguments")
            .with_evidence(format!("unexpected: {extra:?}"))
            .with_evidence("usage: deccy validate [--merge | --since REV] [--json]"));
    }

    let merge = flags.has("merge");
    let since = flags.value("since");
    if merge && since.is_some() {
        return Err(both_flags_refusal(since));
    }

    let root = Path::new(".");
    // Ask before parsing: a conflicted record is answered as a conflict, never as bad JSON. With
    // no VCS the list is empty and the graph behaves exactly as it always has.
    let conflicts = conflicts(root)?;
    let graph = Graph::load_with_conflicts(root, &conflicts)?;
    let findings = if merge {
        let oracle = open_for(root, "--merge", None)?;
        merge_check(&oracle)?
    } else if let Some(revision) = since {
        let oracle = open_for(root, "--since", Some(revision))?;
        since_check(&oracle, revision)?
    } else {
        Vec::new()
    };

    Ok(answer(graph, findings, merge || since.is_some()))
}

/// The two history flags name different questions; neither is guessed from the other.
fn both_flags_refusal(since: Option<&str>) -> Refusal {
    let refusal = Refusal::new("validate cannot use --merge and --since together")
        .with_evidence("flag: --merge compares the current revision with both parents")
        .with_evidence("flag: --since compares the current revision with one revision");
    match since {
        Some(revision) => refusal.with_evidence(format!("revision: {revision}")),
        None => refusal,
    }
}

/// The current conflict list, when a VCS is readable. Plain `validate` does not need history,
/// but it must not mistake a conflict's markers for a malformed record.
fn conflicts(root: &Path) -> Result<Vec<String>, Refusal> {
    let path = env::var_os("PATH").unwrap_or_default();
    match vcs::open(root, &path)? {
        Some(oracle) => oracle.conflicts(),
        None => Ok(Vec::new()),
    }
}

/// No VCS is a refusal for history questions, naming both the flag and what would supply history.
fn open_for(root: &Path, flag: &str, revision: Option<&str>) -> Result<Oracle, Refusal> {
    let path = match env::var_os("PATH") {
        Some(path) => path,
        None => OsString::new(),
    };
    let backend = vcs::detect(root, &path);
    if backend == Backend::None {
        let mut refusal = Refusal::new(format!("validate {flag} needs a VCS"))
            .with_evidence(format!("flag: {flag}"))
            .with_evidence("no .jj or .git with jj or git on PATH");
        if let Some(revision) = revision {
            refusal = refusal.with_evidence(format!("revision: {revision}"));
        }
        return Err(refusal);
    }
    match vcs::open(root, &path)? {
        Some(oracle) => Ok(oracle),
        None => Err(Refusal::new(format!("validate {flag} needs a VCS"))
            .with_evidence("no .jj or .git with jj or git on PATH")),
    }
}

/// The merge table of §4: current against its two parents and their base. A root revision has no
/// parents to compare, so there is nothing to find.
fn merge_check(oracle: &Oracle) -> Result<Vec<Finding>, Refusal> {
    let current = oracle.head()?.revision;
    let parents = oracle.parents(&current)?;
    match parents.as_slice() {
        [] => Ok(Vec::new()),
        [first] => {
            let base = oracle.merge_base(&current, first)?;
            vcs::merge_findings(oracle, &current, first, None, &base)
        }
        [first, second, ..] => {
            let base = oracle.merge_base(first, second)?;
            vcs::merge_findings(oracle, &current, first, Some(second), &base)
        }
    }
}

/// One revision means no second side can be discarded: current against that revision, with the
/// revision as its own base. Structural problems still come from the working tree above.
fn since_check(oracle: &Oracle, revision: &str) -> Result<Vec<Finding>, Refusal> {
    let current = oracle.head()?.revision;
    vcs::merge_findings(oracle, &current, revision, None, revision)
}

/// Project graph problems and merge findings into lines, one count and one verdict. Only errors
/// count as problems; a `merge-authored` finding is a review line, not a failed validation.
fn answer(graph: Graph, findings: Vec<Finding>, history: bool) -> Reply {
    let report = build_report(&graph, &findings);
    let mut reply = Reply::new("validate")
        .fact("problems", json!(report.problems))
        .fact("summary", json!(report.summary))
        .fact("report", json!(report.lines));

    for line in &report.lines {
        reply = reply.line(line.clone());
    }
    // A clean merge is silent: with no faults and no findings there is not even a summary line.
    // Without history, the ordinary contract of exactly one summary line still holds.
    if !history || report.problems > 0 || !findings.is_empty() {
        reply = reply.line(report.summary);
    }
    if report.problems > 0 {
        reply = reply.failed();
    }
    reply
}

fn build_report(graph: &Graph, findings: &[Finding]) -> Report {
    let mut lines: Vec<String> = graph
        .problems
        .iter()
        .map(|problem| problem.render())
        .collect();
    let mut problems = graph.problems.len();
    for finding in findings {
        lines.push(format!("{}: {}", finding.code, finding.message));
        for line in &finding.evidence {
            lines.push(format!("  {line}"));
        }
        if finding.severity == Severity::Error {
            problems += 1;
        }
    }
    let summary = format!(
        "{} {problems} problems",
        if problems == 0 { "valid" } else { "invalid" }
    );
    Report {
        lines,
        problems,
        summary,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use serde_json::Value;
    use tempfile::TempDir;

    use super::*;
    use crate::graph::Graph;
    use crate::record::{Kind, Record};
    use crate::store::{self, Node};

    const FIRST: &str = "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp";

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn node(id: &str, claims: BTreeMap<String, String>) -> Node {
        let record = Record::new(
            claims,
            id,
            Kind::Decision,
            "text",
            None,
            format!("Node {id}"),
            vec![],
            vec![],
        )
        .expect("valid record");
        Node {
            record,
            rationale: None,
        }
    }

    fn finding(severity: Severity, code: &str, message: &str, path: &str) -> Finding {
        Finding {
            severity,
            code: code.to_string(),
            message: message.to_string(),
            evidence: vec![format!("node {path}")],
        }
    }

    #[test]
    fn help_is_an_answer_and_both_history_flags_refuse_by_name() {
        let reply = run(&args(&["--help"])).expect("help");
        let text = crate::render_reply(reply, false).expect("render help");
        assert!(text.starts_with("usage: deccy validate ["), "{text}");
        let error = match run(&args(&["--merge", "--since", "HEAD"])) {
            Ok(_) => panic!("the two history flags are exclusive"),
            Err(error) => error,
        };
        let text = format!("{error}");
        assert!(text.contains("--merge"), "{text}");
        assert!(text.contains("--since"), "{text}");
        assert!(text.contains("HEAD"), "{text}");
    }

    #[test]
    fn a_clean_store_has_an_empty_report_and_one_summary() {
        let temp = TempDir::new().expect("TempDir");
        store::init(temp.path()).expect("init");
        store::write_node(temp.path(), &node(FIRST, BTreeMap::new())).expect("write");
        let graph = Graph::load(temp.path()).expect("load");

        let report = build_report(&graph, &[]);
        assert_eq!(report.problems, 0);
        assert_eq!(report.summary, "valid 0 problems");
        assert!(report.lines.is_empty());

        let reply = answer(graph, Vec::new(), false);
        let human = crate::render_reply(reply, false).expect("human");
        assert_eq!(human, "valid 0 problems\n");
    }

    #[test]
    fn a_broken_record_is_one_problem_and_a_collision_keeps_both_ids() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        fs::write(root.join("shared.rs"), b"shared\n").expect("claim");
        let hash = crate::canonical::blob_digest(b"shared\n");
        let other = "pouvsykppxynykyovrslllkzyvvkzqmp";
        for id in [FIRST, other] {
            store::write_node(
                root,
                &node(id, BTreeMap::from([("shared.rs".into(), hash.clone())])),
            )
            .expect("write owner");
        }
        fs::write(store::node_path(root, other), b"{broken\n").expect("break one");
        let graph = Graph::load(root).expect("load");
        let report = build_report(&graph, &[]);
        assert_eq!(
            report.problems, 1,
            "a broken file does not hide the other node"
        );
        assert!(report.lines.iter().any(|line| line.contains("broken")));
    }

    #[test]
    fn a_conflicted_record_is_one_problem_naming_the_conflict() {
        let temp = TempDir::new().expect("TempDir");
        let root = temp.path();
        store::init(root).expect("init");
        store::write_node(root, &node(FIRST, BTreeMap::new())).expect("write");
        fs::write(store::node_path(root, FIRST), b"<<<<<<< conflict\n")
            .expect("marker-filled record");
        let path = format!(".deccy/nodes/{FIRST}.json");
        let graph = Graph::load_with_conflicts(root, &[path.clone()]).expect("load");

        let report = build_report(&graph, &[]);
        assert_eq!(report.problems, 1);
        assert_eq!(report.lines.len(), 1, "one rendered problem");
        assert!(report.lines[0].starts_with(&format!(
            "conflicted: node {path} is conflicted; resolve it first"
        )));
        assert!(report.lines[0].contains(&format!("  node file: {path}")));
        assert!(!report.lines.iter().any(|line| line.contains("broken")));
        let reply = answer(graph, Vec::new(), false);
        let human = crate::render_reply(reply, false).expect("human");
        assert!(human.contains(&format!("node {path} is conflicted; resolve it first")));
        assert!(human.ends_with("invalid 1 problems\n"));
    }

    #[test]
    fn merge_errors_fail_but_a_warning_stays_valid_and_clean_history_is_silent() {
        let temp = TempDir::new().expect("TempDir");
        store::init(temp.path()).expect("init");
        let graph = Graph::load(temp.path()).expect("load");

        let error = finding(Severity::Error, "discards_p2", "discards p₂", "node.json");
        let reply = answer(graph.clone(), vec![error], true);
        let human = crate::render_reply(reply, false).expect("human");
        assert!(human.contains("discards p₂"));
        assert!(human.ends_with("invalid 1 problems\n"));
        let json = crate::render_reply(
            answer(
                graph.clone(),
                vec![finding(
                    Severity::Error,
                    "discards_p2",
                    "discards p₂",
                    "node.json",
                )],
                true,
            ),
            true,
        )
        .expect("json");
        let value: Value = serde_json::from_str(&json).expect("envelope");
        assert_eq!(value["problems"], json!(1));
        assert_eq!(value["ok"], json!(false));
        assert!(value.get("error").is_none(), "{value}");

        let warning = finding(
            Severity::Warning,
            "merge_authored",
            "merge-authored, review it",
            "node.json",
        );
        let human = crate::render_reply(answer(graph.clone(), vec![warning], true), false)
            .expect("human warning");
        assert!(human.contains("merge-authored"));
        assert!(human.ends_with("valid 0 problems\n"));

        let silent = crate::render_reply(answer(graph, Vec::new(), true), false).expect("silent");
        assert_eq!(silent, "", "a clean merge has no lines at all");
    }
}
