# deccy-cli-exp

`deccy` keeps a decision graph as a directory of small files. It never authors a commit, branch,
snapshot or change: no `jj new`, no `git add`, no history written by the tool. If a VCS is present,
`jj` first and `git` as a fallback, `deccy` **reads** it as an oracle for what the files cannot say.
With no VCS the graph still works, and the three answers the oracle adds are simply absent: the
current revision, the change that last touched a path, and the merge verdict. The bet is that every
property `deccy` needs is a pure function of the files on disk, and that the one thing files cannot
tell you, how two histories combined, is read from the tool that already knows.

## Layout

```text
.deccy/format                     deccy-cli-exp 1
.deccy/nodes/<id>.json            the record
.deccy/rationale/<id><ext>        whatever the record's rationale points at
```

Two plain, diffable files per node once prose exists, committed together by whoever commits. The rationale's name and
extension are the author's; `.md` is a default spelling, not a format. `init` creates the three
directories and `format`, prints the VCS it can see, and configures nothing. The file **is** the
record: no header, no front matter, no `.md` doc layer in front of it. Prose is a pointer.

## The record

A decision, with digests elided at `…`:

```json
{
  "claims": {
    "src/store.rs": "9c1f2a…"
  },
  "id": "ktvsvszpzoxlzrsoqpvsuztsstmyvqvp",
  "kind": "decision",
  "rationale": "rationale/ktvsvszpzoxlzrsoqpvsuztsstmyvqvp.md",
  "title": "Put the store's objects in plain files behind a trait",
  "type": "text"
}
```

A connector adds `head` and `tail`, one pin per line:

```json
  "head": [
    {"at": "1f3c…", "id": "qonutznvlyssluxyzysswxltlztxlwro"}
  ],
  "tail": [
    {"at": "8e04…", "id": "pouvsykppxynykyovrslllkzyvvkzqmp"}
  ],
```

The field set is `claims`, `id`, `kind`, `rationale`, `title`, `type`, plus `head` and `tail` on a
connector. Every field is always present: `rationale` is `null` when unwritten and `claims` is `{}`
when empty. An unknown or missing field is a refusal, never silently ignored.

- `id` — 128 bits, reverse hex, alphabet `k..z`, 32 characters, the file name. Ours, not a VCS
  object; ids are identity, digests are versions.
- `kind` — `decision` or `connector`; only connectors have ends.
- `type` — a free-form one-line word (`text`, `ears`, `json-schema`, `review-criteria`). The
  vocabulary belongs to the people using the graph: `type` is never validated against a list.
- `title` — one line.
- `rationale` — `null` or a path relative to `.deccy/`, inside `rationale/`, with any name and any
  extension or none. `deccy` never parses it; it hashes the bytes and writes them through.
- `claims` — `path → BLAKE3("deccy-blob\n" ‖ bytes)`, one entry per line, sorted by path.
  Ownership plus a snapshot of what the node owns; the file must exist, and `--create` is the
  explicit way to make an empty one. `remove` deletes the files a node claims; release a claim first with `deccy claim <id> --release <path>` to keep an artifact.
- `head` / `tail` — one `{"at": …, "id": …}` pin per line, sorted by id, absent on decisions and
  possibly empty on a connector: `new` writes a skeleton connector with no ends, `link` fills them
  one end at a time, and `link --clear tail` / `link --clear head` are repeatable writes that empty
  the named end. `link --clear` refuses a value other than `tail`/`head`, `--clear` with `--repin`,
  and `--clear <end>` with `--tail`/`--head` naming that same end; repeating the same `--clear` is
  deduplicated, not refused. Both ends are AND-sets.

Nothing records `supersedes` or `note`: those restated history the VCS can already answer.

## The functions

```text
canonical(record) = compact JSON, sorted keys, every field present
node_digest       = BLAKE3("deccy-node\n" ‖ u64le(len(canonical(record)))
                                          ‖ canonical(record)
                                          ‖ rationale_bytes)

stale(connector)  ⇔ ∃ pin : pin.at ≠ node_digest(pin.id)
drift(claim)      ⇔ BLAKE3("deccy-blob\n" ‖ file_bytes) ≠ claims[path]
```

