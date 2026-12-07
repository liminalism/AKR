//! The write operations: `propose`, `revise`, `supersede`, `complete`, `abandon`.
//!
//! `docs/07-cli.md` §4 defines one pipeline and every operation here performs all of it:
//!
//! ```text
//! 1. parse     the current ledger
//! 2. apply     the requested change, in memory
//! 3. validate  the RESULTING ledger, and refuse what this write introduced (D-039)
//! 4. format    every touched record canonically
//! 5. write     touched files, atomically
//! ```
//!
//! **Validation is of the result, not the change**, and **failure writes nothing**.
//! Nothing reaches the disk before step 5, so every refusal leaves the working tree
//! byte-identical. `tests/ops_atomicity.rs` hashes every source file before and after
//! each failing path and asserts exactly that.
//!
//! # The lock is not touched
//!
//! No operation here writes `akr.lock`. A lock records a *build*: a commit, a
//! source-graph hash over every file, and the head resolutions at that commit (D-014).
//! A write operation knows none of those, and inventing them would put a fabricated build
//! in the file whose whole job is to be checkable. Every [`Outcome`] therefore carries
//! [`Outcome::lock_stale`], and the caller runs `akr build` afterwards.
//!
//! One consequence is worth stating plainly, because it looks like a bug: an operation
//! that moves a sealed record along its lifecycle — `supersede` setting the old head to
//! `superseded`, `complete` setting `completed` — changes that record's canonical text
//! and therefore its content hash. Between the write and the next `akr build`, `akr
//! check` reports `AKR-R052` (lock stale). That is correct and expected; see the note in
//! the P6 report about `docs/04` §8.3.

// `Refused` is a large `Err` variant, and deliberately so: it carries the structured
// refusal data the CLI and the MCP surface render — the unfinished children, the
// unsatisfied checks, the diagnostics and the help line. Boxing it to satisfy
// `result_large_err` would put a `Box` in the contract Writer B wires against, and add a
// dereference to a path that is not exceptional here. Refusing *is* a feature of these
// operations, not an error case to be made cheap.
#![allow(clippy::result_large_err)]

mod exclusion;
mod project;
mod stage;

use crate::diagnostics::codes::cli;
use crate::diagnostics::{Code, Diagnostic, Label, RuleId, Severity, Subject, codes};
use crate::model::{
    Class, ContentSlot, ContentValue, Disposition, Kind, Ledger, LogicalKey,
    Outcome as DispositionOutcome, Record, Reference, Relation, RevisionId, State,
};
use crate::syntax::{cst, emit};
use crate::validate;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub use exclusion::{WriteLock, verify_unchanged};
pub use project::{ProjectEdit, configure};
pub use stage::{LoadError, Staged};

// -------------------------------------------------------------------------------------
// results
// -------------------------------------------------------------------------------------

/// Which operation produced a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// A new key, or a new proposed revision.
    Propose,
    /// An edit to a proposed head, or a new revision of a sealed one.
    Revise,
    /// A new revision superseding the head.
    Supersede,
    /// A planning record moved to `completed`.
    Complete,
    /// A planning record moved to `abandoned`.
    Abandon,
    /// Legacy claims drafted into `proposed` records with a tracking record (P8).
    Import,
    /// A validated edit of the project configuration.
    Configure,
    /// A reasoning step appended to a work record's trace, in place (D-047).
    Trace,
}

impl Operation {
    /// The subcommand name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Propose => "propose",
            Self::Revise => "revise",
            Self::Supersede => "supersede",
            Self::Complete => "complete",
            Self::Abandon => "abandon",
            Self::Import => "import",
            Self::Configure => "config",
            Self::Trace => "trace",
        }
    }
}

/// What happened to one revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind {
    /// The revision did not exist before.
    Created,
    /// The revision existed and its body changed.
    Edited,
    /// Only the revision's `state` slot changed.
    StateChanged {
        /// The state it left.
        from: State,
        /// The state it entered.
        to: State,
    },
}

/// One revision touched by an operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// Which revision.
    pub id: RevisionId,
    /// What happened to it.
    pub kind: ChangeKind,
    /// The file it lives in, relative to the `.akr` directory.
    pub file: PathBuf,
}

/// A successful write.
#[derive(Debug, Clone)]
pub struct Applied {
    /// Which operation.
    pub operation: Operation,
    /// Every revision touched, in key order.
    pub changes: Vec<Change>,
    /// Files written, relative to the `.akr` directory.
    pub files: Vec<PathBuf>,
    /// Diagnostics that did not block the write. Empty under the strict default.
    pub diagnostics: Vec<Diagnostic>,
    /// Advisory lines about what the write leaves for the caller to look at.
    ///
    /// Not diagnostics: a note never blocks a write and never fails a strict build. It
    /// carries the things the pipeline can see and the next command cannot — most of all
    /// which acceptance evidence a revision of a completed record has just put back in
    /// question, which only shows up as `AKR-R022` after the commit lands.
    pub notes: Vec<String>,
    /// Whether `akr.lock` is now stale and the caller should run `akr build`.
    pub lock_stale: bool,
}

/// An unfinished child a supersession or abandonment must account for (D-017).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnfinishedChild {
    /// The child's key.
    pub key: LogicalKey,
    /// The state it is in, which is why it counts as unfinished.
    pub state: State,
}

/// An acceptance check that is not satisfied (V-020).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsatisfiedCheck {
    /// The check identifier.
    pub id: String,
    /// Why it is not satisfied, in one clause.
    pub reason: String,
}

/// A refused write. Nothing was written.
#[derive(Debug, Clone)]
pub struct Refused {
    /// Which operation.
    pub operation: Operation,
    /// The most specific code for the refusal.
    pub code: Code,
    /// The one-line reason.
    pub message: String,
    /// Every diagnostic the resulting ledger produced.
    pub diagnostics: Vec<Diagnostic>,
    /// Children needing a disposition, for `supersede` and `abandon`.
    pub unfinished_children: Vec<UnfinishedChild>,
    /// Checks blocking a `complete`.
    pub unsatisfied_checks: Vec<UnsatisfiedCheck>,
    /// A suggested fix, ready to render under `help:`.
    pub help: Option<String>,
}

impl Refused {
    fn new(operation: Operation, code: Code, message: impl Into<String>) -> Self {
        Self {
            operation,
            code,
            message: message.into(),
            diagnostics: Vec::new(),
            unfinished_children: Vec::new(),
            unsatisfied_checks: Vec::new(),
            help: None,
        }
    }

    fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// The refusal as a diagnostic, for callers that render one stream.
    #[must_use]
    pub fn diagnostic(&self) -> Diagnostic {
        Diagnostic {
            code: self.code,
            severity: Severity::Error,
            rule: None,
            message: self.message.clone(),
            primary: Label::new(Subject::Ledger),
            notes: Vec::new(),
            help: self.help.clone(),
        }
    }
}

/// The outcome of a write operation.
pub type WriteResult = Result<Applied, Refused>;

/// Backwards-compatible alias for the success type.
pub type Outcome = Applied;

// -------------------------------------------------------------------------------------
// context and requests
// -------------------------------------------------------------------------------------

/// Where to write, and under which diagnostic profile.
#[derive(Debug, Clone)]
pub struct WriteContext {
    /// The `.akr` directory.
    pub akr_dir: PathBuf,
    /// Whether warnings count as errors. `true` is the default profile (D-013).
    pub strict: bool,
    /// Author recorded on records this operation creates.
    pub author: Option<String>,
}

impl WriteContext {
    /// A context for the given `.akr` directory, strict, with no author.
    #[must_use]
    pub fn new(akr_dir: impl Into<PathBuf>) -> Self {
        Self {
            akr_dir: akr_dir.into(),
            strict: true,
            author: None,
        }
    }

    /// Sets the author recorded on new records.
    #[must_use]
    pub fn with_author(mut self, author: impl Into<String>) -> Self {
        self.author = Some(author.into());
        self
    }
}

/// How `revise` should treat the head.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReviseMode {
    /// Edit a `proposed` head in place; create a new revision from a sealed one.
    #[default]
    Auto,
    /// Edit the head in place. A sealed head is `AKR-C032`.
    InPlace,
    /// Always create revision n+1.
    NewRevision,
}

/// An edit to apply to a record.
#[derive(Debug, Clone, Default)]
pub struct Edits {
    /// Replace the title.
    pub title: Option<String>,
    /// Move to a state. An illegal transition fails validation with `AKR-T011`.
    pub state: Option<State>,
    /// Replace the whole record. Everything but the identifier is taken from it.
    pub replace_with: Option<Box<Record>>,
}

/// A disposition supplied on the command line, before its target is checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispositionRequest {
    /// The child being dispositioned.
    pub child: LogicalKey,
    /// What happened to it.
    pub outcome: DispositionOutcome,
    /// Where it went.
    pub into: Option<LogicalKey>,
    /// Why.
    pub note: Option<String>,
}

// -------------------------------------------------------------------------------------
// the operations
// -------------------------------------------------------------------------------------

/// Creates revision 1 of a new key, in the initial state of its class.
///
/// The record is written to the conventional file for its namespace and kind group,
/// creating it if needed. An existing key is refused: use [`revise`].
///
/// # Errors
/// Refuses if the key exists, or if the resulting ledger does not validate.
pub fn propose(
    context: &WriteContext,
    key: &LogicalKey,
    kind: Kind,
    title: &str,
    template: Option<Record>,
) -> WriteResult {
    let (mut staged, _write_lock) = load_locked(context, Operation::Propose)?;
    if !staged.ledger.revisions_of(key).is_empty() {
        return Err(Refused::new(
            Operation::Propose,
            codes::L041,
            format!("{key} already exists"),
        )
        .with_help(format!("use `akr revise {key}` to change it")));
    }
    refuse_retired_kind(Operation::Propose, key, kind)?;

    let id = RevisionId::new(key.clone(), 1);
    let mut record = template.unwrap_or_else(|| blank(&id, kind));
    record.id = id.clone();
    record.kind = kind;
    if !title.is_empty() {
        record.title = title.to_owned();
    }
    if record.title.is_empty() {
        record.title = key.to_string();
    }
    if record.author.is_none() {
        record.author.clone_from(&context.author);
    }
    refuse_work_without_acceptance(Operation::Propose, &record)?;

    let file = conventional_file(key, kind);
    apply(
        context,
        staged_mut(&mut staged),
        Operation::Propose,
        &file,
        &record,
        ChangeKind::Created,
    )
}

/// Whether a `work` record carries an explicit opt-out from acceptance checks in its
/// `note` slot (`no_acceptance: <reason>` or `exploratory: <reason>`).
#[must_use]
pub fn has_no_acceptance_opt_out(record: &Record) -> bool {
    let Some(ContentValue::Prose(note) | ContentValue::Text(note)) =
        record.get(ContentSlot::Note)
    else {
        return false;
    };
    note.lines().any(|line| {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        (lower.starts_with("no_acceptance:") && trimmed["no_acceptance:".len()..].trim() != "")
            || (lower.starts_with("exploratory:") && trimmed["exploratory:".len()..].trim() != "")
    })
}

/// Stamps an explicit `no_acceptance: <reason>` marker into a record's `note` slot.
pub fn apply_no_acceptance_opt_out(record: &mut Record, reason: &str) {
    let marker = format!("no_acceptance: {}", reason.trim());
    match record.content.get_mut(&ContentSlot::Note) {
        Some(ContentValue::Prose(existing) | ContentValue::Text(existing)) => {
            if !existing.trim().is_empty() {
                existing.push('\n');
            }
            existing.push_str(&marker);
        }
        _ => {
            let value = if marker.contains('\n') {
                ContentValue::Prose(marker)
            } else {
                ContentValue::Text(marker)
            };
            record.content.insert(ContentSlot::Note, value);
        }
    }
}

/// Write-time acceptance gate for `work` records (non-retroactive on existing ledgers).
///
/// New live `work` records must carry either an `acceptance` block with at least one check
/// or an explicit opt-out (`--no-acceptance "<reason>"` / `no_acceptance: <reason>` in
/// `note`). Existing work records in historical ledgers that predate this gate remain
/// valid and revisable, but removing acceptance checks from a work record that already had
/// them is refused without an explicit opt-out.
fn refuse_work_without_acceptance(operation: Operation, record: &Record) -> Result<(), Refused> {
    if record.kind != Kind::Work || !record.is_live() {
        return Ok(());
    }
    let has_checks = record
        .acceptance
        .as_ref()
        .is_some_and(|acceptance| !acceptance.checks.is_empty());
    if has_checks || has_no_acceptance_opt_out(record) {
        return Ok(());
    }
    Err(Refused::new(
        operation,
        codes::T006,
        format!(
            "{}: new live `work` record requires at least one acceptance check or an explicit opt-out",
            record.id
        ),
    )
    .with_help(
        "add an `acceptance` block (e.g. a `command` or `manual` check), or pass \
         `--no-acceptance \"<reason>\"` (MCP: `no_acceptance`) for exploratory work",
    ))
}

