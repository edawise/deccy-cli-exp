//! Milestone 2: the record is the file. These tests pin the on-disk layout, the strict field set,
//! and the content-defined digest. They talk only to the public `deccy::record` boundary; the
//! digest goldens were produced by a throwaway crate under `.rounds/` that does the `u64le(len)`
//! framing itself with blake3 and never imports `deccy`.

use std::collections::BTreeMap;

use deccy::canonical::{digest as domain_digest, encode, is_hash, node_digest, parse, DOMAIN_NODE};
use deccy::record::{check_claim_key, check_rationale_path, Kind, Pin, Record};
use deccy::refusal::Refusal;
use serde_json::{json, Value};

const DECISION_ID: &str = "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp";
const CONNECTOR_ID: &str = "zvynlyossromryrnolqmnryrsowlmpuz";
const HEAD_A_ID: &str = "qonutznvlyssluxyzysswxltlztxlwro";
const HEAD_B_ID: &str = "tyownrszynztqnquoyvrkskpuqqzloyy";
const TAIL_ID: &str = "pouvsykppxynykyovrslllkzyvvkzqmp";

const CLAIM_HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const OTHER_CLAIM_HASH: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
const PIN_A_AT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PIN_B_AT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const PIN_TAIL_AT: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

const TITLE: &str = "Put the store's objects in plain files behind a trait";
const CONNECTOR_TITLE: &str = "Check the store layout";
const PROSE: &[u8] = b"rationale prose\n";
const OTHER_PROSE: &[u8] = b"a different prose\n";

// Independent goldens: `.rounds/m2_goldens` hashes these exact canonical strings.
const GOLDEN_DECISION_PROSE: &str =
    "c1d6c61ad89d3c541d9d456e54fb35bc4ba798e54d5644e93cfe8fa06b71afff";
const GOLDEN_DECISION_OTHER_PROSE: &str =
    "c4124bb2ca3b6add1b50dfd70d567a6655e498e3e5c40654ddad890d8df2c345";
const GOLDEN_DECISION_TITLE_CHANGED: &str =
    "80e3f1423390ab95e76b96a131c65980f7bc6d9d2ae8459b701f7e98389f746d";
const GOLDEN_DECISION_CLAIM_CHANGED: &str =
    "3b0563b881f16998567c81631d6ca80987a0725cbb65ba0797a5b4d3411fce31";
const GOLDEN_CONNECTOR_NO_PROSE: &str =
    "0f8db8f869bcd48ef49fb0b4f58c0a9c655fc41a933e87f2c8f0fa9a07c42346";

fn decision_canonical(claim_hash: &str, title: &str) -> String {
    format!(
        "{{\"claims\":{{\"src/store.rs\":\"{claim_hash}\"}},\"id\":\"{DECISION_ID}\",\"kind\":\"decision\",\"rationale\":\"rationale/{DECISION_ID}.md\",\"title\":\"{title}\",\"type\":\"text\"}}"
    )
}

fn connector_canonical() -> String {
    format!(
        "{{\"claims\":{{}},\"head\":[{{\"at\":\"{PIN_A_AT}\",\"id\":\"{HEAD_A_ID}\"}},{{\"at\":\"{PIN_B_AT}\",\"id\":\"{HEAD_B_ID}\"}}],\"id\":\"{CONNECTOR_ID}\",\"kind\":\"connector\",\"rationale\":null,\"tail\":[{{\"at\":\"{PIN_TAIL_AT}\",\"id\":\"{TAIL_ID}\"}}],\"title\":\"{CONNECTOR_TITLE}\",\"type\":\"ears\"}}"
    )
}

fn decision() -> Record {
    let mut claims = BTreeMap::new();
    claims.insert("src/store.rs".to_string(), CLAIM_HASH.to_string());
    Record::new(
        claims,
        DECISION_ID,
        Kind::Decision,
        "text",
        Some(format!("rationale/{DECISION_ID}.md")),
        TITLE,
        vec![],
        vec![],
    )
    .unwrap_or_else(|error| panic!("decision: {error}"))
}

