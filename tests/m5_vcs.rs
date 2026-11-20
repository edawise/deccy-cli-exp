//! Milestone 5 contract for `deccy::vcs`.
//!
//! The merge table is a pure function: `FakeFacts` below supplies revisions and tree bytes and
//! spawns nothing. The two `#[cfg(unix)]` fixture tests build a real `jj` and a real `git` repo in
//! a TempDir, then ask the four questions of PLAN.md §6 and run the same table against the oracle.
//! Fixture setup may write; the oracle itself may not.

use deccy::refusal::Refusal;
use deccy::vcs::{
    check_merge, detect, merge_findings, open, require_vcs, Backend, Facts, Finding, NodeFile,
    Severity,
};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::sync::Mutex;

const NODE: &str = ".deccy/nodes/n1.json";

// ---------------------------------------------------------------------------
// The pure half: no VCS, no process, just three parsed trees behind Facts.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FakeFacts {
    current: String,
    p1: String,
    p2: Option<String>,
    base: String,
    trees: BTreeMap<String, Vec<NodeFile>>,
}

impl FakeFacts {
    fn new(current: &str, p1: &str, p2: Option<&str>, base: &str) -> Self {
        Self {
            current: current.into(),
            p1: p1.into(),
            p2: p2.map(str::to_string),
            base: base.into(),
            trees: BTreeMap::new(),
        }
    }

    fn tree(mut self, revision: &str, files: &[(&str, &str)]) -> Self {
        let entries = files
            .iter()
            .map(|(path, bytes)| NodeFile {
                path: (*path).to_string(),
                bytes: bytes.as_bytes().to_vec(),
            })
            .collect();
        self.trees.insert(revision.to_string(), entries);
        self
    }
}

impl Facts for FakeFacts {
    fn current_revision(&self) -> &str {
        &self.current
    }
    fn p1_revision(&self) -> &str {
        &self.p1
    }
    fn p2_revision(&self) -> Option<&str> {
        self.p2.as_deref()
    }
    fn base_revision(&self) -> &str {
        &self.base
    }
    fn node_files(&self, revision: &str) -> Result<Vec<NodeFile>, Refusal> {
        Ok(self.trees.get(revision).cloned().unwrap_or_default())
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

fn node(name: &str) -> String {
    format!(".deccy/nodes/{name}.json")
}

#[test]
fn keeping_the_unchanged_side_is_an_error_naming_the_discarded_side() {
    // current = p1 = base; p2 refined the node. p2's work is gone.
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[(NODE, "base")])
        .tree("P2", &[(NODE, "p2 refinement")])
        .tree("M", &[(NODE, "base")]);
    assert_eq!(
        check_merge(&f).unwrap(),
        vec![finding(Severity::Error, "discards_p2", "discards p₂", NODE)]
    );

    // The mirror image: current = p2 = base; p1's work is gone.
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[(NODE, "p1 refinement")])
        .tree("P2", &[(NODE, "base")])
        .tree("M", &[(NODE, "base")]);
    assert_eq!(
        check_merge(&f).unwrap(),
        vec![finding(Severity::Error, "discards_p1", "discards p₁", NODE)]
    );
}

#[test]
fn both_sides_refined_the_node_and_the_merge_kept_p1_verbatim_discards_p2() {
    // The new §8 row: both parents differ from the base and from each other, and the merge took
    // p₁'s whole file, losing p₂'s different refinement. This is not the old "kept the unchanged
    // side" row — p₁ is not the base here.
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[(NODE, "p1 refinement")])
        .tree("P2", &[(NODE, "p2 refinement")])
        .tree("M", &[(NODE, "p1 refinement")]);
    let found = check_merge(&f).unwrap();
    assert_eq!(
        found,
        vec![finding(Severity::Error, "discards_p2", "discards p₂", NODE)],
        "exactly one error, with evidence naming the node: {found:?}"
    );
}

#[test]
fn both_sides_refined_the_node_and_the_merge_kept_p2_verbatim_discards_p1() {
    // The mirror of the new row.
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[(NODE, "p1 refinement")])
        .tree("P2", &[(NODE, "p2 refinement")])
        .tree("M", &[(NODE, "p2 refinement")]);
    let found = check_merge(&f).unwrap();
    assert_eq!(
        found,
        vec![finding(Severity::Error, "discards_p1", "discards p₁", NODE)],
        "exactly one error, with evidence naming the node: {found:?}"
    );
}

#[test]
fn identical_refinements_on_both_sides_are_clean() {
    // p₁ = p₂ = current, and all three differ from the base: there is no discarded side
    // (the first two rows both require p₂ ≠ p₁ / p₁ ≠ p₂).
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[(NODE, "same refinement")])
        .tree("P2", &[(NODE, "same refinement")])
        .tree("M", &[(NODE, "same refinement")]);
    assert_eq!(check_merge(&f).unwrap(), Vec::<Finding>::new());
}