/// Refuses to create a new key with a retired kind (D-046, `AKR-T008`).
///
/// This is a check on the write, not a validation rule, because the ledger alone cannot
/// tell a record that predates the retirement from one written after it: both are
/// revision 1 of some key. A rule would turn every existing ledger red for holding its
/// own history. The write pipeline knows which keys it is creating, so the refusal lives
/// where that knowledge is — and every route that mints a key passes through here.
fn refuse_retired_kind(operation: Operation, key: &LogicalKey, kind: Kind) -> Result<(), Refused> {
    let Some(into) = kind.folds_into() else {
        return Ok(());
    };
    Err(Refused::new(
        operation,
        codes::T008,
        format!("{key}: `{kind}` is a retired kind; no new record may take it"),
    )
    .with_help(format!(
        "write it as a `{into}` (D-046); `akr explain {into}` lists its slots. Records that already have a retired kind stay readable and may still be revised"
    )))
}

/// Creates several revision-one records in one atomic pipeline pass.
///
/// This is the bulk primitive used when a verification run produces several evidence
/// records. Every key is checked before the in-memory edits are applied, the resulting
/// ledger is validated once, and either every touched file is committed or none is.
///
/// # Errors
/// Refuses an empty batch, an existing or repeated key, or an invalid resulting ledger.
pub fn propose_many(context: &WriteContext, templates: &[Record]) -> WriteResult {
    let (mut staged, _write_lock) = load_locked(context, Operation::Propose)?;
    if templates.is_empty() {
        return Err(Refused::new(
            Operation::Propose,
            cli::C031,
            "a proposal batch needs at least one record",
        ));
    }

    let mut seen = BTreeSet::new();
    let mut edits = Vec::with_capacity(templates.len());
    for template in templates {
        let key = &template.id.key;
        if !seen.insert(key.clone()) || !staged.ledger.revisions_of(key).is_empty() {
            return Err(Refused::new(
                Operation::Propose,
                codes::L041,
                format!("{key} already exists"),
            )
            .with_help(format!("use `akr revise {key}` to change it")));
        }
        refuse_retired_kind(Operation::Propose, key, template.kind)?;

        let mut record = template.clone();
        record.id = RevisionId::new(key.clone(), 1);
        if record.title.is_empty() {
            record.title = key.to_string();
        }
        if record.author.is_none() {
            record.author.clone_from(&context.author);
        }
        refuse_work_without_acceptance(Operation::Propose, &record)?;
        edits.push((
            conventional_file(key, record.kind),
            record,
            ChangeKind::Created,
        ));
    }

    apply_many(context, staged_mut(&mut staged), Operation::Propose, &edits)
}

/// Edits the head of a key, or creates revision n+1 of it.
///
/// A `proposed` head is edited in place: D-015 makes proposed revisions editable, and
/// creating revision 2 of a proposal nobody accepted would be noise. A sealed head
/// produces revision n+1 with a `supersedes` edge, which is the only way to change a
/// settled record.
///
/// # Errors
/// Refuses on an unknown key, an in-place edit of a sealed head (`AKR-C032`), or a
/// resulting ledger that does not validate.
pub fn revise(
    context: &WriteContext,
    key: &LogicalKey,
    mode: ReviseMode,
    edits: &Edits,
) -> WriteResult {
    revise_with_dispositions(context, key, mode, edits, &[])
}

/// Revises a record while dispositioning unfinished children of a sealed planning head.
///
/// This is the write-surface form of [`revise`]; the simpler function remains for callers
/// that know no pinned unfinished children exist.
pub fn revise_with_dispositions(
    context: &WriteContext,
    key: &LogicalKey,
    mode: ReviseMode,
    edits: &Edits,
    dispositions: &[DispositionRequest],
) -> WriteResult {
    let (mut staged, _write_lock) = load_locked(context, Operation::Revise)?;
    let head = head_of(&staged, key, Operation::Revise)?.clone();
    let file = file_of(&staged, &head.id, Operation::Revise)?;

    let in_place = match mode {
        ReviseMode::InPlace => {
            if head.is_sealed() {
                return Err(Refused::new(
                    Operation::Revise,
                    cli::C032,
                    format!(
                        "{} is sealed ({}); create a new revision",
                        head.id, head.state
                    ),
                )
                .with_help(format!("run `akr revise {key}` without --in-place")));
            }
            true
        }
        ReviseMode::NewRevision => false,
        ReviseMode::Auto => !head.is_sealed(),
    };

    let head_had_acceptance_or_opt_out = head.kind == Kind::Work
        && (head
            .acceptance
            .as_ref()
            .is_some_and(|acceptance| !acceptance.checks.is_empty())
            || has_no_acceptance_opt_out(&head));

    if !in_place {
        // A new revision must retire the old one in the same write. Leaving both live
        // would be two live heads (V-012), and `docs/07` §4 refuses to write a ledger
        // that does not validate — so the two cannot be separated. See the P6 report on
        // `docs/04` §2.1, which describes the unretired intermediate state.
        let mut record = edited(&head, edits);
        record.id = RevisionId::new(key.clone(), head.id.revision + 1);
        record.state = head.state;
        if let Some(state) = edits.state {
            record.state = state;
        }
        if head_had_acceptance_or_opt_out {
            refuse_work_without_acceptance(Operation::Revise, &record)?;
        }
        let mut applied = retire_and_replace(
            context,
            &mut staged,
            Operation::Revise,
            &head,
            record,
            dispositions,
        )?;
        if edits.state.is_none() {
            applied.notes.insert(
                0,
                format!(
                    "{} keeps state {} from the sealed head; pass --state to move it",
                    RevisionId::new(key.clone(), head.id.revision + 1),
                    head.state
                ),
            );
        }
        return Ok(applied);
    }

    let mut record = edited(&head, edits);
    record.id = head.id.clone();
    if head_had_acceptance_or_opt_out {
        refuse_work_without_acceptance(Operation::Revise, &record)?;
    }
    let change = if edits.state.is_some() && edits.title.is_none() && edits.replace_with.is_none() {
        ChangeKind::StateChanged {
            from: head.state,
            to: record.state,
        }
    } else {
        ChangeKind::Edited
    };
    apply(
        context,
        staged_mut(&mut staged),
        Operation::Revise,
        &file,
        &record,
        change,
    )
}

/// The shared core of `supersede` and of `revise` on a sealed head.
///
/// Both create revision n+1, point it at n with `supersedes`, and move n to `superseded`
/// in the same write. For planning records both demand a disposition for every unfinished
/// child (D-017): the requirement belongs to the act of replacing a plan, not to the name
/// of the command that does it.
fn retire_and_replace(
    context: &WriteContext,
    staged: &mut Staged,
    operation: Operation,
    head: &Record,
    mut record: Record,
    dispositions: &[DispositionRequest],
) -> WriteResult {
    let key = head.id.key.clone();
    let file = file_of(staged, &head.id, operation)?;

    if head.kind.class() == Class::Planning {
        let children = unfinished_children(staged, &head.id);
        let supplied: BTreeSet<&LogicalKey> = dispositions.iter().map(|d| &d.child).collect();
        let missing: Vec<UnfinishedChild> = children
            .into_iter()
            .filter(|c| !supplied.contains(&c.key))
            .collect();
        if !missing.is_empty() {
            let help = missing
                .iter()
                .map(|c| format!("  --disposition {}=carried_forward:<target>", c.key))
                .collect::<Vec<_>>()
                .join("\n");
            let mut refusal = Refused::new(
                operation,
                codes::R014,
                format!(
                    "{} unfinished {} of {}",
                    missing.len(),
                    if missing.len() == 1 {
                        "child"
                    } else {
                        "children"
                    },
                    head.id
                ),
            )
            .with_help(format!("rerun with, for example,\n{help}"));
            refusal.unfinished_children = missing;
            return Err(refusal);
        }
    }

    record.relations.insert(
        Relation::Supersedes,
        supersedes_targets(staged, &key, head.id.revision),
    );
    if !dispositions.is_empty() {
        record.dispositions = dispositions.iter().map(build_disposition).collect();
        record.dispositions.sort_by(|a, b| a.target.cmp(&b.target));
    } else {
        // A carried disposition describes a child of the predecessor it replaced.
        // It is not a claim about every later plan revision. Keep the old revision's
        // history, but only carry entries applicable to this successor's predecessors.
        let children: BTreeSet<LogicalKey> = record
            .targets(Relation::Supersedes)
            .iter()
            .filter_map(|reference| staged.ledger.resolve(reference).ok().flatten())
            .flat_map(|parent| unfinished_children(staged, &parent.id))
            .map(|child| child.key)
            .collect();
        record
            .dispositions
            .retain(|entry| children.contains(&entry.target.key));
    }
    if record.author.is_none() {
        record.author.clone_from(&context.author);
    }

    let mut retired = head.clone();
    retired.state = State::Superseded;

    let successor_rev = record.id.revision;
    let mut edits = vec![
        (
            file.clone(),
            retired,
            ChangeKind::StateChanged {
                from: head.state,
                to: State::Superseded,
            },
        ),
        (file, record.clone(), ChangeKind::Created),
    ];
    // Live non-historical pins of the retired revision would become AKR-L021 the
    // moment n is superseded, and the referrer cannot be moved to n+1 first because
    // n+1 does not exist yet. Follow them here, in the same write. Historical pins
    // stay: they cite that revision for good.
    let mut followed = Vec::new();
    for candidate in staged.ledger.records() {
        if candidate.id.key == key || !candidate.is_live() {
            continue;
        }
        let mut updated = candidate.clone();
        if updated.rewrite_non_historical_pins(|reference| {
            follow_pin(reference, &key, head.id.revision, successor_rev)
        }) {
            let referrer_file = file_of(staged, &updated.id, operation)?;
            followed.push(updated.id.clone());
            edits.push((referrer_file, updated, ChangeKind::Edited));
        }
    }
    followed.sort();
    edits.sort_by(|left, right| left.1.id.cmp(&right.1.id));

    let mut applied = apply_many(context, staged, operation, &edits)?;
    if !followed.is_empty() {
        applied.notes.insert(
            0,
            format!(
                "repointed {} live pin{} of {} onto {}",
                followed.len(),
                if followed.len() == 1 { "" } else { "s" },
                head.id,
                record.id,
            ),
        );
    }
    Ok(applied)
}

/// Whether `reference` is a pin of `key` at `old` that should follow onto `new`.
fn follow_pin(reference: &mut Reference, key: &LogicalKey, old: u32, new: u32) -> bool {
    if reference.key == *key && reference.revision == Some(old) {
        reference.revision = Some(new);
        true
    } else {
        false
    }
}

/// Appended to an evidence summary when a scratch citation is dropped.
///
/// The claim stays in `command`, `summary` and `observed_at`. This sentence says why the
/// `artifact` slot no longer names the file.
const SCRATCH_CITATION_NOTE: &str =
    "The scratch artefact is no longer cited; it was removed with the disposable scratch entry.";

/// One live evidence head `detach_scratch_citations` will retire.
///
/// Dry-run reporting uses this so it cannot drift from the write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScratchDetach {
    /// The evidence key.
    pub key: LogicalKey,
    /// The live revision being superseded.
    pub from_revision: u32,
    /// The revision the write creates.
    pub to_revision: u32,
    /// Artifact paths removed from the slot, in the order they were written.
    pub dropped: Vec<String>,
}