fn connector_with(head: Vec<Pin>, tail: Vec<Pin>) -> Result<Record, Refusal> {
    Record::new(
        BTreeMap::new(),
        CONNECTOR_ID,
        Kind::Connector,
        "ears",
        None,
        CONNECTOR_TITLE,
        head,
        tail,
    )
}

fn connector() -> Record {
    connector_with(
        vec![Pin::new(HEAD_A_ID, PIN_A_AT), Pin::new(HEAD_B_ID, PIN_B_AT)],
        vec![Pin::new(TAIL_ID, PIN_TAIL_AT)],
    )
    .unwrap_or_else(|error| panic!("connector: {error}"))
}

fn decision_value() -> Value {
    json!({
        "claims": {"src/store.rs": CLAIM_HASH},
        "id": DECISION_ID,
        "kind": "decision",
        "rationale": format!("rationale/{DECISION_ID}.md"),
        "title": TITLE,
        "type": "text",
    })
}

fn connector_value() -> Value {
    json!({
        "claims": {},
        "id": CONNECTOR_ID,
        "kind": "connector",
        "rationale": null,
        "title": CONNECTOR_TITLE,
        "type": "ears",
        "head": [
            {"at": PIN_A_AT, "id": HEAD_A_ID},
            {"at": PIN_B_AT, "id": HEAD_B_ID},
        ],
        "tail": [{"at": PIN_TAIL_AT, "id": TAIL_ID}],
    })
}

/// A refusal must name the offending thing either in the reason or in its evidence.
fn assert_refusal_names(error: &Refusal, needle: &str) {
    let all = format!("{}\n{}", error.reason, error.evidence.join("\n"));
    assert!(
        all.contains(needle),
        "refusal did not name {needle:?}: {error}"
    );
    assert!(error.to_string().starts_with("deccy: "), "{error}");
}

/// `unwrap_err` on `Result<T, Refusal>` would need `T: Debug`, which is not part of the frozen
/// contract; this helper only needs the error side.
trait RefusalResult<T> {
    fn refusal(self) -> Refusal;
}

impl<T> RefusalResult<T> for Result<T, Refusal> {
    fn refusal(self) -> Refusal {
        match self {
            Ok(_) => panic!("expected a refusal"),
            Err(error) => error,
        }
    }
}

fn kind_str(kind: &Kind) -> &'static str {
    match kind {
        Kind::Decision => "decision",
        Kind::Connector => "connector",
    }
}

fn pin_pairs(pins: &[Pin]) -> Vec<(&str, &str)> {
    pins.iter()
        .map(|pin| (pin.id.as_str(), pin.at.as_str()))
        .collect()
}

fn assert_record_eq(left: &Record, right: &Record) {
    assert_eq!(left.claims, right.claims);
    assert_eq!(left.id, right.id);
    assert_eq!(kind_str(&left.kind), kind_str(&right.kind));
    assert_eq!(left.kind_type, right.kind_type);
    assert_eq!(left.rationale, right.rationale);
    assert_eq!(left.title, right.title);
    assert_eq!(pin_pairs(&left.head), pin_pairs(&right.head));
    assert_eq!(pin_pairs(&left.tail), pin_pairs(&right.tail));
}

#[test]
fn kind_parse_and_as_str_work_by_value_and_refuse_unknowns_by_name() {
    assert_eq!(Kind::parse("decision").unwrap().as_str(), "decision");
    assert_eq!(Kind::parse("connector").unwrap().as_str(), "connector");

    let upper = Kind::parse("Decision").refusal();
    assert_refusal_names(&upper, "Decision");
    let nonsense = Kind::parse("checkpoint").refusal();
    assert_refusal_names(&nonsense, "checkpoint");
    assert!(Kind::parse("").is_err());
}

