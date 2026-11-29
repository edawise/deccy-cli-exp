//! `deccy`'s entry point: the verb table, the one envelope every verb answers through (human
//! lines printed one fact per line, or one raw payload written verbatim, and a compact canonical
//! `{"ok":…}` object under `--json`), and `run`, which turns one argv into an exit code.
//!
//! `--json` is global only before the verb word: there it is stripped and re-inserted into the
//! verb's own argv exactly where its after-verb form would sit (immediately before the first
//! `--`, or at the end), so `deccy --json <verb> …` is byte-for-byte `deccy <verb> --json …` for
//! every verb, present or future. A `--json` after `--` remains a positional. `help` is the one
//! verb whose positional names another verb, so its shared parser reads `--json` as a switch
//! wherever the caller wrote it. Its text survives in JSON as `lines`, never as a dropped reply.
//!
//! Every stdout byte — human lines, raw text or byte payloads, help and the JSON envelope alike —
//! leaves through one function returning `io::Result`, so a vanished consumer is an outcome, never
//! a panic. Broken pipe suppresses the payload and keeps the outcome's own exit code; a suppressed
//! refusal is still explained on stderr. Any other write error is itself a refusal at 1. A raw byte
//! payload is for human mode only: it has no JSON string form, so a reply carrying one is refused
//! where it is rendered rather than leaking bytes into the envelope. Stderr is best-effort
//! throughout: a diagnostic is never worth a panic.
//!
//! A reply that cannot be canonically encoded is a refusal where it is produced, naming the fact
//! that blocked it, never a failure envelope at exit 0. A reply also carries its own verdict:
//! `validate` prints its whole report and exits 1 when it finds problems, with no `error` field,
//! because a report is not a refusal. There are no `route`/`version` modules here: the CLI layer
//! owns its own dispatch, help and version text for these verbs.

pub mod canonical;
pub mod flags;
pub mod graph;
pub mod ids;
pub mod record;
pub mod refusal;
pub mod store;
pub mod vcs;
pub mod verbs;

use std::ffi::{OsStr, OsString};
use std::io::{self, Write};

use serde_json::{Map, Value};

use crate::flags::{Alias, Flags, COMMON};
use crate::refusal::Refusal;

/// One verb: the word that dispatches to it, and the function that answers.
#[derive(Debug)]
pub struct Verb {
    pub name: &'static str,
    pub run: fn(&[String]) -> Result<Reply, Refusal>,
}

/// §5's verb table, in the plan's order. Later milestones replace only the bodies the table
/// points at; the dispatch, help and envelope layers do not change with them.
pub const VERBS: &[Verb] = &[
    Verb {
        name: "init",
        run: verbs::init::run,
    },
    Verb {
        name: "new",
        run: verbs::new::run,
    },
    Verb {
        name: "show",
        run: verbs::show::run,
    },
    Verb {
        name: "list",
        run: verbs::list::run,
    },
    Verb {
        name: "describe",
        run: verbs::describe::run,
    },
    Verb {
        name: "rationale",
        run: verbs::rationale::run,
    },
    Verb {
        name: "claim",
        run: verbs::claim::run,
    },
    Verb {
        name: "link",
        run: verbs::link::run,
    },
    Verb {
        name: "remove",
        run: verbs::remove::run,
    },
    Verb {
        name: "status",
        run: verbs::status::run,
    },
    Verb {
        name: "validate",
        run: verbs::validate::run,
    },
    Verb {
        name: "explain",
        run: verbs::explain::run,
    },
    Verb {
        name: "hash",
        run: verbs::hash::run,
    },
];

/// One-line descriptions for the verb table and `help <verb>`. Kept here, not in `Verb`, so the
/// frozen `{ name, run }` shape stays exactly as the boundary contract pins it.
const SUMMARIES: &[(&str, &str)] = &[
    ("init", "create the .deccy store and report the VCS in view"),
    ("new", "generate a node id and write its record"),
    (
        "show",
        "print a record exactly as on disk, or its rationale",
    ),
    ("list", "list id, kind, type, digest and title"),
    ("describe", "rewrite a record's one-line title or type"),
    ("rationale", "write or re-point a node's rationale"),
    ("claim", "snapshot, refresh or release file ownership"),
    ("link", "replace connector ends or re-pin them"),
    (
        "remove",
        "remove a node, refusing while a connector names it",
    ),
    ("status", "report the graph's current state"),
    (
        "validate",
        "report every structural problem, then fail if any were found",
    ),
    ("explain", "find the node that owns a path"),
    ("hash", "print the claim digest of files or stdin"),
];

