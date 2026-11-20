//! The VCS is an oracle, not a data model: it answers the four questions files alone cannot —
//! the current revision and its conflicts, the parents and the base, one node file at a revision,
//! and the node files present there. Everything else about a node stays in the two plain files.
//! File history and the current conflict list are adapters over those questions: one names the
//! change that last touched a path, the other lets a caller refuse a conflicted record *before*
//! trying to parse the marker-filled bytes `jj` leaves on disk.
//!
//! One rule governs every command here: **read only**. `jj` is always invoked with
//! `--ignore-working-copy` (even `jj status` snapshots, so it is never used), and `git` is only
//! asked its plumbing verbs. A query that cannot be run refuses by naming the binary, the command
//! and the command's stderr; a missing repository degrades to [`Backend::None`] instead of being
//! guessed from mtimes or directory names. Conflicts are refused as conflicts before a record is
//! parsed, because `jj` materialises them as markers that would otherwise look like bad JSON.
//!
//! The merge table in [`check_merge`] is a pure function over three parsed trees behind [`Facts`].
//! It never spawns a process; [`merge_findings`] is the one adapter that gives it bytes from an
//! [`Oracle`]. This keeps the verdicts testable with no VCS at all, and keeps history out of the
//! store.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::refusal::Refusal;

/// Which VCS this store can see, if any. `jj` is preferred over `git`; `none` is a valid answer,
/// never a failure to be papered over with a guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Jj,
    Git,
    None,
}

impl Backend {
    /// The name used in reports (`vcs none`) and in refusals that name the missing tool.
    pub fn as_str(self) -> &'static str {
        match self {
            Backend::Jj => "jj",
            Backend::Git => "git",
            Backend::None => "none",
        }
    }
}

/// The current revision and the VCS's unresolved conflicts, verbatim lines so a reader sees the
/// tool's own evidence. Conflicts are reported, not resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub revision: String,
    pub conflicts: Vec<String>,
}

/// One node file at a revision: its store-relative path and the exact bytes from the VCS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

/// The newest revision that touched one path, with its one-line description. `revision` is a
/// commit id for both backends; jj also has a stable change id, reported in `change_id` so a reader
/// can use the vocabulary of either tool. Both answers come from the path's own history, never
/// from HEAD, which may be an unrelated later change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub revision: String,
    pub description: String,
    pub change_id: Option<String>,
}

/// How serious a merge finding is. `Error` means work was lost; `Warning` asks a human to review
/// a node whose origin is indistinguishable from a careful hand resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// One line of the merge report: a stable code, a human message, and evidence naming the node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    pub code: String,
    pub message: String,
    pub evidence: Vec<String>,
}

/// The three trees and four revisions the merge table needs. Implementors supply bytes only; no
/// VCS, process or file IO is implied, so the table can be checked against hand-built trees.
pub trait Facts {
    fn current_revision(&self) -> &str;
    fn p1_revision(&self) -> &str;
    fn p2_revision(&self) -> Option<&str>;
    fn base_revision(&self) -> &str;
    fn node_files(&self, revision: &str) -> Result<Vec<NodeFile>, Refusal>;
}

/// Detect a repository *at* `root` and a usable binary on `path`: both must hold, and a conflict
/// between the two never resolves to a guess. `jj` wins when both are present. A bare directory is
/// `none`, even when an ancestor happens to hold a repository.
pub fn detect(root: &Path, path: &OsStr) -> Backend {
    let jj_repo = root.join(".jj").is_dir();
    let git_repo = root.join(".git").is_dir() || root.join(".git").is_file();
    if jj_repo && binary_on_path("jj", path) {
        Backend::Jj
    } else if git_repo && binary_on_path("git", path) {
        Backend::Git
    } else {
        Backend::None
    }
}

fn binary_on_path(name: &str, path: &OsStr) -> bool {
    for directory in std::env::split_paths(path) {
        let candidate = directory.join(name);
        if executable_file(&candidate) {
            return true;
        }
        #[cfg(not(unix))]
        {
            let suffixed = directory.join(format!("{name}.exe"));
            if executable_file(&suffixed) {
                return true;
            }
        }
    }
    false
}