#[test]
fn a_merge_revision_following_the_only_changed_side_is_clean() {
    // "current ∉ {p₁, p₂}" is about revisions: M is a new merge revision, not either parent.
    // For this node its bytes follow the only side that changed from the base, so §4's
    // `otherwise` row (one side changed, the merge follows it) applies.
    for (p1, p2, merged) in [
        ("p1 refinement", "base", "p1 refinement"),
        ("base", "p2 refinement", "p2 refinement"),
    ] {
        let f = FakeFacts::new("M", "P1", Some("P2"), "B")
            .tree("B", &[(NODE, "base")])
            .tree("P1", &[(NODE, p1)])
            .tree("P2", &[(NODE, p2)])
            .tree("M", &[(NODE, merged)]);
        assert_eq!(check_merge(&f).unwrap(), Vec::<Finding>::new());
    }
}

#[test]
fn an_absent_node_is_dropped_even_when_one_side_deleted_it() {
    // §4's absent row wins: when the merge omits a node a parent still has, the verdict is
    // `dropped`, not one of the discard rows — even if the other parent deleted it. This agrees
    // with `a_side_s_node_vanishing_from_the_merge_is_dropped` above.
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[(NODE, "p1 refinement")])
        .tree("P2", &[])
        .tree("M", &[]);
    assert_eq!(
        check_merge(&f).unwrap(),
        vec![finding(Severity::Error, "dropped", "dropped", NODE)]
    );

    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[])
        .tree("P2", &[(NODE, "p2 refinement")])
        .tree("M", &[]);
    assert_eq!(
        check_merge(&f).unwrap(),
        vec![finding(Severity::Error, "dropped", "dropped", NODE)]
    );
}

#[test]
fn since_without_p2_and_a_merge_authored_node_is_clean() {
    // With `--since` there is no second tree to discard: even bytes unlike either the base or
    // p₁ produce no p₂ row.
    let f = FakeFacts::new("M", "P1", None, "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[(NODE, "p1 refinement")])
        .tree("M", &[(NODE, "reviewed at the merge")]);
    assert_eq!(check_merge(&f).unwrap(), Vec::<Finding>::new());
}

#[test]
fn merge_authored_is_a_warning_not_an_error() {
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[(NODE, "p1")])
        .tree("P2", &[(NODE, "p2")])
        .tree("M", &[(NODE, "p1 + p2 union")]);
    let found = check_merge(&f).unwrap();
    assert_eq!(
        found,
        vec![finding(
            Severity::Warning,
            "merge_authored",
            "merge-authored, review it",
            NODE
        )]
    );
    assert!(found.iter().all(|f| f.severity != Severity::Error));
}

#[test]
fn a_change_the_merge_made_when_neither_side_did_is_also_merge_authored() {
    // Both parents and the base are byte-identical; only the merge differs. From outside this is
    // indistinguishable from a careful hand resolution, so it is the same review line.
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "same")])
        .tree("P1", &[(NODE, "same")])
        .tree("P2", &[(NODE, "same")])
        .tree("M", &[(NODE, "hand written at merge")]);
    assert_eq!(
        check_merge(&f).unwrap(),
        vec![finding(
            Severity::Warning,
            "merge_authored",
            "merge-authored, review it",
            NODE
        )]
    );
}

#[test]
fn a_side_s_node_vanishing_from_the_merge_is_dropped() {
    // It was in the base and in both sides; the merge omitted it.
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[(NODE, "p1")])
        .tree("P2", &[(NODE, "p2")])
        .tree("M", &[]);
    assert_eq!(
        check_merge(&f).unwrap(),
        vec![finding(Severity::Error, "dropped", "dropped", NODE)]
    );

    // A node present only on p2 still counts as p2's when the merge loses it.
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[])
        .tree("P1", &[])
        .tree("P2", &[(NODE, "p2 only")])
        .tree("M", &[]);
    assert_eq!(
        check_merge(&f).unwrap(),
        vec![finding(Severity::Error, "dropped", "dropped", NODE)]
    );

    // Boundary: deleted on both sides is a resolution, not a loss.
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[])
        .tree("P2", &[])
        .tree("M", &[]);
    assert!(check_merge(&f).unwrap().is_empty());
}

#[test]
fn one_side_changed_and_the_merge_follows_it_is_clean() {
    for (p1, p2, merged) in [("p1 new", "base", "p1 new"), ("base", "p2 new", "p2 new")] {
        let f = FakeFacts::new("M", "P1", Some("P2"), "B")
            .tree("B", &[(NODE, "base")])
            .tree("P1", &[(NODE, p1)])
            .tree("P2", &[(NODE, p2)])
            .tree("M", &[(NODE, merged)]);
        assert_eq!(check_merge(&f).unwrap(), Vec::<Finding>::new());
    }
}

