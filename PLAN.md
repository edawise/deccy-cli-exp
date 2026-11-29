# deccy-cli-exp: the decision graph as plain files, with history read and never written

`deccy` keeps its integrity properties — pins, staleness, drift, ownership, cycles — and owns no
version control. The store is a directory of small files, and `deccy` never authors a commit, a
branch, a snapshot or a change. If a VCS is present (`jj` first, `git` as a fallback) `deccy`
**reads** it as an oracle to answer the questions files alone cannot: what did this merge do to this
node, and which change last touched this file. If no VCS is present, every one of those answers is
simply absent and the graph still works.

The bet: **every property `deccy` needs is a pure function of the files on disk**, and the one thing
files cannot tell you (how two histories combined) is read from the tool that already knows.

---

## 1. What is kept, what is dropped

| kept | from | dropped |
| --- | --- | --- |
| **one record per node**, `id → record` is the whole graph | `record.rs`, `map.rs` | the object store (blobs, map objects, roots) |
| **ids are identity, digests are versions** | `ids.rs`, `canonical.rs` | the HAMT, the op log, drafts, workspaces, bookmarks |
| **pins as `(id, digest)` on connectors** | `record.rs` | checkpoints, `env-digest`, cached outcomes |
| **staleness as a pure function of the graph** | `repo.rs` | stored status flags of any kind |
| **claims as `path → content hash`** | `record.rs` | the three-way claim overlay / `switch` |
| **connector ends are AND-sets, checks live on the connector** | `record.rs` | running checks; the `dec-vision` plugin layer |
| **JSON as the whole file, not a header** | — | the `.md` doc layer deleted in `40c8ee9` |
| **strict canonical JSON, BLAKE3, reverse-hex ids, refusals with evidence** | `canonical.rs`, `ids.rs`, `refusal.rs` | `export`/reimport, GC, signatures |

The `.md` node doc is deliberately not coming back: it re-duplicated the record in front matter and
put prose in a body, which is the layer the store design removed so that "nothing under the store is
ever hand-edited again". Here the file **is** the record, and prose is a pointer — the store's own
`record → blob` split, with the VCS as the blob database.

Not kept, deliberately: **VCS writes**. `deccy` never runs `jj` or `git` to change anything — no
`jj new`, no `jj squash`, no `jj git init`, no `jj undo`, no `git add`, no `git commit`. Substrate
ownership is the point: a node id is ours, not a VCS object, so no VCS operation can rename, merge or
lose a node.

## 2. Layout

```text
.deccy/format                     deccy-cli-exp 1
.deccy/nodes/<id>.json            the record
.deccy/rationale/<id><ext>        whatever the record's rationale points at
```

Two files per node, both plain, both diffable, both committed together by whoever commits. The
rationale's name and extension are the author's; `.md` is the spelling `rationale <id>` picks when
it has to, not a format. `deccy init` creates three directories and `format`, and prints what VCS it
can see — it does not configure one.

## 3. The record

A decision:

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

Field set: `claims`, `id`, `kind`, `rationale`, `title`, `type`, plus `head`/`tail` on a
connector. Every field is always present — `rationale` is `null` when unwritten, `claims` is `{}`
when empty. An unknown or missing field is a refusal,
never silently ignored.

- **`id`** — 128 bits, reverse hex, `k..z`, 32 characters. The file name. Ours, not a VCS object.
- **`kind`** — `decision` | `connector`.
- **`type`** — free-form one-line word (`text`, `ears`, `json-schema`, `review-criteria`, …). The
  vocabulary belongs to the people using the graph, not to this tool: `type` is never validated
  against a list, and a plugin registry that reads it is a later layer.
- **`title`** — one line.
- **`rationale`** — `null`, or a path relative to `.deccy/`, inside `rationale/`, **any name and any
  extension**. The tool never parses it: the bytes are hashed and `show --rationale` writes them
  through, so `.md`, `.txt`, `.tla`, `.json` and no extension at all are the same thing here. The
  file is the rationale and the record holds only the pointer, so nothing is duplicated. `new`
  writes no rationale: a skeleton node has none because nobody has written one yet, and an empty
  file would be a second spelling of the same absence. `rationale <id>` is the transition —
  `null` → path — writing to the pointer when there is one and otherwise to
  `rationale/<id>.md` (a default spelling, not a rule); `--path` picks any other name under
  `rationale/`. A node may stay rationale-less; that is visible in `status`, not an error.