fn executable_file(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(info) if info.is_file() => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                info.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            {
                true
            }
        }
        _ => false,
    }
}

/// The one verb that cannot degrade: without history a merge verdict would be a guess, so say so
/// by name and give the reader the two things that would make it available.
pub fn require_vcs(backend: Backend) -> Result<(), Refusal> {
    match backend {
        Backend::Jj | Backend::Git => Ok(()),
        Backend::None => Err(Refusal::new("validate --merge needs a VCS")
            .with_evidence("no .jj or .git with jj or git on PATH")),
    }
}

/// Open the oracle for `root` using the supplied `PATH`. No repository means `Ok(None)`: status
/// and the rest of the graph work without history. A refusal here would mean the environment
/// itself could not be inspected, never that a repository was missing.
pub fn open(root: &Path, path: &OsStr) -> Result<Option<Oracle>, Refusal> {
    let backend = detect(root, path);
    if backend == Backend::None {
        return Ok(None);
    }
    Ok(Some(Oracle {
        root: root.to_path_buf(),
        path: path.to_os_string(),
        backend,
    }))
}

/// A read-only handle on one repository. Command construction lives in [`Oracle::jj_command`]
/// and [`Oracle::git`] and nowhere else, so the read-only rule can be audited in two places.
#[derive(Debug, Clone)]
pub struct Oracle {
    root: PathBuf,
    path: OsString,
    backend: Backend,
}