#[test]
fn a_node_only_one_side_has_is_clean_when_the_merge_keeps_it() {
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[])
        .tree("P1", &[(NODE, "new on p1")])
        .tree("P2", &[])
        .tree("M", &[(NODE, "new on p1")]);
    assert_eq!(check_merge(&f).unwrap(), Vec::<Finding>::new());

    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[])
        .tree("P1", &[])
        .tree("P2", &[(NODE, "new on p2")])
        .tree("M", &[(NODE, "new on p2")]);
    assert_eq!(check_merge(&f).unwrap(), Vec::<Finding>::new());
}

#[test]
fn byte_identical_records_on_both_sides_are_clean() {
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "old")])
        .tree("P1", &[(NODE, "same on both")])
        .tree("P2", &[(NODE, "same on both")])
        .tree("M", &[(NODE, "same on both")]);
    assert_eq!(check_merge(&f).unwrap(), Vec::<Finding>::new());

    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "unchanged")])
        .tree("P1", &[(NODE, "unchanged")])
        .tree("P2", &[(NODE, "unchanged")])
        .tree("M", &[(NODE, "unchanged")]);
    assert_eq!(check_merge(&f).unwrap(), Vec::<Finding>::new());
}

#[test]
fn findings_cover_every_node_in_a_deterministic_order() {
    let a = node("a");
    let b = node("b");
    let c = node("c");
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(&a, "base"), (&b, "base"), (&c, "base")])
        .tree("P1", &[(&a, "p1"), (&b, "base"), (&c, "p1")])
        .tree("P2", &[(&a, "p2"), (&b, "p2"), (&c, "p2")])
        .tree("M", &[(&b, "base"), (&c, "union")]);
    assert_eq!(
        check_merge(&f).unwrap(),
        vec![
            finding(Severity::Error, "dropped", "dropped", &a),
            finding(Severity::Error, "discards_p2", "discards p₂", &b),
            finding(
                Severity::Warning,
                "merge_authored",
                "merge-authored, review it",
                &c
            ),
        ]
    );
}

#[test]
fn since_one_revision_has_no_second_parent_to_lose() {
    let f = FakeFacts::new("M", "P1", None, "B")
        .tree("B", &[(NODE, "old")])
        .tree("P1", &[(NODE, "new")])
        .tree("M", &[(NODE, "new")]);
    assert_eq!(check_merge(&f).unwrap(), Vec::<Finding>::new());

    // With no p2 there is nobody to discard, even when current is still at the base.
    let f = FakeFacts::new("M", "P1", None, "B")
        .tree("B", &[(NODE, "old")])
        .tree("P1", &[(NODE, "old")])
        .tree("M", &[(NODE, "old")]);
    assert_eq!(check_merge(&f).unwrap(), Vec::<Finding>::new());
}

#[test]
fn deleting_a_node_on_one_side_is_a_discard_or_a_drop_not_a_clean_merge() {
    // p2 deleted it; p1 and the merge kept the base: p2's deletion was discarded.
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[(NODE, "base")])
        .tree("P2", &[])
        .tree("M", &[(NODE, "base")]);
    assert_eq!(
        check_merge(&f).unwrap(),
        vec![finding(Severity::Error, "discards_p2", "discards p₂", NODE)]
    );

    // p1 deleted it and the merge has no file: §4's `absent` row wins, so this is `dropped`,
    // not `discards p₁`; p2's still-present node vanished from the merge.
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[])
        .tree("P2", &[(NODE, "base")])
        .tree("M", &[]);
    assert_eq!(
        check_merge(&f).unwrap(),
        vec![finding(Severity::Error, "dropped", "dropped", NODE)]
    );
}

#[test]
fn a_base_only_node_resurrected_by_the_merge_follows_the_table() {
    // Restored byte-for-byte from the base: the third row requires `≠ b`, so this is
    // `otherwise clean`, not `merge-authored`.
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[])
        .tree("P2", &[])
        .tree("M", &[(NODE, "base")]);
    assert!(check_merge(&f).unwrap().is_empty());

    // Any other bytes were authored by the merge, which has neither parent's node to point at.
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(NODE, "base")])
        .tree("P1", &[])
        .tree("P2", &[])
        .tree("M", &[(NODE, "rewritten at the merge")]);
    assert_eq!(
        check_merge(&f).unwrap(),
        vec![finding(
            Severity::Warning,
            "merge_authored",
            "merge-authored, review it",
            NODE
        )]
    );
}

#[test]
fn a_node_added_by_the_merge_itself_is_a_review_warning() {
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[])
        .tree("P1", &[])
        .tree("P2", &[])
        .tree("M", &[(NODE, "created at the merge")]);
    assert_eq!(
        check_merge(&f).unwrap(),
        vec![finding(
            Severity::Warning,
            "merge_authored",
            "merge-authored, review it",
            NODE
        )]
    );
}

