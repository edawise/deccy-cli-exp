//! `deccy init [path]`: claim a store directory once and report the VCS that can be read from
//! it. Nothing is configured and nothing outside the store's `.deccy/` is written: the exclusive
//! `mkdir` in [`store::init`] is the whole lock, and a second `init` is a refusal naming that
//! directory.
//!
//! The VCS line is a fact about what is present, not a dependency: `vcs jj`, `vcs git` or
//! `vcs none`, the same word that appears under the `vcs` key in the JSON envelope. Detection
//! happens at the store root (the optional path), never at an ancestor, so two stores can honestly
//! disagree about what they can see.

use std::env;
use std::ffi::OsString;
use std::path::Path;

use serde_json::Value;

use crate::flags::{Alias, Flags, COMMON};
use crate::refusal::Refusal;
use crate::store;
use crate::vcs;
use crate::Reply;

/// `init` takes no valued flags; `--help` and `--json` are the two switches it accepts.
const VALUED: &[&str] = &[];
const SWITCHES: &[&str] = &["help", "json"];

/// Short spellings for this verb's flags; help reads the same table.
pub const SHORT: &[Alias] = COMMON;

/// Create the store at `path` (or here), then answer with the one VCS fact.
pub fn run(args: &[String]) -> Result<Reply, Refusal> {
    let flags = Flags::parse_with_aliases(args, VALUED, SWITCHES, SHORT)?;
    if flags.has("help") {
        return Ok(Reply::help("init").line("usage: deccy init [path]"));
    }
    let root = match flags.positionals() {
        [] => Path::new("."),
        [path] => Path::new(path),
        [_, extra, ..] => {
            return Err(Refusal::new("init takes at most one path")
                .with_evidence(format!("unexpected path: {extra:?}"))
                .with_evidence("usage: deccy init [path]"))
        }
    };

    store::init(root)?;

    let path = match env::var_os("PATH") {
        Some(path) => path,
        None => OsString::new(),
    };
    let backend = vcs::detect(root, &path);
    let name = backend.as_str();
    Ok(Reply::new("init")
        .line(format!("vcs {name}"))
        .fact("vcs", Value::String(name.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn init_accepts_help_and_json_and_refuses_an_unknown_flag_with_the_list() {
        let flags = Flags::parse(&args(&["--help", "--json"]), VALUED, SWITCHES)
            .expect("both switches belong to init");
        assert!(flags.has("help"));
        assert!(flags.has("json"));

        let refusal = Flags::parse(&args(&["--bogus"]), VALUED, SWITCHES)
            .expect_err("an unknown flag is refused");
        let text = format!("{}\n{}", refusal.reason, refusal.evidence.join("\n"));
        assert!(text.contains("--bogus"), "{refusal}");
        assert!(text.contains("--help"), "{refusal}");
        assert!(text.contains("--json"), "{refusal}");
        assert!(
            !text.contains("--claim"),
            "init's accepted list is its own: {refusal}"
        );
        assert!(
            text.contains("flags here:"),
            "the list is named as such: {refusal}"
        );
    }

    #[test]
    fn help_is_an_answer_not_a_store_write() {
        let reply = run(&args(&["--help"])).expect("help");
        let text = crate::render_reply(reply, false).expect("render help");
        assert_eq!(text, "usage: deccy init [path]\n");
    }

    #[test]
    fn a_second_positional_is_refused_by_name_before_store_init() {
        let refusal = match run(&args(&["one", "two"])) {
            Ok(_) => panic!("init takes at most one path"),
            Err(error) => error,
        };
        assert!(format!("{refusal}").contains("two"), "{refusal}");
    }
}