/// Dispatch-only aliases. The verb table above stays exactly §5's names; an alias resolves
/// to a canonical name before lookup, so help, JSON envelopes, refusals and replies all print the
/// canonical verb. Only the first argv word is eligible — `deccy show ls` still means node `ls`.
/// `l` and `s` are deliberately absent: each would have to pick between two verbs.
const ALIASES: &[(&str, &str)] = &[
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
    ("rm", "remove"),
];

/// The short spellings of the three dispatch-layer words, accepted before the verb name.
const GLOBAL_SHORT: &[Alias] = &[
    Alias::switch("-h", "help"),
    Alias::switch("-j", "json"),
    Alias::switch("-V", "version"),
];

/// What a verb produced: the human output (one fact per line, or one raw text or byte payload
/// that must not be re-terminated), the fields of the JSON envelope, and the verdict the exit code
/// follows.
pub struct Reply {
    verb: &'static str,
    lines: Vec<String>,
    raw: Option<String>,
    raw_bytes: Option<Vec<u8>>,
    facts: Map<String, Value>,
    help: bool,
    ok: bool,
}

impl Reply {
    pub fn new(verb: &'static str) -> Self {
        Reply {
            verb,
            lines: Vec::new(),
            raw: None,
            raw_bytes: None,
            facts: Map::new(),
            help: false,
            ok: true,
        }
    }

    /// A reply whose verdict is a failure: printed in full and answered with exit 1, because the
    /// outcome is not a success even though nothing was refused. `validate` with problems is the
    /// one such reply; its JSON envelope says `"ok":false` with the report still inside it.
    pub fn failed(mut self) -> Self {
        self.ok = false;
        self
    }

    /// A reply carrying help text, so JSON emits its lines instead of dropping them.
    pub fn help(verb: &'static str) -> Self {
        Reply {
            help: true,
            ..Reply::new(verb)
        }
    }

    /// Mark an ordinary reply (such as `<verb> --help`) as carrying help text.
    pub fn as_help(mut self) -> Self {
        self.help = true;
        self
    }

    /// One fact per line, `jj`-style, with no leading indentation.
    pub fn line(mut self, line: impl Into<String>) -> Self {
        self.lines.push(line.into());
        self
    }

    /// Exact human output, printed as given, with no line-per-fact newline added; JSON still
    /// answers with the envelope and its facts.
    pub fn raw(mut self, text: impl Into<String>) -> Self {
        self.raw = Some(text.into());
        self
    }

    /// Exact human output that need not be UTF-8, printed verbatim with no transcoding, replacement
    /// or added newline. Rendering chooses this payload over a text one. It exists for human mode
    /// only: a reply carrying bytes is refused if rendered under `--json`, since a JSON fact can
    /// carry a string but not arbitrary bytes.
    pub fn raw_bytes(mut self, bytes: Vec<u8>) -> Self {
        self.raw_bytes = Some(bytes);
        self
    }

    /// One field of the JSON envelope.
    pub fn fact(mut self, key: &str, value: Value) -> Self {
        self.facts.insert(key.to_string(), value);
        self
    }
}

/// Turn one argument vector (program name already removed) into a process exit code.
pub fn run(argv: &[OsString]) -> i32 {
    let mut stdout = |bytes: &[u8]| write_stdout(bytes);
    let mut stderr = |text: &str| write_stderr(text);
    finish(
        collect_args(argv).and_then(|arguments| dispatch(&arguments)),
        global_json(argv),
        &mut stdout,
        &mut stderr,
    )
}

/// Turn one outcome into the process exit code, with stdout and stderr as seams so the mapping is
/// testable without a subprocess. A reply is rendered first: if it cannot be canonically encoded
/// that is a refusal — not an `{"ok":false,…}` printed at exit 0 — and is answered like any other
/// refusal. A rendered reply's own verdict is the code it earns.
fn finish(
    outcome: Result<Reply, Refusal>,
    json: bool,
    stdout: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    stderr: &mut dyn FnMut(&str),
) -> i32 {
    let rendered = outcome.and_then(|reply| {
        let code = if reply.ok { 0 } else { 1 };
        render_payload(reply, json).map(|bytes| (bytes, code))
    });
    match rendered {
        Ok((bytes, code)) => emit(&bytes, stdout, stderr, code),
        Err(refusal) if json => refuse_json(&refusal, stdout, stderr),
        Err(refusal) => {
            stderr(&format!("{refusal}\n"));
            1
        }
    }
}

