//! Milestone 6 contract: the verb table, the one `--json` envelope and the exit codes.
//!
//! Everything here is observed at the process boundary, through the built `deccy` binary. That is
//! the only place where stdout vs stderr, byte-for-byte equality, exit codes and broken pipes are
//! real. In particular nothing here depends on what any individual verb does once dispatched:
//! `help` is the one verb wired in this milestone's own layer, so it carries the `--json`
//! equivalence and unknown-flag assertions; `init` and friends may still be stubs.
//!
//! Every test owns a `TempDir` and runs the binary with that as its working directory, so no test
//! can see — let alone write — the repository's own `.deccy/`.

use std::ffi::OsString;
use std::fs::File;
use std::process::{Command as StdCommand, Output, Stdio};

use assert_cmd::Command;
use tempfile::TempDir;

/// §5's verb table, in the plan's order. The table is pinned by content, not by order: the frozen
/// boundary fixes the names, not the order in which a verb list prints them.
const VERBS: [&str; 13] = [
    "init",
    "new",
    "show",
    "list",
    "describe",
    "rationale",
    "claim",
    "link",
    "remove",
    "status",
    "validate",
    "explain",
    "hash",
];

fn deccy(dir: &TempDir, args: &[&str]) -> Command {
    let mut command = Command::cargo_bin("deccy").expect("binary built by cargo");
    command.current_dir(dir.path()).args(args);
    command
}

fn run(dir: &TempDir, args: &[&str]) -> Output {
    deccy(dir, args).output().expect("run deccy")
}

// A failed reply's envelope — the report printed in full, `"ok":false` with no `error`, exit 1 —
// is covered by the verbs milestone gate (§7 step 7): it needs a real `validate`, not a stub.

fn code(output: &Output) -> i32 {
    output
        .status
        .code()
        .unwrap_or_else(|| panic!("process terminated by a signal: {:?}", output.status))
}

fn human_refusal(output: &Output, needle: &str) {
    assert_eq!(code(output), 1, "a refusal exits 1: {output:?}");
    assert!(output.stdout.is_empty(), "a human refusal writes no stdout");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.starts_with("deccy: "),
        "a refusal starts with `deccy: `: {stderr:?}"
    );
    assert!(
        stderr.contains(needle),
        "{needle:?} missing from {stderr:?}"
    );
    assert!(
        stderr.lines().skip(1).all(|line| line.starts_with("  ")),
        "every evidence line is indented two spaces: {stderr:?}"
    );
    assert!(!stderr.contains("panicked"), "no panic: {stderr:?}");
}

/// Read exactly one newline-terminated JSON object from stdout. A compact envelope has one `\n`;
/// a pretty-printed one, a second object or a log line before it are all contract violations.
fn one_json(output: &Output) -> serde_json::Value {
    let bytes = &output.stdout;
    assert_eq!(bytes.last(), Some(&b'\n'), "envelope is newline-terminated");
    assert_eq!(
        bytes.iter().filter(|&&byte| byte == b'\n').count(),
        1,
        "expected exactly one JSON object on stdout: {:?}",
        String::from_utf8_lossy(bytes)
    );
    serde_json::from_slice(bytes)
        .unwrap_or_else(|error| panic!("stdout is one JSON object: {error}: {bytes:?}"))
}

/// A verb word counts as listed when it appears as a whole whitespace-delimited token, so
/// `initialize` cannot stand in for `init` and a substring match cannot fake the table.
fn assert_lists_every_verb(text: &str, what: &str) {
    for verb in VERBS {
        assert!(
            text.lines()
                .any(|line| line.split_whitespace().any(|word| word == verb)),
            "{what} must list {verb:?}: {text:?}"
        );
    }
}

