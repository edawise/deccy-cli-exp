//! Milestone 4: the graph is a pure function of the files under `.deccy/`.
//!
//! Every fixture is a fresh `TempDir` initialised with `store::init`; nodes are written with
//! `store::write_node`, and claim files are real files under that same root. No test reads the
//! process working directory, and no test touches the repository's own `.deccy/`.
//!
//! The public shape used below is the graph contract: `Graph::load(&Path)` returns every derived
//! report at once; `problems` is the validate-facing list, while `stale`, `drift`, `unpinned`,
//! `orphans` and `no_rationale` are status reports and never appear in `problems`.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use deccy::canonical::{blob_digest, encode, node_digest};
use deccy::graph::{Graph, Problem};
use deccy::record::{Kind, Pin, Record};
use deccy::store::{self, Node};
use tempfile::TempDir;

const DECISION: &str = "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp"; // k…
const CONNECTOR: &str = "zvynlyossromryrnolqmnryrsowlmpuz"; // z…
const OTHER_CONNECTOR: &str = "qonutznvlyssluxyzysswxltlztxlwro"; // q…
const NAMED: &str = "tyownrszynztqnquoyvrkskpuqqzloyy"; // t…
const ORPHAN_ID: &str = "pouvsykppxynykyovrslllkzyvvkzqmp"; // p…
const UNKNOWN: &str = "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk"; // absent, but a well-formed id

const AT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const CURRENT: &str = "current";

const CLAIM_FILE: &str = "src/store.rs";
const SHARED_CLAIM_FILE: &str = "src/shared.rs";
const CHECK_FILE: &str = "checks/layout.out";

trait OrPanic<T> {
    fn or_panic(self, context: &str) -> T;
}

impl<T, E: std::fmt::Display> OrPanic<T> for Result<T, E> {
    fn or_panic(self, context: &str) -> T {
        match self {
            Ok(value) => value,
            Err(error) => panic!("{context}: {error}"),
        }
    }
}

trait OptionOrPanic<T> {
    fn or_panic(self, context: &str) -> T;
}

impl<T> OptionOrPanic<T> for Option<T> {
    fn or_panic(self, context: &str) -> T {
        match self {
            Some(value) => value,
            None => panic!("{context}: missing value"),
        }
    }
}

fn fixture() -> TempDir {
    let temp = TempDir::new().or_panic("make a TempDir");
    store::init(temp.path()).or_panic("store::init");
    temp
}

fn deccy_dir(root: &Path) -> std::path::PathBuf {
    root.join(store::DIR)
}

fn pointer(id: &str) -> String {
    format!("rationale/{id}.md")
}

fn claims(path: &str, hash: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    out.insert(path.to_string(), hash.to_string());
    out
}

fn decision(id: &str, owned: BTreeMap<String, String>, rationale: Option<&[u8]>) -> Node {
    let prose = rationale.map(<[u8]>::to_vec);
    let record = Record::new(
        owned,
        id.to_string(),
        Kind::Decision,
        "text",
        rationale.map(|_| pointer(id)),
        format!("Decision {id}"),
        vec![],
        vec![],
    )
    .or_panic("build a decision record");
    Node {
        record,
        rationale: prose,
    }
}

fn connector(
    id: &str,
    head: Vec<Pin>,
    tail: Vec<Pin>,
    owned: BTreeMap<String, String>,
    rationale: Option<&[u8]>,
) -> Node {
    let prose = rationale.map(<[u8]>::to_vec);
    let record = Record::new(
        owned,
        id.to_string(),
        Kind::Connector,
        "ears",
        rationale.map(|_| pointer(id)),
        format!("Check {id}"),
        head,
        tail,
    )
    .or_panic("build a connector record");
    Node {
        record,
        rationale: prose,
    }
}

fn write(root: &Path, node: &Node) {
    store::write_node(root, node).or_panic("store::write_node");
}

/// Write a real artifact under the store root and return its recorded claim hash.
fn snapshot(root: &Path, relative: &str, bytes: &[u8]) -> String {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).or_panic("create claim parent directory");
    }
    fs::write(&path, bytes).or_panic("write claim file");
    store::snapshot_claim(&path).or_panic("snapshot claim file")
}

/// Independent node digest: canonical(record) framed by its length, then the rationale bytes.
fn node_digest_of(node: &Node) -> String {
    let canonical =
        encode(&node.record.to_value().or_panic("record.to_value")).or_panic("canonical encode");
    node_digest(&canonical, node.rationale.as_deref().unwrap_or(&[]))
}

fn load(root: &Path) -> Graph {
    Graph::load(root).or_panic("Graph::load")
}

fn abbreviate(hash: &str) -> &str {
    &hash[..8]
}

fn problems_with<'a>(graph: &'a Graph, code: &str) -> Vec<&'a Problem> {
    graph.problems.iter().filter(|p| p.code == code).collect()
}

fn codes(graph: &Graph) -> Vec<&str> {
    graph.problems.iter().map(|p| p.code.as_str()).collect()
}

fn assert_no_problems(graph: &Graph) {
    assert!(
        graph.problems.is_empty(),
        "unexpected problems: {:?}",
        codes(graph)
    );
}

fn assert_no_cycle(graph: &Graph) {
    assert!(graph.cycles.is_empty(), "unexpected cycles");
}