`rationale_bytes` is empty when the pointer is `null`; the canonical record still says `null` there,
so a written and an unwritten rationale cannot collide. The digest is content-defined: reindenting
or reformatting a record cannot unpin a graph, while editing a field, a claim hash, a pin or the
prose does. It is length-framed, so `canonical(record) ‖ rationale_bytes` cannot be re-split into a
different pair with the same digest.

A pin is `"current"` only if a human wrote that literal string; `deccy` always writes a concrete
digest, and `validate` reports unpinned ends while `status` counts them. Stale is a work item, not a
structural error. Drift is normal, not an error: code moved, so its owner's recorded hash no longer
matches. `status` reports drift with both hashes, `claim --refresh` clears it, and `validate` ignores
it. `deccy hash <path>` prints that same blob digest for any file, so a script can precompute or
verify a claim value with the tool that owns the spelling instead of re-implementing the prefix. It
needs no store and reads stdin when no path is given. Collisions, dangling ends, cycles, broken
records and missing files are graph functions, and they are what `validate` reports with exit 1. One
broken record does not hide the other findings.

## The merge check

Read the two revisions being combined (`p₁`, `p₂`) and their base (`b`); `p₂` is absent when
`--since` names one revision.

| current | `p₁` | `p₂` | meaning | verdict |
| --- | --- | --- | --- | --- |
| `= p₁` | changed or unchanged | `≠ b` and `≠ p₁` | the merge took `p₁`'s file wholesale; `p₂`'s different version is gone | **error**: `discards p₂` |
| `= p₂` | `≠ b` and `≠ p₂` | changed or unchanged | the same, the other way | **error**: `discards p₁` |
| `= p₁ = b` | `= b` | `≠ b` | the unchanged side was kept; `p₂`'s refinement is gone | **error**: `discards p₂` |
| `= p₂ = b` | `≠ b` | `= b` | the unchanged side was kept the other way | **error**: `discards p₁` |
| `≠ p₁`, `≠ p₂`, `≠ b` | `≠ b` | `≠ b` | the merge authored this node: a union merge or a hand resolution | **warning**: `merge-authored, review it` |
| absent | present | — | a side's node vanished, unless both sides removed it | **error**: `dropped` |
| otherwise | | | one side changed and the merge follows it, or both sides agree | clean |

The first two rows come first on purpose: a both-changed node taken wholesale is an error naming
the discarded side, not a clean follow. Taking one side's file is what `git` and `jj` cannot tell
you about, and what loses work. A hand resolution looks exactly like a union merge from outside,
so it earns a review line rather than a verdict. No record field is needed for any of this. It is
the one check files cannot answer, so `validate --merge` refuses when no VCS is present rather than
guessing from mtimes.

## Verbs

These are the thirteen verbs of §5. No verb writes to a VCS, and no verb needs one to run.