#[test]
fn no_verb_is_a_refusal_that_names_the_verb_table() {
    let dir = TempDir::new().expect("TempDir");
    let output = run(&dir, &[]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    human_refusal(&output, "no verb");
    assert_lists_every_verb(&stderr, "the no-verb refusal");
}

#[test]
fn an_unknown_verb_is_refused_by_name() {
    let dir = TempDir::new().expect("TempDir");
    let output = run(&dir, &["bogus"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    human_refusal(&output, "bogus");
    assert!(
        stderr.to_lowercase().contains("verb"),
        "the refusal says what `bogus` was taken for: {stderr:?}"
    );
}

#[test]
fn help_and_dash_dash_help_print_the_same_thirteen_verb_table() {
    let dir = TempDir::new().expect("TempDir");

    for args in [["--help"].as_slice(), ["help"].as_slice()] {
        let output = run(&dir, args);
        assert_eq!(code(&output), 0, "help succeeds: {output:?}");
        assert!(output.stderr.is_empty(), "help says nothing on stderr");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_lists_every_verb(&stdout, &format!("deccy {}", args.join(" ")));
    }

    let long = run(&dir, &["--help"]);
    let word = run(&dir, &["help"]);
    assert_eq!(
        long.stdout, word.stdout,
        "both spellings print the same table"
    );
    assert_eq!(long.stderr, word.stderr);
}

#[test]
fn help_topic_prints_that_verbs_own_help() {
    let dir = TempDir::new().expect("TempDir");
    let mut seen = Vec::new();

    for verb in ["init", "status", "validate", "remove"] {
        let output = run(&dir, &["help", verb]);
        assert_eq!(code(&output), 0, "help {verb} succeeds: {output:?}");
        assert!(
            output.stderr.is_empty(),
            "help {verb} says nothing on stderr"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.trim().is_empty(), "help {verb} is not empty");
        assert!(
            stdout
                .lines()
                .any(|line| line.split_whitespace().any(|word| word == verb)),
            "help {verb} names its topic: {stdout:?}"
        );
        seen.push(stdout.into_owned());
    }

    // A topic asks for one verb's help, not the table again. Distinct topics answer distinctly.
    for first in 0..seen.len() {
        for second in (first + 1)..seen.len() {
            assert_ne!(seen[first], seen[second], "each topic has its own help");
        }
    }
}

#[test]
fn help_with_an_unknown_topic_is_refused_by_name() {
    let dir = TempDir::new().expect("TempDir");

    let human = run(&dir, &["help", "bogus"]);
    let stderr = String::from_utf8_lossy(&human.stderr);
    human_refusal(&human, "bogus");
    assert!(stderr.to_lowercase().contains("verb"));

    let json = run(&dir, &["--json", "help", "bogus"]);
    assert_eq!(code(&json), 1);
    let envelope = one_json(&json);
    assert_eq!(envelope["ok"].as_bool(), Some(false));
    assert!(
        envelope["error"]
            .as_str()
            .expect("a refusal names the error")
            .contains("bogus"),
        "{envelope}"
    );
}

#[test]
fn version_prints_the_package_version() {
    let dir = TempDir::new().expect("TempDir");
    let output = run(&dir, &["--version"]);

    assert_eq!(code(&output), 0, "--version succeeds: {output:?}");
    assert!(output.stderr.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        env!("CARGO_PKG_VERSION"),
        "the only line is the package version"
    );
}

#[test]
fn json_help_survives_as_lines() {
    let dir = TempDir::new().expect("TempDir");
    let output = run(&dir, &["--json", "help"]);

    assert_eq!(code(&output), 0, "help succeeds under --json: {output:?}");
    assert!(output.stderr.is_empty());
    let envelope = one_json(&output);
    assert_eq!(envelope["ok"].as_bool(), Some(true));
    let lines = envelope["lines"].as_array().expect("help text is in lines");
    assert!(
        envelope.get("verb").is_none(),
        "help carries lines, not a verb field: {envelope}"
    );
    let text = lines
        .iter()
        .map(|line| line.as_str().expect("help lines are strings"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_lists_every_verb(&text, "the --json help lines");
}

#[test]
fn a_success_uses_the_ok_true_verb_envelope() {
    // `--version` is answered in the CLI layer, so this pins the success envelope without
    // depending on what an individual verb's facts are.
    let dir = TempDir::new().expect("TempDir");
    let output = run(&dir, &["--json", "--version"]);

    assert_eq!(
        code(&output),
        0,
        "a success exits 0 under --json: {output:?}"
    );
    assert!(output.stderr.is_empty());
    let envelope = one_json(&output);
    assert_eq!(envelope["ok"].as_bool(), Some(true));
    assert_eq!(envelope["verb"].as_str(), Some("version"));
    assert_eq!(
        envelope["version"].as_str(),
        Some(env!("CARGO_PKG_VERSION")),
        "the version fact is the package version: {envelope}"
    );
}

#[test]
fn json_with_no_verb_is_one_refusal_envelope_naming_the_verbs() {
    let dir = TempDir::new().expect("TempDir");
    let output = run(&dir, &["--json"]);

    assert_eq!(code(&output), 1, "a refusal exits 1 even under --json");
    assert!(output.stderr.is_empty(), "the JSON refusal goes to stdout");
    let envelope = one_json(&output);
    assert_eq!(envelope["ok"].as_bool(), Some(false));
    let error = envelope["error"].as_str().expect("error is a string");
    assert!(
        error.to_lowercase().contains("no verb"),
        "{error:?} should say no verb was given"
    );
    let evidence = envelope["evidence"]
        .as_array()
        .expect("evidence is an array")
        .iter()
        .map(|item| item.as_str().expect("evidence items are strings"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_lists_every_verb(&evidence, "the JSON no-verb evidence");
}

#[test]
fn an_unknown_flag_after_a_verb_is_refused_by_name() {
    // `help` is a verb of the CLI layer itself, so this assertion never depends on a later
    // milestone's verb parser. The flag is refused wherever the verb's argv is parsed.
    let dir = TempDir::new().expect("TempDir");

    let human = run(&dir, &["help", "--bogus"]);
    human_refusal(&human, "--bogus");

    let json = run(&dir, &["--json", "help", "--bogus"]);
    assert_eq!(code(&json), 1);
    let envelope = one_json(&json);
    assert_eq!(envelope["ok"].as_bool(), Some(false));
    assert!(envelope["error"].as_str().unwrap().contains("--bogus"));
    assert!(envelope["evidence"].as_array().is_some());
}

#[test]
fn global_json_is_byte_for_byte_the_after_verb_form() {
    let dir = TempDir::new().expect("TempDir");

    for (before, after) in [
        (vec!["--json", "help"], vec!["help", "--json"]),
        (
            vec!["--json", "help", "--bogus"],
            vec!["help", "--json", "--bogus"],
        ),
    ] {
        let leading = run(&dir, &before);
        let trailing = run(&dir, &after);
        assert_eq!(code(&leading), code(&trailing), "{before:?} vs {after:?}");
        assert_eq!(
            leading.stdout, trailing.stdout,
            "stdout differs: {before:?} vs {after:?}"
        );
        assert_eq!(
            leading.stderr, trailing.stderr,
            "stderr differs: {before:?} vs {after:?}"
        );
    }
}

#[test]
fn twice_global_json_inserts_only_one_switch() {
    let dir = TempDir::new().expect("TempDir");

    for (before, after) in [
        (vec!["--json", "--json", "help"], vec!["help", "--json"]),
        (
            vec!["--json", "--json", "help", "--bogus"],
            vec!["help", "--json", "--bogus"],
        ),
        (
            vec!["--json", "--json", "help", "--", "--json"],
            vec!["help", "--json", "--", "--json"],
        ),
    ] {
        let leading = run(&dir, &before);
        let trailing = run(&dir, &after);
        assert_eq!(code(&leading), code(&trailing), "{before:?} vs {after:?}");
        assert_eq!(
            leading.stdout, trailing.stdout,
            "stdout differs: {before:?} vs {after:?}"
        );
        assert_eq!(
            leading.stderr, trailing.stderr,
            "stderr differs: {before:?} vs {after:?}"
        );
    }
}

#[test]
fn help_lists_the_thirteen_verbs_in_section_five_order() {
    let dir = TempDir::new().expect("TempDir");
    let output = run(&dir, &["--help"]);

    assert_eq!(code(&output), 0);
    let text = String::from_utf8_lossy(&output.stdout);
    let names = text
        .lines()
        .skip(1)
        .map(|line| line.split_whitespace().next().unwrap_or(""))
        .collect::<Vec<_>>();
    assert_eq!(names, VERBS, "the table is §5's list, in §5's order");
}

#[test]
fn a_literal_json_after_double_dash_stays_a_positional() {
    let dir = TempDir::new().expect("TempDir");

    // After `--`, `--json` is the topic word, not a switch: `help` tries to look it up as a verb
    // and refuses it by name. If it were swallowed as the switch, this would exit 0.
    let human = run(&dir, &["help", "--", "--json"]);
    human_refusal(&human, "--json");

    // The global form re-inserts its switch *before* the `--`, so it is byte-identical to writing
    // the after-verb switch there. The literal after the marker remains a positional in both.
    let leading = run(&dir, &["--json", "help", "--", "--json"]);
    let trailing = run(&dir, &["help", "--json", "--", "--json"]);
    assert_eq!(code(&leading), 1);
    assert_eq!(code(&leading), code(&trailing));
    assert_eq!(leading.stdout, trailing.stdout);
    assert_eq!(leading.stderr, trailing.stderr);
    let envelope = one_json(&leading);
    assert_eq!(envelope["ok"].as_bool(), Some(false));
    assert!(
        envelope["error"].as_str().unwrap().contains("--json"),
        "the positional is named in the refusal: {envelope}"
    );

    let other = run(&dir, &["help", "--", "--help"]);
    human_refusal(&other, "--help");
}

#[test]
fn json_bogus_is_exactly_one_failure_envelope_and_nothing_else() {
    let dir = TempDir::new().expect("TempDir");
    let output = run(&dir, &["--json", "bogus"]);

    assert_eq!(code(&output), 1);
    assert!(output.stderr.is_empty(), "no duplicate human refusal");
    let envelope = one_json(&output);
    assert_eq!(
        envelope.as_object().map(|object| object.len()),
        Some(3),
        "ok, error and evidence — no extra fields: {envelope}"
    );
    assert_eq!(envelope["ok"].as_bool(), Some(false));
    assert!(
        envelope["error"]
            .as_str()
            .expect("error is a string")
            .contains("bogus"),
        "{envelope}"
    );
    assert!(
        envelope["evidence"]
            .as_array()
            .expect("evidence is an array")
            .iter()
            .all(|item| item.is_string()),
        "{envelope}"
    );
}

/// A zero-line `head` reads `/dev/null`, so it closes the pipe without consuming a byte. The
/// short sleep before `exec` makes the closure happen before deccy writes: `head` is a real
/// consumer that went away, not a closed descriptor the runtime could silently replace.
/// `pipefail` hands back deccy's code rather than `head`'s.
#[cfg(unix)]
fn through_a_zero_line_head(dir: &TempDir, commands: &[&str]) -> Output {
    let binary = assert_cmd::cargo::cargo_bin("deccy");
    let pipeline = "{ sleep 0.2; exec \"$1\" \"${@:2}\"; } | head -n 1 /dev/null";
    StdCommand::new("bash")
        .args(["-o", "pipefail", "-c", pipeline, "deccy"])
        .arg(binary)
        .args(commands)
        .current_dir(dir.path())
        .output()
        .expect("run deccy | head")
}

#[cfg(unix)]
#[test]
fn broken_pipe_keeps_a_success_exit_code() {
    let dir = TempDir::new().expect("TempDir");
    let output = through_a_zero_line_head(&dir, &["--help"]);

    assert_eq!(code(&output), 0, "a success keeps 0 when | head goes away");
    assert!(output.stdout.is_empty(), "nothing reaches the consumer");
    assert!(output.stderr.is_empty(), "a success has nothing to explain");
}

#[cfg(unix)]
#[test]
fn broken_pipe_keeps_a_refusal_exit_code_and_still_explains_it() {
    let dir = TempDir::new().expect("TempDir");

    let human = through_a_zero_line_head(&dir, &["bogus"]);
    assert_eq!(code(&human), 1);
    assert!(human.stdout.is_empty(), "the refused payload is suppressed");
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(stderr.starts_with("deccy: "), "{stderr:?}");
    assert!(stderr.contains("bogus"), "{stderr:?}");

    let json = through_a_zero_line_head(&dir, &["--json", "bogus"]);
    assert_eq!(code(&json), 1, "a suppressed JSON refusal still exits 1");
    assert!(json.stdout.is_empty(), "the envelope was not written");
    let stderr = String::from_utf8_lossy(&json.stderr);
    assert!(
        stderr.starts_with("deccy: ") && stderr.contains("bogus"),
        "a suppressed refusal is still explained on stderr: {stderr:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_non_broken_stdout_write_error_is_its_own_refusal() {
    let dir = TempDir::new().expect("TempDir");
    // A read-only descriptor as fd 1: writes fail with EBADF, which is not a broken pipe.
    let readonly = File::open(dir.path()).expect("open the directory read-only");
    let binary = assert_cmd::cargo::cargo_bin("deccy");
    let output = StdCommand::new(binary)
        .arg("--help")
        .current_dir(dir.path())
        .stdout(Stdio::from(readonly))
        .stderr(Stdio::piped())
        .output()
        .expect("run deccy with a read-only stdout");

    assert_eq!(code(&output), 1, "a failed write is a refusal at 1");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("deccy: "), "{stderr:?}");
    assert!(
        stderr.to_lowercase().contains("stdout"),
        "the refusal names what could not be written: {stderr:?}"
    );
    assert!(!stderr.contains("panicked"), "{stderr:?}");
}

#[cfg(unix)]
#[test]
fn a_non_utf8_argument_is_refused_by_name_instead_of_panicking() {
    use std::os::unix::ffi::OsStringExt;

    let dir = TempDir::new().expect("TempDir");
    let output = Command::cargo_bin("deccy")
        .expect("binary built by cargo")
        .current_dir(dir.path())
        .arg(OsString::from_vec(b"\xff".to_vec()))
        .output()
        .expect("run deccy with a non-UTF-8 argument");

    assert_eq!(code(&output), 1);
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("deccy: "), "{stderr:?}");
    assert!(
        stderr.to_lowercase().contains("utf-8"),
        "the argument is refused for what it is: {stderr:?}"
    );
    assert!(!stderr.contains("panicked"), "{stderr:?}");
}

// ---------------------------------------------------------------- aliases and short flags

const ALIASES: [(&str, &str); 13] = [
    ("ls", "list"),
    ("st", "status"),
    ("check", "validate"),
    ("owner", "explain"),
    ("prose", "rationale"),
    ("desc", "describe"),
    ("n", "new"),
    ("c", "claim"),
    ("d", "describe"),
    ("e", "explain"),
    ("i", "init"),
    ("r", "rationale"),
    ("v", "validate"),
];

#[test]
fn verb_aliases_resolve_to_the_canonical_verb_everywhere() {
    let dir = TempDir::new().expect("TempDir");

    for (alias, canonical) in ALIASES {
        let output = run(&dir, &["help", alias]);
        assert_eq!(code(&output), 0, "help {alias} succeeds: {output:?}");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            text.contains(&format!("deccy {canonical} —")),
            "{alias} resolves to {canonical}: {text}"
        );
        assert!(
            text.contains(&format!("alias: {alias} → {canonical}")),
            "the alias is named in its own help: {text}"
        );

        let json = run(&dir, &["-j", "help", alias]);
        assert_eq!(code(&json), 0);
        let envelope = one_json(&json);
        let lines = envelope["lines"].as_array().expect("help lines");
        assert!(
            lines.iter().any(|line| line
                .as_str()
                .is_some_and(|text| text.contains(&format!("alias: {alias} → {canonical}")))),
            "alias help survives JSON: {envelope}"
        );
    }

    // A canonical verb and its alias answer byte-identically, in both modes.
    for (alias, canonical) in [("ls", "list"), ("st", "status"), ("check", "validate")] {
        for prefix in [&[] as &[&str], &["-j"] as &[&str]] {
            let mut short = prefix.to_vec();
            short.push(alias);
            let mut long = prefix.to_vec();
            long.push(canonical);
            let a = run(&dir, &short);
            let b = run(&dir, &long);
            assert_eq!(code(&a), code(&b), "{short:?} vs {long:?}");
            assert_eq!(a.stdout, b.stdout, "{short:?} vs {long:?}");
            assert_eq!(a.stderr, b.stderr, "{short:?} vs {long:?}");
        }
    }

    // The two first letters with two possible verbs are still refused, as are near misses.
    for word in ["l", "s", "stats", "val", "initialize"] {
        human_refusal(&run(&dir, &[word]), word);
    }
}

#[test]
fn short_flags_are_explicit_aliases_and_undeclared_ones_are_refused() {
    let dir = TempDir::new().expect("TempDir");

    let pairs: [(&[&str], &[&str]); 2] = [(&["-h"], &["--help"]), (&["-V"], &["--version"])];
    for (short, long) in pairs {
        let a = run(&dir, short);
        let b = run(&dir, long);
        assert_eq!(code(&a), code(&b));
        assert_eq!(a.stdout, b.stdout, "{short:?} vs {long:?}");
    }
    let leading = run(&dir, &["-j", "help"]);
    let trailing = run(&dir, &["help", "--json"]);
    assert_eq!(leading.stdout, trailing.stdout);
    assert_eq!(leading.stderr, trailing.stderr);

    let new_help = run(&dir, &["help", "new"]);
    let text = String::from_utf8_lossy(&new_help.stdout);
    for needle in [
        "-d(decision)",
        "-c(connector)",
        "-C",
        "-k",
        "-t",
        "-T",
        "-p",
        "-r",
    ] {
        assert!(text.contains(needle), "{needle} missing from {text}");
    }

    assert_eq!(code(&run(&dir, &["i"])), 0, "init via its alias");
    let decision = run(&dir, &["n", "-d", "-t", "text", "-T", "Presets", "-j"]);
    assert_eq!(
        code(&decision),
        0,
        "a preset kind writes a node: {decision:?}"
    );
    let id = one_json(&decision)["id"]
        .as_str()
        .expect("a new node id")
        .to_string();
    let shown = run(&dir, &["show", &id, "-j"]);
    assert_eq!(one_json(&shown)["record"]["kind"], "decision");

    // `-k -c` is the same connector as the `-c` preset, and `-C` still means --create.
    let connector = run(
        &dir,
        &["n", "-k", "-c", "-t", "text", "-T", "Value form", "-j"],
    );
    assert_eq!(code(&connector), 0, "{connector:?}");
    let connector_id = one_json(&connector)["id"].as_str().unwrap().to_string();
    let shown = run(&dir, &["show", &connector_id, "-j"]);
    assert_eq!(one_json(&shown)["record"]["kind"], "connector");

    std::fs::create_dir(dir.path().join("notes")).expect("mkdir notes");
    let created = run(
        &dir,
        &[
            "n",
            "-d",
            "-t",
            "text",
            "-T",
            "Create",
            "-C",
            "-p",
            "notes/new.md",
        ],
    );
    assert_eq!(code(&created), 0, "{created:?}");
    assert!(
        dir.path().join("notes/new.md").is_file(),
        "-C created the file"
    );

    for bad in ["-x", "-hj", "-D"] {
        human_refusal(&run(&dir, &["list", bad]), bad);
    }
    let unknown = run(&dir, &["list", "-x"]);
    let refusal = String::from_utf8_lossy(&unknown.stderr);
    assert!(
        refusal.contains("short: -h -j"),
        "the refusal names the declared short flags: {refusal}"
    );
}