impl Oracle {
    /// The backend this handle will query, so callers can report `vcs jj` or `vcs git`.
    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// The only `jj` command builder. Every invocation carries `--ignore-working-copy`, so no
    /// read can snapshot the working copy or update the operation log.
    fn jj_command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("jj");
        command
            .current_dir(&self.root)
            .env("PATH", &self.path)
            .args(args)
            .arg("--ignore-working-copy");
        command
    }

    fn jj(&self, args: &[&str]) -> Result<Output, Refusal> {
        let mut command = self.jj_command(args);
        run(&mut command, "jj", args)
    }

    /// The only `git` command builder. Only plumbing verbs are passed here; none of them stage,
    /// commit, configure, move or otherwise alter the repository.
    fn git(&self, args: &[&str]) -> Result<Output, Refusal> {
        let mut command = Command::new("git");
        command
            .current_dir(&self.root)
            .env("PATH", &self.path)
            .args(args);
        run(&mut command, "git", args)
    }

    /// Question 1: which revision is current, and which paths does the VCS say are conflicted.
    /// An empty conflict list is a fact, not an absence of evidence: git's index is quiet even
    /// about commits that contain conflict markers.
    pub fn head(&self) -> Result<Head, Refusal> {
        match self.backend {
            Backend::Jj => {
                let revision = self
                    .jj_text(&["log", "-r", "@", "--no-graph", "-T", "commit_id"])?
                    .trim()
                    .to_string();
                Ok(Head {
                    revision,
                    conflicts: self.jj_conflicts("@")?,
                })
            }
            Backend::Git => {
                let revision = self.git_text(&["rev-parse", "HEAD"])?.trim().to_string();
                let conflicts = self.git_text(&["ls-files", "-u"])?;
                Ok(Head {
                    revision,
                    conflicts: lines(&conflicts),
                })
            }
            Backend::None => Err(no_oracle("current revision and conflicts")),
        }
    }

    /// Question 2a: the parents of `revision`, as commit ids. `jj` reads the `parents()` revset;
    /// git reads the tail of `rev-list --parents`. A root commit has no parents.
    pub fn parents(&self, revision: &str) -> Result<Vec<String>, Refusal> {
        match self.backend {
            Backend::Jj => {
                let revset = format!("parents({revision})");
                let text =
                    self.jj_text(&["log", "-r", &revset, "--no-graph", "-T", TEMPLATE_ID_LINES])?;
                Ok(lines(&text))
            }
            Backend::Git => {
                let text = self.git_text(&["rev-list", "--parents", "-n1", revision])?;
                Ok(text
                    .split_whitespace()
                    .skip(1)
                    .map(str::to_string)
                    .collect())
            }
            Backend::None => Err(no_oracle("parents")),
        }
    }

    /// Question 2b: the best common ancestor of `left` and `right`. `jj` lists the common
    /// ancestors newest first, so the first is the base; where a colocated `.git` exists, git's
    /// `merge-base` is the fallback if the revset could not be read.
    pub fn merge_base(&self, left: &str, right: &str) -> Result<String, Refusal> {
        match self.backend {
            Backend::Jj => {
                let revset = format!("ancestors({left}) & ancestors({right})");
                match self.jj_text(&["log", "-r", &revset, "--no-graph", "-T", TEMPLATE_ID_LINES]) {
                    Ok(text) => first_line(&text).ok_or_else(|| {
                        Refusal::new(format!("no common ancestor of {left} and {right}"))
                            .with_evidence(format!("revset: {revset}"))
                            .with_evidence("the two revisions have no shared history")
                    }),
                    Err(jj_error) => {
                        if self.root.join(".git").exists() {
                            match self.git_merge_base(left, right) {
                                Ok(base) => Ok(base),
                                Err(git_error) => Err(jj_error.with_evidence(format!(
                                    "git merge-base fallback failed: {git_error}"
                                ))),
                            }
                        } else {
                            Err(jj_error)
                        }
                    }
                }
            }
            Backend::Git => self.git_merge_base(left, right),
            Backend::None => Err(no_oracle("merge base")),
        }
    }

    fn git_merge_base(&self, left: &str, right: &str) -> Result<String, Refusal> {
        let text = self.git_text(&["merge-base", left, right])?;
        first_line(&text).ok_or_else(|| {
            Refusal::new(format!("no merge base for {left} and {right}"))
                .with_evidence(format!("git merge-base {left} {right}"))
                .with_evidence("the two revisions have no shared history")
        })
    }

    /// The conflict state of the current revision as a sorted, deduplicated list of repo-relative
    /// paths. `jj resolve --list` is read with `--ignore-working-copy`; its "no conflicts" exit is
    /// a clean empty answer, as it is in [`Oracle::node_files`]. git's unmerged index supplies the
    /// same fact. Callers use this list to refuse a record before parsing it.
    pub fn conflicts(&self) -> Result<Vec<String>, Refusal> {
        match self.backend {
            Backend::Jj => {
                // `jj resolve --list` prints `<path>    <n>-sided conflict`; only the path is a
                // node file name. The same first-field rule is used by `is_conflicted`.
                let listed = self.jj_conflicts("@")?;
                let paths = listed
                    .iter()
                    .map(|line| listed_conflict_path(line).to_string())
                    .collect::<Vec<_>>();
                Ok(unique_paths(&paths))
            }
            Backend::Git => Ok(unique_paths(&self.git_conflicts()?)),
            Backend::None => Err(no_oracle("conflicts")),
        }
    }

    /// File history: the revision that last touched `path`, not the current revision. Both
    /// spellings ask the VCS to filter by path; an empty history is `Ok(None)`, and a failed
    /// command is a refusal naming the binary, command and stderr.
    pub fn last_change(&self, path: &str) -> Result<Option<Change>, Refusal> {
        match self.backend {
            Backend::Jj => {
                let args = jj_history_args(path);
                let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
                Ok(parse_jj_change(&self.jj_text(&borrowed)?))
            }
            Backend::Git => {
                let text = self.git_text(&["log", "-1", "--format=%H%x09%s", "--", path])?;
                Ok(parse_git_change(&text))
            }
            Backend::None => Err(no_oracle("file history")),
        }
    }

    /// Question 3: the exact bytes of one node at `revision`. A conflict is refused by path before
    /// the bytes are read; a file that does not exist there is refused with the command's stderr.
    pub fn file_at(&self, revision: &str, path: &str) -> Result<Vec<u8>, Refusal> {
        match self.backend {
            Backend::Jj => {
                self.refuse_jj_conflict(revision, path)?;
                self.jj(&["file", "show", "-r", revision, path])
                    .map(|output| output.stdout)
                    .map_err(|error| error.with_evidence(format!("file {path} at {revision}")))
            }
            Backend::Git => {
                self.refuse_git_conflict(path)?;
                let spec = format!("{revision}:{path}");
                self.git(&["show", &spec])
                    .map(|output| output.stdout)
                    .map_err(|error| error.with_evidence(format!("file {path} at {revision}")))
            }
            Backend::None => Err(no_oracle("file at a revision")),
        }
    }

    /// Question 4: every node file present at `revision`, with its bytes. Paths come from `jj
    /// file list` / `git ls-tree`, never from the working copy; a conflicted node is refused
    /// before its marker-filled bytes could be mistaken for a record.
    pub fn node_files(&self, revision: &str) -> Result<Vec<NodeFile>, Refusal> {
        match self.backend {
            Backend::Jj => {
                let conflicts = self.jj_conflicts(revision)?;
                let listed = self.jj_text(&["file", "list", "-r", revision, NODE_DIR])?;
                let mut files = Vec::new();
                for path in lines(&listed) {
                    if is_conflicted(&conflicts, &path) {
                        return Err(conflicted(&path));
                    }
                    let output = self.jj(&["file", "show", "-r", revision, &path])?;
                    files.push(NodeFile {
                        path: normalize_path(&path),
                        bytes: output.stdout,
                    });
                }
                Ok(files)
            }
            Backend::Git => {
                let conflicts = self.git_conflicts()?;
                let listed =
                    self.git_text(&["ls-tree", "-r", "--name-only", revision, "--", NODE_DIR])?;
                let mut files = Vec::new();
                for path in lines(&listed) {
                    if conflicts.iter().any(|conflict| conflict == &path) {
                        return Err(conflicted(&path));
                    }
                    let spec = format!("{revision}:{path}");
                    let output = self.git(&["show", &spec])?;
                    files.push(NodeFile {
                        path: normalize_path(&path),
                        bytes: output.stdout,
                    });
                }
                Ok(files)
            }
            Backend::None => Err(no_oracle("node files at a revision")),
        }
    }

    fn jj_text(&self, args: &[&str]) -> Result<String, Refusal> {
        let output = self.jj(args)?;
        decode(&output, "jj", args)
    }

    fn git_text(&self, args: &[&str]) -> Result<String, Refusal> {
        let output = self.git(args)?;
        decode(&output, "git", args)
    }

    fn jj_conflicts(&self, revision: &str) -> Result<Vec<String>, Refusal> {
        let args = ["resolve", "--list", "-r", revision];
        let mut command = self.jj_command(&args);
        let output = spawn(&mut command, "jj", &args)?;
        if output.status.success() {
            return Ok(lines(&decode(&output, "jj", &args)?));
        }
        // `jj resolve --list` exits non-zero when there are no conflicts at all. That is a
        // clean answer, not a failed query; every other non-zero exit is still a refusal.
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("No conflicts found at this revision") {
            return Ok(Vec::new());
        }
        Err(failed("jj", &args, &output))
    }

    fn git_conflicts(&self) -> Result<Vec<String>, Refusal> {
        let text = self.git_text(&["ls-files", "-u"])?;
        Ok(text
            .lines()
            .filter_map(|line| {
                line.split_once('\t')
                    .map(|(_, path)| path.trim().to_string())
            })
            .filter(|path| !path.is_empty())
            .collect())
    }

    fn refuse_jj_conflict(&self, revision: &str, path: &str) -> Result<(), Refusal> {
        let conflicts = self.jj_conflicts(revision)?;
        if is_conflicted(&conflicts, path) {
            return Err(conflicted(path));
        }
        Ok(())
    }

    fn refuse_git_conflict(&self, path: &str) -> Result<(), Refusal> {
        let conflicts = self.git_conflicts()?;
        if conflicts.iter().any(|conflict| conflict == path) {
            return Err(conflicted(path));
        }
        Ok(())
    }
}

