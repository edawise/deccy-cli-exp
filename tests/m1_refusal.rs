//! Milestone 1 contract for `deccy::refusal`.
//!
//! A refusal is the only way a verb says no. Its human form is exactly what `Display` produces:
//! `deccy: <reason>` followed by one `  <evidence>` line per item, with no trailing newline.
//! A verb prints that form and nothing else; the expected bytes are pinned here.

use std::ffi::OsString;

use deccy::ids::{self, seeded_candidate};
use deccy::refusal::Refusal;

#[test]
fn reason_only_renders_one_prefixed_line_with_no_trailing_newline() {
    let rendered = Refusal::new("no verb given").to_string();

    assert_eq!(rendered, "deccy: no verb given");
    assert!(!rendered.ends_with('\n'));
}

#[test]
fn one_evidence_line_is_indented_two_spaces() {
    let rendered = Refusal::new("unknown flag --nope")
        .with_evidence("flags here: --help")
        .to_string();

    assert_eq!(rendered, "deccy: unknown flag --nope\n  flags here: --help");
    assert!(!rendered.ends_with('\n'));
}

#[test]
fn several_evidence_lines_keep_their_order_and_two_space_indent() {
    let rendered = Refusal::new("ambiguous prefix zyx")
        .with_evidence("candidate zyx0000000000000000000000aaaa")
        .with_evidence("candidate zyx0000000000000000000000bbbb")
        .with_evidence("use the full id")
        .to_string();

    assert_eq!(
        rendered,
        concat!(
            "deccy: ambiguous prefix zyx\n",
            "  candidate zyx0000000000000000000000aaaa\n",
            "  candidate zyx0000000000000000000000bbbb\n",
            "  use the full id"
        )
    );
    assert!(!rendered.ends_with('\n'));
}

#[test]
fn display_is_the_complete_human_form_a_verb_prints() {
    let refusal = Refusal::new("node k... does not exist").with_evidence("look in .deccy/nodes/");

    // Formatting the value is the whole output: one prefix, one evidence line per item,
    // no extra decoration and no trailing newline for a verb to trim.
    let rendered = format!("{refusal}");
    assert_eq!(rendered, refusal.to_string());
    assert_eq!(rendered.matches("deccy:").count(), 1);
    assert_eq!(rendered.lines().count(), 2);
    assert_eq!(
        rendered.lines().collect::<Vec<_>>(),
        ["deccy: node k... does not exist", "  look in .deccy/nodes/"]
    );
    assert!(!rendered.ends_with('\n'));
}

#[test]
fn json_form_has_ok_false_the_reason_and_an_array_of_string_evidence() {
    let value = Refusal::new("ambiguous prefix zyx")
        .with_evidence("candidate zyx0000000000000000000000aaaa")
        .with_evidence("candidate zyx0000000000000000000000bbbb")
        .to_value();

    assert_eq!(value["ok"].as_bool(), Some(false));
    assert_eq!(value["error"].as_str(), Some("ambiguous prefix zyx"));

    let evidence = value["evidence"]
        .as_array()
        .expect("evidence is a JSON array");
    let strings: Vec<&str> = evidence
        .iter()
        .map(|item| item.as_str().expect("evidence items are strings"))
        .collect();
    assert_eq!(
        strings,
        [
            "candidate zyx0000000000000000000000aaaa",
            "candidate zyx0000000000000000000000bbbb",
        ]
    );
}

#[test]
fn json_form_has_an_empty_evidence_array_when_there_is_no_evidence() {
    let value = Refusal::new("no verb given").to_value();

    assert_eq!(value["ok"].as_bool(), Some(false));
    assert_eq!(value["error"].as_str(), Some("no verb given"));
    assert_eq!(value["evidence"].as_array().map(Vec::len), Some(0));
}

#[cfg(unix)]
#[test]
fn non_utf8_override_names_the_variable_and_debug_escapes_the_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let name = "DECCY_ID_SEED";
    let value = OsStr::from_bytes(b"\xff");
    let rendered = deccy::refusal::non_utf8_override(name, value).to_string();

    assert!(rendered.contains(name), "{rendered}");
    assert!(rendered.to_lowercase().contains("utf-8"), "{rendered}");

    let debug = format!("{value:?}");
    assert!(debug.contains("\\xFF"), "test setup: {debug}");
    assert!(rendered.contains(&format!("{name}={debug}")), "{rendered}");

    // The whole human form is pinned: one reason line and two evidence lines, no newline at end.
    assert_eq!(
        rendered,
        concat!(
            "deccy: DECCY_ID_SEED is not valid UTF-8\n",
            "  DECCY_ID_SEED=\"\\xFF\"\n",
            "  an override must be valid UTF-8; it is never replaced by an ambient value"
        )
    );
}