| verb | does | refuses when |
| --- | --- | --- |
| `init [path]` | create `.deccy/`, `nodes/`, `rationale/`, `format`; print the VCS in view | `.deccy` exists (exclusive `mkdir` is the lock) |
| `new --kind K --type T --title T [--claim P]... [--create] [--tail ID]... [--head ID]... [--rationale FILE\|-]` | generate the id, snapshot claims, resolve pins to concrete digests, write the record and a rationale only if text was given | wrong ends for the kind; a claim that is missing (unless `--create`), a symlink or already owned; an unknown or ambiguous id |
| `show <id> [--rationale] [--json]` | the record exactly as on disk, or the prose | the node does not exist |
| `list [--json]` | `id  kind  type  digest8  title` | — |
| `describe <id> [--title T] [--type T]` | rewrite `title` or `type`; claim hashes and prose untouched | no change asked for, or an edit that would blank a field |
| `rationale <id> [--file P\|-] [--path P]` | replace the prose from file, stdin or `$EDITOR`, or re-point the record | the new path is outside `rationale/` or not normalised |
| `claim <id> [<path>]... [--create] [--refresh] [--release <path>]...` | snapshot or drop ownership; `--create` makes an absent path first, parents must exist | takeover by another node; absent path without `--create`; a symlink; a directory |
| `link <connector> [--tail ID]... [--head ID]... [--clear END]... [--repin]` | replace an end, write an empty end with repeatable `--clear tail`/`--clear head`, or re-pin existing ends at current digests | not a connector; self-pin; a cycle the new ends would close; a dangling id; an invalid `--clear` value; `--clear` with `--repin`; `--clear <end>` with `--tail`/`--head` naming that same end |
| `remove <id>` | delete the node's record, its prose and every file it claims | a sibling record is unreadable; a connector still names it; another readable node points at the same rationale; another readable node claims one of the same paths; a claimed path that is not a plain relative file — a symlink, a directory, a path leaving the working directory, or one inside `.deccy/` |
| `status [--json]` | counts, stale ends as `expects … has …`, drift as `expected … has …`, collisions, orphans, nodes with no rationale, and any difference from the current revision | — (exit 0; it is a report) |
| `validate [--merge \| --since REV] [--json]` | every structural problem, all of them, then a summary; `--merge` adds §4, `--since REV` runs it against one revision | — (exit 1 if `problems > 0`; refusal at 1 for `--merge` with no VCS) |
| `explain <path> [--json]` | the node owning a file, plus, with a VCS, the change that last touched it | no owner, or more than one |
| `hash [<path>]... [--json]` | the claim digest `BLAKE3("deccy-blob\n" ‖ bytes)` of each file, or of stdin when no path is given; `hex  path` per source, bare hex for stdin alone | a path that does not exist or is a directory; `-` asked for twice |

### Aliases and short flags

Aliases are only recognised as the first word; everything else is unchanged. Canonical names are
what help, JSON envelopes, refusals and replies print.

| alias | verb | alias | verb |
| --- | --- | --- | --- |
| `ls` | `list` | `st` | `status` |
| `check` | `validate` | `owner` | `explain` |
| `prose` | `rationale` | `desc` | `describe` |
| `n` | `new` | `c` | `claim` |
| `d` | `describe` | `e` | `explain` |
| `i` | `init` | `r` | `rationale` |
| `v` | `validate` | `rm` | `remove` |

`l` and `s` are deliberately absent: each would have to choose between two verbs. Prefixes are
never guessed — `stat` and `val` are still unknown verbs.

Short flags are declared aliases, not inferences. The three before a verb are `-h` → `--help`,
`-j` → `--json` and `-V` → `--version`; after it every verb accepts `-h` and `-j`. The other short
forms are:

| verb | short flags |
| --- | --- |
| `new` | `-k` kind, `-d` decision, `-c` connector, `-t` type, `-T` title, `-p` claim, `-r` rationale, `-C` create |
| `show` | `-r` rationale |
| `describe` | `-T` title, `-t` type |
| `rationale` | `-f` file, `-p` path |
| `claim` | `-c` create, `-f` refresh, `-r` release |
| `link` | `-T` tail, `-H` head, `-r` repin |
| `remove` | `-h` help, `-j` json only |
| `validate` | `-m` merge, `-s` since |

`-d` and `-c` on `new` are presets: they set the `kind` value, so `deccy n -d …`, `deccy n -c …`
and `deccy n -k -d …` all mean what their long forms mean. In `new`, `--create` is `-C` because
`-c` is the connector preset. Long forms stay canonical everywhere. There are no combined short
flags (`-hj` is unknown), and a short flag a verb did not declare is refused by name.