const NODE_DIR: &str = ".deccy/nodes";
/// `jj log` does not separate revisions when a template omits the newline, so ask for it.
const TEMPLATE_ID_LINES: &str = "commit_id ++ \"\\n\"";
/// Commit id, stable change id and one-line description of one revision. Three fields keep the
/// answer unambiguous even when a description contains tabs or is empty.
const TEMPLATE_CHANGE: &str =
    "commit_id ++ \"\\n\" ++ change_id ++ \"\\n\" ++ description.first_line() ++ \"\\n\"";

/// The one file-history command's arguments. `Oracle::jj_command` appends
/// `--ignore-working-copy`; keeping the rest here makes the read-only spelling testable.
fn jj_history_args(path: &str) -> Vec<String> {
    vec![
        "log".to_string(),
        "-r".to_string(),
        format!("files({}) & ancestors(@)", quote_fileset(path)),
        "--no-graph".to_string(),
        "-T".to_string(),
        TEMPLATE_CHANGE.to_string(),
        "--limit".to_string(),
        "1".to_string(),
    ]
}

/// Quote one path as a jj fileset expression without changing its bytes.
fn quote_fileset(path: &str) -> String {
    let mut out = String::from("\"");
    for character in path.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Parse jj's three-line answer; no line at all is a legitimate empty history. An empty
/// description is a blank line, so the fields are read positionally rather than skip empties.
fn parse_jj_change(text: &str) -> Option<Change> {
    let mut fields = text.lines();
    let revision = fields.next()?.trim();
    if revision.is_empty() {
        return None;
    }
    let change_id = fields.next().map(str::trim).filter(|id| !id.is_empty());
    let description = fields.next().unwrap_or_default().trim_end().to_string();
    Some(Change {
        revision: revision.to_string(),
        description,
        change_id: change_id.map(str::to_string),
    })
}

/// git's `log -1 --format=%H%x09%s` reports a commit id and its subject on one line.
fn parse_git_change(text: &str) -> Option<Change> {
    let line = lines(text).into_iter().next()?;
    let (revision, description) = line.split_once('\t').unwrap_or((line.as_str(), ""));
    Some(Change {
        revision: revision.to_string(),
        description: description.to_string(),
        change_id: None,
    })
}

fn run(command: &mut Command, name: &str, args: &[&str]) -> Result<Output, Refusal> {
    let output = spawn(command, name, args)?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(failed(name, args, &output))
    }
}