#[test]
fn a_clean_graph_has_no_problems_and_exposes_the_computed_digest_and_owner() {
    let temp = fixture();
    let root = temp.path();

    let hash = snapshot(root, CLAIM_FILE, b"store version one\n");
    let node = decision(DECISION, claims(CLAIM_FILE, &hash), Some(b"why\n"));
    let expected_digest = node_digest_of(&node);
    write(root, &node);

    let graph = load(root);
    assert_eq!(graph.nodes.len(), 1);
    let loaded = graph
        .nodes
        .get(DECISION)
        .or_panic("decision is in the graph");
    assert_eq!(loaded.id, DECISION);
    assert_eq!(loaded.digest, expected_digest);
    assert_eq!(
        loaded.rationale.as_deref(),
        Some(pointer(DECISION).as_str())
    );
    assert_eq!(
        loaded.claims.get(CLAIM_FILE).map(String::as_str),
        Some(hash.as_str())
    );
    assert_eq!(
        graph.claim_owners.get(CLAIM_FILE).map(Vec::as_slice),
        Some([DECISION.to_string()].as_slice())
    );

    assert!(graph.stale.is_empty());
    assert!(graph.unpinned.is_empty());
    assert!(graph.dangling.is_empty());
    assert!(graph.drift.is_empty());
    assert_no_cycle(&graph);
    assert!(graph.broken.is_empty());
    assert!(graph.missing_claims.is_empty());
    assert!(graph.missing_rationales.is_empty());
    // Owning a file is not a connection: a decision no connector end names is disconnected, and
    // that is a status report rather than a problem.
    assert_eq!(graph.orphans, vec![DECISION.to_string()]);
    assert!(graph.no_rationale.is_empty());
    assert_no_problems(&graph);
}

#[test]
fn a_fresh_pin_goes_stale_when_the_target_is_edited_and_names_both_digests() {
    let temp = fixture();
    let root = temp.path();

    let target = decision(DECISION, BTreeMap::new(), Some(b"original prose\n"));
    write(root, &target);
    let before = node_digest_of(&target);

    let companion = decision(NAMED, BTreeMap::new(), Some(b"companion prose\n"));
    write(root, &companion);
    let companion_digest = node_digest_of(&companion);

    let check = connector(
        CONNECTOR,
        vec![Pin::new(DECISION, &before)],
        vec![Pin::new(NAMED, &companion_digest)],
        BTreeMap::new(),
        Some(b"check prose\n"),
    );
    write(root, &check);

    let graph = load(root);
    assert!(
        graph.stale.is_empty(),
        "a pin at the current digest is fresh"
    );
    assert_no_problems(&graph);
    assert_eq!(
        graph.nodes.get(DECISION).map(|n| n.digest.as_str()),
        Some(before.as_str())
    );

    // Editing the title changes the canonical record, hence the digest the pin must match.
    let mut edited = target;
    edited.record.title = format!("{} (edited)", edited.record.title);
    write(root, &edited);
    let after = node_digest_of(&edited);
    assert_ne!(after, before);

    let graph = load(root);
    assert_eq!(
        graph.nodes.get(DECISION).map(|n| n.digest.as_str()),
        Some(after.as_str())
    );
    assert_eq!(
        graph.stale.len(),
        1,
        "a connector is stale when any pin is stale"
    );
    let stale = &graph.stale[0];
    assert_eq!(stale.connector, CONNECTOR);
    assert_eq!(stale.pins.len(), 1);
    let pin = &stale.pins[0];
    assert_eq!(pin.id, DECISION);
    assert_eq!(pin.end, "head");
    assert_eq!(pin.expects, before);
    assert_eq!(pin.has, after);

    let lines = stale.lines();
    assert_eq!(
        lines.first().map(String::as_str),
        Some(format!("connector {CONNECTOR}").as_str())
    );
    assert!(
        lines.iter().any(|line| line.contains(DECISION)
            && line.contains(&format!(
                "expects {} has {}",
                abbreviate(&before),
                abbreviate(&after)
            ))),
        "stale detail must name both 8-character digests: {lines:?}"
    );

    // Re-pinning is `link --repin`'s job; this milestone only asserts the verdict.
    assert_no_problems(&graph);
    assert!(graph.problems.iter().all(|p| p.code != "stale"));
}

#[test]
fn an_unpinned_current_pin_is_reported_as_unpinned_not_as_stale() {
    let temp = fixture();
    let root = temp.path();

    let target = decision(DECISION, BTreeMap::new(), Some(b"prose\n"));
    write(root, &target);
    let target_digest = node_digest_of(&target);

    let mut check = connector(
        CONNECTOR,
        vec![Pin::new(DECISION, &target_digest)],
        vec![Pin::new(DECISION, &target_digest)],
        BTreeMap::new(),
        Some(b"check prose\n"),
    );
    write(root, &check);

    // `deccy` never writes "current": only a hand-edited record has one. Replace the published
    // record with that human spelling; readers accept it so the graph can report it.
    check.record.head[0].at = CURRENT.to_string();
    fs::write(
        store::node_path(root, CONNECTOR),
        check.record.pretty().or_panic("pretty"),
    )
    .or_panic("write hand-pinned record");

    let graph = load(root);
    assert_eq!(graph.unpinned.len(), 1);
    let unpinned = &graph.unpinned[0];
    assert_eq!(unpinned.connector, CONNECTOR);
    assert_eq!(unpinned.id, DECISION);
    assert_eq!(unpinned.end, "head");
    let line = unpinned.line();
    assert!(line.contains("unpinned"), "{line}");
    assert!(line.contains(DECISION), "{line}");
    assert!(line.contains("head"), "{line}");

    assert!(graph.stale.is_empty(), "\"current\" is unpinned, not stale");
    assert!(graph.dangling.is_empty());

    // PLAN §4: only a human writes "current", so validate reports it as well as status counting it.
    let found = problems_with(&graph, "unpinned");
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].message,
        format!("connector {CONNECTOR} has an unpinned head end")
    );
    assert_eq!(found[0].evidence.len(), 2);
    assert!(
        found[0].evidence[0].contains(DECISION),
        "evidence must name the pinned id: {:?}",
        found[0].evidence
    );
    assert!(
        found[0].evidence[1].contains("deccy never writes")
            && found[0].evidence[1].contains("current"),
        "evidence must say deccy never writes current: {:?}",
        found[0].evidence
    );
    assert_eq!(codes(&graph), vec!["unpinned"]);
}