Three operational points matter. No verb writes to a VCS; `status` never exits 1 while `validate`
does when it finds problems. `link --repin` and `claim --refresh` are how a human re-asserts a check
or an artifact: the first writes the targets' current digests, the second re-snapshots one node's
claim hashes. A new connector is never stale because `new` writes concrete digests, and a check
that is not written yet is simply a connector with `claims: {}`.

## The oracle

`src/vcs.rs` is read only. No command creates, amends, abandons, squashes, resolves, rebases,
imports, exports, commits, stages or configures anything; `jj status` is never used because it
snapshots. Every `jj` invocation passes `--ignore-working-copy`. `jj` is preferred, then `git`
plumbing where bytes are needed, then nothing. The oracle is asked exactly four questions:

| question | `jj` | `git` |
| --- | --- | --- |
| current revision, and conflicts | `jj log -r @ --no-graph -T …`, `jj resolve --list` | `git rev-parse HEAD`, `git ls-files -u` |
| parents / a base | `jj log -r 'parents(@)' --no-graph -T 'commit_id'` | `git rev-list --parents -n1 HEAD`, `git merge-base A B` |
| one node at a revision | `jj file show -r REV PATH` | `git show REV:PATH` |
| node files at a revision | `jj file list -r REV .deccy/nodes` | `git ls-tree -r --name-only REV -- .deccy/nodes` |

`jj` change ids look like ours, 32 reverse-hex `k..z` characters, deliberately: the two
vocabularies are visually identical, but only ours names a node, and no pin is a commit id.
`status` and `validate` name a conflicted record as `node <path> is conflicted; resolve it first`
before trying to parse it, since `jj` materialises conflicts as markers that would otherwise look
like bad JSON; `show` still prints the bytes on disk. With no VCS, `status` prints `vcs none`,
`explain` omits the change line, and `validate --merge` refuses by name.

## Losses

- No VCS writes means no `log`, `diff`, `land` or `hooks` verbs. `jj` and `git` own those.
- No undo. Removal deletes up to two store files, the record and its prose, plus every claimed artifact, by path with no hash check — a drifted claim is deleted too. Recovery, if any, is from the VCS's retained bytes — normally the committed files.
- No custody: nothing proves a *change* stayed inside the paths its node owns. Drift checks the
  other direction only, that the artifact still matches the record.
- No attribution act: `claim --refresh` re-snapshots hashes; nothing says "this edit belongs to
  this decision". The commit says what changed, the claim says what a node owns, and nothing
  reconciles the two.
- No stored conflict-resolution record. `merge-authored` is a warning, not evidence: a careful
  resolution and a lazy union look the same from outside.
- No checkpoints with `env-digest`, no outcome cache, no signatures.
- No sub-file claims. A claim is a whole-file hash; `path#anchor` has nowhere to put its bytes, and
  content-defined chunking for large artifacts is not planned.
- No checks are run. A connector's `type` and `rationale` say what would verify it; nothing
  executes it or records whether it passed.
- A moving dependency when a VCS is used at all: `jj` is 0.x and its templates change. `git`
  plumbing for bytes is the mitigation, and `vcs none` is always a valid state.

## Text, not a merge driver

Node files are pretty JSON with one set element per line, so a merge driver is never needed. They
should still be treated as text, with LF line endings kept in the index and the checkout:

```gitattributes
.deccy/nodes/*.json text eol=lf
```

## Getting started

Run this in an empty directory. Ids below are from one real run, clipped after eight characters.