/// Which scratch citations a prune should retire, without writing.
///
/// A path is dropped when it names an unkept scratch entry that `doomed` is about to
/// delete, or when that path is already absent. A kept entry is left alone even if the
/// file is gone. A scratch path whose file is still there, and which this prune is not
/// deleting, is left alone so the author can still move it. A slot that would still cite
/// such a path is skipped entirely: the successor would be a new `AKR-T023`, and D-039
/// would refuse the write.
///
/// `workspace` is the repository root, the parent of `.akr`. Relative artifact paths are
/// resolved against it. Absolute paths are checked as written.
#[must_use]
pub fn plan_scratch_detaches(
    ledger: &Ledger,
    workspace: &Path,
    doomed: &BTreeSet<String>,
) -> Vec<ScratchDetach> {
    let kept = &ledger.facts.scratch_kept;
    let mut heads: Vec<&Record> = ledger
        .records()
        .iter()
        .filter(|record| record.kind == Kind::Evidence && record.is_live())
        .collect();
    heads.sort_by(|left, right| left.id.cmp(&right.id));
    heads
        .into_iter()
        .filter_map(|head| {
            let edit = scratch_citation_edit(head, workspace, doomed, kept)?;
            Some(ScratchDetach {
                key: head.id.key.clone(),
                from_revision: head.id.revision,
                to_revision: head.id.revision + 1,
                dropped: edit.dropped,
            })
        })
        .collect()
}

/// Retires every live evidence head [`plan_scratch_detaches`] names, in one write.
///
/// Each successor keeps `result`, `method`, `command` and `observed_at`, drops the doomed
/// or already-absent scratch paths from `artifact`, and supersedes the head. The summary
/// gains one sentence recording that the file is no longer cited. When nothing matches,
/// this returns an empty [`Applied`] and writes nothing.
///
/// Live `supported_by`, `depends_on` and the other non-historical pins of those heads
/// move onto the successor in the same write. `verified_by` does not. A pinned acceptance
/// check keeps citing the revision that was observed, and V-006 already allows that pin
/// to name a superseded revision. Moving it would be a content change of the planning
/// record, and on a record that is later completed V-020 would treat every check as
/// predating that edit. An unpinned `verified_by` follows the successor on its own. That
/// is still the same observation: V-020's co-commit shortcut follows `supersedes` while
/// `observed_at` is unchanged.
///
/// # Errors
/// Refuses when the resulting ledger would not validate for a reason this write
/// introduced (D-039). Nothing is written in that case.
pub fn detach_scratch_citations(context: &WriteContext, doomed: &BTreeSet<String>) -> WriteResult {
    let (mut staged, _write_lock) = load_locked(context, Operation::Revise)?;
    let workspace = context
        .akr_dir
        .parent()
        .unwrap_or(context.akr_dir.as_path());
    let plan = plan_scratch_detaches(&staged.ledger, workspace, doomed);
    if plan.is_empty() {
        return Ok(Applied {
            operation: Operation::Revise,
            changes: Vec::new(),
            files: Vec::new(),
            diagnostics: Vec::new(),
            notes: Vec::new(),
            lock_stale: false,
        });
    }

    let mut moved: BTreeMap<(LogicalKey, u32), u32> = BTreeMap::new();
    let mut successors = Vec::new();
    for item in &plan {
        let head = head_of(&staged, &item.key, Operation::Revise)?.clone();
        let file = file_of(&staged, &head.id, Operation::Revise)?;
        let Some(edit) =
            scratch_citation_edit(&head, workspace, doomed, &staged.ledger.facts.scratch_kept)
        else {
            continue;
        };
        let mut successor = head.clone();
        successor.id = RevisionId::new(item.key.clone(), item.to_revision);
        successor.state = head.state;
        apply_scratch_citation_edit(&mut successor, &edit);
        annotate_detached_summary(&mut successor);
        successor.relations.insert(
            Relation::Supersedes,
            supersedes_targets(&staged, &item.key, head.id.revision),
        );
        if successor.author.is_none() {
            successor.author.clone_from(&context.author);
        }
        moved.insert((item.key.clone(), item.from_revision), item.to_revision);
        successors.push((file, head, successor));
    }
    if successors.is_empty() {
        return Ok(Applied {
            operation: Operation::Revise,
            changes: Vec::new(),
            files: Vec::new(),
            diagnostics: Vec::new(),
            notes: Vec::new(),
            lock_stale: false,
        });
    }

    for (_, _, successor) in &mut successors {
        follow_detach_pins(successor, &moved);
    }

    let replaced: BTreeSet<LogicalKey> = moved.keys().map(|(key, _)| key.clone()).collect();
    let mut edits = Vec::new();
    for (file, head, successor) in successors {
        let from = head.state;
        let mut retired = head;
        retired.state = State::Superseded;
        edits.push((
            file.clone(),
            retired,
            ChangeKind::StateChanged {
                from,
                to: State::Superseded,
            },
        ));
        edits.push((file, successor, ChangeKind::Created));
    }
    let followed = referrers_following(&staged, &replaced, &moved, Operation::Revise)?;
    let followed_count = followed.len();
    edits.extend(followed);
    edits.sort_by(|left, right| left.1.id.cmp(&right.1.id));

    let detached = moved.len();
    let mut applied = apply_many(context, &mut staged, Operation::Revise, &edits)?;
    applied.notes.insert(
        0,
        format!(
            "detached {detached} scratch citation{}",
            if detached == 1 { "" } else { "s" }
        ),
    );
    if followed_count > 0 {
        applied.notes.insert(
            1,
            format!(
                "repointed {followed_count} live pin{} onto the citation that no longer names scratch",
                if followed_count == 1 { "" } else { "s" }
            ),
        );
    }
    Ok(applied)
}

/// Paths removed from one artifact slot, and what stays.
struct ScratchCitationEdit {
    dropped: Vec<String>,
    retained: Vec<String>,
}

fn scratch_citation_edit(
    record: &Record,
    workspace: &Path,
    doomed: &BTreeSet<String>,
    kept: &BTreeSet<String>,
) -> Option<ScratchCitationEdit> {
    let ContentValue::Text(artifact) = record.get(ContentSlot::Artifact)? else {
        return None;
    };
    let mut dropped = Vec::new();
    let mut retained = Vec::new();
    for path in artifact_paths(artifact) {
        if scratch_path_is_doomed(&path, workspace, doomed, kept) {
            dropped.push(path);
        } else {
            retained.push(path);
        }
    }
    if dropped.is_empty()
        || retained
            .iter()
            .any(|path| scratch_citation_is_illegal(path, kept))
    {
        return None;
    }
    Some(ScratchCitationEdit { dropped, retained })
}

fn artifact_paths(text: &str) -> Vec<String> {
    text.split(';')
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect()
}

/// An unkept scratch path this operation may stop citing.
///
/// `doomed` is the set of top-level entries the caller is about to delete. A path that is
/// already absent is dropped even when its entry is not in that set: the file cannot be
/// moved anywhere durable. A kept entry is never dropped. The scratch directory itself,
/// cited with nothing beneath it, is dropped only when that path is already absent —
/// prune does not delete the directory.
fn scratch_path_is_doomed(
    path: &str,
    workspace: &Path,
    doomed: &BTreeSet<String>,
    kept: &BTreeSet<String>,
) -> bool {
    let Some(entry) = crate::scratch::cited_entry(path) else {
        return false;
    };
    if !entry.is_empty() && kept.contains(&entry) {
        return false;
    }
    if entry.is_empty() {
        return !cited_path_exists(workspace, path);
    }
    doomed.contains(&entry) || !cited_path_exists(workspace, path)
}

/// Whether V-025 would still flag `path` on a live evidence record.
fn scratch_citation_is_illegal(path: &str, kept: &BTreeSet<String>) -> bool {
    match crate::scratch::cited_entry(path) {
        Some(entry) if entry.is_empty() => true,
        Some(entry) => !kept.contains(&entry),
        None => false,
    }
}

fn cited_path_exists(workspace: &Path, cited: &str) -> bool {
    let normalised = cited.replace('\\', "/");
    let path = Path::new(&normalised);
    if path.is_absolute() {
        path.exists()
    } else {
        workspace.join(path).exists()
    }
}

fn apply_scratch_citation_edit(record: &mut Record, edit: &ScratchCitationEdit) {
    if edit.retained.is_empty() {
        record.content.remove(&ContentSlot::Artifact);
    } else {
        record.content.insert(
            ContentSlot::Artifact,
            ContentValue::Text(edit.retained.join("; ")),
        );
    }
}

fn annotate_detached_summary(record: &mut Record) {
    match record.get(ContentSlot::Summary).cloned() {
        Some(ContentValue::Text(text)) if text.contains("no longer cited") => {}
        Some(ContentValue::Prose(text)) if text.contains("no longer cited") => {}
        Some(ContentValue::Text(text)) => {
            let mut next = text;
            if !next.is_empty() {
                next.push(' ');
            }
            next.push_str(SCRATCH_CITATION_NOTE);
            record
                .content
                .insert(ContentSlot::Summary, ContentValue::Text(next));
        }
        Some(ContentValue::Prose(text)) => {
            let mut next = text;
            if !next.is_empty() && !next.ends_with('\n') {
                next.push('\n');
            }
            next.push_str(SCRATCH_CITATION_NOTE);
            record
                .content
                .insert(ContentSlot::Summary, ContentValue::Prose(next));
        }
        Some(_) => {}
        None => {
            record.content.insert(
                ContentSlot::Summary,
                ContentValue::Text(SCRATCH_CITATION_NOTE.to_owned()),
            );
        }
    }
}

/// Moves live non-historical pins, other than `verified_by`, onto the detached successor.
///
/// `verified_by` stays. See [`detach_scratch_citations`].
fn follow_detach_pins(record: &mut Record, moved: &BTreeMap<(LogicalKey, u32), u32>) -> bool {
    let mut changed = false;
    for (relation, targets) in &mut record.relations {
        if relation.is_historical()
            || *relation == Relation::PartOf
            || *relation == Relation::VerifiedBy
        {
            continue;
        }
        for target in targets.iter_mut() {
            changed |= retarget_detached(target, moved);
        }
    }
    for claim in &mut record.claims {
        for target in &mut claim.supported_by {
            changed |= retarget_detached(target, moved);
        }
    }
    changed
}

fn retarget_detached(reference: &mut Reference, moved: &BTreeMap<(LogicalKey, u32), u32>) -> bool {
    let Some(revision) = reference.revision else {
        return false;
    };
    let Some(&next) = moved.get(&(reference.key.clone(), revision)) else {
        return false;
    };
    reference.revision = Some(next);
    true
}

fn referrers_following(
    staged: &Staged,
    replaced: &BTreeSet<LogicalKey>,
    moved: &BTreeMap<(LogicalKey, u32), u32>,
    operation: Operation,
) -> Result<Vec<(PathBuf, Record, ChangeKind)>, Refused> {
    let mut edits = Vec::new();
    for candidate in staged.ledger.records() {
        if !candidate.is_live() || replaced.contains(&candidate.id.key) {
            continue;
        }
        let mut updated = candidate.clone();
        if !follow_detach_pins(&mut updated, moved) {
            continue;
        }
        let file = file_of(staged, &updated.id, operation)?;
        edits.push((file, updated, ChangeKind::Edited));
    }
    Ok(edits)
}

/// Creates a revision superseding the head, moving the old head to `superseded`.
///
/// For planning records, every unfinished `part_of` child of the old head must have a
/// disposition (D-017). Missing ones are listed in the refusal, which is the whole point
/// of the command: it is the moment the author knows the answer and the only moment
/// anyone will ask.
///
/// # Errors
/// Refuses on an unknown key, a missing disposition, or a resulting ledger that does not
/// validate.
pub fn supersede(
    context: &WriteContext,
    key: &LogicalKey,
    dispositions: &[DispositionRequest],
) -> WriteResult {
    let (mut staged, _write_lock) = load_locked(context, Operation::Supersede)?;
    let head = head_of(&staged, key, Operation::Supersede)?.clone();

    let mut record = head.clone();
    record.id = RevisionId::new(key.clone(), head.id.revision + 1);
    record.state = head.kind.class().initial()[0];
    record.dispositions.clear();

    retire_and_replace(
        context,
        &mut staged,
        Operation::Supersede,
        &head,
        record,
        dispositions,
    )
}

/// A successor that `supersede` creates under a new key, in the same write that retires
/// the old head.
///
/// The fields are [`propose`]'s: a title and an optional template body. The kind is the
/// old record's — `supersedes` replaces like with like — so a template declaring another
/// kind is refused (`AKR-L031`).
#[derive(Debug, Clone, Default)]
pub struct NewSuccessor {
    /// The one-line title. Empty keeps the template's, or falls back to the key.
    pub title: String,
    /// The body, exactly as [`propose`] would take it.
    pub template: Option<Record>,
}