#[test]
fn duplicate_listings_yield_one_finding_per_path_in_order() {
    let a = node("a");
    let b = node("b");
    let f = FakeFacts::new("M", "P1", Some("P2"), "B")
        .tree("B", &[(&a, "base"), (&b, "base"), (&b, "base")])
        .tree("P1", &[(&a, "base"), (&b, "base"), (&a, "base")])
        .tree("P2", &[(&a, "p2"), (&b, "p2")])
        .tree("M", &[(&b, "base"), (&a, "base")]);
    assert_eq!(
        check_merge(&f).unwrap(),
        vec![
            finding(Severity::Error, "discards_p2", "discards p₂", &a),
            finding(Severity::Error, "discards_p2", "discards p₂", &b),
        ]
    );
}

// ---------------------------------------------------------------------------
// Detection and the refusal that keeps `validate --merge` honest.
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn make_exec(path: &Path) {
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).unwrap();
}

#[cfg(unix)]
fn fake_path(bin: &Path, tools: &[&str]) -> OsString {
    fs::create_dir_all(bin).unwrap();
    for tool in tools {
        let script = bin.join(tool);
        // A real-enough executable: detection may probe `--version`, but nothing is run against a
        // repository in these tests.
        fs::write(
            &script,
            "#!/bin/sh\nprintf '%s 0.0.0\n' \"$(basename \"$0\")\"\nexit 0\n",
        )
        .unwrap();
        make_exec(&script);
    }
    std::env::join_paths([bin.to_path_buf()]).unwrap()
}

#[cfg(unix)]
#[test]
fn detection_prefers_jj_then_git_then_none_and_never_guesses() {
    let tmp = tempfile::tempdir().unwrap();
    let all = fake_path(&tmp.path().join("bin-all"), &["jj", "git"]);
    let only_git = fake_path(&tmp.path().join("bin-git"), &["git"]);
    let neither = fake_path(&tmp.path().join("bin-none"), &[]);

    let both = tmp.path().join("both");
    fs::create_dir_all(both.join(".jj/repo")).unwrap();
    fs::create_dir_all(both.join(".git")).unwrap();
    fs::write(both.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    assert_eq!(detect(&both, &all), Backend::Jj, "jj before git");
    assert_eq!(detect(&both, &only_git), Backend::Git, "no jj binary");
    assert_eq!(detect(&both, &neither), Backend::None, "no binaries");

    let jj_repo = tmp.path().join("jj-repo");
    fs::create_dir_all(jj_repo.join(".jj/repo")).unwrap();
    assert_eq!(detect(&jj_repo, &all), Backend::Jj);

    let git_repo = tmp.path().join("git-repo");
    fs::create_dir_all(git_repo.join(".git")).unwrap();
    fs::write(git_repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    assert_eq!(detect(&git_repo, &all), Backend::Git);

    let bare = tmp.path().join("bare");
    fs::create_dir_all(&bare).unwrap();
    assert_eq!(detect(&bare, &all), Backend::None, "a bare dir is vcs none");

    assert_eq!(Backend::Jj.as_str(), "jj");
    assert_eq!(Backend::Git.as_str(), "git");
    assert_eq!(Backend::None.as_str(), "none");
    assert_eq!(format!("vcs {}", Backend::None.as_str()), "vcs none");
}

#[test]
fn validate_merge_without_a_vcs_refuses_by_name_with_evidence() {
    assert!(require_vcs(Backend::Jj).is_ok());
    assert!(require_vcs(Backend::Git).is_ok());

    let refusal = require_vcs(Backend::None).unwrap_err();
    assert_eq!(refusal.reason, "validate --merge needs a VCS");
    assert_eq!(
        refusal.evidence,
        vec!["no .jj or .git with jj or git on PATH"]
    );
    assert_eq!(
        refusal.to_string(),
        "deccy: validate --merge needs a VCS\n  no .jj or .git with jj or git on PATH"
    );
}

#[cfg(unix)]
#[test]
fn open_degrades_without_a_repo_or_binary_and_refuses_a_nonzero_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let bare = tmp.path().join("bare");
    fs::create_dir_all(&bare).unwrap();
    let empty_path = fake_path(&tmp.path().join("empty-bin"), &[]);
    assert!(
        open(&bare, &empty_path)
            .expect("inspect bare dir")
            .is_none(),
        "a bare directory must be vcs none"
    );

    let jj_repo = tmp.path().join("jj-repo");
    fs::create_dir_all(jj_repo.join(".jj/repo")).unwrap();
    assert!(
        open(&jj_repo, &empty_path).expect("no jj binary").is_none(),
        "a .jj directory without a jj binary must not become an oracle"
    );

    let bin = tmp.path().join("failing-jj-bin");
    fake_path(&bin, &[]);
    let script = bin.join("jj");
    fs::write(&script, "#!/bin/sh\nprintf 'jj exploded\\n' >&2\nexit 7\n").unwrap();
    make_exec(&script);
    let path = std::env::join_paths([bin]).unwrap();
    let oracle = open(&jj_repo, &path)
        .expect("inspect jj repo")
        .expect("jj on PATH");
    assert_eq!(oracle.backend(), Backend::Jj);
    let refusal = oracle.head().expect_err("a failing jj query must refuse");
    assert!(refusal.reason.contains("jj command failed"), "{refusal}");
    assert!(
        refusal.evidence.iter().any(|line| line.contains("jj log")),
        "{refusal}"
    );
    assert!(
        refusal
            .evidence
            .iter()
            .any(|line| line.contains("jj exploded")),
        "{refusal}"
    );
}

// ---------------------------------------------------------------------------
// Shared helpers for the two real fixtures.
// ---------------------------------------------------------------------------

#[cfg(unix)]
static ENV_LOCK: Mutex<()> = Mutex::new(());

#[cfg(unix)]
struct EnvGuard {
    saved: Vec<(&'static str, Option<OsString>)>,
}

#[cfg(unix)]
impl EnvGuard {
    fn new() -> Self {
        Self { saved: Vec::new() }
    }

    fn set(&mut self, name: &'static str, value: impl AsRef<OsStr>) {
        self.saved.push((name, std::env::var_os(name)));
        std::env::set_var(name, value);
    }
}

#[cfg(unix)]
impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (name, old) in self.saved.drain(..).rev() {
            match old {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}

#[cfg(unix)]
fn find_tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if let Ok(metadata) = fs::metadata(&candidate) {
            if metadata.is_file() && metadata.permissions().mode() & 0o111 != 0 {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(unix)]
fn path_with_first(dir: &Path, base: &OsStr) -> OsString {
    let mut parts = vec![dir.to_path_buf()];
    parts.extend(std::env::split_paths(base));
    std::env::join_paths(parts).unwrap()
}

#[cfg(unix)]
fn output_ok(command: &mut Command) -> String {
    let output = command.output().expect("spawn fixture command");
    assert!(
        output.status.success(),
        "{command:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("utf-8 stdout")
        .trim_end()
        .to_string()
}

#[cfg(unix)]
fn write_shim(bin: &Path, name: &str, real: &Path, log: &Path) -> PathBuf {
    fs::create_dir_all(bin).unwrap();
    let shim = bin.join(name);
    fs::write(
        &shim,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\nexec \"{}\" \"$@\"\n",
            log.display(),
            real.display()
        ),
    )
    .unwrap();
    make_exec(&shim);
    shim
}

#[cfg(unix)]
fn one_node(files: &[NodeFile], expected_bytes: &[u8]) {
    assert_eq!(files.len(), 1, "expected exactly one node file: {files:?}");
    assert_eq!(files[0].path, NODE);
    assert_eq!(files[0].bytes, expected_bytes);
}

#[cfg(unix)]
#[test]
fn oracle_normalizes_odd_listed_paths_and_keeps_duplicates_distinct() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join(".git")).unwrap();
    let bin = root.join("git-bin");
    fs::create_dir_all(&bin).unwrap();
    let shim = bin.join("git");
    fs::write(
        &shim,
        r#"#!/bin/sh
case "$1" in
  ls-files) exit 0 ;;
  ls-tree) printf '%s\n' './.deccy/nodes/n1.json' '.deccy/nodes/n1.json' ;;
  show) printf '%s\n' '{"title":"n1"}' ;;
  *) printf 'unexpected git command: %s\n' "$*" >&2; exit 9 ;;