1. `deccy init` claims the store and reports what it can see (`vcs none` here).
2. `mkdir -p notes`, write `notes/session.md`, then `deccy new --kind decision --type text --title "Keep the store in plain files" --claim notes/session.md` prints a new id. The file exists first, so the claim hashes bytes rather than an absence.
3. A connector pins the decision it concludes to the decisions it rests on, so `deccy new --kind decision --type text --title "Prose stays outside the record"` prints a second id; `deccy new --kind connector --type review-criteria --title "Every decision has a rationale" --tail <first id> --head <second id>` prints the connector id. Its pins are concrete digests, so a new connector is never stale. `--tail` and `--head` are optional: a connector written without them is a skeleton whose ends `deccy link` fills later.
4. `deccy list` gives `id`, `kind`, `type`, a digest prefix and the title.
5. `deccy status` gives counts and work items, ending in `vcs none`; it reports state, never failure.
6. `deccy validate` gives one summary line, `valid 0 problems`.
7. `deccy explain notes/session.md` names the owner; with no VCS there is no change line.
8. `deccy show <first id>` prints the record as written.
9. Write `.deccy/rationale/note.md` first; `deccy rationale <first id> --path rationale/note.md` points the record at it, and `deccy show <first id> --rationale` prints the prose. `--file P` writes the prose in one step instead.
10. `deccy describe <second id> --title "Prose stays in its own file"` rewrites one line and prints the new facts.
11. `deccy claim <first id> notes/session.md` re-snapshots one path; after editing that file, `deccy claim <first id> --refresh` re-snapshots all the node's claims.
12. `deccy link <connector> --repin` rewrites stale pins at the targets' current digests.
13. `deccy new --kind decision --type text --title "Scratch decision"` prints a fourth id; `deccy remove <scratch id>` prints its `id`, `title` and `prose none`, and deletes its record.
14. With a VCS present (`git init` and two commits in this throwaway directory; `deccy` writes neither), `deccy validate --merge` checks the graph against history. It is silent when it finds nothing.

Representative output from that run, with ids and hashes clipped:

```text
$ deccy init
vcs none
$ deccy new --kind decision --type text --title "Keep the store in plain files" --claim notes/session.md
nxvtxptz…
$ deccy new --kind decision --type text --title "Prose stays outside the record"
xvmlntvu…
$ deccy new --kind connector --type review-criteria --title "Every decision has a rationale" --tail nxvtxptz… --head xvmlntvu…
srmtuwvw…
$ deccy list
nxvtxptz…  decision  text  04ef2ce7  Keep the store in plain files
srmtuwvw…  connector  review-criteria  fb618936  Every decision has a rationale
xvmlntvu…  decision  text  b0b033b7  Prose stays outside the record
$ deccy status
nodes 3
decisions 2
connectors 1
stale 0
drift 0
collisions 0
orphans 0
no-rationale 3
missing-claims 0
missing-rationales 0
unpinned 0
dangling 0
cycles 0
broken 0
no-rationale nxvtxptz…
no-rationale srmtuwvw…
no-rationale xvmlntvu…
vcs none
$ deccy validate
valid 0 problems
$ deccy explain notes/session.md
path notes/session.md
node nxvtxptz…
$ deccy show nxvtxptz…
{
  "claims": {
    "notes/session.md": "084e1394…"
  },
  "id": "nxvtxptz…",
  "kind": "decision",
  "rationale": null,
  "title": "Keep the store in plain files",
  "type": "text"
}
$ deccy rationale nxvtxptz… --path rationale/note.md
id nxvtxptz…
rationale rationale/note.md
$ deccy show nxvtxptz… --rationale
Because prose is a pointer, not a header.
$ deccy describe xvmlntvu… --title "Prose stays in its own file"
id xvmlntvu…
title Prose stays in its own file
type text
$ deccy claim nxvtxptz… notes/session.md
id nxvtxptz…
claim notes/session.md 084e1394…
$ deccy claim nxvtxptz… --refresh
id nxvtxptz…
claim notes/session.md 5bc578e2…
$ deccy link srmtuwvw… --repin
id srmtuwvw…
$ deccy new --kind decision --type text --title "Scratch decision"
rmmnxpyr…
$ deccy remove rmmnxpyr…
id rmmnxpyr…
title Scratch decision
prose none
$ deccy validate --merge
```

`deccy` does not write history, run checks, prove custody, store resolutions, or replace the VCS's
`log` and `diff`; §10 is the full list of what is out of scope and why. The graph lives in two files
per node, and the history stays where it already was.

Licence: MIT OR Apache-2.0.