fn spawn(command: &mut Command, name: &str, args: &[&str]) -> Result<Output, Refusal> {
    command.output().map_err(|error| {
        Refusal::new(format!("cannot run {name}"))
            .with_evidence(format!("command: {name} {}", args.join(" ")))
            .with_evidence(format!("error: {error}"))
            .with_evidence("deccy never installs or configures a VCS")
    })
}

fn failed(name: &str, args: &[&str], output: &Output) -> Refusal {
    let stderr = String::from_utf8_lossy(&output.stderr)
        .trim_end()
        .to_string();
    Refusal::new(format!("{name} command failed ({})", output.status))
        .with_evidence(format!("command: {name} {}", args.join(" ")))
        .with_evidence(format!(
            "stderr: {}",
            if stderr.is_empty() {
                "(empty)"
            } else {
                &stderr
            }
        ))
}

fn decode(output: &Output, name: &str, args: &[&str]) -> Result<String, Refusal> {
    std::str::from_utf8(&output.stdout)
        .map(str::to_string)
        .map_err(|error| {
            let stderr = String::from_utf8_lossy(&output.stderr)
                .trim_end()
                .to_string();
            Refusal::new(format!("{name} produced non-UTF-8 output"))
                .with_evidence(format!("command: {name} {}", args.join(" ")))
                .with_evidence(format!("error: {error}"))
                .with_evidence(format!(
                    "stderr: {}",
                    if stderr.is_empty() {
                        "(empty)"
                    } else {
                        &stderr
                    }
                ))
        })
}

fn lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

fn first_line(text: &str) -> Option<String> {
    lines(text).into_iter().next()
}

/// `jj resolve --list` prints `<path>    <n>-sided conflict`; only the first field is the path.
fn is_conflicted(conflicts: &[String], path: &str) -> bool {
    conflicts
        .iter()
        .any(|line| normalize_path(listed_conflict_path(line)) == normalize_path(path))
}

/// The first whitespace-delimited field of `jj resolve --list` is the path; the rest is jj's
/// own description of the conflict.
fn listed_conflict_path(line: &str) -> &str {
    line.split_whitespace().next().unwrap_or_default()
}