esac
"#,
    )
    .unwrap();
    make_exec(&shim);
    let path = std::env::join_paths([bin]).unwrap();
    let oracle = open(root, &path)
        .expect("open git shim")
        .expect("git detected");
    let files = oracle.node_files("rev").expect("node files");
    assert_eq!(files.len(), 2, "{files:?}");
    for file in &files {
        assert_eq!(file.path, NODE);
        assert_eq!(file.bytes, b"{\"title\":\"n1\"}\n".to_vec());
    }
}

// ---------------------------------------------------------------------------
// One real fixture per VCS. Setup writes; every oracle call must be read-only.
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn jj_fixture_answers_four_questions_and_refuses_a_conflicted_node() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(real_jj) = find_tool("jj") else {
        eprintln!("skipping jj fixture: jj is not on PATH");
        return;
    };
    let version = Command::new(&real_jj).arg("--version").output().unwrap();
    assert!(version.status.success(), "jj exists but does not run");

    let original_path = std::env::var_os("PATH").unwrap_or_default();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = root.join("home");
    fs::create_dir_all(home.join(".config")).unwrap();
    let config = root.join("jj-config.toml");
    fs::write(
        &config,
        "[user]\nname = \"Fixture\"\nemail = \"fixture@example.test\"\n",
    )
    .unwrap();

    let jj = |args: &[&str]| -> String {
        let mut command = Command::new(&real_jj);
        command
            .current_dir(root)
            .env("JJ_CONFIG", &config)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .args(args);
        output_ok(&mut command)
    };

    jj(&["git", "init"]);
    fs::create_dir_all(root.join(".deccy/nodes")).unwrap();
    let base_bytes = b"{\"title\":\"base\"}\n";
    let left_bytes = b"{\"title\":\"left\"}\n";
    let right_bytes = b"{\"title\":\"right\"}\n";
    fs::write(root.join(NODE), base_bytes).unwrap();
    jj(&["describe", "-m", "base"]);
    let base_rev = jj(&["log", "-r", "@", "--no-graph", "-T", "commit_id"]);

    jj(&["new", "-m", "left"]);
    fs::write(root.join(NODE), left_bytes).unwrap();
    jj(&["describe", "-m", "left"]);
    let left_rev = jj(&["log", "-r", "@", "--no-graph", "-T", "commit_id"]);

    jj(&["new", &base_rev, "-m", "right"]);
    fs::write(root.join(NODE), right_bytes).unwrap();
    jj(&["describe", "-m", "right"]);
    let right_rev = jj(&["log", "-r", "@", "--no-graph", "-T", "commit_id"]);

    // A merge of the two refinements leaves a first-class conflict.
    jj(&["new", &left_rev, &right_rev, "-m", "merge"]);
    let head_rev = jj(&["log", "-r", "@", "--no-graph", "-T", "commit_id"]);
    let raw_conflicts = jj(&["resolve", "--list"]);
    assert!(
        raw_conflicts.contains(NODE),
        "fixture setup failed to conflict {NODE}: {raw_conflicts}"
    );
    let conflicted_file = fs::read(root.join(NODE)).unwrap();

    // From here on, all oracle subprocesses go through a logging shim.
    let bin = root.join("shim-bin");
    let log = root.join("jj-args.log");
    write_shim(&bin, "jj", &real_jj, &log);
    let path = path_with_first(&bin, &original_path);
    let mut env = EnvGuard::new();
    env.set("PATH", &path);
    env.set("JJ_CONFIG", &config);
    env.set("HOME", &home);
    env.set("XDG_CONFIG_HOME", home.join(".config"));

    let oracle = open(root, &path)
        .expect("open jj oracle")
        .expect("jj repository detected");
    assert_eq!(oracle.backend(), Backend::Jj);

    // 1. current revision and conflicts.
    let head = oracle.head().expect("head");
    assert_eq!(head.revision, head_rev);
    assert!(
        head.conflicts.iter().any(|line| line.contains(NODE)),
        "head must report the conflicted node: {:?}",
        head.conflicts
    );

    // 2. parents and base.
    let mut parents = oracle.parents(&head.revision).expect("parents");
    parents.sort();
    let mut expected_parents = vec![left_rev.clone(), right_rev.clone()];
    expected_parents.sort();
    assert_eq!(parents, expected_parents);
    assert_eq!(
        oracle
            .merge_base(&left_rev, &right_rev)
            .expect("merge base"),
        base_rev
    );

    // 3. one node's bytes at a revision, and 4. which node files exist there.
    assert_eq!(
        oracle.file_at(&left_rev, NODE).expect("file at left"),
        left_bytes
    );
    one_node(
        &oracle.node_files(&left_rev).expect("node files at left"),
        left_bytes,
    );

    // The same table as the fake, now fed by the real oracle; a conflict is a refusal, not JSON
    // noise.
    let refusal = merge_findings(
        &oracle,
        &head.revision,
        &left_rev,
        Some(&right_rev),
        &base_rev,
    )
    .expect_err("conflicted head must refuse the merge check");
    assert_eq!(
        refusal.reason,
        format!("node {NODE} is conflicted; resolve it first")
    );

    let logged = fs::read_to_string(&log).expect("jj argument log");
    let invocations: Vec<&str> = logged
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert!(!invocations.is_empty(), "no jj invocations were logged");
    for invocation in &invocations {
        assert!(
            invocation
                .split_whitespace()
                .any(|arg| arg == "--ignore-working-copy"),
            "jj was called without --ignore-working-copy: {invocation}"
        );
    }
    let read_only = ["log", "resolve", "file"];
    for invocation in &invocations {
        let verb = invocation.split_whitespace().next().unwrap_or_default();
        assert!(
            read_only.contains(&verb),
            "jj ran a command that is not a read-only query: {invocation}"
        );
    }

    drop(env);
    assert_eq!(
        fs::read(root.join(NODE)).unwrap(),
        conflicted_file,
        "read-only oracle changed the fixture"
    );
}