#[test]
fn a_dangling_end_names_the_unknown_id_and_the_end_it_is_on() {
    let temp = fixture();
    let root = temp.path();

    let target = decision(DECISION, BTreeMap::new(), Some(b"prose\n"));
    write(root, &target);
    let target_digest = node_digest_of(&target);

    let check = connector(
        CONNECTOR,
        vec![Pin::new(UNKNOWN, AT)],
        vec![Pin::new(DECISION, &target_digest)],
        BTreeMap::new(),
        Some(b"check prose\n"),
    );
    write(root, &check);

    let graph = load(root);
    assert!(!graph.nodes.contains_key(UNKNOWN));
    assert_eq!(graph.dangling.len(), 1);
    let dangling = &graph.dangling[0];
    assert_eq!(dangling.connector, CONNECTOR);
    assert_eq!(dangling.id, UNKNOWN);
    assert_eq!(dangling.end, "head");
    assert!(dangling.line().contains(UNKNOWN), "{}", dangling.line());

    let found = problems_with(&graph, "dangling");
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].message,
        format!("connector {CONNECTOR} pins unknown id {UNKNOWN}")
    );
    assert_eq!(found[0].evidence, vec!["head".to_string()]);
    assert_eq!(codes(&graph), vec!["dangling"]);
}

#[test]
fn a_cycle_over_tail_ends_is_reported_in_a_stable_canonical_order() {
    let temp = fixture();
    let root = temp.path();

    let target = decision(NAMED, BTreeMap::new(), Some(b"prose\n"));
    write(root, &target);
    let target_digest = node_digest_of(&target);

    let first = connector(
        CONNECTOR,
        vec![Pin::new(NAMED, &target_digest)],
        vec![Pin::new(OTHER_CONNECTOR, AT)],
        BTreeMap::new(),
        Some(b"one\n"),
    );
    let second = connector(
        OTHER_CONNECTOR,
        vec![Pin::new(NAMED, &target_digest)],
        vec![Pin::new(CONNECTOR, AT)],
        BTreeMap::new(),
        Some(b"two\n"),
    );
    write(root, &first);
    write(root, &second);

    let graph = load(root);
    assert_eq!(graph.cycles.len(), 1);
    assert_eq!(
        graph.cycles[0].ids,
        vec![OTHER_CONNECTOR.to_string(), CONNECTOR.to_string()]
    );
    let expected = format!("{OTHER_CONNECTOR} -> {CONNECTOR} -> {OTHER_CONNECTOR}");
    let found = problems_with(&graph, "cycle");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].message, expected);
    assert!(found[0].evidence.is_empty());
    assert_eq!(graph.cycles[0].line(), format!("cycle {expected}"));
    assert_eq!(
        codes(&graph),
        vec!["cycle"],
        "stale pins are not validate problems"
    );
}

#[test]
fn a_cycle_over_head_ends_is_reported() {
    let temp = fixture();
    let root = temp.path();

    let target = decision(NAMED, BTreeMap::new(), Some(b"prose\n"));
    write(root, &target);
    let target_digest = node_digest_of(&target);

    let first = connector(
        CONNECTOR,
        vec![Pin::new(OTHER_CONNECTOR, AT)],
        vec![Pin::new(NAMED, &target_digest)],
        BTreeMap::new(),
        Some(b"one\n"),
    );
    let second = connector(
        OTHER_CONNECTOR,
        vec![Pin::new(CONNECTOR, AT)],
        vec![Pin::new(NAMED, &target_digest)],
        BTreeMap::new(),
        Some(b"two\n"),
    );
    write(root, &first);
    write(root, &second);

    let graph = load(root);
    let expected = format!("{OTHER_CONNECTOR} -> {CONNECTOR} -> {OTHER_CONNECTOR}");
    assert_eq!(
        graph.cycles[0].ids,
        vec![OTHER_CONNECTOR.to_string(), CONNECTOR.to_string()]
    );
    let found = problems_with(&graph, "cycle");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].message, expected);
    assert_eq!(codes(&graph), vec!["cycle"]);
}

#[test]
fn a_cycle_that_runs_through_both_ends_is_reported() {
    let temp = fixture();
    let root = temp.path();

    let target = decision(NAMED, BTreeMap::new(), Some(b"prose\n"));
    write(root, &target);
    let target_digest = node_digest_of(&target);

    // CONNECTOR --head--> OTHER_CONNECTOR --tail--> CONNECTOR.
    let first = connector(
        CONNECTOR,
        vec![Pin::new(OTHER_CONNECTOR, AT)],
        vec![Pin::new(NAMED, &target_digest)],
        BTreeMap::new(),
        Some(b"one\n"),
    );
    let second = connector(
        OTHER_CONNECTOR,
        vec![Pin::new(NAMED, &target_digest)],
        vec![Pin::new(CONNECTOR, AT)],
        BTreeMap::new(),
        Some(b"two\n"),
    );
    write(root, &first);
    write(root, &second);

    let graph = load(root);
    assert_eq!(graph.cycles.len(), 1);
    let expected = format!("{OTHER_CONNECTOR} -> {CONNECTOR} -> {OTHER_CONNECTOR}");
    assert_eq!(problems_with(&graph, "cycle")[0].message, expected);
    assert_eq!(graph.cycles[0].line(), format!("cycle {expected}"));
}

#[test]
fn a_self_pin_is_a_cycle_of_one_node() {
    let temp = fixture();
    let root = temp.path();

    let target = decision(NAMED, BTreeMap::new(), Some(b"prose\n"));
    write(root, &target);
    let target_digest = node_digest_of(&target);

    let check = connector(
        CONNECTOR,
        vec![Pin::new(CONNECTOR, AT)],
        vec![Pin::new(NAMED, &target_digest)],
        BTreeMap::new(),
        Some(b"self\n"),
    );
    write(root, &check);

    let graph = load(root);
    assert_eq!(graph.dangling.len(), 0, "the self is a real node");
    assert_eq!(graph.cycles.len(), 1);
    assert_eq!(graph.cycles[0].ids, vec![CONNECTOR.to_string()]);
    let found = problems_with(&graph, "cycle");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].message, format!("{CONNECTOR} -> {CONNECTOR}"));
    assert_eq!(codes(&graph), vec!["cycle"]);
}

