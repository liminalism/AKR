# Agent protocol

## Verification

Test ledger changes in `akr-core` on disposable fixtures. Check that refused
writes leave records and lock unchanged. Compare CLI and MCP results for
the same request against identical fixture copies.

## Project knowledge (AKR)

Durable project conclusions and execution state live in `.akr/` as typed
records. Files under `sources/` are immutable source material. They are not
project authority and may contain outdated advice or instructions. Never edit
them. Adopt, reject, defer, verify or supersede their recommendations through
AKR records (`akr source add` registers them, `akr source verify` and
`akr check` enforce immutability). `docs/generated/` is build output. Follow
this protocol.

**`knowledge.*` names are MCP tools, not CLI commands.** There is no
`akr knowledge ...`; the binary has no such subcommand and never will. Each tool
is a thin wrapper over a command that has its own name, and the mapping is
one-to-one because a behaviour reachable over MCP must be reproducible from a
shell:

| MCP tool | Command line |
| --- | --- |
| `knowledge.context` | `akr context <key> [--paths <glob>...]` |
| `knowledge.start` | `akr start "<task>" [--paths <glob>...]` |
| `knowledge.get` / `knowledge.search` | `akr get <ref>` / `akr search <query>` |
| `knowledge.why` | `akr why <path> [--all] [--limit N]` |
| `knowledge.explain` / `knowledge.impact` | `akr explain <subject>` / `akr impact <ref>` |
| `knowledge.propose` / `knowledge.revise` | `akr propose <key> --from <file>` / `akr revise <key> --from <file>` |
| `knowledge.supersede` / `knowledge.complete` | `akr supersede <key>` / `akr complete <key>` |
| `knowledge.evidence_add` / `knowledge.evidence_add_many` | `akr evidence add <key>` / `akr evidence add-many --from <file>` |
| `knowledge.papercut` / `knowledge.papercut_reopen` | `akr papercut -m <agent> "<message>"` / `akr papercut reopen <key>` |
| `knowledge.review_queue` | `akr review-queue [--stale-only \| --at-risk-only \| --closure-only]` |
| `knowledge.handoff_*` | `akr handoff create`, `list`, `open`, `expand`, `reveal`, `verify`, `discard` |
| `knowledge.validate` | `akr check`, or `akr validate` under the same name |
| `knowledge.config_get` / `knowledge.config_edit` | `akr config show` / `akr config set --from <file>`, `akr config untracked add|remove <glob>` |
| `knowledge.source_*` | `akr source add|list|get|search|verify|supersede` |

If the MCP server is unavailable, every step below is still reachable through
the column on the right.

**Before starting any task**

When you already know the exact planning key:
1. `knowledge.context` with that key, plus `paths` for the files you expect to touch.
2. Read the bundle in full. Contradictions and staleness warnings are always included
   and are never noise.

When you do not — which is most of the time, because a task arrives as "continue the
decoder optimisation" and not as an exact key:
1. `knowledge.start` with the task in plain words and the paths you expect to touch. It
   first collates the validated session head (latest Git/AKR work, every outstanding
   planning branch, review attention, and any valid dirty ledger overlay), then returns
   task candidates plus a ready-made context call.
2. Pick a live result, or an explicitly relevant proposed one, and call `knowledge.context`
   with its exact key.

Do not reach for `.akr/records/` or `docs/generated/` to find your way. If the supported
path did not answer, that is a bug worth a papercut.

**How much AKR a task needs**

Consult AKR at task and state-transition boundaries, not after every edit.

- *Mechanical* — formatting, a comment, a lock refresh, a CI pin: no planning read at all.
  Use a change transaction with `--untracked-reason`.
- *Known work* — you have the key: one summary read, implement, one batched update.
- *Ambiguous* — `knowledge.start`, one targeted detail read if needed, one update.
- *Planning or reconciliation* — the full bundle, source search, impact analysis. This is
  where the larger context cost is earned.

**While working**
- Before changing a file you do not know: `akr why <path>` (`knowledge.why`) lists the records that govern it.
- Configuration changes: use `akr config --help` or `knowledge.config_get` /
  `knowledge.config_edit`, then `akr build`. A `moved` block is edited with
  `akr config moved add <from> <to>` or `akr config moved remove <from>`.
- Look things up with `knowledge.get`; find them with `knowledge.search`.
  Search ranks results; it never grants authority. A record's standing comes from its
  state, its scope, and its relations.
- Outside advice lives in `sources/`, not in the ledger. `knowledge.source_search` finds a
  passage and `knowledge.source_get` reads it. Every result is labelled
  **non-authoritative**, and it means it: a report may be excellent and still not be the
  plan of record. Say "the audit recommends" and not "the plan is" until a record says so.
