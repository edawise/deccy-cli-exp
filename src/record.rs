//! The record is the file: a decision or connector stored as one strict JSON object, with a
//! compact canonical form and a byte-pinned pretty layout. Every field the format defines is
//! always present — `rationale` is `null` when unwritten, `claims` is `{}` when empty — and a
//! field nobody defined is a refusal, never a thing to ignore.
//!
//! Field inspection goes through [`Fields`], adapted from the style ancestor: an unknown field, a
//! missing field and a field of the wrong JSON type are all refused by name, with evidence. A
//! record built by a verb and a record read back from disk are held to the same rules, so the
//! canonical bytes a digest hashes are the same bytes whoever wrote them.
//!
//! The digest is content-defined: it hashes the canonical object plus the rationale prose through
//! [`canonical::node_digest`], never the pretty whitespace. Reindenting a record cannot unpin a
//! graph; editing a field, a claim hash, a pin or the prose does.
//!
//! A connector end pins a node id to the exact node digest it was written against. Ends are kept
//! in id order, with no repeated id, and both ends are AND-sets. A hand-written `"at": "current"`
//! is accepted on read as an unpinned end so `validate`/`status` can report it; `new` and every
//! other writer always write a concrete digest.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map as JsonMap, Value};

use crate::canonical;
use crate::ids;
use crate::refusal::Refusal;

/// The two record kinds. The kind decides whether `head`/`tail` exist at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Decision,
    Connector,
}

impl Kind {
    /// The one word this kind is spelled with on disk.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Decision => "decision",
            Kind::Connector => "connector",
        }
    }

    /// Parse the one word this kind is spelled with; anything else is refused by value.
    pub fn parse(text: &str) -> Result<Kind, Refusal> {
        match text {
            "decision" => Ok(Kind::Decision),
            "connector" => Ok(Kind::Connector),
            other => Err(Refusal::new(format!("kind {other:?} is not a record kind"))
                .with_evidence("kinds here: decision, connector")),
        }
    }
}

/// One connector end: which node it names, and the exact node digest it was written against.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pin {
    pub id: String,
    pub at: String,
}

impl Pin {
    /// Build a pin; the record that holds it checks both halves when it is built or read.
    pub fn new(id: impl Into<String>, at: impl Into<String>) -> Pin {
        Pin {
            id: id.into(),
            at: at.into(),
        }
    }

    fn from_value(value: &Value, what: &'static str) -> Result<Pin, Refusal> {
        let mut fields = Fields::new(value, what)?;
        let id = fields.required_string("id")?;
        let at = fields.required_string("at")?;
        fields.finish()?;
        check_node_id(&id, &format!("{what} id"))?;
        check_pin_at(&at, what)?;
        Ok(Pin::new(id, at))
    }

    fn to_value(&self) -> Value {
        let mut object = JsonMap::new();
        object.insert("at".into(), Value::String(self.at.clone()));
        object.insert("id".into(), Value::String(self.id.clone()));
        Value::Object(object)
    }
}

/// One immutable version of one decision or connector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub claims: BTreeMap<String, String>,
    pub id: String,
    pub kind: Kind,
    pub kind_type: String,
    pub rationale: Option<String>,
    pub title: String,
    pub head: Vec<Pin>,
    pub tail: Vec<Pin>,
}

impl Record {
    /// Build a record from its eight fields, in the same order they appear in the file. Pins are
    /// kept in the order given: a caller sorts deliberately, and an unsorted or repeated end is
    /// refused by name rather than silently repaired.
    pub fn new(
        claims: BTreeMap<String, String>,
        id: impl Into<String>,
        kind: Kind,
        kind_type: impl Into<String>,
        rationale: Option<String>,
        title: impl Into<String>,
        head: Vec<Pin>,
        tail: Vec<Pin>,
    ) -> Result<Record, Refusal> {
        let record = Record {
            claims,
            id: id.into(),
            kind,
            kind_type: kind_type.into(),
            rationale,
            title: title.into(),
            head,
            tail,
        };
        record.validate_structure(false)?;
        Ok(record)
    }