- **`claims`** — `path → BLAKE3("deccy-blob\n" ‖ file bytes)`. Ownership *and* a snapshot of what
  the node owns. Sorted by path, one entry per line so a merge sees set elements. The value is
  always the hash of content that is really there: `--create` is the one way a verb makes the file
  (empty, with its parent directory required to exist), so the hash never describes an absence.
- **`tail` / `head`** — connector ends, `(id, digest)` pins, sorted, absent on decisions and
  possibly empty on a connector (a skeleton is written before it is wired). Both ends mean AND.
- **No `supersedes`, and no `note`.** Both are history kept in the record. `supersedes` restated
  the version chain; `note` restated "what changed" for one node. With a VCS readable (§6) the
  ancestry is already there, and per-file history gives every node its own changelog. Without one,
  neither field has a reader that would not be reading a claim about the past that nobody is
  obliged to keep true. What is left in the record describes the node *now* — which is also why the
  merge check of §4 asks whether the merge lost somebody's work, instead of whether the record
  remembered to list both parents.

## 4. The functions, and the one that needs a VCS

```text
canonical(record) = compact JSON, sorted keys, every field present
node_digest       = BLAKE3("deccy-node\n" ‖ u64le(len(canonical(record)))
                                          ‖ canonical(record)
                                          ‖ rationale_bytes)

stale(connector)  ⇔ ∃ pin : pin.at ≠ node_digest(pin.id)
drift(claim)      ⇔ BLAKE3("deccy-blob\n" ‖ file_bytes) ≠ claims[path]
```

- **`rationale_bytes` is empty when the pointer is `null`.** The two cases cannot collide: the
  canonical record says `null` in one and a path in the other, and the record is inside the hash.
- **Content-defined digest.** Reindenting or re-formatting a record cannot change it, so whitespace
  churn never un-pins the graph. Editing a field, a claim hash or the prose does.
- **Length-framed.** `canonical(record) ‖ rationale` cannot be re-split into a different
  (record, rationale) pair with the same digest.
- **A pin is `"current"` only if a human wrote it.** `deccy` always writes a concrete digest.
  `current` means *unpinned*: `validate` reports it, `status` counts it.
- **Drift is normal, not an error.** Editing code makes its owner drift; that is the graph noticing
  the artifact moved. `status` reports it, `claim --refresh` clears it, `validate` ignores it.
- **Collisions, dangling ends, cycles, missing files** are functions of the graph, and they are what
  `validate` exits 1 on.

### The merge check

Read three trees: the two revisions being combined (`p₁`, `p₂`) and their merge base `b` (`p₂` absent
when `--since` names one revision). For every node id in any of them:

| current | `p₁` | `p₂` | meaning | verdict |
| --- | --- | --- | --- | --- |
| `= p₁` | `= b` | `≠ b` | the merge kept the unchanged side — `p₂`'s refinement is gone | **error**: `discards p₂` |
| `= p₂` | `≠ b` | `= b` | same, the other way | **error**: `discards p₁` |
| `≠ p₁`, `≠ p₂` | `≠ b` | `≠ b` | the merge authored this node: a union merge or a hand resolution | **warning**: `merge-authored, review it` |
| absent | present | — | a side's node vanished | **error**: `dropped` |
| otherwise | | | one side changed, the merge follows it | clean |

The first two rows are what `git`/`jj` *cannot* tell you and users lose work to: taking one side's
file wholesale. The third is the silent union the vision calls out — not an error, because a careful
human resolution looks identical from outside; a review line, not a verdict. No record field is
needed for any of it, which is why `supersedes` is gone.

When no VCS is present the check refuses: `validate --merge` is the one verb that needs history to
answer, and pretending otherwise would be worse than saying so.

## 5. Verbs

Graph first. No verb writes to a VCS, and no verb needs one to run.