/// Retires one key in favour of an existing head under another key.
///
/// The form of [`supersede_into`] that creates nothing: the replacement must already
/// exist. See there for what happens to a proposed and to a sealed replacement.
///
/// # Errors
/// As [`supersede_into`].
pub fn supersede_with(
    context: &WriteContext,
    old_key: &LogicalKey,
    new_key: &LogicalKey,
    dispositions: &[DispositionRequest],
) -> WriteResult {
    supersede_into(context, old_key, new_key, None, dispositions)
}

/// Retires one key in favour of a head under another key, in one validated write.
///
/// What happens to the replacement depends on what it is:
///
/// - **Absent, with a [`NewSuccessor`]**: revision 1 is created exactly as [`propose`]
///   would create it, carrying the pinned `supersedes` edge. This is the form that makes
///   a same-topic replacement and an empirical correction possible at all: proposing
///   the replacement first is `AKR-R002` while both normative records are live, and an
///   observation or evidence record is `verified` — sealed — from the moment it exists.
///   Neither intermediate state is ever written here.
/// - **Proposed**: edited in place to carry the edge (D-015 allows it).
/// - **Sealed**: revision n+1 of the replacement is created with its body unchanged and
///   the edge added, and n is retired — the same transition `akr revise` performs on a
///   sealed head, so the sealed prose is never edited.
///
/// The old head moves to `superseded`. Live references to it that would otherwise fail
/// V-006 or V-019 the moment it is retired — a pin of the retired revision, or a floating
/// reference outside the historical relations — follow onto the successor in the same
/// write, for the reason `akr revise` follows pins: they cannot be repointed first,
/// because before this write the successor is not there to point at.
///
/// # Errors
/// Refuses unless the old key resolves, the replacement is absent with a successor
/// supplied or present without one, both are the same kind, every unfinished planning
/// child is dispositioned, and the result validates.
pub fn supersede_into(
    context: &WriteContext,
    old_key: &LogicalKey,
    new_key: &LogicalKey,
    successor: Option<NewSuccessor>,
    dispositions: &[DispositionRequest],
) -> WriteResult {
    let operation = Operation::Supersede;
    if old_key == new_key && successor.is_none() {
        return supersede(context, old_key, dispositions);
    }

    let (mut staged, _write_lock) = load_locked(context, operation)?;
    let old = head_of(&staged, old_key, operation)?.clone();
    // Same-key supersede with a successor body/title creates revision n+1 of `old_key`
    // superseding `old_key/n` in one write (matching `knowledge.supersede`'s schema).
    if old_key == new_key
        && let Some(successor) = successor
    {
        let next_id = RevisionId::new(old_key.clone(), old.id.revision + 1);
        let mut record = match successor.template {
            Some(mut template) => {
                if !Relation::Supersedes
                    .range()
                    .accepts(template.kind, old.kind)
                {
                    return Err(Refused::new(
                        operation,
                        codes::L031,
                        format!(
                            "{} is a {}, but replacement {} is a {}; `supersedes` replaces like with like",
                            old.id, old.kind, next_id, template.kind
                        ),
                    ));
                }
                template.id = next_id;
                template
            }
            None => {
                let mut cloned = old.clone();
                cloned.id = next_id;
                cloned.state = old.kind.class().initial()[0];
                cloned
            }
        };
        if !successor.title.is_empty() {
            record.title = successor.title;
        }
        if record.title.is_empty() {
            record.title.clone_from(&old.title);
        }
        record.dispositions.clear();
        return retire_and_replace(context, &mut staged, operation, &old, record, dispositions);
    }
    let exists = !staged.ledger.revisions_of(new_key).is_empty();
    let like_with_like = |other: &RevisionId, kind: Kind| {
        Refused::new(
            operation,
            codes::L031,
            format!(
                "{} is a {}, but replacement {other} is a {kind}; `supersedes` replaces like with like",
                old.id, old.kind
            ),
        )
        .with_help(match old.kind.folds_into() {
            Some(into) => format!(
                "`{}` is retired; it may be replaced by another `{}` or folded into a `{into}` (D-046)",
                old.kind, old.kind
            ),
            None => "the one exception is a retired kind, which may be replaced by the kind it folds into (D-046)".to_owned(),
        })
    };
    // D-046: like replaces like, and a retired kind may also be replaced by its fold
    // target. `Range::SameKind` is the single statement of that; V-005 reads the same one.
    let replaces = |kind: Kind| Relation::Supersedes.range().accepts(kind, old.kind);

    let mut edits: Vec<(PathBuf, Record, ChangeKind)> = Vec::new();
    let mut notes = Vec::new();
    // The revision of the replacement this write retires, when it is sealed.
    let mut retired_replacement: Option<Record> = None;
    let mut created_file: Option<PathBuf> = None;
    let mut record = match (successor, exists) {
        (Some(_), true) => {
            let help = if old_key == new_key {
                format!("to change {old_key} itself, run `akr revise {old_key} --from <body>`")
            } else {
                format!(
                    "drop --from/--title (MCP: `title` and content) to supersede onto the existing {new_key}, or change it first with `akr revise {new_key}`"
                )
            };
            return Err(Refused::new(
                operation,
                codes::L041,
                format!(
                    "{new_key} already exists; a successor created by supersede needs a new key"
                ),
            )
            .with_help(help));
        }
        (None, false) => {
            return Err(Refused::new(
                operation,
                codes::L001,
                format!("replacement {new_key} does not exist"),
            )
            .with_help(format!(
                "create it in this write: `akr supersede {old_key} --with {new_key} --from <body>` or `--title <text>` (MCP: `title` and content fields)"
            )));
        }
        (Some(successor), false) => {
            let id = RevisionId::new(new_key.clone(), 1);
            let mut record = successor.template.unwrap_or_else(|| blank(&id, old.kind));
            if !replaces(record.kind) {
                return Err(like_with_like(&id, record.kind));
            }
            refuse_retired_kind(operation, new_key, record.kind)?;
            record.id = id;
            if !successor.title.is_empty() {
                record.title = successor.title;
            }
            if record.title.is_empty() {
                record.title = new_key.to_string();
            }
            record.dispositions.clear();
            created_file = Some(conventional_file(new_key, record.kind));
            record
        }
        (None, true) => {
            let replacement = head_of(&staged, new_key, operation)?.clone();
            if !replaces(replacement.kind) {
                return Err(like_with_like(&replacement.id, replacement.kind));
            }
            if replacement.state == State::Proposed {
                replacement
            } else {
                // A sealed replacement cannot be edited to carry the edge (D-015), and the
                // refusal this used to be named a two-command sequence whose second half,
                // on its own, retires the old head with no edge at all. Give it a new
                // revision instead: the body is the sealed one, unchanged, and n is
                // retired exactly as `akr revise` on a sealed head retires it.
                let mut record = replacement.clone();
                record.id = RevisionId::new(new_key.clone(), replacement.id.revision + 1);
                record.relations.insert(
                    Relation::Supersedes,
                    supersedes_targets(&staged, new_key, replacement.id.revision),
                );
                notes.push(format!(
                    "{} is sealed ({}); {} carries its body unchanged with the new edge",
                    replacement.id, replacement.state, record.id
                ));
                retired_replacement = Some(replacement);
                record
            }
        }
    };

    // D-017: every unfinished child of every revision this write retires.
    let mut retiring = vec![old.id.clone()];
    retiring.extend(retired_replacement.iter().map(|r| r.id.clone()));
    if old.kind.class() == Class::Planning {
        let supplied: BTreeSet<&LogicalKey> = dispositions.iter().map(|d| &d.child).collect();
        let mut missing: Vec<UnfinishedChild> = retiring
            .iter()
            .flat_map(|id| unfinished_children(&staged, id))
            .filter(|child| !supplied.contains(&child.key))
            .collect();
        missing.sort_by(|a, b| a.key.cmp(&b.key));
        missing.dedup_by(|a, b| a.key == b.key);
        if !missing.is_empty() {
            let help = missing
                .iter()
                .map(|child| format!("  --disposition {}=carried_forward:<target>", child.key))
                .collect::<Vec<_>>()
                .join("\n");
            let mut refusal = Refused::new(
                operation,
                codes::R014,
                format!(
                    "{} unfinished {} of {}",
                    missing.len(),
                    if missing.len() == 1 {
                        "child"
                    } else {
                        "children"
                    },
                    retiring
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(" and ")
                ),
            )
            .with_help(format!("rerun with, for example,\n{help}"));
            refusal.unfinished_children = missing;
            return Err(refusal);
        }
    }

    let mut supersedes = record.targets(Relation::Supersedes).to_vec();
    supersedes.push(Reference::pinned(old_key.clone(), old.id.revision));
    supersedes.sort();
    supersedes.dedup();
    record.relations.insert(Relation::Supersedes, supersedes);
    if !dispositions.is_empty() || retired_replacement.is_none() {
        record.dispositions = dispositions.iter().map(build_disposition).collect();
        record.dispositions.sort_by(|a, b| a.target.cmp(&b.target));
    } else {
        // As in `retire_and_replace`: carry only the entries that still describe a
        // child of one of this successor's predecessors.
        let children: BTreeSet<LogicalKey> = retiring
            .iter()
            .flat_map(|id| unfinished_children(&staged, id))
            .map(|child| child.key)
            .collect();
        record
            .dispositions
            .retain(|entry| children.contains(&entry.target.key));
    }
    if record.author.is_none() {
        record.author.clone_from(&context.author);
    }

    let successor_rev = record.id.revision;
    if let Some(file) = created_file {
        edits.push((file, record.clone(), ChangeKind::Created));
    } else if let Some(previous) = &retired_replacement {
        let file = file_of(&staged, &previous.id, operation)?;
        let mut retired = previous.clone();
        retired.state = State::Superseded;
        edits.push((
            file.clone(),
            retired,
            ChangeKind::StateChanged {
                from: previous.state,
                to: State::Superseded,
            },
        ));
        edits.push((file, record.clone(), ChangeKind::Created));
    } else {
        let file = file_of(&staged, &record.id, operation)?;
        edits.push((file, record.clone(), ChangeKind::Edited));
    }

    let mut retired = old.clone();
    retired.state = State::Superseded;
    edits.push((
        file_of(&staged, &old.id, operation)?,
        retired,
        ChangeKind::StateChanged {
            from: old.state,
            to: State::Superseded,
        },
    ));

    // Live references that the retirement would otherwise break follow onto the
    // successor. Historical relations and pinned `part_of` stay where they are: the first
    // cite a revision for good, and V-017 dispositions name the children of that revision.
    let previous_rev = retired_replacement.as_ref().map(|r| r.id.revision);
    let mut followed = Vec::new();
    for candidate in staged.ledger.records() {
        if candidate.id.key == *old_key || candidate.id.key == *new_key || !candidate.is_live() {
            continue;
        }
        let mut updated = candidate.clone();
        let mut changed = updated.rewrite_non_historical_pins(|reference| {
            follow_successor(reference, &old.id, new_key, previous_rev, successor_rev)
        });
        if let Some(parents) = updated.relations.get_mut(&Relation::PartOf) {
            for parent in parents.iter_mut() {
                if parent.key == *old_key && parent.revision.is_none() {
                    parent.key = new_key.clone();
                    changed = true;
                }
            }
        }
        if changed {
            for targets in updated.relations.values_mut() {
                let mut seen = BTreeSet::new();
                targets.retain(|target| seen.insert(target.clone()));
            }
            let referrer_file = file_of(&staged, &updated.id, operation)?;
            followed.push(updated.id.clone());
            edits.push((referrer_file, updated, ChangeKind::Edited));
        }
    }
    followed.sort();
    edits.sort_by(|left, right| left.1.id.cmp(&right.1.id));

    let mut applied = apply_many(context, &mut staged, operation, &edits)?;
    if !followed.is_empty() {
        notes.push(format!(
            "repointed live references of {} onto {} in {}",
            old.id,
            record.id,
            followed
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    for (index, note) in notes.into_iter().enumerate() {
        applied.notes.insert(index, note);
    }
    Ok(applied)
}

/// Whether `reference` names a revision a cross-key supersede retires, and so follows
/// onto the successor: the old head, pinned or floating, or — when the replacement was
/// sealed — a pin of the replacement revision the successor retires.
fn follow_successor(
    reference: &mut Reference,
    old: &RevisionId,
    new_key: &LogicalKey,
    previous_rev: Option<u32>,
    successor_rev: u32,
) -> bool {
    if reference.key == old.key
        && reference
            .revision
            .is_none_or(|revision| revision == old.revision)
    {
        reference.key = new_key.clone();
        if reference.revision.is_some() {
            reference.revision = Some(successor_rev);
        }
        true
    } else if reference.key == *new_key
        && previous_rev.is_some()
        && reference.revision == previous_rev
    {
        reference.revision = Some(successor_rev);
        true
    } else {
        false
    }
}

/// Moves a `milestone` or `work` record to `completed`.
///
/// Every acceptance check must be satisfied (V-020). An unsatisfied one is refused with
/// the check named, and nothing is written.
///
/// # Errors
/// Refuses on an unknown key, a non-planning kind, an unsatisfied check, or a resulting
/// ledger that does not validate.
pub fn complete(
    context: &WriteContext,
    key: &LogicalKey,
    check_evidence: &[(String, Reference)],
) -> WriteResult {
    complete_with(context, key, check_evidence, &[])
}

/// [`complete`], with checks that record their own pass (D-048).
///
/// Each `(check, commit)` in `passes` stamps that check's `passed_at`. Only a `command`
/// check may be stamped: its command is already on the check, so the commit is the one
/// fact a separate evidence record would have added. A manual or observational check has
/// no recorded procedure, and what was seen has to be written down — that is evidence.
///
/// # Errors
/// As [`complete`]; also refuses a pass for a check that does not exist or whose method
/// is not `command`.
pub fn complete_with(
    context: &WriteContext,
    key: &LogicalKey,
    check_evidence: &[(String, Reference)],
    passes: &[(String, crate::model::Commit)],
) -> WriteResult {
    complete_with_options(context, key, check_evidence, passes, false)
}

/// [`complete_with`], with an optional `partial` mode that stamps `--pass` and `--check`
/// entries onto the head record in place without transitioning its state to `completed`.
///
/// # Errors
/// As [`complete_with`]; also refuses `partial: true` when no passes or checks were given.
pub fn complete_with_options(
    context: &WriteContext,
    key: &LogicalKey,
    check_evidence: &[(String, Reference)],
    passes: &[(String, crate::model::Commit)],
    partial: bool,
) -> WriteResult {
    let (mut staged, _write_lock) = load_locked(context, Operation::Complete)?;
    let head = head_of(&staged, key, Operation::Complete)?.clone();
    let file = file_of(&staged, &head.id, Operation::Complete)?;

    if !matches!(head.kind, Kind::Milestone | Kind::Work) {
        return Err(Refused::new(
            Operation::Complete,
            codes::T011,
            format!(
                "{} is a {}; only milestone and work records complete",
                head.id, head.kind
            ),
        ));
    }
    if partial && check_evidence.is_empty() && passes.is_empty() {
        return Err(Refused::new(
            Operation::Complete,
            cli::C031,
            "--partial requires at least one --pass or --check to record",
        )
        .with_help(format!(
            "stamp a passing command check with `akr complete {key} --partial --pass <check-id>`"
        )));
    }

    let mut record = head.clone();
    if let Some(acceptance) = &mut record.acceptance {
        for (id, reference) in check_evidence {
            let Some(check) = acceptance.checks.iter_mut().find(|c| c.id.as_str() == id) else {
                return Err(Refused::new(
                    Operation::Complete,
                    codes::L012,
                    format!("{} has no acceptance check `{id}`", head.id),
                )
                .with_help(format!(
                    "`akr get {key}` lists its checks; --check names one of them"
                )));
            };
            if !check.verified_by.contains(reference) {
                check.verified_by.push(reference.clone());
            }
        }
    } else if !check_evidence.is_empty() {
        let (id, _) = &check_evidence[0];
        return Err(Refused::new(
            Operation::Complete,
            codes::L012,
            format!("{} has no acceptance check `{id}`", head.id),
        ));
    }
    for (id, commit) in passes {
        let check = record
            .acceptance
            .as_mut()
            .and_then(|acceptance| acceptance.checks.iter_mut().find(|c| c.id.as_str() == id));
        let Some(check) = check else {
            return Err(Refused::new(
                Operation::Complete,
                codes::L012,
                format!("{} has no acceptance check `{id}`", head.id),
            )
            .with_help(format!(
                "`akr get {key}` lists its checks; a pass names one of them"
            )));
        };
        if check.method != crate::model::CheckMethod::Command {
            return Err(Refused::new(
                Operation::Complete,
                codes::T013,
                format!(
                    "check `{id}` of {} is `method {}`; only a `command` check records its own pass",
                    head.id,
                    check.method.name()
                ),
            )
            .with_help(format!(
                "record what was seen with `akr evidence add`, then `akr complete {key} --check {id}=<evidence-ref>` (D-048)"
            )));
        }
        check.passed_at = Some(commit.clone());
    }

    if partial {
        return apply(
            context,
            staged_mut(&mut staged),
            Operation::Complete,
            &file,
            &record,
            ChangeKind::Edited,
        );
    }

    record.state = State::Completed;

    // Ask V-020 directly, so the refusal can name the checks rather than echo a
    // diagnostic stream. The pipeline validates the whole result again below.
    let probe = {
        let mut probe = crate::model::Ledger::new(staged.ledger.project.clone());
        let mut records: Vec<Record> = staged.ledger.records().to_vec();
        for existing in &mut records {
            if existing.id == record.id {
                existing.clone_from(&record);
            }
        }
        probe.extend(records);
        validate::v020_acceptance_satisfied(&probe)
    };
    if !probe.is_empty() {
        let unsatisfied: Vec<UnsatisfiedCheck> = probe
            .iter()
            .map(|d| UnsatisfiedCheck {
                id: check_name(&d.message).unwrap_or_default(),
                reason: d.message.clone(),
            })
            .collect();
        let mut refusal = Refused::new(
            Operation::Complete,
            codes::R022,
            format!(
                "{} has {} unsatisfied acceptance check(s)",
                head.id,
                unsatisfied.len()
            ),
        )
        .with_help(
            "for a `command` check that passed, rerun with --pass <id>; for a manual check, \
             rerun with --signoff <id> --note \"...\"; otherwise record the evidence and rerun \
             with --check <id>=<evidence-ref>. Add --partial to stamp passing checks without \
             completing yet",
        );
        refusal.diagnostics = probe;
        refusal.unsatisfied_checks = unsatisfied;
        return Err(refusal);
    }

    let mut applied = apply(
        context,
        staged_mut(&mut staged),
        Operation::Complete,
        &file,
        &record,
        ChangeKind::StateChanged {
            from: head.state,
            to: State::Completed,
        },
    )?;

    // V-020 is satisfied vacuously by a record with no checks, so `complete` accepts it
    // and the result is indistinguishable from a completion that was verified. Saying so
    // is not a refusal — small work legitimately carries no acceptance — but the reader
    // of a completed record is entitled to know which of the two they are looking at.
    if record
        .acceptance
        .as_ref()
        .is_none_or(|acceptance| acceptance.checks.is_empty())
    {
        applied.notes.push(format!(
            "{} completed with no acceptance checks; nothing was verified",
            record.id
        ));
    }
    // D-047: never a refusal. A completed work record with no trace answers "what" and
    // leaves "why" to whoever reads the diff later, which is the reader the ledger is for.
    if record.kind == Kind::Work && trace_of(&record).is_empty() {
        applied.notes.push(format!(
            "{} completed with an empty trace; the next reader will not know why it was done this way. `akr trace {key} \"<why, in a line>\"` still appends (MCP: knowledge.trace)",
            record.id
        ));
    }
    Ok(applied)
}

/// A work record's trace entries, in order.
fn trace_of(record: &Record) -> Vec<String> {
    match record.get(ContentSlot::Trace) {
        Some(ContentValue::Strings(entries)) => entries.clone(),
        _ => Vec::new(),
    }
}

/// Appends reasoning steps to a work record's trace, in place (D-047).
///
/// The head is edited where it stands, sealed or not: a trace entry is bookkeeping under
/// D-029, so it mints no revision, moves no definitional hash and puts no acceptance
/// check back in question. `akr.lock` is stale afterwards exactly as it is after
/// `akr complete`, and V-024 reports an appended trace as lock drift (`AKR-R052`), not as
/// a modified seal.
///
/// An entry over [`validate::TRACE_ENTRY_SOFT_WORDS`] words draws a note. An entry over
/// [`validate::TRACE_ENTRY_HARD_WORDS`] is refused here as well as by V-026, because the
/// rule judges live records and a reason added to finished work deserves the same bound.
///
/// # Errors
/// Refuses on an unknown key, a kind other than `work`, an empty or over-long entry, or
/// a resulting ledger that does not validate.
pub fn trace_append(context: &WriteContext, key: &LogicalKey, entries: &[String]) -> WriteResult {
    let operation = Operation::Trace;
    let (mut staged, _write_lock) = load_locked(context, operation)?;
    let head = head_of(&staged, key, operation)?.clone();
    let file = file_of(&staged, &head.id, operation)?;

    if !matches!(head.kind, Kind::Work | Kind::Milestone) {
        return Err(Refused::new(
            operation,
            codes::T002,
            format!(
                "{} is a {}; only a work or milestone record carries a trace",
                head.id, head.kind
            ),
        )
        .with_help(
            "reasoning for a choice that binds the project belongs in a decision's `context`; \
             a finding belongs in an observation",
        ));
    }
    if matches!(head.state, State::Superseded | State::Abandoned) {
        let successor = if head.state == State::Superseded {
            staged
                .ledger
                .records()
                .iter()
                .find(|candidate| {
                    candidate.is_live()
                        && candidate
                            .targets(Relation::Supersedes)
                            .iter()
                            .any(|target| {
                                target.key == head.id.key
                                    && target.revision.is_none_or(|rev| rev == head.id.revision)
                            })
                })
                .map(|candidate| candidate.id.key.to_string())
        } else {
            None
        };
        let help = match successor {
            Some(next) => format!(
                "{} was superseded by {next}; append the trace to `{next}` instead",
                head.id
            ),
            None => format!(
                "{} is in terminal state `{}`; append traces only to active or completed work",
                head.id, head.state
            ),
        };
        return Err(Refused::new(
            operation,
            cli::C032,
            format!(
                "{} is {}; cannot append a trace to a {} record",
                head.id, head.state, head.state
            ),
        )
        .with_help(help));
    }
    let cleaned: Vec<String> = entries
        .iter()
        .map(|entry| entry.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    if cleaned.is_empty() || cleaned.iter().any(String::is_empty) {
        return Err(Refused::new(
            operation,
            cli::C031,
            "a trace entry needs text",
        ));
    }
    let mut notes = Vec::new();
    for entry in &cleaned {
        let words = validate::trace_entry_words(entry);
        if words > validate::TRACE_ENTRY_HARD_WORDS {
            return Err(Refused::new(
                operation,
                codes::T024,
                format!(
                    "trace entry is {words} words; the limit is {}",
                    validate::TRACE_ENTRY_HARD_WORDS
                ),
            )
            .with_help(
                "say why, not what: one reason or one dead end per entry, and split a longer \
                 thought into two",
            ));
        }
        if words > validate::TRACE_ENTRY_SOFT_WORDS {
            notes.push(format!(
                "trace entry is {words} words; aim for {} — the reason, not the change",
                validate::TRACE_ENTRY_SOFT_WORDS
            ));
        }
    }

    let mut trace = trace_of(&head);
    let before = trace.len();
    for entry in cleaned {
        // Saying the same thing twice in a row is a retried call, not a second reason.
        if trace.last() != Some(&entry) {
            trace.push(entry);
        }
    }
    if trace.len() == before {
        return Err(Refused::new(
            operation,
            cli::C031,
            format!(
                "{} already ends with that trace entry; nothing was written",
                head.id
            ),
        ));
    }
    let mut record = head.clone();
    record
        .content
        .insert(ContentSlot::Trace, ContentValue::Strings(trace));

    let mut applied = apply(
        context,
        staged_mut(&mut staged),
        operation,
        &file,
        &record,
        ChangeKind::Edited,
    )?;
    for (index, note) in notes.into_iter().enumerate() {
        applied.notes.insert(index, note);
    }
    Ok(applied)
}

/// Moves a planning record to `abandoned`, demanding a disposition for every unfinished
/// child.
///
/// The reason is written to the `note` slot, which D-026 added to the planning kinds for
/// exactly this. An earlier implementation used a leading comment; comments are excluded
/// from the seal hash and invisible to views, and an abandonment reason is durable
/// knowledge that belongs on the record.
///
/// # Errors
/// Refuses on an unknown key, a non-planning kind, a missing disposition, or a resulting
/// ledger that does not validate.
pub fn abandon(
    context: &WriteContext,
    key: &LogicalKey,
    reason: &str,
    dispositions: &[DispositionRequest],
) -> WriteResult {
    let (mut staged, _write_lock) = load_locked(context, Operation::Abandon)?;
    let head = head_of(&staged, key, Operation::Abandon)?.clone();
    let file = file_of(&staged, &head.id, Operation::Abandon)?;

    if head.kind.class() != Class::Planning {
        return Err(Refused::new(
            Operation::Abandon,
            codes::T011,
            format!(
                "{} is a {}; only planning records are abandoned",
                head.id, head.kind
            ),
        ));
    }
    if reason.trim().is_empty() {
        return Err(Refused::new(
            Operation::Abandon,
            cli::C031,
            "a reason is required".to_owned(),
        )
        .with_help("rerun with --reason \"<why>\""));
    }

    let children = unfinished_children(&staged, &head.id);
    let supplied: BTreeSet<&LogicalKey> = dispositions.iter().map(|d| &d.child).collect();
    let missing: Vec<UnfinishedChild> = children
        .into_iter()
        .filter(|c| !supplied.contains(&c.key))
        .collect();
    if !missing.is_empty() {
        let help = missing
            .iter()
            .map(|c| format!("  --disposition {}=intentionally_dropped", c.key))
            .collect::<Vec<_>>()
            .join("\n");
        let mut refusal = Refused::new(
            Operation::Abandon,
            codes::R014,
            format!("{} unfinished children of {}", missing.len(), head.id),
        )
        .with_help(format!(
            "abandoning a plan silently is what D-017 exists to prevent; rerun with\n{help}"
        ));
        refusal.unfinished_children = missing;
        return Err(refusal);
    }

    let mut record = head.clone();
    record.state = State::Abandoned;
    record.content.insert(
        crate::model::ContentSlot::Note,
        crate::model::ContentValue::prose(reason.trim()),
    );
    if !dispositions.is_empty() {
        record.dispositions = dispositions.iter().map(build_disposition).collect();
        record.dispositions.sort_by(|a, b| a.target.cmp(&b.target));
    }

    apply(
        context,
        staged_mut(&mut staged),
        Operation::Abandon,
        &file,
        &record,
        ChangeKind::StateChanged {
            from: head.state,
            to: State::Abandoned,
        },
    )
}

// -------------------------------------------------------------------------------------
// import
// -------------------------------------------------------------------------------------

/// One record drafted from a legacy document (`docs/12-migration.md` §3).
#[derive(Debug, Clone)]
pub struct ImportedRecord {
    /// The proposed key.
    pub key: LogicalKey,
    /// The proposed kind.
    pub kind: Kind,
    /// The proposed title.
    pub title: String,
    /// Text for the kind's first required content slot.
    pub body: String,
    /// The verbatim passage, for the `source` block's excerpt.
    pub excerpt: String,
    /// The identifier of this claim's check on the tracking record.
    pub check_id: crate::model::Segment,
}

/// Everything one `akr import` invocation writes.
#[derive(Debug, Clone)]
pub struct ImportRequest {
    /// The legacy document, repo-relative — every `source` block's `path`.
    pub document: String,
    /// The drafted records, one per durable claim.
    pub records: Vec<ImportedRecord>,
    /// The tracking `work` record (D-022). Created if absent.
    pub tracking: LogicalKey,
    /// The registered source id for the imported document, when the caller saved it.
    ///
    /// The CLI auto-registers the document on import so the excerpt stays verifiable
    /// after the original moves; every `source` block then carries both the legacy
    /// `path` and this `document` id. `None` keeps the old path-only form.
    pub source_document: Option<String>,
}

/// Drafts every record of a legacy document and its tracking record in one write.
///
/// The whole import is one [`apply_many`]: one validation of the resulting ledger, one
/// atomic write. Either every drafted record, the tracking record and its checks land
/// together, or nothing does — a half-imported document would be exactly the untracked
/// state `AKR-M031` exists to flag.
///
/// Everything lands `proposed` with a `source { kind legacy }` block. Those are
/// construction invariants here, but they are also *checked* here (`AKR-M042`,
/// `AKR-M021`): the workflow's audit trail rests on them, so a future refactor that
/// broke one should fail loudly rather than import quietly.
///
/// # Errors
/// Refuses on an undeclared namespace (`AKR-M013`), a colliding key (`AKR-M012`), a
/// tracking key that is not a `work` record, or a resulting ledger that does not
/// validate.
pub fn import(context: &WriteContext, request: &ImportRequest) -> WriteResult {
    use crate::diagnostics::codes::migration;
    use crate::model::{Acceptance, Check, CheckMethod, Source, SourceKind};

    let (mut staged, _write_lock) = load_locked(context, Operation::Import)?;
    let namespaces = &staged.ledger.project.namespaces;

    for key in request
        .records
        .iter()
        .map(|r| &r.key)
        .chain(std::iter::once(&request.tracking))
    {
        if !namespaces.contains(key.namespace()) {
            return Err(Refused::new(
                Operation::Import,
                migration::M013,
                format!(
                    "{key}: namespace {} is not declared in project.akr",
                    key.namespace()
                ),
            )
            .with_help("declare the namespace, or rerun with --namespace <ns>"));
        }
    }
    for record in &request.records {
        if !staged.ledger.revisions_of(&record.key).is_empty() {
            return Err(Refused::new(
                Operation::Import,
                migration::M012,
                format!(
                    "{} already exists; imported records may not overwrite ledger records",
                    record.key
                ),
            )
            .with_help(format!(
                "revise it deliberately instead: `akr revise {}`",
                record.key
            )));
        }
    }

    let source_block = |excerpt: &str| Source {
        kind: SourceKind::Legacy,
        role: None,
        path: Some(request.document.clone()),
        url: None,
        excerpt: Some(excerpt.to_owned()),
        // The caller auto-saves the document into the source library, so the block
        // carries both the legacy path and the immutable copy's id. The path keeps
        // the D-022 reading position; the document id keeps the excerpt verifiable
        // after the original moves or is archived.
        document: request.source_document.clone(),
        range: None,
        use_note: None,
    };

    let mut edits: Vec<(PathBuf, Record, ChangeKind)> = Vec::new();
    for imported in &request.records {
        let id = RevisionId::new(imported.key.clone(), 1);
        let mut record = blank(&id, imported.kind);
        record.title.clone_from(&imported.title);
        if let Some(slot) = imported.kind.content_slots().iter().find(|s| s.required) {
            record.content.insert(
                slot.slot,
                crate::model::ContentValue::prose(imported.body.trim_end()),
            );
        }
        record.sources.push(source_block(&imported.excerpt));
        record.author.clone_from(&context.author);

        // The M042/M021 self-check. Unreachable by construction today; load-bearing the
        // day someone changes the construction. Inquiry is the one class with no
        // `proposed` state — a question lands `open`, its only initial state, which is
        // the closest thing it has (`docs/12` §3).
        let expected = if imported.kind.class() == Class::Inquiry {
            State::Open
        } else {
            State::Proposed
        };
        if record.state != expected {
            return Err(Refused::new(
                Operation::Import,
                migration::M042,
                format!(
                    "{id} was produced by import in state {}; imports land as proposed",
                    record.state
                ),
            ));
        }
        if !record.sources.iter().any(|s| s.kind == SourceKind::Legacy) {
            return Err(Refused::new(
                Operation::Import,
                migration::M021,
                format!("{id} was produced by import but has no source block with kind legacy"),
            ));
        }

        edits.push((
            conventional_file(&imported.key, imported.kind),
            record,
            ChangeKind::Created,
        ));
    }

    let checks: Vec<Check> = request
        .records
        .iter()
        .map(|imported| Check {
            id: imported.check_id.clone(),
            statement: format!(
                "\"{}\" is dispositioned: promoted as {} or declined with evidence",
                imported.title, imported.key
            ),
            method: CheckMethod::Manual,
            command: None,
            verified_by: Vec::new(),
            passed_at: None,
        })
        .collect();

    if staged.ledger.revisions_of(&request.tracking).is_empty() {
        let id = RevisionId::new(request.tracking.clone(), 1);
        let mut record = blank(&id, Kind::Work);
        record.title = format!("Import {}", request.document);
        record.content.insert(
            crate::model::ContentSlot::Intent,
            crate::model::ContentValue::prose(&format!(
                "Disposition every durable claim of {} (docs/12-migration.md).",
                request.document
            )),
        );
        record.acceptance = Some(Acceptance { checks });
        record.sources.push(source_block(""));
        if let Some(source) = record.sources.last_mut() {
            source.excerpt = None;
        }
        record.author.clone_from(&context.author);
        edits.push((
            conventional_file(&request.tracking, Kind::Work),
            record,
            ChangeKind::Created,
        ));
    } else {
        let head = head_of(&staged, &request.tracking, Operation::Import)?.clone();
        if head.kind != Kind::Work {
            return Err(Refused::new(
                Operation::Import,
                codes::T011,
                format!(
                    "{} is a {}; a tracking record is work (D-022)",
                    head.id, head.kind
                ),
            ));
        }
        let file = file_of(&staged, &head.id, Operation::Import)?;
        let mut record = head.clone();
        let acceptance = record.acceptance.get_or_insert_with(Acceptance::default);
        let existing: BTreeSet<String> = acceptance
            .checks
            .iter()
            .map(|c| c.id.as_str().to_owned())
            .collect();
        acceptance.checks.extend(
            checks
                .into_iter()
                .filter(|c| !existing.contains(c.id.as_str())),
        );
        acceptance.checks.sort_by(|a, b| a.id.cmp(&b.id));
        match record
            .sources
            .iter_mut()
            .find(|s| s.kind == SourceKind::Legacy && s.path.as_deref() == Some(&request.document))
        {
            Some(existing) => {
                // An old path-only import gains the saved copy's id on re-import.
                if existing.document.is_none() {
                    existing.document.clone_from(&request.source_document);
                }
            }
            None => {
                let mut source = source_block("");
                source.excerpt = None;
                record.sources.push(source);
            }
        }

        if head.is_sealed() {
            // The same shape as `retire_and_replace`, inlined so the whole import stays
            // one write. A sealed tracking head gains revision n+1; D-017 still holds.
            let children = unfinished_children(&staged, &head.id);
            if !children.is_empty() {
                let mut refusal = Refused::new(
                    Operation::Import,
                    codes::R014,
                    format!("{} unfinished children of {}", children.len(), head.id),
                );
                refusal.unfinished_children = children;
                return Err(refusal.with_help(
                    "disposition the children with `akr supersede`, then rerun the import",
                ));
            }
            record.id = RevisionId::new(request.tracking.clone(), head.id.revision + 1);
            record.state = head.kind.class().initial()[0];
            record.relations.insert(
                Relation::Supersedes,
                vec![Reference::pinned(
                    request.tracking.clone(),
                    head.id.revision,
                )],
            );
            let mut retired = head.clone();
            retired.state = State::Superseded;
            edits.push((
                file.clone(),
                retired,
                ChangeKind::StateChanged {
                    from: head.state,
                    to: State::Superseded,
                },
            ));
            edits.push((file, record, ChangeKind::Created));
        } else {
            edits.push((file, record, ChangeKind::Edited));
        }
    }

    apply_many(context, staged_mut(&mut staged), Operation::Import, &edits)
}

// -------------------------------------------------------------------------------------
// pipeline
// -------------------------------------------------------------------------------------

/// Step 1 of `docs/07` §4, with the exclusive claim taken before the ledger is read.
///
/// The claim must outlive the whole operation: it is taken *before* step 1 so that the
/// bytes the ledger is built from cannot change under it, and released only once step 5
/// has renamed every file into place. Callers hold it in a binding that lives to the end
/// of the operation; dropping it early reopens exactly the window it exists to close.
fn load_locked(
    context: &WriteContext,
    operation: Operation,
) -> Result<(Staged, WriteLock), Refused> {
    let lock = WriteLock::acquire(&context.akr_dir);
    let staged = Staged::load(&context.akr_dir)
        .map_err(|error| Refused::new(operation, cli::C012, error.to_string()))?;
    Ok((staged, lock))
}

fn staged_mut(staged: &mut Staged) -> &mut Staged {
    staged
}

fn head_of<'a>(
    staged: &'a Staged,
    key: &LogicalKey,
    operation: Operation,
) -> Result<&'a Record, Refused> {
    staged.ledger.head(key).map_err(|error| {
        Refused::new(operation, codes::L001, error.to_string())
            .with_help(format!("`akr propose {key} --kind <kind>` creates it"))
    })
}

fn file_of(staged: &Staged, id: &RevisionId, operation: Operation) -> Result<PathBuf, Refused> {
    staged
        .ledger
        .get(id)
        .and_then(|r| r.file.as_ref())
        .map(PathBuf::from)
        .ok_or_else(|| Refused::new(operation, codes::L006, format!("{id} has no source file")))
}

fn apply(
    context: &WriteContext,
    staged: &mut Staged,
    operation: Operation,
    file: &Path,
    record: &Record,
    change: ChangeKind,
) -> WriteResult {
    apply_many(
        context,
        staged,
        operation,
        &[(file.to_path_buf(), record.clone(), change)],
    )
}

fn apply_many(
    context: &WriteContext,
    staged: &mut Staged,
    operation: Operation,
    edits: &[(PathBuf, Record, ChangeKind)],
) -> WriteResult {
    // D-048: a check's own recorded pass is only as good as the definition it was run
    // against. `complete` and `trace` change no definition; every other write that does
    // drops the stamps it would otherwise carry forward, so that a stamp found on a
    // record was always written against the definition beside it.
    if matches!(operation, Operation::Complete | Operation::Trace) {
        return apply_inner(context, staged, operation, edits);
    }
    let mut edits = edits.to_vec();
    let mut notes = Vec::new();
    for (_, record, _) in &mut edits {
        let stamped = record
            .acceptance
            .as_ref()
            .is_some_and(|acceptance| acceptance.checks.iter().any(|c| c.passed_at.is_some()));
        if !stamped {
            continue;
        }
        let previous = staged.ledger.get(&record.id).or_else(|| {
            record
                .id
                .revision
                .checked_sub(1)
                .filter(|revision| *revision > 0)
                .and_then(|revision| {
                    staged
                        .ledger
                        .get(&RevisionId::new(record.id.key.clone(), revision))
                })
        });
        let Some(previous) = previous else { continue };
        if definition_of(previous, &staged.project) == definition_of(record, &staged.project) {
            continue;
        }
        if let Some(acceptance) = record.acceptance.as_mut() {
            for check in &mut acceptance.checks {
                check.passed_at = None;
            }
        }
        notes.push(format!(
            "{} changes what {} requires, so the passes its checks had recorded were dropped; rerun the commands and `akr complete --pass` again (D-048)",
            record.id, previous.id
        ));
    }
    let mut applied = apply_inner(context, staged, operation, &edits)?;
    applied.notes.extend(notes);
    Ok(applied)
}

/// A record's definition as canonical text: everything but lifecycle and completion
/// bookkeeping, and but the mechanics of being a revision.
///
/// The model-level counterpart of `resolve::source::revision_independent_definitional_text`
/// (D-029, D-038), for comparing a record with the one a write is about to replace.
fn definition_of(record: &Record, project: &str) -> String {
    let mut definition = record.clone();
    let own_key = definition.id.key.clone();
    definition.id.revision = 0;
    definition.state = definition.kind.class().initial()[0];
    definition.content.remove(&ContentSlot::Note);
    definition.content.remove(&ContentSlot::Trace);
    definition.relations.remove(&Relation::VerifiedBy);
    if let Some(targets) = definition.relations.get_mut(&Relation::Supersedes) {
        targets.retain(|target| target.key != own_key);
    }
    definition
        .relations
        .retain(|_, targets| !targets.is_empty());
    if let Some(acceptance) = definition.acceptance.as_mut() {
        for check in &mut acceptance.checks {
            check.verified_by.clear();
            check.passed_at = None;
        }
    }
    crate::syntax::record_text(&definition, project)
}

/// Steps 2 through 5 of `docs/07` §4.
fn apply_inner(
    context: &WriteContext,
    staged: &mut Staged,
    operation: Operation,
    edits: &[(PathBuf, Record, ChangeKind)],
) -> WriteResult {
    let project = staged.project.clone();
    let mut changes: Vec<Change> = Vec::new();
    let mut before: BTreeMap<PathBuf, Option<String>> = BTreeMap::new();

    // Step 2: apply in memory.
    for (file, record, change) in edits {
        let Some(node) = emit::record_node(record, &project) else {
            return Err(Refused::new(
                operation,
                cli::C031,
                format!("{} could not be rendered as canonical source", record.id),
            ));
        };
        before
            .entry(file.clone())
            .or_insert_with(|| staged.texts.get(file).cloned());
        let mut tree = staged
            .trees
            .get(file)
            .cloned()
            .unwrap_or_else(|| empty_file(&project));
        splice(&mut tree, node);
        staged.set_tree(file, &tree);
        changes.push(Change {
            id: record.id.clone(),
            kind: change.clone(),
            file: file.clone(),
        });
    }

    finish_staged(context, staged, operation, before, changes, edits)
}

/// The shared validation and commit boundary for record and configuration writes.
fn finish_staged(
    context: &WriteContext,
    staged: &mut Staged,
    operation: Operation,
    before: BTreeMap<PathBuf, Option<String>>,
    mut changes: Vec<Change>,
    edits: &[(PathBuf, Record, ChangeKind)],
) -> WriteResult {
    let touched: Vec<PathBuf> = before.keys().cloned().collect();
    // Step 3: validate the result, and refuse what this write introduced (D-039).
    staged.reparse();
    let mut diagnostics = staged.diagnostics.clone();
    diagnostics.extend(validate::validate_all(&staged.ledger));
    let errors = Staged::errors(&diagnostics, context.strict);
    let inherited = if errors.is_empty() {
        Vec::new()
    } else {
        inherited_of(staged, &before, context.strict, &errors)
    };
    let introduced = introduced_of(&errors, &inherited);
    if !introduced.is_empty() {
        let mut message = format!(
            "write aborted: this write would introduce {} diagnostic(s); nothing was written",
            introduced.len()
        );
        if edits.len() > 1
            && let Some(first) = introduced.first()
        {
            match &first.primary.subject {
                Subject::Revision(id) | Subject::Slot(id, _) => {
                    message.push_str(&format!(" (first: {} on {})", first.code, id));
                }
                Subject::Key(key) => {
                    message.push_str(&format!(" (first: {} on {})", first.code, key));
                }
                _ => {
                    message.push_str(&format!(" (first: {})", first.code));
                }
            }
        }
        if !inherited.is_empty() {
            message.push_str(&format!(
                " ({} the ledger already had are not counted)",
                inherited.len()
            ));
        }
        let mut refusal = Refused::new(operation, cli::C031, message);
        refusal.diagnostics = introduced;
        return Err(refusal);
    }

    // Steps 4 and 5: the text is already canonical; write it.
    //
    // Last, immediately before the renames: every file this is about to replace must
    // still hold the bytes step 1 read. `WriteLock` keeps AKR's own writers out of this
    // window, so a disagreement here means something the lock does not cover changed a
    // source mid-operation — an editor, a `git checkout`, or a filesystem that could not
    // lock. Refusing is the same promise the rest of the pipeline makes; overwriting
    // would discard a change nobody asked to discard.
    if let Some(clobbered) = exclusion::verify_unchanged(&context.akr_dir, before.iter()) {
        return Err(Refused::new(
            operation,
            cli::C034,
            format!(
                "write aborted: {} changed on disk while this write was being prepared; \
                 nothing was written",
                clobbered.display()
            ),
        )
        .with_help("re-read the ledger and retry; another writer or an editor got there first"));
    }

    staged
        .commit(&touched)
        .map_err(|error| write_refusal(operation, error))?;

    changes.sort_by(|a, b| a.id.cmp(&b.id));
    let lock_stale = matches!(
        operation,
        Operation::Configure | Operation::Trace | Operation::Complete
    ) || changes
        .iter()
        .any(|c| !matches!(c.kind, ChangeKind::Edited));
    let mut notes = Vec::new();
    if !inherited.is_empty() {
        notes.push(inherited_note(&inherited));
    }
    notes.extend(acceptance_notes(&staged.ledger, operation, edits));
    if matches!(
        operation,
        Operation::Propose | Operation::Revise | Operation::Supersede
    ) {
        for (_, record, change) in edits {
            if !matches!(change, ChangeKind::StateChanged { .. })
                && let Some(note) = restatement_note(record)
            {
                notes.push(note);
            }
        }
    }
    if let Some(root) = context.akr_dir.parent() {
        for (_, record, _) in edits {
            if record.kind == Kind::Evidence
                && let Some(crate::model::ContentValue::Text(path)) =
                    record.get(crate::model::ContentSlot::Artifact)
                && let Ok(metadata) = std::fs::metadata(root.join(path))
                && metadata.is_file()
                && metadata.len() > 65_536
            {
                notes.push(format!("artifact {path:?} is {} bytes; prefer a compact durable summary, or `akr evidence add <key> --capture <path> --summary <observation> ...` to record SHA-256 and size without retaining the raw capture (MCP: capture).", metadata.len()));
            }
        }
    }
    Ok(Applied {
        operation,
        changes,
        files: touched,
        // The inherited errors are deliberately not repeated here: this field is rendered
        // in full, and thirty-five of them on every write would bury what the write did.
        // The note names the count and the codes, and `akr validate` lists them.
        diagnostics: diagnostics
            .into_iter()
            .filter(|d| d.severity == Severity::Warning)
            .collect(),
        notes,
        lock_stale,
    })
}

/// An advisory note when a record's prose names source files or code paths (D-049).
///
/// An audit of three projects found work and decision prose restating what a commit
/// changed — module inventories, function lists — which git already holds and which
/// rots as soon as a file moves. The check is deliberately crude: a path under a
/// directory, a Rust path, or a source-file name. It is a note and never a diagnostic,
/// because a path is sometimes exactly the point and a warning would refuse the write
/// under the strict profile. `scope` is where paths belong, and is not looked at.
fn restatement_note(record: &Record) -> Option<String> {
    const SLOTS: &[ContentSlot] = &[
        ContentSlot::Intent,
        ContentSlot::Decision,
        ContentSlot::Note,
    ];
    if !matches!(record.kind, Kind::Work | Kind::Decision) {
        return None;
    }
    let mut found: Vec<(&'static str, String)> = Vec::new();
    for slot in SLOTS {
        let Some(ContentValue::Prose(text) | ContentValue::Text(text)) = record.get(*slot) else {
            continue;
        };
        let mentions: Vec<&str> = text
            .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';' | '`'))
            .map(|word| word.trim_end_matches(['.', ':']))
            .filter(|word| looks_like_code_location(word))
            .collect();
        if mentions.len() >= 2 {
            found.push((slot.name(), mentions[..2].join(", ")));
        }
    }
    let (slot, examples) = found.first()?;
    Some(format!(
        "{}: `{slot}` names code ({examples}, …). Git already records what changed and where; say why it was needed and what was rejected. Paths belong in `scope`{}",
        record.id,
        if record.kind == Kind::Work {
            ", reasons in `akr trace`"
        } else {
            ", reasons in `context`"
        }
    ))
}

/// Whether a word reads as a source location rather than as prose.
fn looks_like_code_location(word: &str) -> bool {
    const EXTENSIONS: &[&str] = &[
        ".rs", ".py", ".ts", ".tsx", ".js", ".jsx", ".go", ".c", ".h", ".cpp", ".hpp", ".cs",
        ".java", ".kt", ".swift", ".wgsl", ".glsl", ".toml", ".sql",
    ];
    if word.len() < 4 || word.starts_with("http") {
        return false;
    }
    let is_identifier = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    if EXTENSIONS.iter().any(|extension| word.ends_with(extension)) {
        return true;
    }
    if word.contains("::") {
        return word.split("::").all(is_identifier);
    }
    // A relative path: at least two separators and only path-ish segments.
    let segments: Vec<&str> = word.split('/').collect();
    segments.len() >= 3
        && segments
            .iter()
            .all(|part| is_identifier(part) || *part == "**" || *part == "*")
}

fn write_refusal(operation: Operation, error: std::io::Error) -> Refused {
    let kind = error.kind();
    let refusal = Refused::new(operation, cli::C031, format!("write failed: {error}"));
    if matches!(
        kind,
        std::io::ErrorKind::ReadOnlyFilesystem | std::io::ErrorKind::PermissionDenied
    ) {
        refusal.with_help("ensure the ledger directory is writable, including in the sandbox or container, then retry")
    } else {
        refusal
    }
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod write_error_tests {
    use super::*;

    #[test]
    fn read_only_write_refusal_explains_how_to_retry() {
        let error = std::io::Error::new(
            std::io::ErrorKind::ReadOnlyFilesystem,
            "/workspace/.akr/records: read-only filesystem",
        );
        let refusal = write_refusal(Operation::Propose, error);
        assert_eq!(refusal.code.as_str(), "AKR-C031");
        assert!(refusal.message.contains("/workspace/.akr/records"));
        assert!(refusal.help.unwrap().contains("sandbox"));
    }
}

/// The errors the ledger already had, before this operation touched it.
///
/// Restores the pre-edit text of every touched file, re-derives, and puts the edited text
/// back — two extra passes, paid only when the result has errors at all, which is the
/// path that was about to fail anyway.
fn inherited_of(
    staged: &mut Staged,
    before: &BTreeMap<PathBuf, Option<String>>,
    strict: bool,
    errors: &[Diagnostic],
) -> Vec<Diagnostic> {
    let after = swap_texts(staged, before);
    let mut diagnostics = staged.diagnostics.clone();
    diagnostics.extend(validate::validate_all(&staged.ledger));
    let baseline = Staged::errors(&diagnostics, strict);
    swap_texts(staged, &after);
    // Only what survived into the result: a diagnostic the write repaired is not
    // something the caller is still carrying.
    let mut standing: BTreeMap<String, usize> = BTreeMap::new();
    for diagnostic in errors {
        *standing.entry(fingerprint(diagnostic)).or_default() += 1;
    }
    baseline
        .into_iter()
        .filter(
            |diagnostic| match standing.get_mut(&fingerprint(diagnostic)) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    true
                }
                _ => false,
            },
        )
        .collect()
}