    /// Read a record back, refusing any shape a writer could not have produced: an unknown or
    /// missing field, a wrong JSON type, a bad id, hash, claim key, rationale path or pin, or ends
    /// on a decision. A connector end of its own may be empty: a skeleton connector writes
    /// `"head": []` and `"tail": []` before it is wired to anything.
    ///
    /// A hand-written `"at": "current"` pin is accepted here so a graph can load the node and
    /// report it as unpinned; [`Record::validate`] is the stricter check that names it as a
    /// problem.
    pub fn from_value(value: &Value) -> Result<Record, Refusal> {
        let mut fields = Fields::new(value, "record")?;
        let claims = read_claims(fields.required("claims")?)?;
        let id = fields.required_string("id")?;
        let kind = Kind::parse(&fields.required_string("kind")?)?;
        let rationale = fields.nullable_string("rationale")?;
        let title = fields.required_string("title")?;
        let kind_type = fields.required_string("type")?;
        let (head, tail) = match kind {
            Kind::Decision => (Vec::new(), Vec::new()),
            Kind::Connector => (
                read_pins(fields.required("head")?, "record field \"head\"")?,
                read_pins(fields.required("tail")?, "record field \"tail\"")?,
            ),
        };
        fields.finish()?;
        let record = Record {
            claims,
            id,
            kind,
            kind_type,
            rationale,
            title,
            head,
            tail,
        };
        record.validate_structure(true)?;
        Ok(record)
    }

    /// The canonical object: exactly the record's field set, `rationale: null` when unwritten,
    /// `claims: {}` when empty, and `head`/`tail` only on a connector.
    pub fn to_value(&self) -> Result<Value, Refusal> {
        self.validate_structure(true)?;
        let mut object = JsonMap::new();
        let mut claims = JsonMap::new();
        for (key, hash) in &self.claims {
            claims.insert(key.clone(), Value::String(hash.clone()));
        }
        object.insert("claims".into(), Value::Object(claims));
        object.insert("id".into(), Value::String(self.id.clone()));
        object.insert("kind".into(), Value::String(self.kind.as_str().into()));
        object.insert(
            "rationale".into(),
            match &self.rationale {
                Some(path) => Value::String(path.clone()),
                None => Value::Null,
            },
        );
        object.insert("title".into(), Value::String(self.title.clone()));
        object.insert("type".into(), Value::String(self.kind_type.clone()));
        if self.kind == Kind::Connector {
            object.insert(
                "head".into(),
                Value::Array(self.head.iter().map(Pin::to_value).collect()),
            );
            object.insert(
                "tail".into(),
                Value::Array(self.tail.iter().map(Pin::to_value).collect()),
            );
        }
        Ok(Value::Object(object))
    }