/// Print one complete stdout payload and answer with the code its outcome earned: 0 when the bytes
/// landed and the reply said so, 1 for the reply's own failure verdict, the *same* code when the
/// consumer is gone (`BrokenPipe`), and a `deccy: ` refusal at 1 for any other write error.
fn emit(
    bytes: &[u8],
    stdout: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    stderr: &mut dyn FnMut(&str),
    code: i32,
) -> i32 {
    match stdout(bytes) {
        Ok(()) => code,
        Err(error) if consumer_gone(&error) => code,
        Err(error) => {
            stderr(&format!("{}\n", stdout_refusal(&error)));
            1
        }
    }
}

/// A JSON refusal: the envelope (newline-terminated, like every other payload) goes to stdout and
/// exits 1 whatever stdout does. If the consumer is gone, the envelope is suppressed and the same
/// refusal is written in human form on stderr instead of vanishing. If stderr is gone too, the
/// refusal is silent and still 1: never 0.
fn refuse_json(
    refusal: &Refusal,
    stdout: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    stderr: &mut dyn FnMut(&str),
) -> i32 {
    let envelope = match encode_envelope(&refusal.to_value()) {
        Ok(text) => format!("{text}\n"),
        Err(unencodable) => {
            stderr(&format!("{refusal}\n"));
            stderr(&format!("{unencodable}\n"));
            return 1;
        }
    };
    match stdout(envelope.as_bytes()) {
        Ok(()) => 1,
        Err(error) if consumer_gone(&error) => {
            stderr(&format!("{refusal}\n"));
            1
        }
        Err(error) => {
            stderr(&format!("{}\n", stdout_refusal(&error)));
            stderr(&format!("{refusal}\n"));
            1
        }
    }
}

/// The refusal a failed stdout write earns in its own right, naming what could not be written.
fn stdout_refusal(error: &io::Error) -> Refusal {
    Refusal::new("could not write to stdout").with_evidence(format!("cause: {error}"))
}

/// Only `EPIPE` counts as a consumer that went away. A descriptor closed before exec is reopened
/// to `/dev/null` by the runtime, while a real closed pipe is what `… | head` produces.
fn consumer_gone(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::BrokenPipe
}

/// The one place stdout is written: `Ok(())` once the bytes are handed to fd 1, otherwise the
/// error, so a broken or unwritable stdout can never reach a `println!` panic. On Unix this writes
/// through a duplicated `File` descriptor rather than `Stdout`: the latter deliberately turns
/// `EBADF` into success, which would hide a read-only fd 1 instead of refusing it. The duplicate is
/// owned, so dropping it at the end of this function leaves the process's own fd 1 untouched.
#[cfg(unix)]
fn write_stdout(bytes: &[u8]) -> io::Result<()> {
    use std::os::fd::AsFd;

    let stdout = io::stdout().lock();
    let mut file = std::fs::File::from(stdout.as_fd().try_clone_to_owned()?);
    file.write_all(bytes)
}

#[cfg(not(unix))]
fn write_stdout(bytes: &[u8]) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(bytes)?;
    stdout.flush()
}

/// Best-effort stderr: a diagnostic is never worth a panic, so a failed write is dropped.
fn write_stderr(text: &str) {
    let _ = io::stderr().lock().write_all(text.as_bytes());
}

/// Whether `--json` was written before the first `--`; after that it is a positional. An
/// after-verb `--json` still sets this, because it is an ordinary standalone verb switch.
fn global_json(argv: &[OsString]) -> bool {
    let mut json = false;
    for argument in argv {
        if argument == OsStr::new("--") {
            break;
        }
        if argument == OsStr::new("--json") || argument == OsStr::new("-j") {
            json = true;
        }
    }
    json
}

/// Drop global `--json` flags written before the verb word, keep everything else verbatim, and
/// refuse any argument that is not valid UTF-8 instead of panicking in `std::env::args`.
///
/// A consumed global switch is put back into the verb's argv immediately before the first `--`
/// after the verb word, or at that argv's end when there is no marker. The verb therefore sees one
/// ordinary switch whichever side of its name the user wrote; a literal `--json` after `--` stays
/// a positional. Nothing is inserted when there is no verb word (`deccy --json` is `no verb
/// given`). If the dispatch word is itself a literal `--`, the switch is inserted after it, but
/// dispatch refuses that word before any verb runs, so the inserted token is never read.
fn collect_args(argv: &[OsString]) -> Result<Vec<String>, Refusal> {
    let mut arguments = Vec::new();
    let mut literal = false;
    let mut verb_seen = false;
    let mut consumed_json = false;
    for (index, argument) in argv.iter().enumerate() {
        if !literal {
            if argument == OsStr::new("--") {
                literal = true;
            } else if !verb_seen
                && (argument == OsStr::new("--json") || argument == OsStr::new("-j"))
            {
                consumed_json = true;
                continue;
            } else if !verb_seen {
                // `-h` and `-V` are dispatch words when they precede a verb. After it they are
                // left verbatim for that verb's own parser.
                if let Some(alias) = GLOBAL_SHORT
                    .iter()
                    .find(|alias| OsStr::new(alias.short) == argument.as_os_str())
                {
                    arguments.push(format!("--{}", alias.name));
                    verb_seen = true;
                    continue;
                }
                verb_seen = true;
            }
        }
        match argument.to_str() {
            Some(text) => arguments.push(text.to_string()),
            None => {
                return Err(Refusal::new("argument is not valid UTF-8")
                    .with_evidence(format!("argument {}: {:?}", index + 1, argument))
                    .with_evidence("arguments must be valid UTF-8"))
            }
        }
    }
    if consumed_json && !arguments.is_empty() {
        // `arguments[0]` is the dispatch word; a literal `--` there is refused by name before
        // any verb sees argv. Inserting at the first later `--` keeps the switch a switch.
        let at = arguments
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, argument)| argument.as_str() == "--")
            .map(|(index, _)| index)
            .unwrap_or(arguments.len());
        arguments.insert(at, "--json".to_string());
    }
    Ok(arguments)
}