#[test]
fn a_claim_collision_names_the_path_and_both_owners_in_stable_order() {
    let temp = fixture();
    let root = temp.path();

    let hash = snapshot(root, SHARED_CLAIM_FILE, b"one file, two owners\n");
    let first = decision(DECISION, claims(SHARED_CLAIM_FILE, &hash), Some(b"first\n"));
    let second = decision(
        ORPHAN_ID,
        claims(SHARED_CLAIM_FILE, &hash),
        Some(b"second\n"),
    );
    write(root, &first);
    write(root, &second);

    let graph = load(root);
    assert_eq!(
        graph.claim_owners.get(SHARED_CLAIM_FILE).map(Vec::as_slice),
        Some([DECISION.to_string(), ORPHAN_ID.to_string()].as_slice())
    );

    let found = problems_with(&graph, "collision");
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].message,
        format!("path {SHARED_CLAIM_FILE} is claimed by 2 nodes")
    );
    assert_eq!(
        found[0].evidence,
        vec![DECISION.to_string(), ORPHAN_ID.to_string()]
    );
    let rendered = found[0].render();
    assert_eq!(
        rendered,
        format!(
            "collision: path {SHARED_CLAIM_FILE} is claimed by 2 nodes\n  {DECISION}\n  {ORPHAN_ID}"
        )
    );
    assert_eq!(codes(&graph), vec!["collision"]);
    assert!(
        graph.drift.is_empty(),
        "the file still matches both recorded hashes"
    );
}

#[test]
fn drift_names_the_path_and_both_hashes_but_is_not_a_validate_problem() {
    let temp = fixture();
    let root = temp.path();

    let expected = snapshot(root, CLAIM_FILE, b"original artifact\n");
    let node = decision(DECISION, claims(CLAIM_FILE, &expected), Some(b"prose\n"));
    write(root, &node);
    assert!(load(root).drift.is_empty());

    fs::write(root.join(CLAIM_FILE), b"edited artifact\n").or_panic("edit the artifact");
    let has = blob_digest(b"edited artifact\n");
    assert_ne!(has, expected);

    let graph = load(root);
    assert_eq!(graph.drift.len(), 1);
    let drift = &graph.drift[0];
    assert_eq!(drift.id, DECISION);
    assert_eq!(drift.path, CLAIM_FILE);
    assert_eq!(drift.expected, expected);
    assert_eq!(drift.has, has);
    assert_eq!(
        drift.line(),
        format!(
            "drift {CLAIM_FILE} expected {} has {}",
            abbreviate(&expected),
            abbreviate(&has)
        )
    );
    assert!(drift.line().contains(&format!(
        "expected {} has {}",
        abbreviate(&expected),
        abbreviate(&has)
    )));

    assert_no_problems(&graph);
    assert_eq!(
        graph.claim_owners.get(CLAIM_FILE).map(Vec::as_slice),
        Some([DECISION.to_string()].as_slice())
    );
}

#[test]
fn a_missing_claim_file_is_a_problem_and_a_status_category() {
    let temp = fixture();
    let root = temp.path();

    let path = "src/gone.rs";
    let hash = snapshot(root, path, b"was here\n");
    let node = decision(DECISION, claims(path, &hash), Some(b"prose\n"));
    write(root, &node);
    fs::remove_file(root.join(path)).or_panic("remove the claimed file");

    let graph = load(root);
    assert_eq!(graph.missing_claims.len(), 1);
    let missing = &graph.missing_claims[0];
    assert_eq!(missing.id, DECISION);
    assert_eq!(missing.path, path);
    assert_eq!(missing.line(), format!("claim {DECISION} missing {path}"));

    let found = problems_with(&graph, "missing_claim");
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].message,
        format!("node {DECISION} is missing claim {path}")
    );
    assert!(found[0].evidence.iter().any(|line| line.contains(path)));
    assert_eq!(codes(&graph), vec!["missing_claim"]);
    assert!(
        graph.drift.is_empty(),
        "an absent file is missing, not drift"
    );
}

#[test]
fn a_missing_rationale_file_is_a_problem_and_a_status_category() {
    let temp = fixture();
    let root = temp.path();

    let node = decision(DECISION, BTreeMap::new(), Some(b"prose that went away\n"));
    write(root, &node);
    let rationale_path = deccy_dir(root).join(pointer(DECISION));
    assert!(rationale_path.is_file());
    fs::remove_file(&rationale_path).or_panic("remove the rationale file");
    assert!(!rationale_path.exists());

    let graph = load(root);
    assert_eq!(graph.missing_rationales.len(), 1);
    let missing = &graph.missing_rationales[0];
    assert_eq!(missing.id, DECISION);
    assert_eq!(missing.path, pointer(DECISION));
    assert_eq!(
        missing.line(),
        format!("rationale {DECISION} missing {}", pointer(DECISION))
    );

    let found = problems_with(&graph, "missing_rationale");
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].message,
        format!("node {DECISION} is missing rationale {}", pointer(DECISION))
    );
    assert!(found[0]
        .evidence
        .iter()
        .any(|line| line.contains(&pointer(DECISION))));
    assert!(graph.no_rationale.is_empty(), "the pointer is not null");
    assert_eq!(codes(&graph), vec!["missing_rationale"]);
}

#[test]
fn a_rationale_less_node_is_counted_but_is_not_malformed() {
    let temp = fixture();
    let root = temp.path();

    let hash = snapshot(root, CLAIM_FILE, b"owned\n");
    let node = decision(DECISION, claims(CLAIM_FILE, &hash), None);
    assert!(node.rationale.is_none());
    write(root, &node);

    let graph = load(root);
    assert_eq!(graph.no_rationale, vec![DECISION.to_string()]);
    assert!(graph.missing_rationales.is_empty());
    assert_eq!(
        graph.orphans,
        vec![DECISION.to_string()],
        "it owns a file, but a claim is not a connector end"
    );
    assert_no_problems(&graph);
}