/// The errors in the result that the baseline did not already account for.
fn introduced_of(errors: &[Diagnostic], inherited: &[Diagnostic]) -> Vec<Diagnostic> {
    let mut remaining: BTreeMap<String, usize> = BTreeMap::new();
    for diagnostic in inherited {
        *remaining.entry(fingerprint(diagnostic)).or_default() += 1;
    }
    errors
        .iter()
        .filter(
            |diagnostic| match remaining.get_mut(&fingerprint(diagnostic)) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    false
                }
                _ => true,
            },
        )
        .cloned()
        .collect()
}

/// Swaps a set of file texts into the staged workspace, returning what was there.
///
/// Only `texts` is swapped: [`Staged::reparse`] rebuilds every tree from the texts, so
/// restoring both maps by hand would be a second way to say the same thing.
fn swap_texts(
    staged: &mut Staged,
    texts: &BTreeMap<PathBuf, Option<String>>,
) -> BTreeMap<PathBuf, Option<String>> {
    let mut previous = BTreeMap::new();
    for (path, text) in texts {
        let was = match text {
            Some(text) => staged.texts.insert(path.clone(), text.clone()),
            None => staged.texts.remove(path),
        };
        previous.insert(path.clone(), was);
    }
    staged.reparse();
    previous
}

/// What identifies a diagnostic across two derivations of the same ledger.
///
/// Not the span: rewriting a file canonically moves every line below the edit, and a
/// diagnostic about an untouched record is the same diagnostic wherever it now sits.
fn fingerprint(diagnostic: &Diagnostic) -> String {
    format!(
        "{}|{}|{:?}|{}",
        diagnostic.code,
        diagnostic.rule.map_or_else(String::new, |r| r.to_string()),
        diagnostic.primary.subject,
        diagnostic.message
    )
}