fn dispatch(argv: &[String]) -> Result<Reply, Refusal> {
    let Some(word) = argv.first() else {
        return Err(Refusal::new("no verb given").with_evidence(verb_list_line()));
    };
    match word.as_str() {
        "--help" => Ok(help_reply()),
        "--version" => Ok(version_reply()),
        "help" => help_for(&argv[1..]),
        _ => {
            let verb = lookup(word)?;
            (verb.run)(&argv[1..])
        }
    }
}

fn lookup(word: &str) -> Result<&'static Verb, Refusal> {
    let name = ALIASES
        .iter()
        .find(|(alias, _)| *alias == word)
        .map(|(_, canonical)| *canonical)
        .unwrap_or(word);
    VERBS.iter().find(|verb| verb.name == name).ok_or_else(|| {
        Refusal::new(format!("unknown verb {word:?}"))
            .with_evidence(verb_list_line())
            .with_evidence("write `deccy help` for the verb table")
    })
}

fn verb_list_line() -> String {
    format!(
        "verbs: {}",
        VERBS
            .iter()
            .map(|verb| verb.name)
            .collect::<Vec<_>>()
            .join(" ")
    )
}

fn summary(name: &str) -> &'static str {
    SUMMARIES
        .iter()
        .find(|(verb, _)| *verb == name)
        .map(|(_, text)| *text)
        .unwrap_or("run this verb")
}

/// Every verb owns its short-flag table; help reads the same table the parser does, so the two
/// can never disagree about what `-d` means.
fn short_flags(name: &str) -> &'static [Alias] {
    match name {
        "init" => verbs::init::SHORT,
        "new" => verbs::new::SHORT,
        "show" => verbs::show::SHORT,
        "list" => verbs::list::SHORT,
        "describe" => verbs::describe::SHORT,
        "rationale" => verbs::rationale::SHORT,
        "claim" => verbs::claim::SHORT,
        "link" => verbs::link::SHORT,
        "remove" => verbs::remove::SHORT,
        "status" => verbs::status::SHORT,
        "validate" => verbs::validate::SHORT,
        "explain" => verbs::explain::SHORT,
        "hash" => verbs::hash::SHORT,
        _ => COMMON,
    }
}

fn alias_line() -> String {
    format!(
        "aliases: {}",
        ALIASES
            .iter()
            .map(|(alias, canonical)| format!("{alias}={canonical}"))
            .collect::<Vec<_>>()
            .join(" ")
    )
}

/// `help [<verb>] [--json]`: the verb table, or one verb's own help. There is no topic slot a
/// flag may fill — the one positional names a verb — so the shared parser reads `--json` as a
/// switch wherever the caller wrote it, and `deccy --json help` is exactly `deccy help --json`.
fn help_for(args: &[String]) -> Result<Reply, Refusal> {
    let flags = Flags::parse_with_aliases(args, &[], &["help", "json"], COMMON)?;
    let topic = match flags.positionals() {
        [] => None,
        [one] => Some(one),
        many => {
            return Err(Refusal::new("help takes at most one verb")
                .with_evidence(format!(
                    "unexpected: {}",
                    many[1..]
                        .iter()
                        .map(|word| format!("{word:?}"))
                        .collect::<Vec<_>>()
                        .join(" ")
                ))
                .with_evidence("write `deccy help` for the verb table or `deccy help <verb>`"))
        }
    };
    match topic {
        None => Ok(help_reply()),
        Some(name) => {
            let verb = lookup(name)?;
            let mut reply = Reply::help(verb.name)
                .line(format!("deccy {} — {}", verb.name, summary(verb.name)))
                .line(format!("usage: deccy {} [options]", verb.name))
                .line(format!(
                    "short flags: {}",
                    flags::spell(short_flags(verb.name))
                ));
            if name != verb.name {
                reply = reply.line(format!("alias: {name} → {}", verb.name));
            }
            Ok(reply)
        }
    }
}