fn normalize_path(path: &str) -> String {
    path.strip_prefix("./").unwrap_or(path).to_string()
}

/// The conflict list is a set of paths, not a list of conflict sides: sort and deduplicate it so
/// both backends give callers the same answer shape.
fn unique_paths(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .map(|path| normalize_path(path))
        .filter(|path| !path.is_empty())
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect()
}

fn conflicted(path: &str) -> Refusal {
    Refusal::new(format!("node {path} is conflicted; resolve it first"))
        .with_evidence(format!("conflicted node: {path}"))
        .with_evidence("deccy never resolves conflicts; the record must be settled by its owner")
}

fn no_oracle(question: &str) -> Refusal {
    Refusal::new(format!("no VCS to answer: {question}"))
        .with_evidence("no .jj or .git with jj or git on PATH")
}

fn tree(facts: &impl Facts, revision: &str) -> Result<BTreeMap<String, Vec<u8>>, Refusal> {
    let mut files = BTreeMap::new();
    for file in facts.node_files(revision)? {
        files.insert(file.path, file.bytes);
    }
    Ok(files)
}

fn push(findings: &mut Vec<Finding>, severity: Severity, code: &str, message: &str, path: &str) {
    findings.push(Finding {
        severity,
        code: code.to_string(),
        message: message.to_string(),
        evidence: vec![format!("node {path}")],
    });
}

/// The merge table of PLAN.md §4 as amended by §8's merge scenario, as a pure function of three
/// parsed trees. Every node id in any tree is visited in path order and gets at most one finding.
/// A node missing from the merge is `dropped` unless both sides deleted it. When it is present,
/// taking either side verbatim while the other side differs from both it and the base is an error
/// naming the discarded side — that includes the old unchanged-side row and the new case where
/// *both* sides refined the node. Bytes unlike either parent or the base are a review warning. With
/// no `p₂`, `--since` has no second side to lose and those rows are skipped. It refuses only when a
/// tree cannot be read, naming that tree's refusal.
pub fn check_merge(facts: &impl Facts) -> Result<Vec<Finding>, Refusal> {
    let current = tree(facts, facts.current_revision())?;
    let p1 = tree(facts, facts.p1_revision())?;
    let p2 = match facts.p2_revision() {
        Some(revision) => Some(tree(facts, revision)?),
        None => None,
    };
    let base = tree(facts, facts.base_revision())?;

    let mut paths = BTreeSet::new();
    for files in [&base, &p1, &current] {
        paths.extend(files.keys().map(String::as_str));
    }
    if let Some(files) = &p2 {
        paths.extend(files.keys().map(String::as_str));
    }

    let mut findings = Vec::new();
    for path in paths {
        let b = base.get(path);
        let a = p1.get(path);
        let c = p2.as_ref().and_then(|files| files.get(path));
        let m = current.get(path);

        if m.is_none() {
            let deleted_on_both = a.is_none() && p2.is_some() && c.is_none();
            if (a.is_some() || c.is_some()) && !deleted_on_both {
                push(&mut findings, Severity::Error, "dropped", "dropped", path);
            }
            continue;
        }

        if p2.is_some() {
            // `m == a` with `c` distinct from both `a` and `b` covers both the old row where p₁
            // was unchanged (`a == b`) and the §8 row where both sides refined the node. Requiring
            // `c != a` keeps identical refinements clean: nobody was discarded. The second arm is
            // the mirror image. Equality is on bytes, so a new merge revision that follows the
            // only changed side is still clean.
            if m == a && c != b && c != a {
                push(
                    &mut findings,
                    Severity::Error,
                    "discards_p2",
                    "discards p₂",
                    path,
                );
            } else if m == c && a != b && a != c {
                push(
                    &mut findings,
                    Severity::Error,
                    "discards_p1",
                    "discards p₁",
                    path,
                );
            } else if m != a && m != c && m != b {
                push(
                    &mut findings,
                    Severity::Warning,
                    "merge_authored",
                    "merge-authored, review it",
                    path,
                );
            }
        }
    }
    Ok(findings)
}

