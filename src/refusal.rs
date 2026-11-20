//! A refusal is the only way a verb says no: a reason naming the offending thing, plus the
//! evidence a reader needs to fix it. It renders as one `deccy: …` line followed by indented
//! evidence lines, and as `{"ok":false,"error":…,"evidence":[…]}` under `--json`. Building or
//! rendering one never panics — refusing is a normal answer, not a fault.
//!
//! Decision: utkrlvqzuywrmpqwmolukvuwvuqlnnmx — Name the offending value and write nothing when refusing.

use std::ffi::OsStr;
use std::fmt;

use serde_json::{Map, Value};

/// Why an action was refused, and what the refusal is based on. Rendering never invents a second
/// prefix or a trailing newline, so a verb can print the display form verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub reason: String,
    pub evidence: Vec<String>,
}

impl Refusal {
    /// Begin a refusal whose reason names the offending value or flag; adding evidence is optional.
    pub fn new(reason: impl Into<String>) -> Self {
        Refusal {
            reason: reason.into(),
            evidence: Vec::new(),
        }
    }

    /// Attach one evidence line; call repeatedly for an ordered list.
    pub fn with_evidence(mut self, evidence: impl Into<String>) -> Self {
        self.evidence.push(evidence.into());
        self
    }

    /// The machine form used by the `--json` envelope: failure, reason, and the evidence verbatim.
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("ok".to_string(), Value::Bool(false));
        map.insert("error".to_string(), Value::String(self.reason.clone()));
        map.insert(
            "evidence".to_string(),
            Value::Array(self.evidence.iter().cloned().map(Value::String).collect()),
        );
        Value::Object(map)
    }
}

/// Refuse an environment override whose bytes are not UTF-8: name the variable and show the
/// offending bytes Debug-escaped, so the reader can see exactly what the environment held.
pub fn non_utf8_override(name: &str, value: &OsStr) -> Refusal {
    Refusal::new(format!("{name} is not valid UTF-8"))
        .with_evidence(format!("{name}={value:?}"))
        .with_evidence("an override must be valid UTF-8; it is never replaced by an ambient value")
}

/// Refuse an override that is *set* but empty or whitespace-only. The value is shown quoted, and
/// the remedy is to unset the variable: an empty override is invalid, never a quiet return to the
/// ambient value.
pub fn empty_override(name: &str, value: &str) -> Refusal {
    let reason = if value.is_empty() {
        format!("{name} is empty")
    } else {
        format!("{name} is only whitespace")
    };
    Refusal::new(reason)
        .with_evidence(format!("{name}={value:?}"))
        .with_evidence(format!(
            "an empty override is invalid, not absent; unset {name} to fall back"
        ))
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "deccy: {}", self.reason)?;
        for line in &self.evidence {
            write!(f, "\n  {line}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_reason_then_indented_evidence() {
        let refusal = Refusal::new("unknown flag --nope").with_evidence("flags here: --help");
        assert_eq!(
            refusal.to_string(),
            "deccy: unknown flag --nope\n  flags here: --help"
        );
    }

    #[test]
    fn reason_only_renders_no_trailing_newline() {
        assert_eq!(
            Refusal::new("no verb given").to_string(),
            "deccy: no verb given"
        );
    }

    #[test]
    fn a_non_utf8_override_is_named_with_debug_escaped_bytes() {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let refusal = non_utf8_override("DECCY_ID_SEED", OsStr::from_bytes(b"\xff"));
            assert!(refusal.reason.contains("DECCY_ID_SEED"), "{refusal}");
            assert!(refusal.reason.contains("not valid UTF-8"), "{refusal}");
            assert!(
                refusal.evidence[0].contains("DECCY_ID_SEED=\"\\xFF\""),
                "{refusal}"
            );
        }
    }

    #[test]
    fn an_empty_override_is_named_with_a_quoted_value() {
        let refusal = empty_override("DECCY_ID_SEED", "");
        assert!(refusal.reason.contains("DECCY_ID_SEED"), "{refusal}");
        assert!(refusal.reason.contains("empty"), "{refusal}");
        assert_eq!(refusal.evidence[0], "DECCY_ID_SEED=\"\"");
        assert!(
            refusal.evidence[1].contains("unset DECCY_ID_SEED"),
            "{refusal}"
        );

        let blank = empty_override("DECCY_ID_SEED", "   ");
        assert!(blank.reason.contains("DECCY_ID_SEED"), "{blank}");
        assert_eq!(blank.evidence[0], "DECCY_ID_SEED=\"   \"");
    }

    #[test]
    fn json_form_carries_ok_false_and_evidence() {
        let value = Refusal::new("ambiguous prefix zyxv")
            .with_evidence("candidate zyxv0000000000000000000000aaaa")
            .to_value();
        assert_eq!(value["ok"], Value::Bool(false));
        assert_eq!(
            value["error"],
            Value::String("ambiguous prefix zyxv".into())
        );
        assert_eq!(value["evidence"].as_array().map(Vec::len), Some(1));
    }
}