/// The advisory line for diagnostics a write inherited rather than caused.
fn inherited_note(inherited: &[Diagnostic]) -> String {
    let mut codes: Vec<String> = inherited
        .iter()
        .map(|d| d.code.to_string())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    codes.sort();
    let sample = inherited
        .first()
        .map(|d| format!(" — e.g. {}: {}", d.code, d.message))
        .unwrap_or_default();
    format!(
        "the ledger has {} diagnostic(s) this write did not introduce ({}){sample}; \
         `akr validate` lists all",
        inherited.len(),
        codes.join(", ")
    )
}

/// What a revision of a completed record has just put back in question.
///
/// V-020 wants every acceptance check's evidence observed at a commit that descends from
/// the last commit to change the record's content — so revising a completed record
/// invalidates *all* of its evidence at once, and refreshing three checks out of four
/// leaves the fourth to surface as `AKR-R022` on some later build, long after the session
/// that could have refreshed it (`akr.papercut.collated-19-papercuts-from-evidence-intake`,
/// from jpegXL-rs). The write pipeline cannot decide the question itself: the commit this
/// revision will land in does not exist yet. It can say which references are in play, at
/// the one moment somebody is looking, which is what stops a partial refresh from being
/// invisible.
fn acceptance_notes(
    ledger: &crate::model::Ledger,
    operation: Operation,
    edits: &[(PathBuf, Record, ChangeKind)],
) -> Vec<String> {
    if !matches!(operation, Operation::Revise | Operation::Supersede) {
        return Vec::new();
    }
    let mut notes = Vec::new();
    for (_, record, _) in edits {
        if record.state != State::Completed {
            continue;
        }
        let Some(acceptance) = &record.acceptance else {
            continue;
        };
        if acceptance.checks.is_empty() {
            continue;
        }
        notes.push(format!(
            "{} stays `completed`; V-020 will compare every acceptance reference against \
             the commit this revision lands in:",
            record.id
        ));
        for check in &acceptance.checks {
            if check.verified_by.is_empty() {
                notes.push(format!("  {} — no evidence", check.id));
                continue;
            }
            for reference in &check.verified_by {
                let observed = ledger
                    .resolve(reference)
                    .ok()
                    .flatten()
                    .and_then(|evidence| evidence.get(crate::model::ContentSlot::ObservedAt))
                    .and_then(crate::model::ContentValue::as_commit)
                    .map_or_else(
                        || "no observed_at".to_owned(),
                        |c| c.as_str()[..8].to_owned(),
                    );
                notes.push(format!("  {} — {reference} at {observed}", check.id));
            }
        }
        notes.push("  refresh every one of them, not the ones you happened to rerun".to_owned());
    }
    notes
}