#[test]
fn an_orphan_is_distinct_from_a_node_that_owns_a_file_or_is_named_by_an_end() {
    let temp = fixture();
    let root = temp.path();

    let orphan = decision(ORPHAN_ID, BTreeMap::new(), Some(b"orphan prose\n"));
    let named = decision(NAMED, BTreeMap::new(), Some(b"named prose\n"));
    let owner_hash = snapshot(root, CLAIM_FILE, b"owned\n");
    let owner = decision(
        DECISION,
        claims(CLAIM_FILE, &owner_hash),
        Some(b"owner prose\n"),
    );
    write(root, &orphan);
    write(root, &named);
    write(root, &owner);

    let named_digest = node_digest_of(&named);
    let owner_digest = node_digest_of(&owner);
    let check_hash = snapshot(root, CHECK_FILE, b"check output\n");
    let check = connector(
        CONNECTOR,
        vec![Pin::new(NAMED, &named_digest)],
        vec![Pin::new(DECISION, &owner_digest)],
        claims(CHECK_FILE, &check_hash),
        Some(b"check prose\n"),
    );
    write(root, &check);

    let graph = load(root);
    assert_eq!(graph.orphans, vec![ORPHAN_ID.to_string()]);
    assert!(
        !graph.orphans.contains(&DECISION.to_string()),
        "an owner is not an orphan"
    );
    assert!(
        !graph.orphans.contains(&NAMED.to_string()),
        "a named node is not an orphan"
    );
    assert!(
        !graph.orphans.contains(&CONNECTOR.to_string()),
        "the connector owns a check file"
    );
    assert_no_problems(&graph);
    assert!(graph.no_rationale.is_empty());
}

#[test]
fn an_unparseable_record_is_broken_without_hiding_other_findings() {
    let temp = fixture();
    let root = temp.path();

    let path = "src/gone.rs";
    let hash = snapshot(root, path, b"was here\n");
    let good = decision(DECISION, claims(path, &hash), Some(b"good prose\n"));
    write(root, &good);
    fs::remove_file(root.join(path)).or_panic("remove the claimed file");

    fs::write(store::node_path(root, CONNECTOR), b"{not json\n").or_panic("write a broken record");

    let graph = load(root);
    assert_eq!(graph.broken.len(), 1);
    assert_eq!(graph.broken[0].name, CONNECTOR);
    assert!(!graph.broken[0].reason.is_empty());
    assert_eq!(
        graph.nodes.len(),
        1,
        "a broken record is counted, not silently loaded"
    );

    let broken = problems_with(&graph, "broken");
    assert_eq!(broken.len(), 1);
    assert_eq!(broken[0].message, format!("node {CONNECTOR} is broken"));
    assert!(!broken[0].evidence.is_empty());
    assert!(broken[0].render().starts_with("broken: "));

    assert_eq!(
        graph.missing_claims.len(),
        1,
        "the good node's problem is still reported"
    );
    assert_eq!(codes(&graph), vec!["broken", "missing_claim"]);
}

#[test]
fn a_stray_non_id_file_in_nodes_is_broken_and_does_not_abort_the_load() {
    let temp = fixture();
    let root = temp.path();

    let target = decision(DECISION, BTreeMap::new(), Some(b"prose\n"));
    write(root, &target);
    let target_digest = node_digest_of(&target);

    let check = connector(
        CONNECTOR,
        vec![Pin::new(UNKNOWN, AT)],
        vec![Pin::new(DECISION, &target_digest)],
        BTreeMap::new(),
        Some(b"check prose\n"),
    );
    write(root, &check);

    fs::write(
        deccy_dir(root).join(store::NODES).join("notes.txt"),
        b"not a record",
    )
    .or_panic("write a stray file in nodes/");

    let graph = load(root);
    assert_eq!(graph.nodes.len(), 2, "only the two real ids load");
    assert_eq!(graph.broken.len(), 1);
    assert_eq!(graph.broken[0].name, "notes.txt");
    let broken = problems_with(&graph, "broken");
    assert_eq!(broken.len(), 1);
    assert_eq!(broken[0].message, "node notes.txt is broken");

    assert_eq!(
        graph.dangling.len(),
        1,
        "other findings survive a stray file"
    );
    assert_eq!(problems_with(&graph, "dangling").len(), 1);
    assert_eq!(codes(&graph), vec!["broken", "dangling"]);
}

#[test]
fn status_reports_and_problems_stay_in_their_own_categories() {
    let temp = fixture();
    let root = temp.path();

    // One status-only finding (drift) next to one structural finding (a collision).
    let shared = snapshot(root, SHARED_CLAIM_FILE, b"shared\n");
    let first = decision(DECISION, claims(SHARED_CLAIM_FILE, &shared), Some(b"one\n"));
    let second = decision(
        ORPHAN_ID,
        claims(SHARED_CLAIM_FILE, &shared),
        Some(b"two\n"),
    );
    write(root, &first);
    write(root, &second);
    fs::write(root.join(SHARED_CLAIM_FILE), b"edited\n").or_panic("drift the shared file");

    let graph = load(root);
    assert_eq!(graph.drift.len(), 1);
    assert_eq!(graph.stale.len(), 0);
    assert_eq!(graph.unpinned.len(), 0);
    assert_eq!(
        graph.orphans.len(),
        2,
        "neither decision is named by a connector end"
    );
    assert_eq!(graph.no_rationale.len(), 0);
    assert_eq!(codes(&graph), vec!["collision"]);
    // `unpinned` is the exception: it is counted in status AND is a validate problem.
    for report in ["stale", "drift", "orphan", "no_rationale"] {
        assert!(
            graph.problems.iter().all(|p| p.code != report),
            "{report} must be a status report, not a validate problem"
        );
    }
}

// ---- review additions: properties not pinned by the milestone's own gate ----