#[test]
fn pin_new_keeps_its_shape_and_ends_are_rendered_in_id_order() {
    let head_a = Pin::new(HEAD_A_ID, PIN_A_AT);
    let head_b = Pin::new(HEAD_B_ID.to_string(), PIN_TAIL_AT.to_string());
    assert_eq!(head_a.id, HEAD_A_ID);
    assert_eq!(head_a.at, PIN_A_AT);
    assert_eq!(head_b.id, HEAD_B_ID);
    assert_eq!(head_b.at, PIN_TAIL_AT);

    let record =
        connector_with(vec![head_a, head_b], vec![Pin::new(TAIL_ID, PIN_TAIL_AT)]).unwrap();
    let pretty = record.pretty().unwrap();
    let first = pretty.find(HEAD_A_ID).expect("first head pin");
    let second = pretty.find(HEAD_B_ID).expect("second head pin");
    assert!(first < second, "pins must be ordered by id:\n{pretty}");
}

#[test]
fn decision_constructs_and_validates() {
    let record = decision();
    record.validate().unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(kind_str(&record.kind), "decision");
    assert_eq!(record.id, DECISION_ID);
    assert_eq!(record.kind_type, "text");
    assert_eq!(record.title, TITLE);
    assert_eq!(
        record.rationale.as_deref(),
        Some("rationale/ktvsvszpzoxlzrsoqpvsuztsstmyvqvp.md")
    );
    assert_eq!(
        record.claims.get("src/store.rs").map(String::as_str),
        Some(CLAIM_HASH)
    );
    assert!(record.head.is_empty());
    assert!(record.tail.is_empty());
}

#[test]
fn connector_constructs_and_validates_with_both_ends() {
    let record = connector();
    record.validate().unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(kind_str(&record.kind), "connector");
    assert_eq!(record.rationale, None);
    assert_eq!(
        pin_pairs(&record.head),
        vec![(HEAD_A_ID, PIN_A_AT), (HEAD_B_ID, PIN_B_AT)]
    );
    assert_eq!(pin_pairs(&record.tail), vec![(TAIL_ID, PIN_TAIL_AT)]);
}

#[test]
fn a_connector_skeleton_has_empty_ends_and_a_wired_one_refuses_bad_ends_by_name() {
    // An end may be empty: a connector is written before its check exists, one end at a time.
    let skeleton = connector_with(vec![], vec![]).unwrap_or_else(|error| panic!("{error}"));
    skeleton
        .validate()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(skeleton.head.is_empty() && skeleton.tail.is_empty());

    let half_wired = connector_with(vec![], vec![Pin::new(TAIL_ID, PIN_TAIL_AT)])
        .unwrap_or_else(|error| panic!("{error}"));
    half_wired
        .validate()
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(half_wired.head.is_empty());

    let unsorted_head = connector_with(
        vec![Pin::new(HEAD_B_ID, PIN_B_AT), Pin::new(HEAD_A_ID, PIN_A_AT)],
        vec![Pin::new(TAIL_ID, PIN_TAIL_AT)],
    )
    .refusal();
    assert_refusal_names(&unsorted_head, "head");

    let unsorted_tail = connector_with(
        vec![Pin::new(HEAD_A_ID, PIN_A_AT)],
        vec![
            Pin::new(TAIL_ID, PIN_TAIL_AT),
            Pin::new(DECISION_ID, PIN_A_AT),
        ],
    )
    .refusal();
    assert_refusal_names(&unsorted_tail, "tail");

    let repeated = connector_with(
        vec![Pin::new(HEAD_A_ID, PIN_A_AT), Pin::new(HEAD_A_ID, PIN_B_AT)],
        vec![Pin::new(TAIL_ID, PIN_TAIL_AT)],
    )
    .refusal();
    assert_refusal_names(&repeated, HEAD_A_ID);
}