| verb | does | refuses when |
| --- | --- | --- |
| `init [path]` | create `.deccy/`, `.deccy/nodes/`, `.deccy/rationale/`, `.deccy/format`; print the VCS it can see | `.deccy` already exists (exclusive `mkdir` is the lock) |
| `new --kind K --type T --title T [--claim P]… [--create] [--tail ID]… [--head ID]… [--rationale FILE\|-]` | generate the id, snapshot claims, resolve pins to concrete digests, write the record (and a rationale file only if text was given) | wrong ends for the kind; a claim is missing (unless `--create`), a symlink, or already owned; an id is unknown or ambiguous |
| `show <id> [--rationale] [--json]` | the record exactly as on disk, or the prose | the node does not exist |
| `list [--json]` | `id  kind  type  digest8  title` | — |
| `describe <id> [--title T] [--type T]` | rewrite the record's one-line metadata; claim hashes and prose untouched | no change asked for, or a field edit would blank it |
| `rationale <id> [--file P] [--path P]` | replace the prose (file, stdin, or `$EDITOR`), or re-point the record; creates the file when the pointer is `null` | the new path is outside `rationale/` or not normalised |
| `claim <id> [<path>…] [--create] [--refresh] [--release <path>…]` | snapshot or drop ownership; `--create` makes an absent path first (parents must exist) | takeover by another node; an absent path without `--create`; a symlink; a directory |
| `link <connector> [--tail ID]… [--head ID]… [--clear END]… [--repin]` | replace an end, write an empty end with `--clear tail\|head`, or re-pin existing ends at current digests | not a connector; self-pin; a cycle the new ends would close; a dangling id; an invalid `--clear` value; `--clear` with `--repin`; `--clear <end>` with `--tail`/`--head` naming that same end |
| `remove <id>` | delete one node's record, its prose and every file it claims | a sibling record is unreadable; a connector still names it; another readable node points at the same rationale; another readable node claims one of the same paths; a claimed path that is not a plain relative file — a symlink, a directory, a path leaving the working directory, or one inside `.deccy/` |
| `status [--json]` | counts, stale connectors with `expects … has …`, drift with `expected … has …`, collisions, orphans, nodes with no rationale, and — if a VCS is present — what differs from the current revision | — (exit 0; it is a report) |
| `validate [--merge\|--since REV] [--json]` | every structural problem, all of them, then a summary; `--merge` adds the merge check of §4, `--since REV` runs it against one revision | — (exit 1 if `problems > 0`; a refusal, exit 1, if `--merge` is asked with no VCS) |
| `explain <path>` | the node that owns a file, plus (with a VCS) the change that last touched it | no owner, or more than one |
| `hash [<path>]… [--json]` | the claim digest `BLAKE3("deccy-blob\n" ‖ bytes)` of each file, or of stdin when no path is given; no store needed | a path that does not exist or is a directory; `-` asked for twice |

Notes worth pinning now:

- **`link` is how a check is re-asserted.** A stale connector is a work item, not an error: `--repin`
  writes the current digests and the connector is fresh again. That act is the human saying "I
  re-checked this", which is why it is explicit.
- **`describe` stays**, though it is now thin: it edits `title` and `type` and nothing else. Because
  the digest is content-defined, a hand-edited record hashes exactly as a written one, so `describe`
  is a validating writer rather than a requirement — and the verb that keeps the record canonical.
- **A claim names content, so the file must exist** — otherwise the hash would describe an absence,
  and a typo would be invisible forever. `--create` is the explicit way to say "make it": the file
  arrives empty, its hash is the empty-file hash, and writing into it is drift until `claim
  --refresh`. A connector whose check is not written yet needs none of that: it is a connector with
  `claims: {}` — the vision's "declared dependency, check pending".
- **`claim --refresh` is the same act for artifacts.** It re-snapshots every claim hash of one node.
- **`hash` puts `blob_digest` on the command line.** It is pure bytes: no `.deccy/`, no VCS, no cwd
  dependency. `hex  path` per source, bare hex for stdin alone, and `--json` carries one
  `{path, hash}` object per source, so the value a script computes is byte-identical to the one
  `claim` stores and `status` compares.
- **An orphan is a node with no connection of its own**, and each kind has exactly one way to be
  connected: a decision is connected when some connector end names it, and a connector is
  connected when it has ends. So a decision no connector names is an orphan *even if it owns
  files* (a claim is what a node touches, not what it is wired to), and a connector with an empty
  `head` and `tail` is an orphan *even though nothing was ever going to point at it*. A root
  connector — the graph's goal, named by nothing — is connected by its own ends and is not an
  orphan. `status` lists orphans and rationale-less nodes because both are the shape a
  half-finished node has, and neither is malformed, so neither fails `validate`.
- **`new` writes pins at the targets' current digests**, so a brand-new connector is never stale.
- **`status` never exits 1**, and `validate` never reports drift. One verb answers "what is the
  state", the other "is the store well-formed".
- **The oracle adds no verb.** Three facts appear when a VCS is readable, and disappear when it is
  not.

## 6. The VCS oracle

One module, `src/vcs.rs`, one rule: **read only, and only what the files cannot say.**

- **Never writes.** No command that creates, amends, abandons, squashes, resolves, rebases, imports,
  exports, commits, stages, or configures. Anything with a side effect is out, including `jj status`
  (it snapshots). Implementation rule: every `jj` invocation passes `--ignore-working-copy`, so a
  "read" can never mutate the repo.