/// Adapt an [`Oracle`] to [`Facts`] for one merge check. The four revisions are supplied by the
/// caller; only node bytes are queried, so conflicted records refuse before any verdict is made.
pub fn merge_findings(
    oracle: &Oracle,
    current: &str,
    p1: &str,
    p2: Option<&str>,
    base: &str,
) -> Result<Vec<Finding>, Refusal> {
    let facts = OracleFacts {
        oracle,
        current,
        p1,
        p2,
        base,
    };
    check_merge(&facts)
}

struct OracleFacts<'a> {
    oracle: &'a Oracle,
    current: &'a str,
    p1: &'a str,
    p2: Option<&'a str>,
    base: &'a str,
}

impl Facts for OracleFacts<'_> {
    fn current_revision(&self) -> &str {
        self.current
    }
    fn p1_revision(&self) -> &str {
        self.p1
    }
    fn p2_revision(&self) -> Option<&str> {
        self.p2
    }
    fn base_revision(&self) -> &str {
        self.base
    }
    fn node_files(&self, revision: &str) -> Result<Vec<NodeFile>, Refusal> {
        self.oracle.node_files(revision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_history_asks_for_the_path_and_carries_the_read_only_flag() {
        let args = jj_history_args("src/a\"b.rs");
        assert_eq!(args[0], "log");
        assert_eq!(args[2], "files(\"src/a\\\"b.rs\") & ancestors(@)");
        assert_eq!(args[5], TEMPLATE_CHANGE);
        assert_eq!(args[args.len() - 2..], ["--limit", "1"]);

        let oracle = Oracle {
            root: std::env::temp_dir(),
            path: OsString::new(),
            backend: Backend::Jj,
        };
        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        let command = format!("{:?}", oracle.jj_command(&borrowed));
        assert!(command.contains("--ignore-working-copy"), "{command}");
        assert!(
            command.contains("files(\\\"src/a\\\\\\\"b.rs\\\")"),
            "{command}"
        );
    }

    #[test]
    fn a_jj_conflict_line_contributes_only_its_path() {
        let line = "./.deccy/nodes/zz.json   2-sided conflict";
        assert_eq!(
            unique_paths(&[listed_conflict_path(line).to_string()]),
            vec![".deccy/nodes/zz.json".to_string()]
        );
    }

    #[test]
    fn conflict_paths_are_repo_relative_sorted_and_deduplicated() {
        let paths = [
            "./.deccy/nodes/zz.json".to_string(),
            ".deccy/nodes/aa.json".to_string(),
            ".deccy/nodes/zz.json".to_string(),
            String::new(),
        ];
        assert_eq!(
            unique_paths(&paths),
            vec![
                ".deccy/nodes/aa.json".to_string(),
                ".deccy/nodes/zz.json".to_string()
            ]
        );
    }

    #[test]
    fn both_history_spellings_parse_into_one_change() {
        let jj = "fcfaa14722ac1156fd3a166920b95155bff22b8e\ntlqxvtmuwotlqlxvvkukmyopmuqpstkm\nfirst touched the claim\n";
        let change = parse_jj_change(jj).expect("jj history");
        assert_eq!(change.revision, "fcfaa14722ac1156fd3a166920b95155bff22b8e");
        assert_eq!(
            change.change_id.as_deref(),
            Some("tlqxvtmuwotlqlxvvkukmyopmuqpstkm")
        );
        assert_eq!(change.description, "first touched the claim");

        let empty_description =
            "fcfaa14722ac1156fd3a166920b95155bff22b8e\ntlqxvtmuwotlqlxvvkukmyopmuqpstkm\n\n";
        let change = parse_jj_change(empty_description).expect("empty description");
        assert_eq!(change.description, "");
        assert!(
            change.change_id.is_some(),
            "a blank description is not the change id"
        );

        let git = "fcfaa14722ac1156fd3a166920b95155bff22b8e\tfirst touched the claim\n";
        let change = parse_git_change(git).expect("git history");
        assert_eq!(change.revision, "fcfaa14722ac1156fd3a166920b95155bff22b8e");
        assert_eq!(change.description, "first touched the claim");
        assert_eq!(change.change_id, None);
        assert!(parse_jj_change("").is_none());
        assert!(parse_git_change("").is_none());
    }
}
