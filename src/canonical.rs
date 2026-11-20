//! Canonical JSON and domain-separated BLAKE3: object keys sorted bytewise, no insignificant
//! whitespace, UTF-8, floats refused — so equal values always hash equally, on every machine.
//! Records hash under `deccy-node\n`, file contents under `deccy-blob\n`, and seeded ids under
//! `deccy-id\n`; one kind can never be mistaken for another that happens to hold the same bytes.
//!
//! Reading is as strict as writing: [`parse`] refuses duplicate keys, floats and trailing bytes,
//! because a JSON reader that silently keeps the last duplicate can turn one object into two
//! values — exactly the drift the fixed encoding exists to prevent. A node digest is additionally
//! length-framed: the canonical record and the rationale bytes cannot be re-split into a different
//! pair with the same digest.
//!
//! Decision: tyrymultlnuvpoylkkxzwqqtlyyxkuku — Hash with BLAKE3 under one domain per object kind.

use std::collections::BTreeSet;
use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};

use crate::refusal::Refusal;

/// The domain for file-content digests; a blob hash never names a record.
pub const DOMAIN_BLOB: &[u8] = b"deccy-blob\n";
/// The domain for node digests; framing keeps record bytes and rationale bytes distinct.
pub const DOMAIN_NODE: &[u8] = b"deccy-node\n";
/// The domain for seeded id candidates; changing it would reseed every deterministic id.
pub const DOMAIN_ID: &[u8] = b"deccy-id\n";

/// Encode a value compactly with bytewise-sorted keys, refusing floats rather than rounding them:
/// two runtimes that disagree about `0.1` must fail here, not silently produce two digests.
pub fn encode(value: &Value) -> Result<String, Refusal> {
    let mut out = String::new();
    write_value(value, &mut out)?;
    Ok(out)
}

/// Parse strict JSON, refusing duplicate keys, floats and trailing bytes: a plain `Value` would
/// keep the last duplicate and round the float, so a record could say two different things.
pub fn parse(bytes: &[u8]) -> Result<Value, Refusal> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let strict = Strict::deserialize(&mut deserializer)
        .map_err(|error| not_strict(&format!("{error}"), bytes))?;
    deserializer
        .end()
        .map_err(|error| not_strict(&format!("trailing content: {error}"), bytes))?;
    Ok(strict.0)
}

fn not_strict(cause: &str, bytes: &[u8]) -> Refusal {
    let shown: String = String::from_utf8_lossy(bytes).chars().take(80).collect();
    Refusal::new("JSON is not strict JSON")
        .with_evidence(format!("cause: {cause}"))
        .with_evidence(format!("input: {shown:?}"))
        .with_evidence(
            "duplicate keys and floating-point numbers are refused; integers and strings are exact",
        )
}

