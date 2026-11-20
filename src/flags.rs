//! Hand-rolled argument parsing: `--key value` and `--key=value` collect into one ordered value
//! list, `--switch` into a boolean set, and everything else into positionals, with `--` ending
//! flag parsing. The parser owns syntax only — the verb passes the names it accepts, so an
//! unaccepted flag is refused by name instead of being silently absorbed into a positional. There
//! are no one-letter flags: every flag is a long word the help text names, so a short token such as
//! `-m` is refused as an unknown flag rather than guessed at.
//!
//! A separate value is a value only when it does not start with `--`: `--title --json` is a
//! missing title, not a title of `--json`, and `--json` stays a switch for the verb to see.
//! An inline `--title=--json` is explicit and is accepted. The global `--json` pre-scan in
//! `lib.rs` strips only tokens before the verb word and then re-inserts one switch into the
//! verb's argv (before any `--`), so a verb sees exactly the switch it would have seen after its
//! own name and never has to consult an ambient flag.
//!
//! Decision: qonutznvlyssluxyzysswxltlztxlwro — Parse flags by hand and refuse an unknown one by name.

use crate::refusal::Refusal;

/// The syntax-only result of parsing one verb's argv: ordered values, switches and positionals.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Flags {
    values: Vec<(String, String)>,
    switches: Vec<String>,
    positionals: Vec<String>,
}

impl Flags {
    /// Parse argv against the names this verb accepts, refusing unknown flags by name, a missing
    /// value, a value that is actually the next flag, or a value attached to a switch. `--` makes
    /// every following token a positional.
    pub fn parse(args: &[String], valued: &[&str], switches: &[&str]) -> Result<Flags, Refusal> {
        let mut flags = Flags::default();
        let mut index = 0;
        let mut literal = false;
        while index < args.len() {
            let argument = &args[index];
            index += 1;
            if literal || !argument.starts_with('-') || argument == "-" {
                flags.positionals.push(argument.clone());
                continue;
            }
            if argument == "--" {
                literal = true;
                continue;
            }
            let (name, inline) = match argument.strip_prefix("--") {
                Some(body) => match body.split_once('=') {
                    Some((name, value)) => (name.to_string(), Some(value.to_string())),
                    None => (body.to_string(), None),
                },
                None => {
                    return Err(Refusal::new(format!("unknown flag {argument}"))
                        .with_evidence("flags are written --name or --name=value")
                        .with_evidence(accepted(valued, switches)))
                }
            };
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_lowercase() || c == '-') {
                return Err(Refusal::new(format!("unknown flag {argument}"))
                    .with_evidence("flag names are lowercase words, e.g. --json")
                    .with_evidence(accepted(valued, switches)));
            }
            let name = name.as_str();
            if switches.contains(&name) {
                if inline.is_some() {
                    return Err(Refusal::new(format!("flag --{name} takes no value"))
                        .with_evidence(format!("write --{name}, not --{name}=…")));
                }
                flags.switches.push(name.to_string());
            } else if valued.contains(&name) {
                match inline {
                    Some(value) => flags.values.push((name.to_string(), value)),
                    None => match args.get(index) {
                        Some(value) if value.starts_with("--") => {
                            return Err(Refusal::new(format!("flag --{name} needs a value"))
                                .with_evidence(format!(
                                    "next token {value:?} is a flag, not a value"
                                ))
                                .with_evidence(format!(
                                    "write --{name} <value> or --{name}=<value>"
                                )));
                        }
                        Some(value) => {
                            flags.values.push((name.to_string(), value.clone()));
                            index += 1;
                        }
                        None => {
                            return Err(Refusal::new(format!("flag --{name} needs a value"))
                                .with_evidence(format!(
                                    "write --{name} <value> or --{name}=<value>"
                                )));
                        }
                    },
                }
            } else {
                return Err(Refusal::new(format!("unknown flag --{name}"))
                    .with_evidence(accepted(valued, switches)));
            }
        }
        Ok(flags)
    }

    /// Last value wins, like every CLI that allows a flag to be repeated.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// Every value in the order it was written; `--claim a --claim b` is a list, not a mistake.
    pub fn values(&self, name: &str) -> Vec<&str> {
        self.values
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .collect()
    }

    /// Whether a switch was written; repeating one is harmless.
    pub fn has(&self, name: &str) -> bool {
        self.switches.iter().any(|switch| switch == name)
    }

    /// Non-flag tokens and everything after `--`, in argv order.
    pub fn positionals(&self) -> &[String] {
        &self.positionals
    }
}