#[cfg(unix)]
#[test]
fn git_fixture_answers_four_questions_and_runs_the_table_cleanly() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(real_git) = find_tool("git") else {
        eprintln!("skipping git fixture: git is not on PATH");
        return;
    };
    let version = Command::new(&real_git).arg("--version").output().unwrap();
    assert!(version.status.success(), "git exists but does not run");

    let original_path = std::env::var_os("PATH").unwrap_or_default();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let config = root.join("gitconfig");
    fs::write(&config, "").unwrap();

    let git = |args: &[&str]| -> String {
        let mut command = Command::new(&real_git);
        command
            .current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &config)
            .env("HOME", &home)
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
            .args(args);
        output_ok(&mut command)
    };

    git(&["init", "-q"]);
    fs::create_dir_all(root.join(".deccy/nodes")).unwrap();
    let bytes = b"{\"title\":\"committed\"}\n";
    fs::write(root.join(NODE), bytes).unwrap();
    git(&["add", NODE]);
    git(&["commit", "-q", "-m", "base"]);
    let head_rev = git(&["rev-parse", "HEAD"]);

    let bin = root.join("shim-bin");
    let log = root.join("git-args.log");
    write_shim(&bin, "git", &real_git, &log);
    let path = path_with_first(&bin, &original_path);
    let mut env = EnvGuard::new();
    env.set("PATH", &path);
    env.set("GIT_CONFIG_NOSYSTEM", "1");
    env.set("GIT_CONFIG_GLOBAL", &config);
    env.set("HOME", &home);
    env.set("GIT_AUTHOR_NAME", "Fixture");
    env.set("GIT_AUTHOR_EMAIL", "fixture@example.test");
    env.set("GIT_COMMITTER_NAME", "Fixture");
    env.set("GIT_COMMITTER_EMAIL", "fixture@example.test");

    let oracle = open(root, &path)
        .expect("open git oracle")
        .expect("git repository detected");
    assert_eq!(oracle.backend(), Backend::Git);

    // 1. current revision and conflicts.
    let head = oracle.head().expect("head");
    assert_eq!(head.revision, head_rev);
    assert!(
        head.conflicts.is_empty(),
        "clean repo must have no conflicts: {:?}",
        head.conflicts
    );

    // 2. parents and base (the single commit has no parents; it is its own base).
    assert!(
        oracle.parents(&head.revision).expect("parents").is_empty(),
        "a root commit has no parents"
    );
    assert_eq!(
        oracle
            .merge_base(&head.revision, &head.revision)
            .expect("base"),
        head_rev
    );

    // 3. bytes of one node, and 4. the node files present in the tree.
    assert_eq!(oracle.file_at(&head.revision, NODE).expect("file"), bytes);
    one_node(
        &oracle.node_files(&head.revision).expect("node files"),
        bytes,
    );

    // One revision, no second parent: the same pure table finds nothing to report.
    assert!(
        merge_findings(
            &oracle,
            &head.revision,
            &head.revision,
            None,
            &head.revision
        )
        .expect("merge findings")
        .is_empty(),
        "a single committed revision with no changes is clean"
    );

    let logged = fs::read_to_string(&log).expect("git argument log");
    let invocations: Vec<&str> = logged
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert!(!invocations.is_empty(), "no git invocations were logged");
    let writes = [
        "init",
        "add",
        "commit",
        "config",
        "stage",
        "checkout",
        "reset",
        "restore",
        "stash",
        "rebase",
        "update-index",
        "apply",
        "rm",
        "mv",
        "clone",
        "fetch",
        "push",
        "tag",
        "branch",
    ];
    for invocation in &invocations {
        assert!(
            !invocation
                .split_whitespace()
                .any(|arg| writes.contains(&arg)),
            "read-only oracle ran a writing git command: {invocation}"
        );
    }
    let read_only = [
        "rev-parse",
        "ls-files",
        "rev-list",
        "merge-base",
        "show",
        "ls-tree",
    ];
    for invocation in &invocations {
        let verb = invocation.split_whitespace().next().unwrap_or_default();
        assert!(
            read_only.contains(&verb),
            "git ran a command that is not a plumbing read: {invocation}"
        );
    }

    // A node with unmerged index stages must be refused by path, before `git show` can hand back
    // marker-filled bytes that a JSON parser would otherwise blame.
    let blobs: Vec<String> = ["ancestor", "ours", "theirs"]
        .iter()
        .map(|name| {
            let stage_path = root.join(name);
            fs::write(&stage_path, format!("{{\"title\":\"{name}\"}}\n")).unwrap();
            git(&["hash-object", "-w", stage_path.to_str().unwrap()])
        })
        .collect();
    let index_info = format!(
        "100644 {} 1\t{}\n100644 {} 2\t{}\n100644 {} 3\t{}\n",
        blobs[0], NODE, blobs[1], NODE, blobs[2], NODE
    );
    let info_path = root.join("index-info");
    fs::write(&info_path, index_info).unwrap();
    let mut stage = Command::new(&real_git);
    stage
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &config)
        .env("HOME", &home)
        .arg("update-index")
        .arg("--index-info")
        .stdin(fs::File::open(&info_path).unwrap());
    output_ok(&mut stage);

    let before = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    let refusal = oracle
        .file_at(&head.revision, NODE)
        .expect_err("a conflicted node must refuse");
    assert_eq!(
        refusal.reason,
        format!("node {NODE} is conflicted; resolve it first")
    );
    let after_log = fs::read_to_string(&log).unwrap();
    let after: Vec<&str> = after_log
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(
        after.len(),
        before + 1,
        "only the conflict query may run: {after:?}"
    );
    assert!(after.last().unwrap().contains("ls-files -u"), "{after:?}");

    drop(env);
    assert_eq!(fs::read(root.join(NODE)).unwrap(), bytes);
}