#[test]
fn empty_override_names_the_variable_quotes_the_value_and_says_to_unset_it() {
    for value in ["", "   ", "\t"] {
        let rendered = deccy::refusal::empty_override("DECCY_ID_SEED", value).to_string();

        assert!(rendered.contains("DECCY_ID_SEED"), "{rendered}");
        assert!(
            rendered.contains(&format!("DECCY_ID_SEED={value:?}")),
            "{rendered}"
        );
        assert!(rendered.to_lowercase().contains("unset"), "{rendered}");
    }

    // The quotation is literal and exact, including the empty value and the spaces.
    let empty = deccy::refusal::empty_override("DECCY_ID_SEED", "").to_string();
    assert!(empty.contains("DECCY_ID_SEED=\"\""), "{empty}");
    let blank = deccy::refusal::empty_override("DECCY_ID_SEED", "   ").to_string();
    assert!(blank.contains("DECCY_ID_SEED=\"   \""), "{blank}");

    // Byte-exact forms, so a change in the reason, the quoting or the evidence order is caught.
    for (value, expected) in [
        (
            "",
            concat!(
                "deccy: DECCY_ID_SEED is empty\n",
                "  DECCY_ID_SEED=\"\"\n",
                "  an empty override is invalid, not absent; unset DECCY_ID_SEED to fall back"
            ),
        ),
        (
            "   ",
            concat!(
                "deccy: DECCY_ID_SEED is only whitespace\n",
                "  DECCY_ID_SEED=\"   \"\n",
                "  an empty override is invalid, not absent; unset DECCY_ID_SEED to fall back"
            ),
        ),
        (
            "\t",
            concat!(
                "deccy: DECCY_ID_SEED is only whitespace\n",
                "  DECCY_ID_SEED=\"\\t\"\n",
                "  an empty override is invalid, not absent; unset DECCY_ID_SEED to fall back"
            ),
        ),
    ] {
        assert_eq!(
            deccy::refusal::empty_override("DECCY_ID_SEED", value).to_string(),
            expected
        );
    }
}

struct SeedEnvGuard(Option<OsString>);

impl Drop for SeedEnvGuard {
    fn drop(&mut self) {
        match &self.0 {
            Some(previous) => std::env::set_var("DECCY_ID_SEED", previous),
            None => std::env::remove_var("DECCY_ID_SEED"),
        }
    }
}

#[test]
fn seed_override_drives_new_id_and_never_falls_back_silently() {
    // One env-mutating test in this binary; the guard restores whatever the caller had set.
    let _guard = SeedEnvGuard(std::env::var_os("DECCY_ID_SEED"));

    std::env::remove_var("DECCY_ID_SEED");
    assert_eq!(ids::seed().unwrap(), None);
    let entropic = ids::new_id(|_| false).unwrap();
    assert_eq!(entropic.len(), ids::ID_LEN);
    assert!(entropic.bytes().all(|byte| ids::ALPHABET.contains(&byte)));

    std::env::set_var("DECCY_ID_SEED", "seed");
    assert_eq!(ids::seed().unwrap().as_deref(), Some("seed"));
    let first = seeded_candidate("seed", 0);
    let second = seeded_candidate("seed", 1);
    assert_eq!(ids::new_id(|_| false).unwrap(), first);
    assert_eq!(ids::new_id(|candidate| candidate == first).unwrap(), second);

    std::env::set_var("DECCY_ID_SEED", "");
    let empty = ids::seed().unwrap_err();
    assert_eq!(
        empty.to_string(),
        concat!(
            "deccy: DECCY_ID_SEED is empty\n",
            "  DECCY_ID_SEED=\"\"\n",
            "  an empty override is invalid, not absent; unset DECCY_ID_SEED to fall back"
        )
    );
    assert!(ids::new_id(|_| false).is_err());

    std::env::set_var("DECCY_ID_SEED", " \t ");
    let whitespace = ids::seed().unwrap_err();
    assert_eq!(
        whitespace.to_string(),
        concat!(
            "deccy: DECCY_ID_SEED is only whitespace\n",
            "  DECCY_ID_SEED=\" \\t \"\n",
            "  an empty override is invalid, not absent; unset DECCY_ID_SEED to fall back"
        )
    );
    assert!(ids::new_id(|_| false).is_err());

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        std::env::set_var("DECCY_ID_SEED", OsString::from_vec(b"\xff".to_vec()));
        let non_utf8 = ids::seed().unwrap_err();
        assert_eq!(
            non_utf8.to_string(),
            concat!(
                "deccy: DECCY_ID_SEED is not valid UTF-8\n",
                "  DECCY_ID_SEED=\"\\xFF\"\n",
                "  an override must be valid UTF-8; it is never replaced by an ambient value"
            )
        );
        assert!(ids::new_id(|_| false).is_err());
    }
}