#[test]
fn a_digest_matches_an_outside_golden_and_ignores_the_pretty_layout() {
    // Computed by a throwaway program that uses only the `blake3` crate and does the
    // `u64le(len(canonical))` framing itself over the exact bytes below plus `independent prose\n`.
    const GOLDEN: &str = "8a379d1fe1286f93c2e49244fc5dc29ad449f43eb5e6879149ecdfbb69cfc8ec";
    const CANONICAL: &str = concat!(
        "{\"claims\":{},\"id\":\"ktvsvszpzoxlzrsoqpvsuztsstmyvqvp\",",
        "\"kind\":\"decision\",\"rationale\":\"rationale/ktvsvszpzoxlzrsoqpvsuztsstmyvqvp.txt\",",
        "\"title\":\"Independent digest\",\"type\":\"text\"}"
    );
    const REFORMATTED: &str = concat!(
        "{\n",
        "  \"type\": \"text\",\n",
        "  \"title\": \"Independent digest\",\n",
        "  \"rationale\": \"rationale/ktvsvszpzoxlzrsoqpvsuztsstmyvqvp.txt\",\n",
        "  \"kind\": \"decision\",\n",
        "  \"id\": \"ktvsvszpzoxlzrsoqpvsuztsstmyvqvp\",\n",
        "  \"claims\": {}\n",
        "}\n"
    );

    let temp = fixture();
    let root = temp.path();
    fs::write(
        deccy_dir(root).join("rationale/ktvsvszpzoxlzrsoqpvsuztsstmyvqvp.txt"),
        b"independent prose\n",
    )
    .or_panic("write independent rationale");
    fs::write(store::node_path(root, DECISION), CANONICAL)
        .or_panic("write compact canonical record");

    let digest = load(root)
        .nodes
        .get(DECISION)
        .or_panic("node")
        .digest
        .clone();
    assert_eq!(
        digest, GOLDEN,
        "graph digest must equal the outside BLAKE3 golden"
    );

    // A connector pinned at the golden stays fresh when the target's JSON is re-laid-out.
    let watcher = connector(
        CONNECTOR,
        vec![Pin::new(DECISION, GOLDEN)],
        vec![Pin::new(DECISION, GOLDEN)],
        BTreeMap::new(),
        None,
    );
    write(root, &watcher);
    assert!(load(root).stale.is_empty());

    fs::write(store::node_path(root, DECISION), REFORMATTED)
        .or_panic("write the same record in a different layout");
    let graph = load(root);
    assert_eq!(graph.nodes[DECISION].digest, GOLDEN);
    assert!(
        graph.stale.is_empty(),
        "whitespace churn cannot un-pin a graph"
    );
    assert_no_problems(&graph);
}

#[test]
fn three_owners_of_one_path_are_named_in_order_even_when_the_file_drifts() {
    let temp = fixture();
    let root = temp.path();
    let original = snapshot(root, SHARED_CLAIM_FILE, b"one file, three owners\n");
    for id in [DECISION, ORPHAN_ID, NAMED] {
        write(
            root,
            &decision(id, claims(SHARED_CLAIM_FILE, &original), Some(b"prose\n")),
        );
    }
    fs::write(root.join(SHARED_CLAIM_FILE), b"edited\n").or_panic("drift the shared file");
    let has = blob_digest(b"edited\n");

    let graph = load(root);
    assert_eq!(
        graph.claim_owners[SHARED_CLAIM_FILE],
        vec![
            DECISION.to_string(),
            ORPHAN_ID.to_string(),
            NAMED.to_string()
        ]
    );
    let collision = problems_with(&graph, "collision");
    assert_eq!(collision.len(), 1);
    assert_eq!(
        collision[0].message,
        format!("path {SHARED_CLAIM_FILE} is claimed by 3 nodes")
    );
    assert_eq!(
        collision[0].evidence,
        vec![
            DECISION.to_string(),
            ORPHAN_ID.to_string(),
            NAMED.to_string()
        ]
    );
    let drift = &graph.drift;
    assert_eq!(
        drift.len(),
        1,
        "one drift per path, with the first owner named"
    );
    assert_eq!(drift[0].id, DECISION);
    assert_eq!(drift[0].expected, original);
    assert_eq!(drift[0].has, has);
    assert_eq!(
        codes(&graph),
        vec!["collision"],
        "drift is not a validate problem"
    );
}

#[test]
fn a_diamond_of_pins_is_not_a_cycle_and_two_loads_agree() {
    let temp = fixture();
    let root = temp.path();
    let leaf = decision(NAMED, BTreeMap::new(), Some(b"leaf\n"));
    let leaf_digest = node_digest_of(&leaf);
    write(root, &leaf);

    // B and C both point at D; A points at both B and C. No edge returns to an ancestor.
    let b = connector(
        CONNECTOR,
        vec![Pin::new(NAMED, &leaf_digest)],
        vec![Pin::new(NAMED, &leaf_digest)],
        BTreeMap::new(),
        None,
    );
    let c = connector(
        OTHER_CONNECTOR,
        vec![Pin::new(NAMED, &leaf_digest)],
        vec![Pin::new(NAMED, &leaf_digest)],
        BTreeMap::new(),
        None,
    );
    let b_digest = node_digest_of(&b);
    let c_digest = node_digest_of(&c);
    write(root, &b);
    write(root, &c);
    let a = connector(
        DECISION,
        vec![
            Pin::new(OTHER_CONNECTOR, &c_digest),
            Pin::new(CONNECTOR, &b_digest),
        ],
        vec![Pin::new(NAMED, &leaf_digest)],
        BTreeMap::new(),
        None,
    );
    write(root, &a);

    let first = load(root);
    let second = load(root);
    assert_eq!(first, second, "two loads must agree");
    assert_no_cycle(&first);
    assert!(first.stale.is_empty());
    assert_no_problems(&first);
}