/// Replaces a record in a tree, or inserts it, preserving comments where it can.
///
/// Record-level trivia and slot-level comments whose slot survives the edit are carried
/// over. Comments on a slot the edit removed are lost, which is the honest cost of
/// regenerating a record from the model.
fn splice(tree: &mut cst::File, mut node: cst::Record) {
    let existing = tree
        .items
        .iter()
        .position(|item| matches!(item, cst::Item::Record(r) if r.key == node.key && r.revision == node.revision));

    if let Some(at) = existing
        && let cst::Item::Record(old) = &tree.items[at]
    {
        node.trivia = old.trivia.clone();
        node.inner_trailing = old.inner_trailing.clone();
        for item in &mut node.body {
            let name = item.name().to_owned();
            let carried = old
                .body
                .iter()
                .find(|o| o.name() == name)
                .map(|o| o.trivia().clone());
            if let Some(trivia) = carried {
                match item {
                    cst::BodyItem::Slot(slot) => slot.trivia = trivia,
                    cst::BodyItem::Block(block) => block.trivia = trivia,
                }
            }
        }
    }

    match existing {
        Some(at) => tree.items[at] = cst::Item::Record(node),
        None => tree.items.push(cst::Item::Record(node)),
    }
}

fn empty_file(project: &str) -> cst::File {
    use crate::diagnostics::{FileId, Span};
    cst::File {
        leading: Vec::new(),
        keyword: "akr".to_owned(),
        version: "0.1".to_owned(),
        blank_before_header: false,
        project: project.to_owned(),
        items: Vec::new(),
        trailing: Vec::new(),
        span: Span {
            file: FileId(0),
            start: 0,
            end: 0,
        },
    }
}