fn help_reply() -> Reply {
    VERBS.iter().fold(
        Reply::help("help").line(format!(
            "usage: deccy <verb> [options]   ({})",
            alias_line()
        )),
        |reply, verb| reply.line(format!("{:<10}{}", verb.name, summary(verb.name))),
    )
}

fn version_reply() -> Reply {
    let version = env!("CARGO_PKG_VERSION");
    Reply::new("version")
        .line(version)
        .fact("version", Value::String(version.to_string()))
}

/// Render a reply to the exact bytes one stdout write will carry: one fact per line, one raw
/// text or byte payload unchanged, or one JSON object, each object terminated by a newline. A
/// JSON reply that cannot be canonically encoded — including any raw byte payload — is refused
/// here, where it is produced, so arbitrary bytes can never become a JSON fact.
fn render_payload(reply: Reply, json: bool) -> Result<Vec<u8>, Refusal> {
    if !json {
        if let Some(bytes) = reply.raw_bytes {
            return Ok(bytes);
        }
        if let Some(raw) = reply.raw {
            return Ok(raw.into_bytes());
        }
        let mut text = String::new();
        for line in reply.lines {
            text.push_str(&line);
            text.push('\n');
        }
        return Ok(text.into_bytes());
    }
    if reply.raw_bytes.is_some() {
        return Err(
            Refusal::new("a raw byte payload cannot be put in a JSON envelope")
                .with_evidence("fact: raw_bytes")
                .with_evidence(
                    "bytes are printed verbatim in human mode; --json carries facts only",
                ),
        );
    }
    let mut envelope = Map::new();
    envelope.insert("ok".to_string(), Value::Bool(reply.ok));
    if reply.help {
        envelope.insert(
            "lines".to_string(),
            Value::Array(reply.lines.into_iter().map(Value::String).collect()),
        );
    } else {
        envelope.insert("verb".to_string(), Value::String(reply.verb.to_string()));
        envelope.extend(reply.facts);
    }
    Ok(format!("{}\n", encode_envelope(&Value::Object(envelope))?).into_bytes())
}

/// String view of the rendered payload for callers whose reply has a UTF-8 payload. A bytes
/// payload with no string form must be taken from [`render_payload`] unchanged instead.
#[cfg(test)]
fn render_reply(reply: Reply, json: bool) -> Result<String, Refusal> {
    let bytes = render_payload(reply, json)?;
    String::from_utf8(bytes).map_err(|error| {
        Refusal::new("rendered reply is not UTF-8")
            .with_evidence(format!(
                "utf-8 error at byte {}: {}",
                error.utf8_error().valid_up_to(),
                error
            ))
            .with_evidence("use render_payload for an exact byte payload")
    })
}

/// Encode the one object a JSON payload prints, refusing anything canonical JSON cannot carry and
/// naming the fact and offending value, so the refusal says what blocked it.
fn encode_envelope(value: &Value) -> Result<String, Refusal> {
    canonical::encode(value).map_err(|cause| {
        let mut refusal = match offending_fact(value) {
            Some((fact, inner)) => {
                let mut refusal =
                    Refusal::new(format!("reply fact {fact:?} cannot be canonically encoded"));
                refusal = refusal.with_evidence(inner.reason);
                for line in inner.evidence {
                    refusal = refusal.with_evidence(line);
                }
                refusal
            }
            None => Refusal::new("reply cannot be canonically encoded").with_evidence(cause.reason),
        };
        for line in cause.evidence {
            if !refusal.evidence.contains(&line) {
                refusal = refusal.with_evidence(line);
            }
        }
        refusal
    })
}