#[test]
fn editing_a_target_connectors_rationale_makes_a_pin_stale_with_both_digests() {
    let temp = fixture();
    let root = temp.path();
    let leaf = decision(NAMED, BTreeMap::new(), Some(b"leaf\n"));
    let leaf_digest = node_digest_of(&leaf);
    write(root, &leaf);

    let target = connector(
        CONNECTOR,
        vec![Pin::new(NAMED, &leaf_digest)],
        vec![Pin::new(NAMED, &leaf_digest)],
        BTreeMap::new(),
        Some(b"original connector prose\n"),
    );
    let before = node_digest_of(&target);
    write(root, &target);

    let watcher = connector(
        DECISION,
        vec![Pin::new(CONNECTOR, &before)],
        vec![Pin::new(NAMED, &leaf_digest)],
        BTreeMap::new(),
        Some(b"watching\n"),
    );
    write(root, &watcher);
    assert!(load(root).stale.is_empty());

    fs::write(
        deccy_dir(root).join(pointer(CONNECTOR)),
        b"edited connector prose\n",
    )
    .or_panic("edit the target connector's rationale");
    let after = load(root).nodes[CONNECTOR].digest.clone();
    assert_ne!(after, before);

    let graph = load(root);
    assert_eq!(graph.stale.len(), 1);
    let stale = &graph.stale[0];
    assert_eq!(stale.connector, DECISION);
    assert_eq!(stale.pins.len(), 1);
    assert_eq!(stale.pins[0].id, CONNECTOR);
    assert_eq!(stale.pins[0].end, "head");
    assert_eq!(stale.pins[0].expects, before);
    assert_eq!(stale.pins[0].has, after);
    assert!(stale.lines().iter().any(|line| line.contains(&format!(
        "expects {} has {}",
        abbreviate(&before),
        abbreviate(&after)
    ))));
    assert_no_problems(&graph);
}

#[test]
fn a_record_id_that_disagrees_with_its_file_is_broken_and_its_pins_are_not_dangling() {
    let temp = fixture();
    let root = temp.path();
    let mismatched = decision(NAMED, BTreeMap::new(), None);
    fs::write(
        store::node_path(root, DECISION),
        mismatched.record.pretty().or_panic("pretty"),
    )
    .or_panic("write a record under the wrong file name");
    let watcher = connector(
        CONNECTOR,
        vec![Pin::new(DECISION, AT)],
        vec![Pin::new(DECISION, AT)],
        BTreeMap::new(),
        None,
    );
    write(root, &watcher);

    let graph = load(root);
    assert_eq!(graph.nodes.len(), 1);
    assert_eq!(graph.broken.len(), 1);
    assert_eq!(graph.broken[0].name, DECISION);
    assert!(graph.broken[0].reason.contains(NAMED));
    assert!(
        graph.dangling.is_empty(),
        "the file name still supplies the id"
    );
    assert!(graph.stale.is_empty(), "a broken target cannot be compared");
    assert_eq!(codes(&graph), vec!["broken"]);
}

#[test]
fn an_empty_claim_file_has_a_real_hash_and_is_not_missing() {
    let temp = fixture();
    let root = temp.path();
    let empty = snapshot(root, "empty.bin", b"");
    assert_eq!(empty, blob_digest(b""));
    let node = decision(DECISION, claims("empty.bin", &empty), Some(b"prose\n"));
    write(root, &node);

    let graph = load(root);
    assert_eq!(graph.nodes[DECISION].claims["empty.bin"], empty);
    assert!(graph.drift.is_empty());
    assert!(graph.missing_claims.is_empty());
    assert_no_problems(&graph);
}

#[test]
fn a_current_pin_to_an_unknown_id_is_both_unpinned_and_dangling() {
    let temp = fixture();
    let root = temp.path();
    let target = decision(NAMED, BTreeMap::new(), Some(b"prose\n"));
    let digest = node_digest_of(&target);
    write(root, &target);

    let mut check = connector(
        CONNECTOR,
        vec![Pin::new(UNKNOWN, AT)],
        vec![Pin::new(NAMED, &digest)],
        BTreeMap::new(),
        Some(b"check\n"),
    );
    write(root, &check);
    check.record.head[0].at = CURRENT.to_string();
    fs::write(
        store::node_path(root, CONNECTOR),
        check.record.pretty().or_panic("pretty"),
    )
    .or_panic("write a hand-pinned record");

    let graph = load(root);
    assert_eq!(graph.unpinned.len(), 1);
    assert_eq!(graph.unpinned[0].id, UNKNOWN);
    assert_eq!(
        graph.dangling.len(),
        1,
        "a current marker does not make an absent id present"
    );
    assert_eq!(graph.dangling[0].id, UNKNOWN);
    assert_eq!(codes(&graph), vec!["dangling", "unpinned"]);
}

#[test]
fn a_dotdot_claim_path_is_not_read() {
    let parent = TempDir::new().or_panic("parent TempDir");
    let root = parent.path().join("repo");
    fs::create_dir(&root).or_panic("create repo");
    store::init(&root).or_panic("init");
    let outside = parent.path().join("outside");
    fs::create_dir(&outside).or_panic("create outside");
    let secret = outside.join("secret.txt");
    fs::write(&secret, b"outside the store\n").or_panic("write outside file");
    let hash = store::snapshot_claim(&secret).or_panic("hash outside file");

    let node = decision(
        DECISION,
        claims("../outside/secret.txt", &hash),
        Some(b"prose\n"),
    );
    write(&root, &node);

    let graph = load(&root);
    assert_eq!(
        graph.missing_claims.len(),
        1,
        ".. must be refused before any read"
    );
    assert_eq!(graph.missing_claims[0].path, "../outside/secret.txt");
    assert!(graph.drift.is_empty());
    assert_eq!(codes(&graph), vec!["missing_claim"]);
}