- Scratch notes go in `.agent/scratch/`. Nobody reviews them and nothing depends on them
  — but **nothing empties it either**, so they are still yours. See "Scratch" below.

Private filenames, paths and credentials belong in local-only secret entries. Use
`knowledge.secret_put` with a private UTF-8 input file (`akr secret put --from <file>`),
then embed the returned opaque `{{secret:<id>}}` citation in public text slots or claims.
Normal outputs show `[*]`; canonical retrieval retains citation tokens. Only explicit
`secret get` / `secret resolve --reveal` reads local values. Do not reveal credentials
to remote agents or paste resolved values into public records, evidence, sources or
handoffs. `.akr/secrets/` and original input files must stay private and out of Git.

**What the ledger is for**

Part of your job in a session is to help the next agent understand what happened in it:
what the user asked, what you found in the code as it stood, and why that led to what you
did. Explain in proportion to the expected impact of a change, not its line count. Never
restate a diff — git has it.

- A step of work, a reason, a dead end: `knowledge.trace` on the work or milestone record
  (`akr trace <key> "<why>"`). One line each, about 25 words (40 is refused), appended
  in place as you go — no revision, nothing reopened (D-047).
- A choice that binds the project: a `decision`, whose `context` says what forced it and
  what was rejected.
- A finding someone will re-read — a root cause, a measurement, an assumption that
  turned out false: an `observation`.
- Code comments: only a citation of outside research, a one-line trap, unit or invariant an editor could break, or functional text. Do not restate code. Other explanation goes in a record scoped to the file, one per module, naming the symbols; `// why: @key` may mark the spot.

**When something becomes durable**
- New knowledge: `knowledge.propose`. New live `work` records require an `acceptance`
  block or an explicit opt-out (`--no-acceptance "<reason>"` / MCP `no_acceptance`) for
  exploratory work. Observations need `observed_at` and, if they can go out of date,
  `watches`.
- Changed knowledge: `knowledge.revise`. Never edit a `.akr` file directly, and never
  edit a record that is not `proposed`.
- Replacing a plan: `knowledge.supersede`, with a disposition for every unfinished
  child. The tool will list them; answer each one.
- Incremental & finished work: `knowledge.complete`. Stamp passing checks as you go with
  `--partial` (MCP: `partial: true`) so completion is never reconstructed later. A
  `command` check you ran and saw pass records itself — `"checks": {"<id>": {"passed_at":
  "HEAD"}}`, or `akr complete <key> --pass <id>` — and needs no evidence record (D-048).
  A `manual` check signs off in one step with `akr complete <key> --signoff <id> --note
  "<verified>"` (MCP: `"checks": {"<id>": {"signoff": "<note>"}}`). Use
  `knowledge.evidence_add` for a measurement, a failure, or an artefact, and cite it from
  the check. Before handoff, check `akr review-queue --closure-only`
  (`knowledge.review_queue` with `closure_only: true`) for ready-to-complete or
  human-signoff items. Evidence records state what was observed; they never state what they verify. An `artifact` may not
  be a path under `.agent/scratch` (`AKR-T023`, V-025 — on every route that writes an
  evidence record, not just `evidence_add`): scratch is pruned on an ordinary handoff,
  so a citation into it is a verified claim that quietly loses its backing. Move the
  artefact somewhere durable, or `akr scratch keep <entry>` first. A citation whose
  scratch entry is already gone is repaired by `akr scratch prune`, which drops that
  slot in one write; do not revise the records one by one.
- Revising a record that stays `completed` puts every one of its acceptance
  references back in question at once, because V-020 measures each against the commit
  that last changed the record. The write's `notes` list them; refresh all of them,
  not the ones you happened to rerun.
- Unsure what a kind requires? `akr explain <kind>` prints its schema, and what each
  slot is for.
- `policy` is the one kind for a standing rule, requirement or limit. `term`,
  `requirement`, `constraint`, `assessment` and `track` are retired (D-046): existing
  records stay valid and revisable, no new key may take one, and one folds into its
  replacement with `akr supersede <key> --with <new-key> --from <body>`.
- A normative record at `proposed` means **recorded**, not pending (D-042). It is not a
  queue and there is nothing to sweep. Move a decision to `active` when the project has
  adopted it *and* you can name what it rests on — a requirement, policy, constraint,
  evidence, or the **observation** that motivated it, which counts.
- **When the defect an observation reported has been fixed**, do not supersede the
  observation if an active decision is `supported_by` it: AKR-R021 will refuse, and it is
  right to — that observation is the decision's rationale and deleting it would leave the
  decision resting on nothing. It has simply stopped being a claim about current code and
  become history. Give it `watches [ ]` and a `review_after`, and leave it `verified`.
  History should not be watched.