/// The first top-level fact that cannot be canonically encoded, so a refusal can name it instead
/// of saying only that the whole envelope failed.
fn offending_fact(value: &Value) -> Option<(&str, Refusal)> {
    let Value::Object(facts) = value else {
        return None;
    };
    let mut keys: Vec<&String> = facts.keys().collect();
    keys.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
    keys.into_iter().find_map(|key| {
        let mut single = Map::new();
        single.insert(key.clone(), facts.get(key).cloned().unwrap_or(Value::Null));
        canonical::encode(&Value::Object(single))
            .err()
            .map(|refusal| (key.as_str(), refusal))
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn argv(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    fn collected(items: &[&str]) -> Vec<String> {
        collect_args(&argv(items)).expect("collect_args")
    }

    fn run_captured(outcome: Result<Reply, Refusal>, json: bool) -> (i32, String, String) {
        let mut out = String::new();
        let mut err = String::new();
        let code = {
            let mut stdout = |bytes: &[u8]| {
                out.push_str(std::str::from_utf8(bytes).expect("UTF-8 test payload"));
                Ok(())
            };
            let mut stderr = |text: &str| err.push_str(text);
            finish(outcome, json, &mut stdout, &mut stderr)
        };
        (code, out, err)
    }

    #[test]
    fn a_global_json_reaches_the_verb_as_its_after_verb_switch() {
        assert_eq!(collected(&["--json", "validate"]), ["validate", "--json"]);
        assert_eq!(collected(&["validate", "--json"]), ["validate", "--json"]);
        assert_eq!(
            collected(&["--json", "show", "id"]),
            ["show", "id", "--json"]
        );
        // The switch goes before the marker, so a literal `--json` after it stays positional.
        assert_eq!(
            collected(&["--json", "list", "--", "--json"]),
            ["list", "--json", "--", "--json"]
        );
        assert_eq!(
            collected(&["list", "--", "--json"]),
            ["list", "--", "--json"]
        );
        assert_eq!(
            collected(&["--json", "--", "init"]),
            ["--", "init", "--json"]
        );
        assert!(collected(&["--json"]).is_empty());
    }

    #[test]
    fn global_json_detection_stops_at_the_double_dash() {
        assert!(global_json(&argv(&["--json", "status"])));
        assert!(global_json(&argv(&["status", "--json"])));
        assert!(!global_json(&argv(&["status", "--", "--json"])));
        assert!(!global_json(&argv(&["--", "--json", "status"])));
    }

    #[cfg(unix)]
    #[test]
    fn collect_args_refuses_non_utf8_by_position_instead_of_panicking() {
        use std::os::unix::ffi::OsStringExt;

        let non_utf8 = OsString::from_vec(b"\xff".to_vec());
        let mut arguments = argv(&["show"]);
        arguments.push(non_utf8);
        let refusal = collect_args(&arguments).expect_err("a non-UTF-8 argument is refused");
        assert!(refusal.reason.to_lowercase().contains("utf-8"), "{refusal}");
        assert!(
            refusal.evidence.iter().any(|line| line.contains("2")),
            "{refusal}"
        );
        let rendered = refusal.to_string();
        assert!(rendered.starts_with("deccy: "), "{rendered}");
        assert!(
            rendered.lines().skip(1).all(|line| line.starts_with("  ")),
            "{rendered}"
        );
    }

    #[test]
    fn the_verb_table_is_exactly_section_five_in_order() {
        assert_eq!(
            VERBS.iter().map(|verb| verb.name).collect::<Vec<_>>(),
            [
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
            ],
        );
    }

    #[test]
    fn aliases_never_shadow_a_verb_or_a_dispatch_word() {
        let mut aliases: Vec<&str> = Vec::new();
        for (alias, canonical) in ALIASES {
            assert!(
                !aliases.contains(alias),
                "alias {alias:?} is declared twice"
            );
            aliases.push(alias);
            assert!(
                VERBS.iter().any(|verb| verb.name == *canonical),
                "{alias:?} names {canonical:?}, which is not a verb"
            );
            assert!(
                !VERBS.iter().any(|verb| verb.name == *alias),
                "{alias:?} would shadow a canonical verb"
            );
            for reserved in ["help", "--help", "--version"] {
                assert_ne!(*alias, reserved, "{alias:?} would shadow {reserved:?}");
            }
        }
        assert_eq!(lookup("ls").expect("ls").name, "list");
        assert_eq!(lookup("v").expect("v").name, "validate");
        assert!(lookup("l").is_err(), "ambiguous letters stay unaliased");
    }

    #[test]
    fn a_failed_reply_envelope_has_no_error_field() {
        let reply = Reply::new("validate")
            .line("collision: both nodes claim src/lib.rs")
            .fact("problems", json!(1))
            .failed();
        let (code, stdout, stderr) = run_captured(Ok(reply), true);

        assert_eq!(code, 1);
        assert_eq!(stderr, "", "a report is not a refusal");
        let envelope: Value = serde_json::from_str(&stdout).expect("one JSON object");
        assert_eq!(envelope["ok"], json!(false));
        assert_eq!(envelope["verb"], json!("validate"));
        assert_eq!(envelope["problems"], json!(1));
        assert!(
            envelope
                .as_object()
                .expect("an object")
                .get("error")
                .is_none(),
            "a failed reply is not a refusal: {envelope}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_after_a_literal_double_dash_is_refused_too() {
        use std::os::unix::ffi::OsStringExt;

        let mut arguments = argv(&["help", "--"]);
        arguments.push(OsString::from_vec(b"\xff".to_vec()));
        let refusal = collect_args(&arguments).expect_err("everything after `--` is still UTF-8");
        assert!(refusal.reason.to_lowercase().contains("utf-8"), "{refusal}");
        assert!(
            refusal.evidence.iter().any(|line| line.contains("3")),
            "the offending argument is numbered: {refusal}"
        );
    }

    #[test]
    fn a_failed_reply_prints_its_report_in_full_and_exits_one() {
        let failed = || {
            Reply::new("validate")
                .line("collision: both nodes claim src/lib.rs")
                .line("invalid 1 problems")
                .fact("problems", json!(1))
                .failed()
        };

        let (code, stdout, stderr) = run_captured(Ok(failed()), false);
        assert_eq!(code, 1, "a failed verdict is not a success");
        assert_eq!(stderr, "", "a report is not a refusal");
        assert_eq!(
            stdout,
            "collision: both nodes claim src/lib.rs\ninvalid 1 problems\n"
        );

        let (code, stdout, stderr) = run_captured(Ok(failed()), true);
        assert_eq!(code, 1);
        assert_eq!(stderr, "");
        assert!(stdout.starts_with("{\"ok\":false,"), "{stdout}");
        assert!(stdout.contains("\"verb\":\"validate\""), "{stdout}");
        assert!(stdout.contains("\"problems\":1"), "{stdout}");
        assert_eq!(stdout.bytes().filter(|byte| *byte == b'\n').count(), 1);

        let mut out = |_: &[u8]| Err(io::ErrorKind::BrokenPipe.into());
        let mut err = |_: &str| {};
        assert_eq!(finish(Ok(failed()), true, &mut out, &mut err), 1);
        assert_eq!(finish(Ok(failed()), false, &mut out, &mut err), 1);
    }

    #[test]
    fn an_unencodable_reply_is_a_refusal_at_exit_one() {
        let unencodable = || {
            Reply::new("init")
                .line("a line that must not be printed either")
                .fact("ratio", json!(0.5))
        };
        let (code, stdout, stderr) = run_captured(Ok(unencodable()), true);
        assert_eq!(code, 1);
        assert!(stdout.contains("\"ok\":false"), "{stdout}");
        assert!(stdout.contains("ratio"), "{stdout}");
        assert_eq!(stderr, "");

        let refusal = render_reply(unencodable(), true).expect_err("a float is refused");
        let rendered = refusal.to_string();
        assert!(rendered.contains("ratio"), "{rendered}");
        assert!(rendered.contains("0.5"), "{rendered}");
    }

    #[test]
    fn a_raw_bytes_payload_writes_once_and_keeps_the_broken_pipe_exit_code() {
        let raw = b"first line\n\xff\x00last line".to_vec();
        let reply = || Reply::new("show").raw_bytes(raw.clone());
        assert_eq!(
            render_payload(reply(), false).expect("human bytes"),
            raw,
            "a bytes payload is printed verbatim, with no added newline or transcoding"
        );

        // One payload leaves through one stdout call, with the outcome's own exit code.
        let mut writes: Vec<Vec<u8>> = Vec::new();
        let mut out = |bytes: &[u8]| {
            writes.push(bytes.to_vec());
            Ok(())
        };
        let mut err = String::new();
        let mut stderr = |text: &str| err.push_str(text);
        assert_eq!(finish(Ok(reply()), false, &mut out, &mut stderr), 0);
        assert_eq!(writes, [raw.clone()], "one stdout write of the exact bytes");
        assert_eq!(err, "", "a success is silent on stderr");

        // A vanished consumer suppresses the payload but not the verdict: success stays 0.
        let mut gone = |_: &[u8]| Err(io::ErrorKind::BrokenPipe.into());
        let mut err = String::new();
        let mut stderr = |text: &str| err.push_str(text);
        assert_eq!(finish(Ok(reply()), false, &mut gone, &mut stderr), 0);
        assert_eq!(err, "", "a broken pipe suppresses a success silently");
        let mut err = String::new();
        let mut stderr = |text: &str| err.push_str(text);
        assert_eq!(
            finish(Ok(reply().failed()), false, &mut gone, &mut stderr),
            1,
            "a failed verdict keeps its own code even with a broken pipe"
        );
        assert_eq!(err, "", "a failed reply is a report, not a refusal");

        // Any other write error is a refusal at 1, named on stderr.
        let mut unwritable = |_: &[u8]| Err(io::ErrorKind::PermissionDenied.into());
        let mut err = String::new();
        let mut stderr = |text: &str| err.push_str(text);
        assert_eq!(finish(Ok(reply()), false, &mut unwritable, &mut stderr), 1);
        assert!(err.contains("could not write to stdout"), "{err}");

        // A suppressed refusal is still explained on stderr, with its exit code intact.
        let mut err = String::new();
        let mut stderr = |text: &str| err.push_str(text);
        let refusal =
            Refusal::new("node has no rationale to show").with_evidence("rationale: null");
        assert_eq!(finish(Err(refusal), true, &mut gone, &mut stderr), 1);
        assert!(err.contains("node has no rationale to show"), "{err}");
        assert!(err.contains("rationale: null"), "{err}");
    }

    #[test]
    fn a_raw_bytes_payload_is_refused_under_json_without_entering_the_envelope() {
        let raw = b"\xff bytes".to_vec();
        let refusal = render_reply(Reply::new("show").raw_bytes(raw.clone()), true)
            .expect_err("a bytes payload has no JSON string form");
        let text = refusal.to_string();
        assert!(text.contains("raw_bytes"), "{text}");
        assert!(text.contains("JSON"), "{text}");

        let (code, stdout, stderr) =
            run_captured(Ok(Reply::new("show").raw_bytes(raw.clone())), true);
        assert_eq!(code, 1, "a JSON bytes payload is a refusal");
        assert_eq!(stderr, "", "the JSON refusal is written to stdout");
        assert!(stdout.contains("\"ok\":false"), "{stdout}");
        assert!(stdout.contains("raw_bytes"), "{stdout}");
        assert!(
            !stdout.as_bytes().contains(&0xff),
            "no raw bytes in the envelope"
        );
        let envelope: Value = serde_json::from_str(&stdout).expect("one JSON object");
        assert_eq!(envelope["ok"], json!(false));
        assert!(
            !stdout.contains("record"),
            "no payload fact leaked: {stdout}"
        );
    }

    #[test]
    fn a_string_payload_keeps_its_exact_human_bytes_and_its_json_facts() {
        let reply = || {
            Reply::new("list")
                .line("ktvsvszp  decision  text  31ec1321  Title")
                .fact("nodes", json!([{"id": "ktvsvszp"}]))
        };
        let human = b"ktvsvszp  decision  text  31ec1321  Title\n".to_vec();
        assert_eq!(render_payload(reply(), false).expect("human"), human);

        let (code, out, err) = run_captured(Ok(reply()), false);
        assert_eq!(code, 0);
        assert_eq!(out.as_bytes(), human.as_slice());
        assert_eq!(err, "");

        let (code, out, err) = run_captured(Ok(reply()), true);
        assert_eq!(code, 0);
        assert_eq!(err, "");
        let envelope: Value = serde_json::from_str(&out).expect("one JSON object");
        assert_eq!(envelope["ok"], json!(true));
        assert_eq!(envelope["verb"], json!("list"));
        assert_eq!(envelope["nodes"], json!([{"id": "ktvsvszp"}]));
        assert!(envelope.get("lines").is_none(), "a fact reply is not help");

        // The other String payload form is also verbatim in human mode and fact-free in JSON.
        let raw = || Reply::new("status").raw("first\nsecond");
        assert_eq!(
            render_payload(raw(), false).expect("raw human"),
            b"first\nsecond"
        );
        let (code, out, err) = run_captured(Ok(raw()), true);
        assert_eq!(code, 0);
        assert_eq!(err, "");
        let envelope: Value = serde_json::from_str(&out).expect("one JSON object");
        assert_eq!(envelope["verb"], json!("status"));
        assert!(envelope.get("lines").is_none());
    }

    #[test]
    fn help_and_version_answers_render_in_both_modes() {
        let (code, stdout, stderr) = run_captured(Ok(help_reply()), false);
        assert_eq!(code, 0);
        assert_eq!(stderr, "");
        for verb in VERBS {
            assert!(stdout
                .lines()
                .any(|line| line.split_whitespace().any(|word| word == verb.name)));
        }

        let (code, stdout, stderr) = run_captured(Ok(help_reply()), true);
        assert_eq!(code, 0);
        assert_eq!(stderr, "");
        let value: Value = serde_json::from_str(&stdout).expect("one JSON object");
        assert_eq!(value["ok"], json!(true));
        assert!(value["lines"].as_array().is_some());

        let (code, stdout, stderr) = run_captured(Ok(version_reply()), true);
        assert_eq!(code, 0);
        assert_eq!(stderr, "");
        let value: Value = serde_json::from_str(&stdout).expect("one JSON object");
        assert_eq!(value["verb"], json!("version"));
        assert_eq!(value["version"], json!(env!("CARGO_PKG_VERSION")));
    }
}