// -------------------------------------------------------------------------------------
// helpers
// -------------------------------------------------------------------------------------

fn blank(id: &RevisionId, kind: Kind) -> Record {
    Record {
        id: id.clone(),
        kind,
        title: String::new(),
        state: kind.class().initial()[0],
        scope: if kind.class().scope_required() {
            vec![crate::model::ScopeTerm::All]
        } else {
            Vec::new()
        },
        topic: None,
        content: std::collections::BTreeMap::new(),
        claims: Vec::new(),
        retired_claims: Vec::new(),
        acceptance: None,
        dispositions: Vec::new(),
        relations: std::collections::BTreeMap::new(),
        acknowledged: false,
        author: None,
        created_at: None,
        sources: Vec::new(),
        file: None,
    }
}

fn edited(head: &Record, edits: &Edits) -> Record {
    let mut record = edits
        .replace_with
        .clone()
        .map_or_else(|| head.clone(), |r| *r);
    record.id = head.id.clone();
    record.kind = head.kind;
    record.file.clone_from(&head.file);
    if let Some(title) = &edits.title {
        record.title.clone_from(title);
    }
    if let Some(state) = edits.state {
        record.state = state;
    }
    record
}

fn build_disposition(request: &DispositionRequest) -> Disposition {
    Disposition {
        target: Reference::head(request.child.clone()),
        outcome: request.outcome,
        into: request.into.clone().map(Reference::head),
        note: request.note.clone(),
    }
}

/// The `supersedes` edges a new head of `key` must carry.
///
/// Always the revision it is replacing, plus any other same-key revision that has no
/// incoming `supersedes` edge. A history written without back-edges is otherwise
/// unambiguous only while a live head exists; the moment every revision is terminal,
/// V-001 raises `AKR-L002` and names a count instead of the missing edges.
fn supersedes_targets(staged: &Staged, key: &LogicalKey, head_revision: u32) -> Vec<Reference> {
    let revisions = staged.ledger.revisions_of(key);
    let pointed: BTreeSet<u32> = revisions
        .iter()
        .flat_map(|record| record.targets(Relation::Supersedes))
        .filter(|target| &target.key == key)
        .filter_map(|target| target.revision)
        .collect();
    let mut revs: Vec<u32> = revisions
        .iter()
        .map(|record| record.id.revision)
        .filter(|rev| *rev == head_revision || !pointed.contains(rev))
        .collect();
    if !revs.contains(&head_revision) {
        revs.push(head_revision);
    }
    revs.sort_unstable();
    revs.dedup();
    revs.into_iter()
        .map(|rev| Reference::pinned(key.clone(), rev))
        .collect()
}

/// Live planning records whose `part_of` pins the given revision (D-017, V-017).
fn unfinished_children(staged: &Staged, parent: &RevisionId) -> Vec<UnfinishedChild> {
    let mut children: Vec<UnfinishedChild> = staged
        .ledger
        .records()
        .iter()
        .filter(|candidate| {
            candidate.kind.class() == Class::Planning
                && candidate.is_live()
                && candidate.targets(Relation::PartOf).iter().any(|t| {
                    t.key == parent.key && t.revision.is_some_and(|r| r == parent.revision)
                })
        })
        .map(|c| UnfinishedChild {
            key: c.id.key.clone(),
            state: c.state,
        })
        .collect();
    children.sort_by(|a, b| a.key.cmp(&b.key));
    children.dedup_by(|a, b| a.key == b.key);
    children
}

/// The conventional file for a key's namespace and kind group (D-018).
#[must_use]
pub fn conventional_file(key: &LogicalKey, kind: Kind) -> PathBuf {
    let group = match kind {
        Kind::Term => "terms",
        Kind::Requirement => "requirements",
        Kind::Policy => "policies",
        Kind::Constraint => "constraints",
        Kind::Decision => "decisions",
        Kind::Observation => "observations",
        Kind::Evidence => "evidence",
        Kind::Assessment => "assessments",
        Kind::Papercut => "papercuts",
        Kind::Milestone => "milestones",
        Kind::Work => "work",
        Kind::Track => "tracks",
        Kind::Question => "questions",
    };
    // Built as one `/`-separated string rather than `join`ed: this path is quoted in
    // command output and tool payloads, where the repository form is `/` on every
    // platform. `PathBuf` accepts `/` for filesystem use on Windows too.
    PathBuf::from(format!("records/{}/{group}.akr", key.namespace().as_str()))
}

/// Pulls a check identifier out of a V-020 message, for the structured refusal.
fn check_name(message: &str) -> Option<String> {
    let at = message.find("check `")? + "check `".len();
    let rest = &message[at..];
    rest.find('`').map(|end| rest[..end].to_owned())
}

/// The rule a refusal corresponds to, where there is one.
#[must_use]
pub fn refusal_rule(code: Code) -> Option<RuleId> {
    validate::RULES
        .iter()
        .find(|r| r.code == code)
        .map(|r| r.id)
}