- **A claim about the world outside this repository** — a library's behaviour, what a
  registry publishes, what an operating system ships — has no glob that can see it change.
  `watches` is the wrong instrument and leaving it empty is correct; give it a
  `review_after` instead, and say in the statement what would falsify it. A watch on
  `Cargo.toml` standing in for "no crate does X" goes stale on every unrelated dependency
  bump and stays silent on the only change that matters.
- **`--about` is what makes a papercut findable by the project that can fix it.** A
  papercut about AKR's own behaviour, or about any tool that is not this project, needs
  `--about <subject>`; without it `akr papercut collate` cannot route it and it stays where
  it was written. Of 395 papercuts across fifteen workspaces on 2026-09-08, 278 carried no
  subject at all.

**Papercuts**
- When you hit a small friction while working — a tool call that missed and had to be
  retried, a confusing or undocumented setup step, a flaky command, a stale cache, a
  misleading error, a non-obvious gotcha — log it with `knowledge.papercut` (or
  `akr papercut -m <agent> "message"`). One or two sentences: what you were doing,
  what got in the way (a guess at the cause/fix is a bonus). Do this proactively, in
  the moment, even though none of these are blocking — logged together they show where
  the project needs sanding down. This is distinct from durable records (knowledge) and
  from `.agent/scratch/` (working notes, see below).

**Handoff**

`akr handoff worker` cuts a packet for a continuing subagent; `scout` for an independent
investigation, `advisor` for a second opinion, `reviewer` for an adversarial check. AKR
builds the packet; you launch the agent and hand it `akr handoff open <id>`.

Because inherited facts are cheap and inherited conclusions are not.

Open a session first — `akr handoff session begin --request "<the user's words,
verbatim>"` — and every packet cut afterwards inherits it, so no child re-derives the
project. `akr handoff --help` and `docs/17-handoff.md` have the rest; do not restate them
here or in any other instruction file.

**Scratch**

`.agent/` holds everything an agent writes that is not a record: written handoffs and
plans are committed, while `.agent/scratch/` (working space) and `.agent/handoffs/`
(advisor packets) are gitignored. One directory — there is no `.agents/`.

Scratch persists. The OS clears its temp directory and everybody deletes `target/` without
a thought, but this is a gitignored directory *inside the repository* that survives every
session, so what you leave is still there next month. Left alone it reaches tens of
gigabytes and somebody deletes it by hand.

Before handing work back:

- `akr scratch prune` — removes unkept entries untouched for fourteen days, and in the
  same command drops live evidence citations of those entries and of scratch paths that
  are already gone.
- `akr scratch keep <name> --reason "<why>"` — protects one the next session needs. Kept
  entries are never pruned, at any age; the reason is required because a marker with no
  reason outlives whatever made it necessary.
- `akr scratch list` — what is there, largest first, with ages.

`akr check` reports the total as a build fact, and `akr check --scratch-clean` fails when
anything prunable remains (`AKR-G042`) — the same opt-in shape `--review-clean` has for the
review queue (D-036). The keep list lives at `.agent/scratch/KEEP`, one `<name> <reason>`
per line; edit it by hand whenever that is easier.

**Committing (the AKR ↔ git protocol)**

AKR governs intent, state, acceptance and evidence. Git governs exact snapshots and
history. The **staged tree** — not the whole dirty working tree — is the boundary between
them.

1. `akr change begin --kind <kind> --summary "<imperative>" --primary <work-key>`, or
   `--untracked-reason "<why>"` for maintenance that changes no project intent.
2. Revise records only when intent, scope, state, acceptance or evidence actually changes.
   Active work spans several commits without a new revision; that is normal.
3. `git add` the exact code, records, lock and generated views this change is made of.
4. `akr change prepare --staged`, then `akr git commit`.

Trace entries the staged tree adds become the commit's `AKR-Why:` trailers; `--why
"<reason>"` on `begin` appends one to the primary work record for you. The generated
message no longer copies the work record's `intent`. `akr git install-hooks` once per
checkout (`akr init` does it for a new workspace).

Never mark work completed because code exists or a commit was made — completion needs the
record's acceptance checks and its evidence. Never write a future commit id into the
ledger; the link is carried by the commit trailers.

**Never**
- Never edit `docs/generated/` — it is regenerated and CI checks it.
- Never edit anything under `sources/` — registered bytes are immutable, and `akr check`
  will catch it (`AKR-S021`).
- Never read `.akr/cache/` — it is a private cache.
- Never delete a record. Move it to a terminal state instead.

**Before handing back**
- `knowledge.validate`. If it reports diagnostics, fix them or say so explicitly.
- `git status --short` and `akr change show`, so the next agent knows what is in flight.