#[test]
fn from_value_accepts_the_exact_field_sets_and_a_null_rationale() {
    let from_json = Record::from_value(&decision_value()).unwrap();
    assert_record_eq(&from_json, &decision());
    from_json
        .validate()
        .unwrap_or_else(|error| panic!("{error}"));

    let from_json = Record::from_value(&connector_value()).unwrap();
    assert_record_eq(&from_json, &connector());
    from_json
        .validate()
        .unwrap_or_else(|error| panic!("{error}"));

    let mut no_prose = decision_value();
    no_prose
        .as_object_mut()
        .unwrap()
        .insert("rationale".into(), Value::Null);
    let no_prose = Record::from_value(&no_prose).unwrap();
    assert_eq!(no_prose.rationale, None);
    assert_eq!(no_prose.to_value().unwrap()["rationale"], Value::Null);
    no_prose
        .validate()
        .unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn from_value_refuses_unknown_missing_and_wrongly_typed_fields() {
    let mut unknown = decision_value();
    unknown
        .as_object_mut()
        .unwrap()
        .insert("note".into(), json!("hand-written history"));
    assert_refusal_names(&Record::from_value(&unknown).refusal(), "note");

    let mut supersedes = decision_value();
    supersedes
        .as_object_mut()
        .unwrap()
        .insert("supersedes".into(), json!([]));
    assert_refusal_names(&Record::from_value(&supersedes).refusal(), "supersedes");

    for field in ["claims", "id", "kind", "rationale", "title", "type"] {
        let mut missing = decision_value();
        missing.as_object_mut().unwrap().remove(field);
        assert_refusal_names(&Record::from_value(&missing).refusal(), field);
    }

    for (field, wrong) in [
        ("claims", json!([])),
        ("id", json!(42)),
        ("kind", json!(true)),
        ("rationale", json!(7)),
        ("title", json!([])),
        ("type", json!(null)),
    ] {
        let mut mistyped = decision_value();
        mistyped
            .as_object_mut()
            .unwrap()
            .insert(field.into(), wrong);
        assert_refusal_names(&Record::from_value(&mistyped).refusal(), field);
    }

    let mut bad_claim_value = decision_value();
    bad_claim_value["claims"]["src/store.rs"] = json!(5);
    assert_refusal_names(
        &Record::from_value(&bad_claim_value).refusal(),
        "src/store.rs",
    );
}

#[test]
fn from_value_refuses_ends_on_a_decision_and_missing_ends_on_a_connector() {
    for field in ["head", "tail"] {
        let mut with_end = decision_value();
        with_end
            .as_object_mut()
            .unwrap()
            .insert(field.into(), json!([{"at": PIN_A_AT, "id": HEAD_A_ID}]));
        assert_refusal_names(&Record::from_value(&with_end).refusal(), field);
    }

    for field in ["head", "tail"] {
        let mut missing = connector_value();
        missing.as_object_mut().unwrap().remove(field);
        assert_refusal_names(&Record::from_value(&missing).refusal(), field);
    }
}

#[test]
fn pretty_decision_has_one_field_per_line_in_fixed_order_and_is_a_fixed_point() {
    let record = decision();
    let pretty = record.pretty().unwrap();
    let expected = format!(
        concat!(
            "{{\n",
            "  \"claims\": {{\n",
            "    \"src/store.rs\": \"{claim}\"\n",
            "  }},\n",
            "  \"id\": \"{id}\",\n",
            "  \"kind\": \"decision\",\n",
            "  \"rationale\": \"rationale/{id}.md\",\n",
            "  \"title\": \"{title}\",\n",
            "  \"type\": \"text\"\n",
            "}}\n",
        ),
        claim = CLAIM_HASH,
        id = DECISION_ID,
        title = TITLE,
    );
    assert_eq!(pretty, expected);

    let reparsed = Record::from_value(&parse(pretty.as_bytes()).unwrap()).unwrap();
    assert_record_eq(&reparsed, &record);
    assert_eq!(reparsed.pretty().unwrap(), pretty);
}

#[test]
fn pretty_sorts_claims_and_keeps_each_on_its_own_line() {
    let mut record = decision();
    record
        .claims
        .insert("src/a.rs".into(), OTHER_CLAIM_HASH.into());
    let pretty = record.pretty().unwrap();
    assert!(
        pretty.contains(&format!("    \"src/a.rs\": \"{OTHER_CLAIM_HASH}\",\n")),
        "{pretty}"
    );
    assert!(
        pretty.contains(&format!("    \"src/store.rs\": \"{CLAIM_HASH}\"\n")),
        "{pretty}"
    );
    assert!(pretty.find("src/a.rs").unwrap() < pretty.find("src/store.rs").unwrap());

    // Ordinary pretty JSON: the separator belongs to the claim line, not to a line of its own.
    let expected = format!(
        concat!(
            "{{\n",
            "  \"claims\": {{\n",
            "    \"src/a.rs\": \"{other}\",\n",
            "    \"src/store.rs\": \"{claim}\"\n",
            "  }},\n",
            "  \"id\": \"{id}\",\n",
            "  \"kind\": \"decision\",\n",
            "  \"rationale\": \"rationale/{id}.md\",\n",
            "  \"title\": \"{title}\",\n",
            "  \"type\": \"text\"\n",
            "}}\n",
        ),
        other = OTHER_CLAIM_HASH,
        claim = CLAIM_HASH,
        id = DECISION_ID,
        title = TITLE,
    );
    assert_eq!(pretty, expected);
    assert!(
        pretty.lines().all(|line| line.trim() != ","),
        "a comma on its own line is not pretty JSON:\n{pretty}"
    );

    let reparsed = Record::from_value(&parse(pretty.as_bytes()).unwrap()).unwrap();
    assert_record_eq(&reparsed, &record);
    assert_eq!(reparsed.pretty().unwrap(), pretty);
}

#[test]
fn pin_objects_refuse_unknown_missing_and_mistyped_fields_by_name() {
    let mut extra = connector_value();
    extra["head"][0]
        .as_object_mut()
        .unwrap()
        .insert("digest".into(), json!(PIN_B_AT));
    assert_refusal_names(&Record::from_value(&extra).refusal(), "digest");

    for field in ["id", "at"] {
        let mut missing = connector_value();
        missing["head"][0].as_object_mut().unwrap().remove(field);
        assert_refusal_names(&Record::from_value(&missing).refusal(), field);

        let mut mistyped = connector_value();
        mistyped["tail"][0][field] = json!(7);
        assert_refusal_names(&Record::from_value(&mistyped).refusal(), field);
    }

    for field in ["head", "tail"] {
        let mut not_array = connector_value();
        not_array[field] = json!({});
        assert_refusal_names(&Record::from_value(&not_array).refusal(), field);

        let mut not_object = connector_value();
        not_object[field] = json!(["not an object"]);
        assert_refusal_names(&Record::from_value(&not_object).refusal(), field);
    }

    let mut unsorted = connector_value();
    unsorted["head"] = json!([
        {"at": PIN_B_AT, "id": HEAD_B_ID},
        {"at": PIN_A_AT, "id": HEAD_A_ID},
    ]);
    assert_refusal_names(&Record::from_value(&unsorted).refusal(), "head");

    let mut repeated = connector_value();
    let tail_pin = repeated["tail"][0].clone();
    repeated["tail"].as_array_mut().unwrap().push(tail_pin);
    let refusal = Record::from_value(&repeated).refusal();
    assert_refusal_names(&refusal, TAIL_ID);
    assert_refusal_names(&refusal, "tail");
}

#[test]
fn new_refuses_unpinned_ends_and_ends_on_a_decision() {
    let unpinned = connector_with(
        vec![Pin::new(HEAD_A_ID, "current")],
        vec![Pin::new(TAIL_ID, PIN_TAIL_AT)],
    )
    .refusal();
    assert_refusal_names(&unpinned, "current");
    assert_refusal_names(&unpinned, HEAD_A_ID);

    for field in ["head", "tail"] {
        let pin = Pin::new(HEAD_A_ID, PIN_A_AT);
        let ends = if field == "head" {
            (vec![pin], vec![])
        } else {
            (vec![], vec![pin])
        };
        let refusal = Record::new(
            BTreeMap::new(),
            DECISION_ID,
            Kind::Decision,
            "text",
            None,
            "A decision",
            ends.0,
            ends.1,
        )
        .refusal();
        assert_refusal_names(&refusal, "decision");
        assert_refusal_names(&refusal, "ends");
    }
}

#[test]
fn pretty_connector_has_one_pin_per_line_and_is_a_fixed_point() {
    let record = connector();
    let pretty = record.pretty().unwrap();
    let expected = format!(
        concat!(
            "{{\n",
            "  \"claims\": {{}},\n",
            "  \"id\": \"{id}\",\n",
            "  \"kind\": \"connector\",\n",
            "  \"rationale\": null,\n",
            "  \"title\": \"{title}\",\n",
            "  \"type\": \"ears\",\n",
            "  \"head\": [\n",
            "    {{\"at\": \"{a_at}\", \"id\": \"{a_id}\"}},\n",
            "    {{\"at\": \"{b_at}\", \"id\": \"{b_id}\"}}\n",
            "  ],\n",
            "  \"tail\": [\n",
            "    {{\"at\": \"{tail_at}\", \"id\": \"{tail_id}\"}}\n",
            "  ]\n",
            "}}\n",
        ),
        id = CONNECTOR_ID,
        title = CONNECTOR_TITLE,
        a_at = PIN_A_AT,
        a_id = HEAD_A_ID,
        b_at = PIN_B_AT,
        b_id = HEAD_B_ID,
        tail_at = PIN_TAIL_AT,
        tail_id = TAIL_ID,
    );
    assert_eq!(pretty, expected);

    let reparsed = Record::from_value(&parse(pretty.as_bytes()).unwrap()).unwrap();
    assert_record_eq(&reparsed, &record);
    assert_eq!(reparsed.pretty().unwrap(), pretty);
}

#[test]
fn to_value_is_compact_canonical_and_has_exactly_the_required_fields() {
    let decision = decision().to_value().unwrap();
    assert_eq!(
        encode(&decision).unwrap(),
        decision_canonical(CLAIM_HASH, TITLE)
    );

    let connector = connector().to_value().unwrap();
    assert_eq!(encode(&connector).unwrap(), connector_canonical());
    assert_eq!(connector["claims"], json!({}));
    assert_eq!(connector["rationale"], Value::Null);

    let mut decision_keys: Vec<&str> = decision
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    decision_keys.sort();
    assert_eq!(
        decision_keys,
        vec!["claims", "id", "kind", "rationale", "title", "type"]
    );

    let mut connector_keys: Vec<&str> = connector
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    connector_keys.sort();
    assert_eq!(
        connector_keys,
        vec![
            "claims",
            "head",
            "id",
            "kind",
            "rationale",
            "tail",
            "title",
            "type"
        ]
    );
}

#[test]
fn digests_match_independent_blake3_goldens() {
    let hashed = decision().digest(PROSE).unwrap();
    assert_eq!(hashed, GOLDEN_DECISION_PROSE);
    assert!(is_hash(&hashed));

    assert_eq!(
        decision().digest(OTHER_PROSE).unwrap(),
        GOLDEN_DECISION_OTHER_PROSE
    );
    assert_eq!(connector().digest(b"").unwrap(), GOLDEN_CONNECTOR_NO_PROSE);
}

#[test]
fn reindenting_reformatting_and_reparsing_cannot_move_the_digest() {
    let record = decision();
    let digest = record.digest(PROSE).unwrap();
    let pretty = record.pretty().unwrap();
    let compact = encode(&record.to_value().unwrap()).unwrap();
    let reindented: String = pretty.lines().map(|line| format!("    {line}\n")).collect();

    for text in [pretty.as_str(), compact.as_str(), reindented.as_str()] {
        let from_text = Record::from_value(&parse(text.as_bytes()).unwrap()).unwrap();
        assert_eq!(
            from_text.digest(PROSE).unwrap(),
            digest,
            "text changed the digest:\n{text}"
        );
    }
}

#[test]
fn digest_is_the_length_framed_canonical_node_digest() {
    let record = decision();
    let canonical = encode(&record.to_value().unwrap()).unwrap();
    let hashed = record.digest(PROSE).unwrap();
    assert_eq!(hashed, node_digest(&canonical, PROSE));

    // The framing is part of the hash: the same bytes without the u64le length are different.
    let unframed_bytes = format!("{canonical}{}", String::from_utf8_lossy(PROSE));
    assert_ne!(
        hashed,
        domain_digest(DOMAIN_NODE, unframed_bytes.as_bytes()),
        "the node digest must be length framed"
    );
}

#[test]
fn new_from_value_and_hand_reordered_canonical_files_hash_the_same_record() {
    let record = decision();
    let hashed = record.digest(PROSE).unwrap();
    assert_eq!(
        Record::from_value(&decision_value())
            .unwrap()
            .digest(PROSE)
            .unwrap(),
        hashed
    );

    let pretty = record.pretty().unwrap();
    let reindented: String = pretty.lines().map(|line| format!("    {line}\n")).collect();
    let reordered = format!(
        concat!(
            "{{\n",
            "  \"title\": \"{title}\",\n",
            "  \"claims\" : {{\n",
            "    \"src/store.rs\" : \"{claim}\"\n",
            "  }},\n",
            "  \"type\":\"text\",\n",
            "  \"id\": \"{id}\",\n",
            "  \"kind\": \"decision\",\n",
            "  \"rationale\": \"rationale/{id}.md\"\n",
            "}}\n",
        ),
        title = TITLE,
        claim = CLAIM_HASH,
        id = DECISION_ID,
    );
    for text in [pretty.as_str(), reindented.as_str(), reordered.as_str()] {
        let parsed = Record::from_value(&parse(text.as_bytes()).unwrap()).unwrap();
        assert_eq!(parsed.digest(PROSE).unwrap(), hashed, "text:\n{text}");
    }
}

#[test]
fn claim_paths_pin_ids_pin_digests_types_and_rationale_pointers_move_the_digest() {
    let mut base_digests = vec![
        decision().digest(PROSE).unwrap(),
        connector().digest(PROSE).unwrap(),
    ];
    let moves = vec![
        {
            let mut changed = decision();
            changed.claims = BTreeMap::from([("src/a.rs".into(), CLAIM_HASH.into())]);
            changed.digest(PROSE).unwrap()
        },
        {
            let mut changed = connector();
            changed.head[0].id = DECISION_ID.to_string();
            changed.digest(PROSE).unwrap()
        },
        {
            let mut changed = connector();
            changed.head[0].at = "d".repeat(64);
            changed.digest(PROSE).unwrap()
        },
        {
            let mut changed = connector();
            changed.tail[0].at = "e".repeat(64);
            changed.digest(PROSE).unwrap()
        },
        {
            let mut changed = decision();
            changed.kind_type = "ears".into();
            changed.digest(PROSE).unwrap()
        },
        {
            let mut changed = decision();
            changed.rationale = Some(format!("rationale/{DECISION_ID}.txt"));
            changed.digest(PROSE).unwrap()
        },
    ];
    base_digests.extend(moves);
    let unique: std::collections::BTreeSet<&String> = base_digests.iter().collect();
    assert_eq!(
        unique.len(),
        base_digests.len(),
        "every field edit must move the digest"
    );
}

#[test]
fn editing_title_claim_or_prose_moves_the_digest() {
    let base = decision().digest(PROSE).unwrap();

    let mut retitled = decision();
    retitled.title = format!("{TITLE}!");
    let retitled_digest = retitled.digest(PROSE).unwrap();
    assert_eq!(retitled_digest, GOLDEN_DECISION_TITLE_CHANGED);
    assert_ne!(retitled_digest, base);

    let mut reclaimed = decision();
    reclaimed
        .claims
        .insert("src/store.rs".into(), OTHER_CLAIM_HASH.into());
    let reclaimed_digest = reclaimed.digest(PROSE).unwrap();
    assert_eq!(reclaimed_digest, GOLDEN_DECISION_CLAIM_CHANGED);
    assert_ne!(reclaimed_digest, base);

    let new_prose = decision().digest(OTHER_PROSE).unwrap();
    assert_eq!(new_prose, GOLDEN_DECISION_OTHER_PROSE);
    assert_ne!(new_prose, base);

    assert!(retitled_digest != reclaimed_digest && reclaimed_digest != new_prose);
}

#[test]
fn check_claim_key_rules() {
    for key in [
        "src/store.rs",
        "docs/guide.md",
        "Cargo.toml",
        "a/b/c-d_e.txt",
    ] {
        check_claim_key(key).unwrap_or_else(|error| panic!("{key}: {error}"));
    }

    let empty = check_claim_key("").refusal();
    let text = format!("{} {}", empty.reason, empty.evidence.join(" "));
    assert!(text.contains("empty"), "{empty}");

    let anchor = check_claim_key("src/store.rs#anchor").refusal();
    assert_refusal_names(&anchor, "#anchor");

    let control = check_claim_key("src/sto\u{1}re.rs").refusal();
    assert_refusal_names(&control, "src/sto");
    assert!(check_claim_key("src/a\nb.rs").is_err());
    assert!(
        check_claim_key("src/a\u{7f}.rs").is_err(),
        "DEL is a control"
    );
    assert!(check_claim_key("src/a\r.rs").is_err());
    assert_refusal_names(&check_claim_key("#anchor").refusal(), "#anchor");
    check_claim_key("C:/projects/a.rs").unwrap();
}

#[test]
fn check_rationale_path_rules() {
    for path in [
        "rationale/x.md",
        "rationale/x.txt",
        "rationale/x.tla",
        "rationale/x.json",
        "rationale/x",
    ] {
        check_rationale_path(path).unwrap_or_else(|error| panic!("{path}: {error}"));
    }

    for path in [
        "other/x.md",
        "/rationale/x.md",
        "./rationale/x.md",
        "rationale/./x.md",
        "rationale/../x.md",
        "../rationale/x.md",
        "rationale/../../etc/passwd",
        "rationale/x//y.md",
        "rationale",
        "C:/rationale/x.md",
    ] {
        let error = check_rationale_path(path).refusal();
        assert_refusal_names(&error, path);
    }
    for path in [r"rationale/x\y.md", "rationale/x\n.md", "rationale/x\0.md"] {
        assert!(
            check_rationale_path(path).is_err(),
            "an unnormalised pointer {path:?} must be refused"
        );
    }

    for path in [
        "rationale/.hidden",
        "rationale/x:y.tla",
        "rationale/a b.json",
    ] {
        check_rationale_path(path).unwrap_or_else(|error| panic!("{path}: {error}"));
    }

    // A JSON null is not a path at all: it becomes `None`, never a string handed to the rule.
    let mut record_value = decision_value();
    record_value
        .as_object_mut()
        .unwrap()
        .insert("rationale".into(), Value::Null);
    assert_eq!(Record::from_value(&record_value).unwrap().rationale, None);
    assert_eq!(
        Record::from_value(&record_value)
            .unwrap()
            .to_value()
            .unwrap()["rationale"],
        Value::Null
    );
}

#[test]
fn new_refuses_empty_or_multiline_metadata() {
    let multiline_title = Record::new(
        BTreeMap::new(),
        DECISION_ID,
        Kind::Decision,
        "text",
        None,
        "first line\nsecond line",
        vec![],
        vec![],
    )
    .refusal();
    assert_refusal_names(&multiline_title, "title");

    let empty_type = Record::new(
        BTreeMap::new(),
        DECISION_ID,
        Kind::Decision,
        "",
        None,
        "A title",
        vec![],
        vec![],
    )
    .refusal();
    assert_refusal_names(&empty_type, "type");

    let multiline_type = Record::new(
        BTreeMap::new(),
        DECISION_ID,
        Kind::Decision,
        "text\naudio",
        None,
        "A title",
        vec![],
        vec![],
    )
    .refusal();
    assert_refusal_names(&multiline_type, "type");
}