/// A `serde` deserializer for [`Value`] that keeps every object key and rejects the two shapes a
/// plain `serde_json::Value` quietly normalises: repeated keys and floats.
struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Strict, D::Error> {
        deserializer.deserialize_any(StrictVisitor)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Strict;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value without duplicate keys or floats")
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Strict, E> {
        Ok(Strict(Value::Bool(value)))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Strict, E> {
        Ok(Strict(Value::Number(value.into())))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Strict, E> {
        Ok(Strict(Value::Number(value.into())))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Strict, E> {
        Err(E::custom(format!(
            "floating-point number {value} is refused; use an integer or a string"
        )))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Strict, E> {
        Ok(Strict(Value::String(value.to_string())))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Strict, E> {
        Ok(Strict(Value::String(value)))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Strict, E> {
        Ok(Strict(Value::Null))
    }

    fn visit_none<E: de::Error>(self) -> Result<Strict, E> {
        Ok(Strict(Value::Null))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Strict, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = sequence.next_element::<Strict>()? {
            items.push(item.0);
        }
        Ok(Strict(Value::Array(items)))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Strict, A::Error> {
        let mut object = Map::new();
        let mut seen = BTreeSet::new();
        while let Some((key, value)) = entries.next_entry::<String, Strict>()? {
            if !seen.insert(key.clone()) {
                return Err(de::Error::custom(format!("duplicate key {key:?}")));
            }
            object.insert(key, value.0);
        }
        Ok(Strict(Value::Object(object)))
    }
}

fn write_value(value: &Value, out: &mut String) -> Result<(), Refusal> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => {
            if let Some(signed) = number.as_i64() {
                out.push_str(&signed.to_string());
            } else if let Some(unsigned) = number.as_u64() {
                out.push_str(&unsigned.to_string());
            } else {
                return Err(Refusal::new("canonical JSON has no floats")
                    .with_evidence(format!("offending number: {number}"))
                    .with_evidence("use an integer, or a string for exact decimals"));
            }
        }
        Value::String(text) => write_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_string(key, out);
                out.push(':');
                if let Some(inner) = map.get(key.as_str()) {
                    write_value(inner, out)?;
                }
            }
            out.push('}');
        }
    }
    Ok(())
}

/// Escape exactly what JSON requires and nothing else: `\/` stays `/`, `\u` only for control
/// characters, so non-ASCII text is emitted as the UTF-8 it already is.
fn write_string(text: &str, out: &mut String) {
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

/// BLAKE3-256 of `domain || bytes`, lowercase hex, so identical bytes under different domains
/// never name the same thing.
pub fn digest(domain: &[u8], bytes: &[u8]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain);
    hasher.update(bytes);
    hasher.finalize().to_hex().to_string()
}

/// Hash file bytes under the blob domain: claim values and drift checks use this, never a node
/// digest, so a file holding a JSON record cannot be confused with that record's node.
pub fn blob_digest(bytes: &[u8]) -> String {
    digest(DOMAIN_BLOB, bytes)
}

/// Hash a canonical record and its rationale bytes under the node domain, length-framed so the
/// same bytes cannot be re-split into a different `(record, rationale)` pair with this digest.
pub fn node_digest(canonical_record: &str, rationale: &[u8]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(DOMAIN_NODE);
    hasher.update(&(canonical_record.len() as u64).to_le_bytes());
    hasher.update(canonical_record.as_bytes());
    hasher.update(rationale);
    hasher.finalize().to_hex().to_string()
}

/// Whether `text` is a digest exactly: 64 lowercase hex characters, no padding and no uppercase,
/// so it is also safe to use as a path component.
pub fn is_hash(text: &str) -> bool {
    text.len() == 64
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn keys_are_sorted_bytewise_and_compact() {
        let value = json!({"b": 2, "a": 1, "é": 3, "Z": 4});
        assert_eq!(encode(&value).unwrap(), r#"{"Z":4,"a":1,"b":2,"é":3}"#);
    }

    #[test]
    fn nested_values_are_sorted_at_every_depth() {
        let value = json!({"z": [{"y": null, "x": false}], "a": {"d": "s", "c": 0}});
        assert_eq!(
            encode(&value).unwrap(),
            r#"{"a":{"c":0,"d":"s"},"z":[{"x":false,"y":null}]}"#
        );
    }

    #[test]
    fn strings_escape_only_what_json_requires() {
        let value = json!({"k": "a/b \"q\" \\ \n\t\u{1} é"});
        assert_eq!(
            encode(&value).unwrap(),
            "{\"k\":\"a/b \\\"q\\\" \\\\ \\n\\t\\u0001 é\"}"
        );
        assert_eq!(encode(&json!("line\nfeed")).unwrap(), "\"line\\nfeed\"");
    }

    #[test]
    fn input_key_order_does_not_matter() {
        let first = encode(&json!({"a": 1, "b": 2})).unwrap();
        let second = encode(&json!({"b": 2, "a": 1})).unwrap();
        assert_eq!(first, second);
        assert_eq!(first, "{\"a\":1,\"b\":2}");
    }

    #[test]
    fn integers_are_exact_at_both_ends() {
        assert_eq!(encode(&json!(i64::MIN)).unwrap(), "-9223372036854775808");
        assert_eq!(encode(&json!(u64::MAX)).unwrap(), "18446744073709551615");
    }

    #[test]
    fn floats_are_refused_with_evidence_naming_the_number() {
        let refusal = encode(&json!({"ratio": 0.5})).unwrap_err();
        assert!(refusal.reason.contains("float"), "{refusal}");
        assert!(
            refusal.evidence.iter().any(|line| line.contains("0.5")),
            "{refusal}"
        );
        assert!(encode(&json!([1.5])).is_err());
        assert!(encode(&json!(1e100)).is_err());
    }

    #[test]
    fn parse_refuses_duplicate_keys_floats_and_trailing_bytes() {
        assert_eq!(
            parse(br#"{"a":1,"b":[true,null,"x"]}"#).unwrap(),
            json!({"a": 1, "b": [true, null, "x"]})
        );

        let duplicate = parse(br#"{"a":1,"a":2}"#).unwrap_err();
        assert!(duplicate.reason.contains("strict JSON"), "{duplicate}");
        assert!(
            duplicate
                .evidence
                .iter()
                .any(|line| line.contains("duplicate key \"a\"")),
            "{duplicate}"
        );

        let float = parse(br#"{"a":0.5}"#).unwrap_err();
        assert!(
            float
                .evidence
                .iter()
                .any(|line| line.contains("floating-point") && line.contains("0.5")),
            "{float}"
        );

        let trailing = parse(b"{} {}").unwrap_err();
        assert!(
            trailing
                .evidence
                .iter()
                .any(|line| line.contains("trailing")),
            "{trailing}"
        );
        assert!(
            trailing.evidence.iter().any(|line| line.contains("{} {}")),
            "{trailing}"
        );
        assert!(parse(b"").is_err());
        assert_eq!(
            parse(br#"{"n":-9223372036854775808}"#).unwrap(),
            json!({"n": i64::MIN})
        );
        assert_eq!(
            parse("{\"k\":\"é\"}".as_bytes()).unwrap(),
            json!({"k": "é"})
        );
    }

    #[test]
    fn strictness_applies_inside_nested_values_and_to_large_integers() {
        assert!(parse(br#"{"outer":{"a":1,"a":2}}"#).is_err());
        assert!(parse(br#"[{"ratio":1.0}]"#).is_err());
        assert!(parse(b"1e100").is_err());
        assert_eq!(
            parse(br#"{"n":18446744073709551615}"#).unwrap(),
            json!({"n": u64::MAX})
        );
    }

    #[test]
    fn is_hash_accepts_only_64_lowercase_hex_characters() {
        assert!(is_hash(&"a".repeat(64)));
        assert!(is_hash(&"0123456789abcdef".repeat(4)));
        assert!(!is_hash(&"A".repeat(64)));
        assert!(!is_hash(&"a".repeat(63)));
        assert!(!is_hash(&"a".repeat(65)));
        assert!(!is_hash(&format!("{}g", "a".repeat(63))));
        assert!(!is_hash(""));
    }

    #[test]
    fn blob_digest_matches_an_independent_blake3_golden() {
        // Computed by a throwaway program using the blake3 crate directly on `deccy-blob\n || bytes`.
        assert_eq!(
            blob_digest(b""),
            "b6aa9f3c176c3240c3f6eba3f3880e00d157e0d0c4388b7685e06faaccbfa630"
        );
        assert_eq!(
            blob_digest(b"hello\n"),
            "464a7a2c18378dcb121af749d4bee2be1e2b288edae971acf1849b920b5cd9a3"
        );
        assert!(is_hash(&blob_digest(b"")));
    }

    #[test]
    fn node_digest_matches_an_independent_length_framed_golden() {
        // Computed by the same throwaway program on
        // `deccy-node\n || u64le(len) || canonical || rationale`, with no code under test involved.
        assert_eq!(
            node_digest("{\"a\":1,\"b\":2}", b""),
            "e29de431d90d7655a51676ccd9f8a772f152935f870fffc1979e3523e6be72c2"
        );
        assert_eq!(
            node_digest("{\"a\":1,\"b\":2}", b"the prose\n"),
            "08a35ebf114c4442e23e80ab0e38b93cd7a173afd4fb80928086c15bffcbf5ec"
        );
        assert_eq!(
            node_digest("", b""),
            "33f35793e7c253335ac7fe3321ac1ac66edd33830261042c10f1bf59bd567270"
        );
    }

    #[test]
    fn length_framing_blocks_resplitting_the_same_concatenated_bytes() {
        // Both pairs hash the bytes `12`, but only the length prefix says where the record ends.
        // Goldens are from the throwaway crate that links nothing but blake3.
        assert_eq!(
            node_digest("1", b"2"),
            "c2485cc5d018b1091faba8b92335b581b23810bb5ccb0b245b79560f9798e7a4"
        );
        assert_eq!(
            node_digest("12", b""),
            "8130523fb8f59759b3b44c477609be65cee2459a1e4e4e785a2364d190fdb8d7"
        );
        assert_ne!(node_digest("1", b"2"), node_digest("12", b""));
    }

    #[test]
    fn a_real_record_digest_is_a_golden_and_is_not_a_blob_digest() {
        let record = "{\"claims\":{},\"id\":\"zyxwvutsrqponmlkzyxwvutsrqponmlk\",\"kind\":\"decision\",\"rationale\":null,\"title\":\"Put the store's objects in plain files behind a trait\",\"type\":\"text\"}";
        assert_eq!(
            node_digest(record, b""),
            "e594f59a34a34ca41be9d646441a2acb2006632893c2331390344524202e019b"
        );
        assert_eq!(
            node_digest(record, b"rationale prose\n"),
            "842e39dc0814db327c901ee3a163b392d0ea479c356e1a536199c03ed1cf8991"
        );
        assert_eq!(
            node_digest(record, b"a different prose\n"),
            "52af776acd804f226278c2f8e27c51313aa57a00c3686e819fc96cfedd240181"
        );
        assert_eq!(
            blob_digest(record.as_bytes()),
            "90f25e697a120e0ae56b26b689f0f4b7443786cc283e61d818bd8a26f4906f8f"
        );
    }

    #[test]
    fn domains_and_rationales_separate_identical_input_bytes() {
        let bytes = b"{}";
        let blob = blob_digest(bytes);
        let node = node_digest("{}", b"");
        let id = digest(DOMAIN_ID, bytes);
        assert_ne!(blob, node);
        assert_ne!(node, id);
        assert_ne!(blob, id);
        assert_eq!(id, digest(DOMAIN_ID, b"{}"));

        let no_prose = node_digest("{\"a\":1,\"b\":2}", b"");
        let prose = node_digest("{\"a\":1,\"b\":2}", b"the prose\n");
        assert_ne!(
            no_prose, prose,
            "rationale-less and rationale-ful nodes differ"
        );
        assert_ne!(
            prose,
            node_digest("{\"a\":2,\"b\":1}", b"the prose\n"),
            "an edited record moves the digest"
        );
    }

    #[test]
    fn sorted_encode_is_what_the_node_digest_uses() {
        let unsorted = json!({"b": 2, "a": 1});
        assert_eq!(
            node_digest(&encode(&unsorted).unwrap(), b""),
            node_digest("{\"a\":1,\"b\":2}", b"")
        );
    }
}