#[cfg(unix)]
#[test]
fn a_claim_path_resolving_outside_the_root_is_not_read() {
    use std::os::unix::fs::symlink;

    let temp = fixture();
    let root = temp.path();
    let outside = TempDir::new().or_panic("outside TempDir");
    let secret = outside.path().join("secret.txt");
    fs::write(&secret, b"outside the store\n").or_panic("write outside file");
    let outside_hash = store::snapshot_claim(&secret).or_panic("hash outside file");
    symlink(outside.path(), root.join("escape")).or_panic("symlink a parent");

    let node = decision(
        DECISION,
        claims("escape/secret.txt", &outside_hash),
        Some(b"prose\n"),
    );
    write(root, &node);

    let graph = load(root);
    assert_eq!(
        graph.missing_claims.len(),
        1,
        "a claim whose parent symlink escapes the root must not be read"
    );
    assert_eq!(graph.missing_claims[0].path, "escape/secret.txt");
    assert!(graph.drift.is_empty());
    assert_eq!(codes(&graph), vec!["missing_claim"]);
}

// ---- adversarial checks of the two fixes ----

#[cfg(unix)]
#[test]
fn a_symlink_at_the_final_component_is_refused_even_when_its_target_is_inside_the_root() {
    use std::os::unix::fs::symlink;

    let temp = fixture();
    let root = temp.path();
    let real = root.join("real.txt");
    fs::write(&real, b"real bytes\n").or_panic("write real file");
    let hash = store::snapshot_claim(&real).or_panic("hash real file");
    symlink(&real, root.join("alias.txt")).or_panic("symlink the final component");

    let node = decision(DECISION, claims("alias.txt", &hash), Some(b"prose\n"));
    write(root, &node);

    let graph = load(root);
    assert_eq!(graph.missing_claims.len(), 1);
    let missing = &graph.missing_claims[0];
    assert_eq!(missing.path, "alias.txt");
    assert!(
        missing.reason.contains("symlink"),
        "the refusal must name the symlink: {:?}",
        missing
    );
    assert!(graph.drift.is_empty());
    assert_eq!(codes(&graph), vec!["missing_claim"]);
}

#[cfg(unix)]
#[test]
fn a_symlink_back_inside_the_root_is_refused_by_the_same_no_symlink_rule() {
    use std::os::unix::fs::symlink;

    let temp = fixture();
    let root = temp.path();
    let real_dir = root.join("real");
    fs::create_dir(&real_dir).or_panic("create real dir");
    let real = real_dir.join("file.txt");
    fs::write(&real, b"inside bytes\n").or_panic("write real file");
    let hash = store::snapshot_claim(&real).or_panic("hash real file");
    symlink(&real_dir, root.join("alias")).or_panic("symlink back inside the root");

    let node = decision(DECISION, claims("alias/file.txt", &hash), Some(b"prose\n"));
    write(root, &node);

    let graph = load(root);
    assert_eq!(graph.missing_claims.len(), 1);
    assert_eq!(graph.missing_claims[0].path, "alias/file.txt");
    assert!(
        graph.missing_claims[0].reason.contains("symlink"),
        "an in-root symlink is still a symlink: {:?}",
        graph.missing_claims[0]
    );
    assert!(graph.drift.is_empty());
    assert_eq!(codes(&graph), vec!["missing_claim"]);
}

#[test]
fn a_real_directory_inside_the_root_is_walked_and_its_file_is_hashed() {
    let temp = fixture();
    let root = temp.path();
    let path = "src/deep/file.rs";
    let hash = snapshot(root, path, b"real directory, real file\n");
    let node = decision(DECISION, claims(path, &hash), Some(b"prose\n"));
    write(root, &node);

    let graph = load(root);
    assert!(
        graph.missing_claims.is_empty(),
        "plain directories are legal"
    );
    assert!(graph.drift.is_empty(), "the bytes must be read and match");
    assert_eq!(graph.nodes[DECISION].claims[path], hash);
    assert_eq!(graph.claim_owners[path], vec![DECISION.to_string()]);
    assert_no_problems(&graph);
}

#[test]
fn unpinned_and_broken_pins_stay_out_of_dangling_and_stale() {
    let temp = fixture();
    let root = temp.path();

    let existing = decision(NAMED, BTreeMap::new(), Some(b"prose\n"));
    let digest = node_digest_of(&existing);
    write(root, &existing);

    write(
        root,
        &decision(CONNECTOR, BTreeMap::new(), Some(b"was here\n")),
    );
    fs::write(store::node_path(root, CONNECTOR), b"{not json\n")
        .or_panic("break the target record");

    // This connector pins an existing node (head) and a broken node (tail), both with the
    // hand-written "current" marker.
    let mut watcher = connector(
        DECISION,
        vec![Pin::new(NAMED, &digest)],
        vec![Pin::new(CONNECTOR, AT)],
        BTreeMap::new(),
        None,
    );
    write(root, &watcher);
    watcher.record.head[0].at = CURRENT.to_string();
    watcher.record.tail[0].at = CURRENT.to_string();
    fs::write(
        store::node_path(root, DECISION),
        watcher.record.pretty().or_panic("pretty"),
    )
    .or_panic("write hand-pinned record");

    // A second connector pins the same broken node with a concrete digest.
    write(
        root,
        &connector(
            OTHER_CONNECTOR,
            vec![Pin::new(CONNECTOR, AT)],
            vec![Pin::new(NAMED, &digest)],
            BTreeMap::new(),
            None,
        ),
    );

    let graph = load(root);
    assert_eq!(graph.broken.len(), 1);
    assert_eq!(graph.broken[0].name, CONNECTOR);
    assert!(
        graph.dangling.is_empty(),
        "the existing target is present and the broken file still names its id"
    );
    assert!(
        graph.stale.is_empty(),
        "current is never stale and a broken record cannot be compared"
    );
    assert_eq!(graph.unpinned.len(), 2);
    assert_eq!(graph.unpinned[0].id, NAMED);
    assert_eq!(graph.unpinned[1].id, CONNECTOR);
    assert_eq!(codes(&graph), vec!["broken", "unpinned", "unpinned"]);
}