    /// The on-disk layout: one field per line, one claim and one pin per line, ends sorted by id,
    /// and a trailing newline. Rendering validates first, so a record that can be written can be
    /// read back to the same bytes.
    pub fn pretty(&self) -> Result<String, Refusal> {
        self.validate_structure(true)?;
        let mut out = String::from("{\n");
        if self.claims.is_empty() {
            out.push_str("  \"claims\": {},\n");
        } else {
            out.push_str("  \"claims\": {\n");
            // One claim per line, with the separator directly after the claim's closing quote.
            // Only the final claim has no trailing comma.
            for (index, (key, hash)) in self.claims.iter().enumerate() {
                out.push_str("    ");
                write_json_string(key, &mut out);
                out.push_str(": ");
                write_json_string(hash, &mut out);
                if index + 1 < self.claims.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str("  },\n");
        }
        out.push_str("  \"id\": ");
        write_json_string(&self.id, &mut out);
        out.push_str(",\n  \"kind\": ");
        write_json_string(self.kind.as_str(), &mut out);
        out.push_str(",\n  \"rationale\": ");
        match &self.rationale {
            Some(path) => write_json_string(path, &mut out),
            None => out.push_str("null"),
        }
        out.push_str(",\n  \"title\": ");
        write_json_string(&self.title, &mut out);
        out.push_str(",\n  \"type\": ");
        write_json_string(&self.kind_type, &mut out);
        if self.kind == Kind::Connector {
            out.push_str(",\n  \"head\": ");
            write_pins(&self.head, &mut out);
            out.push_str(",\n  \"tail\": ");
            write_pins(&self.tail, &mut out);
        }
        out.push_str("\n}\n");
        Ok(out)
    }

    /// Every structural invariant. A hand-written unpinned end is reported here: `deccy` never
    /// writes one, so seeing one means a human wrote it and a check has to be re-asserted.
    pub fn validate(&self) -> Result<(), Refusal> {
        self.validate_structure(false)
    }

    /// The BLAKE3 node digest of this record's canonical form and the given rationale bytes.
    /// Empty prose when there is no pointer; the canonical object itself says `null`, so the two
    /// cases cannot collide.
    pub fn digest(&self, rationale: &[u8]) -> Result<String, Refusal> {
        let canonical = canonical::encode(&self.to_value()?)?;
        Ok(canonical::node_digest(&canonical, rationale))
    }

    /// Cross-field rules shared by construction, reading, writing and hashing. `allow_unpinned`
    /// is true only on the read/canonical path, so an unpinned node is legible to the graph;
    /// writers and `validate` refuse it.
    fn validate_structure(&self, allow_unpinned: bool) -> Result<(), Refusal> {
        check_node_id(&self.id, "record id")?;
        check_line("record type", &self.kind_type)?;
        check_line("record title", &self.title)?;
        if let Some(path) = &self.rationale {
            check_rationale_path(path)?;
        }
        for (key, hash) in &self.claims {
            check_claim_key(key)?;
            if !canonical::is_hash(hash) {
                return Err(
                    Refusal::new(format!("record claim {key:?} is not a blob hash"))
                        .with_evidence(format!("value: {hash:?}"))
                        .with_evidence("blob hashes are 64 lowercase hex characters"),
                );
            }
        }
        match self.kind {
            Kind::Decision => {
                if !self.head.is_empty() || !self.tail.is_empty() {
                    return Err(
                        Refusal::new("a decision record cannot carry head or tail ends")
                            .with_evidence(format!("id: {}", self.id))
                            .with_evidence("only connectors have ends"),
                    );
                }
            }
            Kind::Connector => {
                check_ends(&self.head, "head", allow_unpinned)?;
                check_ends(&self.tail, "tail", allow_unpinned)?;
            }
        }
        Ok(())
    }
}

/// A node id is 32 reverse-hex characters (`k..z`), never a VCS change id or a path.
fn check_node_id(id: &str, what: &str) -> Result<(), Refusal> {
    ids::decode(id).map(|_| ()).map_err(|error| {
        Refusal::new(format!("{what} {id:?} is not a node id"))
            .with_evidence("ids are 32 reverse-hex characters (alphabet k..z)")
            .with_evidence(format!("id check: {}", error.reason))
    })
}

/// A non-empty single-line text field. One-line metadata and one-fact-per-line output share the
/// same rule, so a newline is refused at the boundary instead of producing a second line.
fn check_line(what: &str, text: &str) -> Result<(), Refusal> {
    if text.is_empty() {
        return Err(
            Refusal::new(format!("{what} is empty")).with_evidence(format!("value: {text:?}"))
        );
    }
    if text.chars().any(|c| c.is_control()) {
        return Err(Refusal::new(format!("{what} is not a single line"))
            .with_evidence(format!("value: {text:?}"))
            .with_evidence("one line means no newline, carriage return or control character"));
    }
    Ok(())
}

/// A claim key is one whole-file path: non-empty, on one line, no control characters, and never a
/// `path#anchor`. A `#` is refused by name because a claim *is* the artifact — the whole file —
/// and the anchor part has nowhere to put its bytes.
pub fn check_claim_key(key: &str) -> Result<(), Refusal> {
    if key.is_empty() {
        return Err(Refusal::new("claim key is empty")
            .with_evidence(format!("claim: {key:?}"))
            .with_evidence("a claim names one whole file"));
    }
    if let Some(index) = key.find('#') {
        return Err(
            Refusal::new("claim key names a whole file, not a path#anchor")
                .with_evidence(format!("claim: {key:?}"))
                .with_evidence(format!(
                    "#anchor begins at byte {index}: the anchor is not recorded"
                ))
                .with_evidence("sub-file claims are a later layer"),
        );
    }
    if key.chars().any(|c| c.is_control()) {
        return Err(Refusal::new("claim key is not a plain one-line path")
            .with_evidence(format!("claim: {key:?}"))
            .with_evidence("no newline or other control character is allowed in a claim key"));
    }
    Ok(())
}

/// A rationale pointer is relative to `.deccy/`, inside `rationale/`, and normalised. The tool
/// never parses the file it names: any name and any extension (including none) is the same thing.
pub fn check_rationale_path(path: &str) -> Result<(), Refusal> {
    let refuse = |rule: &str| {
        Refusal::new(format!(
            "rationale path {path:?} is not a normalised pointer"
        ))
        .with_evidence(format!("path: {path:?}"))
        .with_evidence(rule)
        .with_evidence("a pointer is relative to .deccy/ and stays inside rationale/")
    };
    if path.is_empty() {
        return Err(refuse("a rationale path is not empty"));
    }
    if path.chars().any(|c| c.is_control()) {
        return Err(refuse("no newline or other control character is allowed"));
    }
    if path.starts_with('/') {
        return Err(refuse("an absolute path is refused"));
    }
    if path.contains('\\') {
        return Err(refuse("a backslash is refused; paths use /"));
    }
    let components: Vec<&str> = path.split('/').collect();
    if components.len() < 2 || components[0] != "rationale" {
        return Err(refuse("the first component must be rationale"));
    }
    if components[1..].iter().any(|part| part.is_empty()) {
        return Err(refuse("empty path components are not normalised"));
    }
    if components[1..]
        .iter()
        .any(|part| *part == "." || *part == "..")
    {
        return Err(refuse("no . or .. component is allowed"));
    }
    if components[0].ends_with(':') {
        return Err(refuse("a drive-qualified path is not relative to .deccy/"));
    }
    Ok(())
}

/// Read a `{claim key: blob hash}` object, validating each entry and naming the offending key.
fn read_claims(object: &Value) -> Result<BTreeMap<String, String>, Refusal> {
    let Value::Object(entries) = object else {
        return Err(Refusal::new("record field \"claims\" must be an object")
            .with_evidence(format!("found: {}", kind_of(object))));
    };
    let mut claims = BTreeMap::new();
    for (key, value) in entries {
        check_claim_key(key)?;
        let Some(hash) = value.as_str() else {
            return Err(
                Refusal::new(format!("record claim {key:?} must be a string"))
                    .with_evidence(format!("found: {}", kind_of(value))),
            );
        };
        if !canonical::is_hash(hash) {
            return Err(
                Refusal::new(format!("record claim {key:?} is not a blob hash"))
                    .with_evidence(format!("value: {hash:?}"))
                    .with_evidence("blob hashes are 64 lowercase hex characters"),
            );
        }
        claims.insert(key.clone(), hash.to_string());
    }
    Ok(claims)
}

/// Read one connector end array; each pin's object has exactly `at` and `id`.
fn read_pins(value: &Value, what: &'static str) -> Result<Vec<Pin>, Refusal> {
    let Value::Array(items) = value else {
        return Err(Refusal::new(format!("{what} must be an array"))
            .with_evidence(format!("found: {}", kind_of(value)))
            .with_evidence("an end is {\"at\": <node digest>, \"id\": <node id>}"));
    };
    items
        .iter()
        .map(|item| Pin::from_value(item, what))
        .collect()
}

/// One connector end: one pin per line, sorted by id, no repeated id, so a reader never has to
/// guess which pin a node's state refers to. An end may be empty: a connector skeleton is written
/// before its check exists, exactly as a decision skeleton is written before its rationale does.
/// `role` names the end in any refusal.
fn check_ends(ends: &[Pin], role: &str, allow_unpinned: bool) -> Result<(), Refusal> {
    let mut seen = BTreeSet::new();
    let mut previous: Option<&str> = None;
    for pin in ends {
        let what = format!("record {role} pin");
        check_node_id(&pin.id, &what)?;
        if !allow_unpinned && pin.at == "current" {
            return Err(Refusal::new(format!("{what} {} is unpinned", pin.id))
                .with_evidence("value: \"current\"")
                .with_evidence("deccy writes a concrete node digest; re-pin with link --repin"));
        }
        check_pin_at(&pin.at, &what)?;
        if !seen.insert(pin.id.as_str()) {
            return Err(
                Refusal::new(format!("record {role} names {} twice", pin.id))
                    .with_evidence(format!("id: {}", pin.id))
                    .with_evidence("one end per node; both ends are AND-sets"),
            );
        }
        if let Some(previous) = previous {
            if previous >= pin.id.as_str() {
                return Err(
                    Refusal::new(format!("record {role} pins are not sorted by id"))
                        .with_evidence(format!("{previous} then {}", pin.id))
                        .with_evidence("ends are kept in id order"),
                );
            }
        }
        previous = Some(pin.id.as_str());
    }
    Ok(())
}

/// A pin's `at` is the node digest it was written against. A human may write `"current"` to mark
/// an unchecked end; shape validation and reading accept it, construction and `validate` do not.
fn check_pin_at(at: &str, what: &str) -> Result<(), Refusal> {
    if at == "current" || canonical::is_hash(at) {
        return Ok(());
    }
    Err(Refusal::new(format!("{what} at {at:?} is not a node digest"))
        .with_evidence(format!("value: {at:?}"))
        .with_evidence("node digests are 64 lowercase hex characters, or \"current\" in a hand-written file"))
}

fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// Escape exactly what JSON requires, matching the canonical writer: `/` stays `/`, non-ASCII is
/// emitted as the UTF-8 it already is, and control characters use lowercase `\u00xx`.
fn write_json_string(text: &str, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if (control as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", control as u32))
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

fn write_pins(pins: &[Pin], out: &mut String) {
    out.push_str("[\n");
    for (index, pin) in pins.iter().enumerate() {
        out.push_str("    {\"at\": ");
        write_json_string(&pin.at, out);
        out.push_str(", \"id\": ");
        write_json_string(&pin.id, out);
        out.push('}');
        if index + 1 < pins.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]");
}

/// One JSON object read field by field: every take is recorded, so [`Fields::finish`] can refuse
/// exactly the keys nobody asked for. A record with a field the format does not define is a
/// mistake, never a field to ignore.
#[derive(Debug)]
struct Fields<'a> {
    object: &'a JsonMap<String, Value>,
    what: &'static str,
    used: BTreeSet<String>,
}

impl<'a> Fields<'a> {
    fn new(value: &'a Value, what: &'static str) -> Result<Fields<'a>, Refusal> {
        let Value::Object(object) = value else {
            return Err(Refusal::new(format!("{what} is not a JSON object"))
                .with_evidence(format!("found: {}", kind_of(value))));
        };
        Ok(Fields {
            object,
            what,
            used: BTreeSet::new(),
        })
    }

    fn take(&mut self, key: &str) -> Option<&'a Value> {
        self.used.insert(key.to_string());
        self.object.get(key)
    }