fn accepted(valued: &[&str], switches: &[&str]) -> String {
    let mut names: Vec<String> = valued
        .iter()
        .chain(switches.iter())
        .map(|name| format!("--{name}"))
        .collect();
    if names.is_empty() {
        return "this verb takes no flags".to_string();
    }
    names.sort();
    format!("flags here: {}", names.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn separate_value_and_inline_value_agree() {
        let separate = Flags::parse(&args(&["--claim", "a.md"]), &["claim"], &[]).unwrap();
        let inline = Flags::parse(&args(&["--claim=a.md"]), &["claim"], &[]).unwrap();
        assert_eq!(separate.value("claim"), Some("a.md"));
        assert_eq!(inline.value("claim"), Some("a.md"));
    }

    #[test]
    fn repeated_flags_are_collected_in_order() {
        let flags = Flags::parse(
            &args(&["--claim", "a", "--claim=b", "--claim", "c"]),
            &["claim"],
            &[],
        )
        .unwrap();
        assert_eq!(flags.values("claim"), vec!["a", "b", "c"]);
        assert_eq!(flags.value("claim"), Some("c"));
    }

    #[test]
    fn switches_and_positionals_coexist() {
        let flags = Flags::parse(&args(&["one", "--json", "two"]), &[], &["json"]).unwrap();
        assert!(flags.has("json"));
        assert!(!flags.has("nope"));
        assert_eq!(flags.positionals(), ["one".to_string(), "two".to_string()]);
    }

    #[test]
    fn unknown_flags_are_refused_by_name_with_the_accepted_list() {
        let refusal = Flags::parse(&args(&["--nope"]), &["claim"], &["json"]).unwrap_err();
        assert!(refusal.reason.contains("--nope"), "{refusal}");
        assert!(refusal.evidence.iter().any(|line| line.contains("--claim")));
        assert!(refusal.evidence.iter().any(|line| line.contains("--json")));
        let none = Flags::parse(&args(&["--nope"]), &[], &[]).unwrap_err();
        assert!(none.evidence.iter().any(|line| line.contains("no flags")));
    }

    #[test]
    fn missing_values_and_valued_switches_are_refused() {
        let missing = Flags::parse(&args(&["--claim"]), &["claim"], &[]).unwrap_err();
        assert!(missing.reason.contains("--claim"), "{missing}");
        assert!(missing.reason.contains("needs a value"), "{missing}");
        let valued = Flags::parse(&args(&["--json=1"]), &[], &["json"]).unwrap_err();
        assert!(valued.reason.contains("--json"), "{valued}");
        assert!(valued.reason.contains("takes no value"), "{valued}");
    }

    #[test]
    fn a_separate_value_never_consumes_a_following_flag_token() {
        for following in ["--json", "--"] {
            let refusal =
                Flags::parse(&args(&["--title", following]), &["title"], &["json"]).unwrap_err();
            assert!(
                refusal.reason.contains("--title needs a value"),
                "{refusal}"
            );
            assert!(
                refusal.evidence.iter().any(|line| line.contains(following)),
                "{refusal}"
            );
        }
        let inline = Flags::parse(&args(&["--title=--json"]), &["title"], &["json"]).unwrap();
        assert_eq!(inline.value("title"), Some("--json"));
        let single_dash = Flags::parse(&args(&["--title", "-x"]), &["title"], &[]).unwrap();
        assert_eq!(single_dash.value("title"), Some("-x"));
    }

    #[test]
    fn double_dash_ends_flag_parsing() {
        let flags = Flags::parse(&args(&["--", "--json", "-m"]), &[], &["json"]).unwrap();
        assert!(!flags.has("json"));
        assert_eq!(
            flags.positionals(),
            ["--json".to_string(), "-m".to_string()]
        );
    }

    #[test]
    fn a_bare_dash_is_a_positional() {
        let flags = Flags::parse(&args(&["-"]), &[], &[]).unwrap();
        assert_eq!(flags.positionals(), ["-".to_string()]);
    }

    #[test]
    fn one_letter_flags_are_unknown_rather_than_aliases() {
        for bad in ["-n", "-nn", "-n=why", "-x"] {
            let refusal = Flags::parse(&args(&[bad, "why"]), &["note"], &[]).unwrap_err();
            assert!(refusal.reason.contains("unknown flag"), "{bad}: {refusal}");
            assert!(refusal.reason.contains(bad), "{bad}: {refusal}");
            assert!(
                refusal.evidence.iter().any(|line| line.contains("--note")),
                "{bad}: {refusal}"
            );
        }
        let literal = Flags::parse(&args(&["--", "-m"]), &["note"], &[]).unwrap();
        assert_eq!(literal.positionals(), ["-m".to_string()]);
    }
}