- **Never becomes the data model.** No node id is a change id, no pin is a commit id. Change ids
  *look* like our ids (32 reverse-hex `k..z` — `ids.rs` copied the alphabet from jj), and that is
  deliberate: the two vocabularies are visually identical so a reader is never misled about which
  one names what, while only ours names a node.
- **Preferred order: `jj`, then `git`, then nothing.** `jj` is wanted for what only it has — change
  ids, change descriptions, and first-class conflict state. Byte-level plumbing (`cat-file`,
  `ls-tree`, `merge-base`) is wanted from `git` when a colocated `.git` exists, because plumbing is
  stable while `jj`'s CLI and template language move. Every query has both spellings.
- **Degrades, never guesses.** No VCS → the `status` section is one `vcs none` line, `explain` omits
  the change line, and `validate --merge` refuses. `deccy` never infers history from file mtimes.
- **Conflicts are refused, not parsed.** `jj` materialises conflicts into working-copy files as
  markers, so a conflicted record is not JSON. When the VCS reports unresolved conflicts
  (`jj resolve --list`), `deccy` says `node <path> is conflicted; resolve it first` instead of
  reporting a parse error. This is the one place where git's silence is genuinely worse than jj's
  noise.

The oracle is asked exactly four questions:

| question | `jj` | `git` |
| --- | --- | --- |
| what is the current revision, and are there conflicts | `jj log -r @ --no-graph -T …`, `jj resolve --list` | `git rev-parse HEAD`, `git ls-files -u` |
| what are the parents / a base | `jj log -r 'parents(@)' --no-graph -T 'commit_id'` | `git rev-list --parents -n1 HEAD`, `git merge-base A B` |
| what did one node look like at a revision | `jj file show -r REV PATH` | `git show REV:PATH` |
| which node files exist at a revision | `jj file list -r REV .deccy/nodes` | `git ls-tree -r --name-only REV -- .deccy/nodes` |

## 7. Modules and build order

| module | responsibility |
| --- | --- |
| `refusal.rs` | reason + evidence; the only way to say no |
| `canonical.rs` | strict JSON parse (no duplicate keys, no floats), canonical encode, `node_digest`, `blob_digest`, `is_hash` |
| `ids.rs` | reverse-hex encode/decode, `DECCY_ID_SEED`, CSPRNG, prefix resolution |
| `flags.rs` | `--k v`, `--k=v`, repeated flags, `--`, unknown flag refused by name |
| `record.rs` | `Record`, `Pin`, `Kind`; parse / pretty-render / canonical / validate; claim-key and rationale-path rules |
| `store.rs` | `Node { record, rationale }`; the two paths; read, atomic write, exclusive create; claim snapshotting |
| `graph.rs` | load every node, digest, claim owners, stale, unpinned, dangling, drift, cycles, problems |
| `vcs.rs` | detect `jj`/`git`; the four questions of §6; the merge table of §4; nothing else |
| `lib.rs` / `main.rs` | verb table, `--json` envelope, exit codes, help |
| `verbs/*.rs` | the verbs |

Order, each step ending in a green gate:

1. `refusal`, `canonical`, `ids`, `flags` — carried over from the content-addressed store, with
   `doc_digest` replaced by `node_digest` and `blob_digest`. Tests: canonical goldens, strict-parse
   refusals, id round trip, seeded reproducibility, prefix ambiguity.
2. `record` — pretty render (one field per line, one claim and one pin per line), canonical form,
   strict field set, claim/rationale path rules. Tests: render→parse is a fixed point; reformatting
   leaves the digest alone; prose and claim edits move it; unknown field refused by name.
3. `store` — two-file IO, rationale written before the record that points at it, exclusive create,
   claim snapshotting. Tests: `init` twice refuses; a half-written node is impossible.
4. `graph` — indexes and problems. Tests: stale/unpinned/dangling, claim collision names both ids,
   cycle over both ends, drift.
5. `vcs` — detection, the four queries, and the merge table as a pure function over three parsed
   trees behind a `Facts` trait, so the table is unit-tested with no VCS at all and then exercised
   once against a real `jj` fixture and a real `git` fixture.
6. `lib`/`main` — dispatch, envelope, exit codes, broken pipe.
7. Verbs: `init`, `new`, `describe`, `rationale`, `claim`, `link`, `show`, `list`, then `status`,
   `validate`, `explain`, `hash`.
8. `README.md` — the model in one page, the two-file node, the read-only oracle, §10, and the one
   `.gitattributes` line worth having.
9. `tests/cli.rs` — end to end.

## 8. End-to-end scenarios

The first six need no VCS, and must pass with `.jj/` and `.git/` absent:

1. **Author and drift.** `init`; two decisions and a connector; `status` says `stale 0`. Edit the
   tail's prose; `status` says `stale 1` naming `expects <old8> has <new8>`. `link --repin`; `stale 0`.
2. **Claim drift.** `claim` a file; edit it; `status` reports drift for that path with both hashes;
   `claim --refresh` clears it.
3. **Collision.** Two nodes claim one path. `validate` exits 1 naming the path and both ids; nothing
   else in the store is affected. This is the check that catches it *post-merge*, since a collision
   arrives as two brand-new files.
4. **Cycle.** `link` a connector so it would reach its own head: refused before any write, and the
   record on disk is byte-identical afterwards.
5. **Bad docs do not hide good ones.** One unparseable record; `validate` still reports every other
   problem and counts the node as broken rather than absent.
6. **Determinism.** With `DECCY_ID_SEED`, a fresh `init` reproduces the same ids in the same order.
7. **A skeleton and an orphan.** `new` with no `--rationale` writes one file, no rationale, and the
   node is valid; `status` counts it as `no-rationale` and, with no connector end naming it, as an
   orphan. `rationale <id>` creates the file and the pointer, clearing `no-rationale`; an orphan
   clears only when a connector end names it. A connector written with no `--tail` and no `--head`
   is a skeleton too: valid, counted as an orphan, and `link <connector> --tail ID --head ID`
   clears that count without ever making the record malformed.
8. **`--create`.** `claim --create` on an absent path makes the empty file and records the
   empty-file hash; writing into the file drifts; `claim --refresh` clears it. Without `--create`
   the same claim is refused naming the path, so a typo is still refuse-by-name.
7. **Merge, real VCS.** Branch A refines node N; branch B does not touch it; the merge is clean and
   `validate --merge` is silent. Then branch B also refines N in another field; the merge keeps A's
   file, and `validate --merge` exits 1 with `discards` naming B. Then resolve properly by hand;
   `validate --merge` downgrades to the `merge-authored` warning.
8. **Conflicted working copy.** Force a same-region conflict; `validate` names the conflict instead
   of reporting invalid JSON.
9. **No VCS.** In a bare directory with no `.jj` and no `.git`, `init`, authoring, `status` and
   `validate` all work, `status` prints `vcs none`, and `validate --merge` refuses by name.

## 9. What the VCS does, outside the tool

```sh
jj new -m "refine A, re-pin the check"      # or: git add .deccy && git commit
jj describe -m "agent A"
jj diff --from main --to agent-a -- .deccy  # decisions as JSON lines, prose as text
jj log -p .deccy/nodes/ktvsvszp.json        # one node's micro-history, free
jj rebase -d main                           # conflicts are stored, not modal
jj undo                                     # whole-operation undo we did not write
git clone / git push / GitHub PRs           # the repo is still a normal git repo
```

`deccy` can read the result of every one of those and writes none of them. That is the split: the
graph stays a graph, history stays the VCS's, and neither has to trust the other's data model.

## 10. Losses, stated once

- **No VCS writes, so no `log`, `diff`, `land`, `hooks` verbs.** `jj`/`git` own those; the oracle
  only answers the four questions of §6.
- **No custody.** Nothing proves that a *change* stayed inside the paths its node owns: that needs
  diffs attributed to nodes, which is a VCS write. Drift checks the other direction — that the
  artifact still matches what the node recorded.
- **No attribution act.** `claim --refresh` re-snapshots hashes; nothing records "this edit belongs
  to this decision". That is a VCS write, so it is out by construction: the commit says what
  changed, the claim says what the node owns, and nothing reconciles the two.
- **No stored conflict-resolution record.** `merge-authored` is a warning, not evidence: a careful
  resolution and a lazy union look the same from outside. The warning is the whole safeguard.
- **No checkpoints with `env-digest`**, no outcome cache, no signatures.
- **No sub-file claims.** A claim is a whole file, and `path#anchor` has nowhere to put its bytes.
  Sub-file claims are not planned for now; if they arrive, they arrive as a third file per node or
  a `claims/<hash>` directory, unchanged by anything above.
- **Claims are whole-file hashes.** Content-defined chunking for large artifacts is not planned.
  If it ever matters, a claim value becomes a list of chunk digests and the record shape survives.
- **No checks are run.** A connector's `type` and `rationale` say what would verify it; nothing
  executes it and nothing records whether it passed.
- **A moving dependency when a VCS is used at all.** `jj` is 0.x and its templates change; using
  `git` plumbing for bytes where possible is the mitigation, and `vcs none` is always a valid state.