    fn required(&mut self, key: &str) -> Result<&'a Value, Refusal> {
        self.take(key).ok_or_else(|| {
            Refusal::new(format!("{} is missing {:?}", self.what, key)).with_evidence(format!(
                "{} fields: {}",
                self.what,
                self.field_list()
            ))
        })
    }

    fn required_string(&mut self, key: &str) -> Result<String, Refusal> {
        match self.required(key)? {
            Value::String(text) => Ok(text.clone()),
            other => Err(
                Refusal::new(format!("{} field {key:?} must be a string", self.what))
                    .with_evidence(format!("found: {}", kind_of(other))),
            ),
        }
    }

    /// `null` means an unwritten rationale, not a path and not a missing field.
    fn nullable_string(&mut self, key: &str) -> Result<Option<String>, Refusal> {
        match self.required(key)? {
            Value::Null => Ok(None),
            Value::String(text) => Ok(Some(text.clone())),
            other => Err(Refusal::new(format!(
                "{} field {key:?} must be a string or null",
                self.what
            ))
            .with_evidence(format!("found: {}", kind_of(other)))),
        }
    }

    /// Name every field nobody took, so an unknown field cannot hide behind a valid record.
    fn finish(self) -> Result<(), Refusal> {
        let unknown: Vec<&String> = self
            .object
            .keys()
            .filter(|key| !self.used.contains(*key))
            .collect();
        if unknown.is_empty() {
            return Ok(());
        }
        let mut refusal = Refusal::new(format!(
            "{} has {} unknown field{}",
            self.what,
            unknown.len(),
            if unknown.len() == 1 { "" } else { "s" }
        ));
        for key in unknown {
            refusal = refusal.with_evidence(format!("unknown field: {key:?}"));
        }
        Err(refusal.with_evidence(format!("{} fields: {}", self.what, self.field_list())))
    }

    fn field_list(&self) -> String {
        let mut keys: Vec<&str> = self.object.keys().map(String::as_str).collect();
        keys.sort();
        keys.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::{json, Value};

    use super::*;
    use crate::canonical::{encode, parse};

    const ID: &str = "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp";
    const OTHER: &str = "zvynlyossromryrnolqmnryrsowlmpuz";
    const HEAD: &str = "qonutznvlyssluxyzysswxltlztxlwro";
    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const PIN_HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn decision() -> Record {
        Record::new(
            BTreeMap::from([("src/store.rs".to_string(), HASH.to_string())]),
            ID,
            Kind::Decision,
            "text",
            Some(format!("rationale/{ID}.md")),
            "Store the graph in plain files",
            vec![],
            vec![],
        )
        .unwrap()
    }

    fn connector() -> Record {
        Record::new(
            BTreeMap::new(),
            OTHER,
            Kind::Connector,
            "ears",
            None,
            "Check the store layout",
            vec![Pin::new(HEAD, PIN_HASH)],
            vec![Pin::new(ID, PIN_HASH)],
        )
        .unwrap()
    }

    fn result_error<T>(result: Result<T, Refusal>) -> Refusal {
        match result {
            Ok(_) => panic!("expected a refusal"),
            Err(error) => error,
        }
    }

    fn names(error: &Refusal, needle: &str) {
        let all = format!("{}\n{}", error.reason, error.evidence.join("\n"));
        assert!(all.contains(needle), "no {needle:?} in {error}");
    }

    #[test]
    fn pretty_parse_from_value_pretty_is_a_fixed_point() {
        let mut with_claims = decision();
        with_claims.claims.insert("src/a.rs".into(), "b".repeat(64));
        for record in [decision(), connector(), with_claims] {
            let pretty = record.pretty().unwrap();
            let parsed = Record::from_value(&parse(pretty.as_bytes()).unwrap()).unwrap();
            assert_eq!(parsed, record);
            assert_eq!(parsed.pretty().unwrap(), pretty);
            assert_eq!(
                parsed.digest(b"prose\n").unwrap(),
                record.digest(b"prose\n").unwrap()
            );
        }
    }

    #[test]
    fn reformatting_the_json_leaves_the_digest_alone() {
        let record = decision();
        let base = record.digest(b"prose\n").unwrap();
        let pretty = record.pretty().unwrap();
        let compact = encode(&record.to_value().unwrap()).unwrap();
        let reindented: String = pretty.lines().map(|line| format!("    {line}\n")).collect();
        let shuffled = json!({
            "type": "text",
            "title": "Store the graph in plain files",
            "rationale": format!("rationale/{ID}.md"),
            "kind": "decision",
            "id": ID,
            "claims": { "src/store.rs": HASH },
        });
        for text in [pretty.as_str(), compact.as_str(), reindented.as_str()] {
            let from_text = Record::from_value(&parse(text.as_bytes()).unwrap()).unwrap();
            assert_eq!(from_text.digest(b"prose\n").unwrap(), base);
        }
        assert_eq!(
            Record::from_value(&shuffled)
                .unwrap()
                .digest(b"prose\n")
                .unwrap(),
            base
        );
    }

    #[test]
    fn each_single_field_edit_moves_the_digest() {
        let base = decision();
        let mut digests = vec![base.digest(b"prose\n").unwrap()];

        let mut retitled = base.clone();
        retitled.title.push('!');
        digests.push(retitled.digest(b"prose\n").unwrap());

        let mut retyped = base.clone();
        retyped.kind_type = "review-criteria".into();
        digests.push(retyped.digest(b"prose\n").unwrap());

        let mut reclaimed = base.clone();
        reclaimed.claims.insert("src/a.rs".into(), HASH.into());
        digests.push(reclaimed.digest(b"prose\n").unwrap());

        let mut rerationaled = base.clone();
        rerationaled.rationale = Some(format!("rationale/{ID}.txt"));
        digests.push(rerationaled.digest(b"prose\n").unwrap());

        let mut repinned = connector();
        repinned.head[0].at = "b".repeat(64);
        digests.push(repinned.digest(b"").unwrap());
        digests.push(connector().digest(b"").unwrap());

        digests.push(base.digest(b"other prose\n").unwrap());
        let unique: BTreeSet<&String> = digests.iter().collect();
        assert_eq!(unique.len(), digests.len(), "digests must not collide");
    }

    #[test]
    fn unknown_fields_are_refused_by_name_and_full_field_set_is_always_emitted() {
        let mut value = decision().to_value().unwrap();
        value
            .as_object_mut()
            .unwrap()
            .insert("supersedes".into(), json!([]));
        names(&result_error(Record::from_value(&value)), "supersedes");

        for record in [decision(), connector()] {
            let emitted = record.to_value().unwrap();
            let keys: BTreeSet<&String> = emitted.as_object().unwrap().keys().collect();
            let expected: BTreeSet<String> = match record.kind {
                Kind::Decision => ["claims", "id", "kind", "rationale", "title", "type"]
                    .iter()
                    .map(|key| (*key).to_string())
                    .collect(),
                Kind::Connector => [
                    "claims",
                    "head",
                    "id",
                    "kind",
                    "rationale",
                    "tail",
                    "title",
                    "type",
                ]
                .iter()
                .map(|key| (*key).to_string())
                .collect(),
            };
            assert_eq!(keys, expected.iter().collect());
            assert!(emitted["claims"].is_object());
        }

        let mut no_rationale = decision().to_value().unwrap();
        no_rationale["rationale"] = Value::Null;
        let parsed = Record::from_value(&no_rationale).unwrap();
        assert_eq!(parsed.rationale, None);
        assert_eq!(parsed.to_value().unwrap()["rationale"], Value::Null);
    }

    #[test]
    fn pins_are_validated_not_sorted_silently_and_unpinned_is_reported() {
        let unsorted = result_error(Record::new(
            BTreeMap::new(),
            OTHER,
            Kind::Connector,
            "ears",
            None,
            "A check",
            vec![Pin::new(HEAD, PIN_HASH), Pin::new(ID, PIN_HASH)],
            vec![Pin::new(HEAD, PIN_HASH)],
        ));
        names(&unsorted, "head");

        let repeated = result_error(Record::new(
            BTreeMap::new(),
            OTHER,
            Kind::Connector,
            "ears",
            None,
            "A check",
            vec![Pin::new(HEAD, PIN_HASH), Pin::new(HEAD, PIN_HASH)],
            vec![Pin::new(ID, PIN_HASH)],
        ));
        names(&repeated, HEAD);

        let mut hand_written = connector_value();
        hand_written["head"][0]["at"] = json!("current");
        let loaded = Record::from_value(&hand_written).unwrap();
        names(&result_error(loaded.validate()), HEAD);
        assert_eq!(
            loaded.to_value().unwrap()["head"][0]["at"],
            json!("current")
        );
        let reparsed =
            Record::from_value(&parse(loaded.pretty().unwrap().as_bytes()).unwrap()).unwrap();
        assert_eq!(reparsed.digest(b"").unwrap(), loaded.digest(b"").unwrap());
    }

    fn connector_value() -> Value {
        connector().to_value().unwrap()
    }

    #[test]
    fn claim_and_rationale_rules_refuse_by_name() {
        names(&result_error(check_claim_key("")), "empty");
        names(&result_error(check_claim_key("src/a.rs#line-2")), "#line-2");
        names(&result_error(check_claim_key("src/a\n.rs")), "src/a");
        for path in [
            "other/x.md",
            "/rationale/x",
            "./rationale/x",
            "rationale/../x",
        ] {
            names(&result_error(check_rationale_path(path)), path);
        }
        for path in ["rationale/x.md", "rationale/x", "rationale/sub/x.tla"] {
            check_rationale_path(path).unwrap();
        }
    }
}