#[cfg(unix)]
#[test]
fn git_fixture_merge_keeps_one_refinement_and_reports_discards() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(real_git) = find_tool("git") else {
        eprintln!("skipping git fixture: git is not on PATH");
        return;
    };
    let version = Command::new(&real_git).arg("--version").output().unwrap();
    assert!(version.status.success(), "git exists but does not run");

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let config = root.join("gitconfig");
    fs::write(&config, "").unwrap();

    let git = |args: &[&str]| -> String {
        let mut command = Command::new(&real_git);
        command
            .current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &config)
            .env("HOME", &home)
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
            .args(args);
        output_ok(&mut command)
    };

    git(&["init", "-q"]);
    fs::create_dir_all(root.join(".deccy/nodes")).unwrap();
    // Two refinements of one record, in different fields, written on one JSON line so git has
    // to settle an overlapping hunk; `-X ours` takes A's file verbatim, exactly as §8's merge
    // scenario describes.
    let base_bytes = b"{\"owner\":\"base\",\"reviewer\":\"base\"}\n";
    let left_bytes = b"{\"owner\":\"A\",\"reviewer\":\"base\"}\n";
    let right_bytes = b"{\"owner\":\"base\",\"reviewer\":\"B\"}\n";
    fs::write(root.join(NODE), base_bytes).unwrap();
    git(&["add", NODE]);
    git(&["commit", "-q", "-m", "base"]);
    let base_rev = git(&["rev-parse", "HEAD"]);

    git(&["checkout", "-q", "-b", "left"]);
    fs::write(root.join(NODE), left_bytes).unwrap();
    git(&["add", NODE]);
    git(&["commit", "-q", "-m", "refine owner"]);
    let left_rev = git(&["rev-parse", "HEAD"]);

    git(&["checkout", "-q", "-b", "right", &base_rev]);
    fs::write(root.join(NODE), right_bytes).unwrap();
    git(&["add", NODE]);
    git(&["commit", "-q", "-m", "refine reviewer"]);
    let right_rev = git(&["rev-parse", "HEAD"]);

    git(&["checkout", "-q", "left"]);
    git(&[
        "merge",
        "--no-edit",
        "-X",
        "ours",
        "-m",
        "merge keeping A",
        "right",
    ]);
    let merged_bytes = fs::read(root.join(NODE)).unwrap();
    assert_eq!(
        merged_bytes, left_bytes,
        "fixture must keep A's node file verbatim"
    );
    let head_rev = git(&["rev-parse", "HEAD"]);

    // Give the oracle a PATH with only the real git: no shim or ambient env can confuse the
    // read-only queries, and nothing here touches the repository this test file lives in.
    let bin = real_git.parent().expect("git path has a parent");
    let path = std::env::join_paths([bin]).unwrap();
    let oracle = open(root, &path)
        .expect("open git oracle")
        .expect("git repository detected");
    assert_eq!(oracle.backend(), Backend::Git);
    let head = oracle.head().expect("head");
    assert_eq!(head.revision, head_rev);
    assert!(
        head.conflicts.is_empty(),
        "the merge is clean to git: {:?}",
        head.conflicts
    );
    let mut parents = oracle.parents(&head_rev).expect("parents");
    parents.sort();
    let mut expected_parents = vec![left_rev.clone(), right_rev.clone()];
    expected_parents.sort();
    assert_eq!(parents, expected_parents);
    assert_eq!(
        oracle
            .merge_base(&left_rev, &right_rev)
            .expect("merge base"),
        base_rev
    );
    one_node(
        &oracle.node_files(&base_rev).expect("base tree"),
        base_bytes,
    );
    one_node(
        &oracle.node_files(&left_rev).expect("left tree"),
        left_bytes,
    );
    one_node(
        &oracle.node_files(&right_rev).expect("right tree"),
        right_bytes,
    );
    one_node(
        &oracle.node_files(&head_rev).expect("merge tree"),
        left_bytes,
    );

    let found = merge_findings(&oracle, &head_rev, &left_rev, Some(&right_rev), &base_rev)
        .expect("merge findings");
    assert_eq!(
        found,
        vec![finding(Severity::Error, "discards_p2", "discards p₂", NODE)],
        "A's file is byte-for-byte p₁; B's reviewer refinement is gone: {found:?}"
    );
    assert_eq!(
        fs::read(root.join(NODE)).unwrap(),
        merged_bytes,
        "the read-only oracle changed the fixture"
    );
}
