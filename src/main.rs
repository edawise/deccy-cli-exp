//! The binary shim. Owned by the `lib`/`main` milestone: it becomes a two-line hand-off to
//! `deccy::run`, and nothing else ever lives here.

fn main() {
    eprintln!("deccy: verbs are not wired up yet");
    std::process::exit(1);
}
