//! Argument parsing: global flags, subcommands, and the usage errors of
//! `docs/07-cli.md` §2.
//!
//! Hand-rolled, for the reason the JSON writer is: the surface is small, the exit-status
//! contract is specific (`AKR-C001`–`AKR-C005` all exit 2), and a parser that produces
//! its own error strings would have to be talked out of them.

use akr_core::{
    ingest::TableMode,
    model::{Commit, Date, Glob},
};
use std::path::PathBuf;

/// Output form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    /// For humans; may be reworded between versions.
    #[default]
    Text,
    /// The stable envelope of `docs/07-cli.md` §5.
    Json,
}

/// The diagnostic profile (D-013).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Profile {
    /// Warnings are errors. The default.
    #[default]
    Strict,
    /// Warnings stay warnings. For `akr import` on legacy material, and nothing else.
    Lenient,
}

/// How much of a record `akr get` and `knowledge.get` return.
///
/// The default is `body`, not `canonical`. Canonical AKR syntax is rarely what a reader
/// wants and is the largest part of the payload, so it is an explicit request: a tool
/// whose cheapest call returns the most bytes will be called that way every time
/// (`sources/context-reduction.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Detail {
    /// Identity, title, state, scope, relation counts, freshness, source locators.
    Summary,
    /// Summary plus content slots, claims, checks and full relations (the default).
    #[default]
    Body,
    /// Body plus the canonically formatted AKR source text.
    Canonical,
}

impl Detail {
    /// Parses the `--detail` argument.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "summary" => Some(Self::Summary),
            "body" => Some(Self::Body),
            "canonical" => Some(Self::Canonical),
            _ => None,
        }
    }

    /// The name used on the command line and over MCP.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::Body => "body",
            Self::Canonical => "canonical",
        }
    }
}

/// Flags that apply to every command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Global {
    /// Where to start looking for the workspace.
    pub dir: PathBuf,
    /// Strict or lenient.
    pub profile: Profile,
    /// Text or JSON.
    pub format: Format,
    /// Resolve against this commit instead of HEAD.
    pub at: Option<Commit>,
    /// The date `review_after` is compared against. An input, never a clock reading.
    pub today: Option<Date>,
    /// Fail rather than rebuild the index.
    pub no_rebuild: bool,
    /// Suppress progress lines.
    pub quiet: bool,
}

impl Default for Global {
    fn default() -> Self {
        Self {
            dir: PathBuf::from("."),
            profile: Profile::Strict,
            format: Format::Text,
            at: None,
            today: None,
            no_rebuild: false,
            quiet: false,
        }
    }
}

/// A parsed invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    /// The global flags.
    pub global: Global,
    /// The command.
    pub command: Command,
}

/// The commands of `docs/07-cli.md` §6.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Store a local-only immutable secret entry from a UTF-8 file.
    SecretPut {
        /// Input file; its value is never accepted as a command-line argument.
        from: PathBuf,
    },
    /// Read a local secret citation, redacted unless explicitly revealed.
    SecretGet {
        /// Opaque citation or identifier.
        reference: String,
        /// Explicitly allow private values in this output.
        reveal: bool,
    },
    /// Render a local document containing secret citations.
    SecretResolve {
        /// Input document, never modified.
        from: PathBuf,
        /// Explicitly allow private values in this output.
        reveal: bool,
    },
    /// Read project configuration through the supported surface.
    ConfigShow,
    /// Replace project configuration from a complete project file.
    ConfigSet {
        /// The replacement file.
        from: PathBuf,
    },
    /// Edit a single deliberately untracked declaration.
    ConfigUntracked {
        /// Whether to add rather than remove.
        add: bool,
        /// The exact declared glob.
        path: String,
    },
    /// Edit a single `moved` declaration.
    ConfigMoved {
        /// Whether to add rather than remove.
        add: bool,
        /// The path space as records wrote it.
        from: String,
        /// Where it lives now; required when adding.
        to: Option<String>,
    },
    /// Print help and exit 0.
    Help,
    /// Print one command's help and exit 0: `akr <command> --help`.
    HelpFor {
        /// The command whose help was asked for.
        name: String,
    },
    /// Print the version and exit 0.
    Version,
    /// Scaffold a workspace.
    Init {
        /// The project name.
        project: Option<String>,
        /// Declared namespaces.
        namespaces: Vec<String>,
        /// Leave the git hooks uninstalled (D-049).
        no_hooks: bool,
    },
    /// Canonically format, or check formatting.
    Fmt {
        /// Report differences without writing.
        check: bool,
        /// Paths to format; empty means the whole workspace.
        paths: Vec<PathBuf>,
    },
    /// Run stages A–D.
    Check {
        /// Also fail if scratch holds prunable entries.
        scratch_clean: bool,
        /// Also fail if the review queue is non-empty.
        review_clean: bool,
        /// Also compare the committed views against a fresh render.
        views_current: bool,
        /// Maximum diagnostics to print.
        limit: Option<usize>,
        /// Zero-based diagnostic offset.
        offset: usize,
    },
    /// Run stages A–F; `--check` renders in-memory without writing.
    Build {
        /// Verify generated outputs and lock without writing.
        check: bool,
    },
    /// Render one view to stdout.
    View {
        /// The catalogue name.
        name: String,
        /// For `papercuts`, hide external (`--about`) entries.
        local_only: bool,
    },
    /// Retrieve one record.
    Get {
        /// Any of the four reference forms.
        reference: String,
        /// List every revision.
        history: bool,
        /// Include inbound edges.
        relations: bool,
        /// How much of the record to return.
        detail: Detail,
    },
    /// Print a registry entry for a code or a rule.
    Explain {
        /// `AKR-R014` or `V-017`.
        subject: String,
    },
    /// Explain a head resolution and a freshness verdict.
    WhyCurrent {
        /// The reference.
        reference: String,
    },
    /// List the records that govern a repository file.
    Why {
        /// A repo-relative path.
        path: String,
        /// Include dead-state heads and evidence records.
        all: bool,
        /// Maximum records to print.
        limit: Option<usize>,
    },
    /// Report what depends on a record, or what a commit range invalidates.
    Impact {
        /// Record mode.
        reference: Option<String>,
        /// Git mode: `A..B`.
        git_diff: Option<String>,
    },
    /// List the stale and at-risk records.
    ReviewQueue {
        /// Only stale records.
        stale_only: bool,
        /// Only at-risk records.
        at_risk_only: bool,
        /// Only closure and signoff candidates.
        closure_only: bool,
        /// Restrict to these kinds.
        kinds: Vec<String>,
    },
    /// Verify or rewrite `akr.lock`.
    Lock {
        /// Verify without writing.
        check: bool,
    },
    /// Assemble a context bundle.
    Context {
        /// The anchor.
        goal: String,
        /// Path filters.
        paths: Vec<Glob>,
        /// Token ceiling.
        budget: Option<usize>,
        /// Optional single-section filter.
        section: Option<String>,
    },
    /// Orient an ambiguous task to planning records before assembling context.
    Start {
        /// Plain-language task description.
        task: String,
        /// Path filters expected to be touched.
        paths: Vec<Glob>,
        /// Token ceiling carried into the recommended context call.
        budget: Option<usize>,
    },
    /// `akr search <query> [--kind ...] [--state ...] [--slot <name>] [--limit n]`.
    Search {
        /// What to look for. Ordinary words unless [`Self::Search::raw_fts`] is set.
        query: String,
        /// Treat the query as a raw FTS5 expression rather than as words.
        raw_fts: bool,
        /// Restrict to these kinds. Applied before ranking.
        kinds: Vec<String>,
        /// Restrict to these states. Applied before ranking.
        states: Vec<String>,
        /// Optional slot filter (keep records whose named slot contains the query or is present).
        slot: Option<String>,
        /// Maximum results.
        limit: Option<usize>,
        /// Return every matching result without the default 20-result cap.
        all: bool,
    },
    /// `akr export search --out <dir>`: the search projection as a DustRAG CEF corpus.
    ExportSearch {
        /// The directory to write `corpus.toml`, `works.jsonl`, `passages.jsonl` and
        /// `akr-export.json` into. Created if missing; those four files are replaced.
        out: PathBuf,
    },
    /// `akr import <path> [--namespace <ns>] [--tracking <key>] [--dry-run]`.
    Import {
        /// The source document.
        path: PathBuf,
        /// Namespace for proposed keys. Defaults to the document's first path segment.
        namespace: Option<String>,
        /// The tracking `work` record. Created if absent.
        tracking: Option<String>,
        /// Print what would be written and write nothing.
        dry_run: bool,
    },
    /// `akr ingest preview <path> [--source-kind <kind>] [--tables rows|support]`.
    IngestPreview {
        /// The source document.
        path: PathBuf,
        /// Source-kind provenance.
        source_kind: String,
        /// Table behavior.
        tables: TableMode,
    },
    /// `akr ingest start <path> [--source-kind <kind>] [--tables rows|support]`.
    IngestStart {
        /// The source document.
        path: PathBuf,
        /// Source-kind provenance.
        source_kind: String,
        /// Table behavior.
        tables: TableMode,
    },
    /// `akr ingest show <ingest-id> [--pending] [--limit n]`.
    IngestShow {
        /// The ingest identifier.
        ingest_id: String,
        /// Restrict to pending candidates.
        pending_only: bool,
        /// Maximum candidates.
        limit: Option<usize>,
    },
    /// `akr ingest mark <ingest-id> <candidate-id> <disposition> ...`.
    IngestMark {
        /// The ingest identifier.
        ingest_id: String,
        /// Candidate being reviewed.
        candidate_id: String,
        /// The disposition character.
        disposition: String,
        /// One or more basis references.
        basis: Vec<String>,
        /// Optional target for existing record mapping.
        target: Option<String>,
        /// Optional promotion kind.
        promote_kind: Option<String>,
        /// Target for revise or attach-source promotion.
        promote_target: Option<String>,
        /// Mark a promote plan as attach_source.
        promote_attach: bool,
        /// Relations staged against the candidate.
        relations: Vec<String>,
        /// Optional note.
        note: Option<String>,
        /// Previous manifest version.
        base_version: Option<usize>,
    },
    /// `akr ingest apply <ingest-id> [--base-version n]`.
    IngestApply {
        /// The ingest identifier.
        ingest_id: String,
        /// Previous manifest version.
        base_version: Option<usize>,
        /// Preview only if true.
        dry_run: bool,
    },
    /// `akr ingest close <ingest-id> [--base-version n]`.
    IngestClose {
        /// The ingest identifier.
        ingest_id: String,
        /// Previous manifest version.
        base_version: Option<usize>,
    },
    /// `akr source add <path> [--id <id>] [--title <t>] [--origin external|internal-reference] [--observed-at <commit>] [--scope <glob>]`.
    SourceAdd {
        /// The source file to register.
        path: PathBuf,
        /// Stable id for the source.
        id: Option<String>,
        /// Human title.
        title: Option<String>,
        /// Origin.
        origin: Option<String>,
        /// Observed commit/URL.
        observed_at: Option<String>,
        /// Scope glob.
        scope: Option<String>,
    },
    /// `akr source list [--all-versions]`.
    SourceList {
        /// Include superseded sources.
        all: bool,
    },
    /// `akr source get <id> [--whole|--lines a:b|--section "heading"]`.
    SourceGet {
        /// Source id.
        id: String,
        /// Whole file.
        whole: bool,
        /// Line range `a:b`.
        lines: Option<String>,
        /// Heading section.
        section: Option<String>,
    },
    /// `akr source get --chunk <chunk-id> [--neighbors n]`.
    SourceGetChunk {
        /// The derived chunk id, as printed by `akr source search`.
        chunk: String,
        /// How many chunks either side to include.
        neighbors: usize,
    },
    /// `akr source search <query> [--literal|--fts] [--document id] [--limit n]`.
    SourceSearch {
        /// The query.
        query: String,
        /// `--literal` verifies an exact substring; `--fts` passes an FTS5 expression
        /// through; the default escapes punctuation into ordinary terms.
        mode: String,
        /// Restrict to these documents.
        documents: Vec<String>,
        /// Include superseded documents.
        all_versions: bool,
        /// Maximum results.
        limit: Option<usize>,
    },
    /// `akr source verify`.
    SourceVerify,
    /// `akr source supersede <old-id> <new-path> [--id <new-id>]`.
    SourceSupersede {
        /// Old source id.
        old_id: String,
        /// New file path.
        new_path: PathBuf,
        /// New id.
        new_id: Option<String>,
    },
    /// `akr source status <id>`.
    SourceStatus {
        /// Source id.
        id: String,
    },
    /// `akr source dependents <id>`.
    SourceDependents {
        /// Source id.
        id: String,
    },
    /// `akr source finalize <id> [--retain cited|metadata] [--context exact|block] [--remove-file] [--dry-run]`.
    SourceFinalize {
        /// Source id.
        id: String,
        /// Retention mode.
        retain: String,
        /// Context policy.
        context: String,
        /// Remove the full source file after replacement is durable.
        remove_file: bool,
        /// Report the plan without changing files.
        dry_run: bool,
    },
    /// `akr diff --staged` — the semantic delta between HEAD and the git index.
    DiffStaged,
    /// `akr change begin ...` — open a change transaction in this worktree.
    ChangeBegin {
        /// fix, feat, perf, refactor, test, docs, build or chore.
        kind: String,
        /// The commit subject, imperative.
        summary: String,
        /// The commit scope.
        scope: Option<String>,
        /// The work record this commit mainly advances.
        primary: Option<String>,
        /// Other records the same change advances.
        related: Vec<String>,
        /// A note specific to this commit.
        note: Option<String>,
        /// Why a material change carries no work reference.
        untracked_reason: Option<String>,
        /// Reasons to append to the primary work record's trace (D-047).
        why: Vec<String>,
    },
    /// `akr change show`.
    ChangeShow,
    /// `akr change abort`.
    ChangeAbort,
    /// `akr change prepare --staged` / `akr change verify --staged`.
    ChangePrepare {
        /// `prepare` writes the result; `verify` only reports it.
        write: bool,
    },
    /// `akr git message`.
    GitMessage,
    /// `akr git commit [-m <message>] [--trailer <token: value>]`.
    GitCommit {
        /// Human-authored prose replacing the generated subject and body.
        message: Option<String>,
        /// Trailers appended after the generated ones, each `Token: value`.
        trailers: Vec<String>,
    },
    /// `akr git log <record>`.
    GitLog {
        /// The record whose commits to list.
        reference: String,
    },
    /// `akr git install-hooks`.
    GitInstallHooks,
    /// `akr git merge <branch> [--no-ff] [--no-commit] [-m <msg>]`.
    GitMerge {
        /// The branch or ref to merge into HEAD.
        branch: String,
        /// Always create a merge commit even when fast-forward is possible.
        no_ff: bool,
        /// Perform the merge and rebuild/check without committing.
        no_commit: bool,
        /// Optional merge commit message.
        message: Option<String>,
    },
    /// `akr git merge-driver <base> <ours> <theirs> [--path <path>]`.
    GitMergeDriver {
        /// Ancestor version (%O).
        base: PathBuf,
        /// Current branch version (%A, overwritten in place).
        ours: PathBuf,
        /// Incoming branch version (%B).
        theirs: PathBuf,
        /// Repo-relative path (%P), for diagnostics.
        path: Option<String>,
    },
    /// `akr git merge-rebuild <base> <ours> <theirs> [--path <path>]`.
    GitMergeRebuild {
        /// Ancestor version (%O).
        base: PathBuf,
        /// Current branch version (%A).
        ours: PathBuf,
        /// Incoming branch version (%B).
        theirs: PathBuf,
        /// Repo-relative path (%P), for diagnostics.
        path: Option<String>,
    },
    /// `akr git-hook <name>` — what an installed hook calls.
    GitHook {
        /// The hook name.
        name: String,
    },
    /// `akr propose <key> [--kind <kind>]`.
    Propose {
        /// The new key.
        key: String,
        /// The record kind. Optional when `--from` names a file that declares
        /// one on its record line.
        kind: Option<String>,
        /// The title, when one is given.
        title: Option<String>,
        /// A file holding the record body.
        from: Option<PathBuf>,
        /// Explicit opt-out reason when proposing a `work` record without acceptance checks.
        no_acceptance: Option<String>,
    },
    /// `akr propose-many --from <file>`.
    ProposeMany {
        /// A file holding one or more `record <key>/1 : <kind> { ... }` blocks.
        from: PathBuf,
    },
    /// `akr revise <key>`.
    Revise {
        /// The key to revise.
        key: String,
        /// A file holding a slot-list overlay; unmentioned slots stay on the head.
        from: Option<PathBuf>,
        /// A new state for the revision.
        state: Option<String>,
        /// A new title.
        title: Option<String>,
        /// Edit a proposed head in place rather than creating revision n+1.
        in_place: bool,
        /// Dispositions, for a revise that retires a sealed planning head.
        dispositions: Vec<String>,
        /// Explicit opt-out reason when revising a `work` record to have no acceptance checks.
        no_acceptance: Option<String>,
    },
    /// `akr supersede <key>`.
    Supersede {
        /// The key whose head is retired.
        key: String,
        /// The superseding key, when it differs.
        with: Option<String>,
        /// A body for a successor this write creates under `with`.
        from: Option<PathBuf>,
        /// A title for a successor this write creates under `with`.
        title: Option<String>,
        /// `child=outcome[:into]` pairs.
        dispositions: Vec<String>,
    },
    /// `akr complete <key>`.
    Complete {
        /// The planning key to complete.
        key: String,
        /// `check=@evidence` pairs.
        checks: Vec<String>,
        /// `check[=commit]`: command checks that record their own pass (D-048).
        passes: Vec<String>,
        /// `check[=note]`: manual checks signed off directly (creates manual pass evidence).
        signoffs: Vec<String>,
        /// Shared signoff note for `--signoff <check>` without an inline `=<note>`.
        note: Option<String>,
        /// Stamp passed checks onto the head without transitioning to `completed`.
        partial: bool,
    },
    /// `akr trace <work> "<text>"...` (D-047).
    Trace {
        /// The work record whose trace grows.
        key: String,
        /// One reasoning step per argument.
        entries: Vec<String>,
    },
    /// `akr abandon <key> --reason <text>`.
    Abandon {
        /// The planning key to abandon.
        key: String,
        /// Why, which lands in the D-026 `note` slot.
        reason: Option<String>,
        /// `child=outcome[:into]` pairs.
        dispositions: Vec<String>,
    },
    /// `akr papercut -m <agent> "message"` (D-027).
    Papercut {
        /// What got in the way, in one or two sentences.
        message: String,
        /// Who hit it: a model or harness name. Lands in `author`.
        agent: Option<String>,
        /// The namespace for the key; optional, and defaults to where this project's
        /// papercuts already go.
        namespace: Option<String>,
        /// What the friction was with, when that is not this project (D-033).
        about: Option<String>,
        /// The commit it happened at. Defaults to HEAD.
        observed_at: Option<String>,
    },
    /// `akr papercut close <key>`.
    PapercutClose {
        /// The papercut to close.
        key: String,
        /// Closure date; defaults to the workspace's input date.
        closed_at: Option<String>,
    },
    /// `akr papercut reopen <key>`.
    PapercutReopen {
        /// The closed papercut to reopen.
        key: String,
    },
    /// `akr papercut reset`.
    PapercutReset {
        /// A directory of sibling workspaces to scan; defaults to siblings.
        projects: Option<PathBuf>,
        /// The namespace for the baseline record.
        namespace: Option<String>,
        /// Report the baseline without writing it.
        dry_run: bool,
    },
    /// `akr papercut collate [--projects <dir>] [--about <subject>]... [--namespace <ns>]
    /// [--dry-run]`.
    PapercutCollate {
        /// A directory of sibling workspaces to scan; defaults to the siblings of the
        /// workspace root.
        projects: Option<PathBuf>,
        /// The namespace for the master record's key; optional, and defaults to where
        /// this project's papercuts already go.
        namespace: Option<String>,
        /// Absorb only the sisters' papercuts whose `about` names one of these subjects.
        ///
        /// Repeatable: one tool is not one name, and the spelling a papercut carries is
        /// whatever the agent that logged it typed.
        about: Vec<String>,
        /// Absorb every live sister papercut, whatever its subject.
        all: bool,
        /// Report what would be absorbed and write nothing.
        dry_run: bool,
        /// Also close absorbed papercuts in their source sister workspaces.
        close_source: bool,
    },
    /// `akr evidence add <key>`.
    EvidenceAdd {
        /// The evidence key.
        key: String,
        /// `pass`, `fail` or `inconclusive`.
        result: Option<String>,
        /// `manual`, `command` or `observation`.
        method: Option<String>,
        /// The command that was run.
        command: Option<String>,
        /// A path to the artefact.
        artifact: Option<String>,
        /// Hash a raw capture into the summary without a persistent artifact dependency.
        capture: Option<String>,
        /// A one-line summary.
        summary: Option<String>,
        /// The one-line label. Defaults to the summary's opening words, or the key.
        title: Option<String>,
        /// The commit it was observed at. Defaults to HEAD.
        observed_at: Option<String>,
    },
    /// `akr scratch list`.
    ScratchList,
    /// `akr scratch prune [--older-than <days>] [--dry-run]`.
    ///
    /// Also retires live evidence citations of the entries it deletes, and of scratch
    /// paths that are already gone, in one ledger write. `--dry-run` reports both and
    /// writes nothing.
    ScratchPrune {
        /// Only remove entries untouched for at least this many days.
        older_than: u64,
        /// Report what would go, including ledger citations, and remove nothing.
        dry_run: bool,
    },
    /// `akr scratch keep <name> --reason <text>`.
    ScratchKeep {
        /// The top-level scratch entry to protect.
        name: String,
        /// Why it is still needed. Required: an unexplained marker outlives its reason.
        reason: Option<String>,
        /// Drop the marker instead of adding one.
        forget: bool,
    },
    /// `akr evidence add-many --from <file>`.
    EvidenceAddMany {
        /// A file holding one or more `evidence` records in AKR syntax.
        from: PathBuf,
    },
    /// `akr handoff capsule [--refresh] [--boundary <text>]...` (D-041).
    HandoffCapsule {
        /// Re-derive from the workspace rather than reading the stored capsule.
        refresh: bool,
        /// Architectural boundaries, the one field nothing derives.
        boundaries: Vec<String>,
    },
    /// `akr handoff session begin`.
    HandoffSessionBegin(Box<crate::handoff::ops::SessionRequest>),
    /// `akr handoff session show`.
    HandoffSessionShow,
    /// `akr handoff session end`.
    HandoffSessionEnd,
    /// `akr handoff worker|scout|reviewer|advisor` (D-040, D-041).
    HandoffCreate(Box<crate::handoff::ops::CreateRequest>),
    /// `akr handoff list`.
    HandoffList,
    /// `akr handoff open <id> [--reveal]`.
    HandoffOpen {
        /// The packet id.
        id: String,
        /// Reveal the worker notes on this read, and record that it happened.
        reveal: bool,
    },
    /// `akr handoff expand <id> <section>`.
    HandoffExpand {
        /// The packet id.
        id: String,
        /// One of `crate::handoff::ops::SECTIONS`.
        section: String,
    },
    /// `akr handoff reveal <id>`.
    HandoffReveal {
        /// The packet id.
        id: String,
    },
    /// `akr handoff verify <id>`.
    HandoffVerify {
        /// The packet id.
        id: String,
    },
    /// `akr handoff discard <id>`.
    HandoffDiscard {
        /// The id of the packet, capsule or result to remove.
        id: String,
    },
    /// `akr handoff result <packet>`.
    HandoffResult(Box<crate::handoff::ops::ResultRequest>),
    /// `akr handoff results [<packet>]`.
    HandoffResults {
        /// One packet's results, or the open session's when absent.
        packet: Option<String>,
    },
    /// `akr handoff coverage`.
    HandoffCoverage,
}

impl Command {
    /// Whether the command needs Git history before dispatch.
    ///
    /// Search can use a current disposable index without Git. Task orientation includes
    /// the Git-backed session head. Search and configuration reads remain ledger-only.
    #[must_use]
    pub const fn needs_git_facts(&self) -> bool {
        !matches!(
            self,
            Self::Search { .. }
                | Self::ExportSearch { .. }
                | Self::ConfigShow
                // `why` answers from the ledger alone. Marking a record stale is a full
                // freshness derivation over git history, and a path listing that takes
                // seconds to print would be worse than one without `[STALE]`.
                | Self::Why { .. }
        )
    }

    /// The name the JSON envelope reports.
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::SecretPut { .. } => "secret put".to_owned(),
            Self::SecretGet { .. } => "secret get".to_owned(),
            Self::SecretResolve { .. } => "secret resolve".to_owned(),
            Self::ConfigShow
            | Self::ConfigSet { .. }
            | Self::ConfigUntracked { .. }
            | Self::ConfigMoved { .. } => "config".to_owned(),
            Self::Help => "help".to_owned(),
            Self::HelpFor { .. } => "help".to_owned(),
            Self::Version => "version".to_owned(),
            Self::Init { .. } => "init".to_owned(),
            Self::Fmt { .. } => "fmt".to_owned(),
            Self::Check { .. } => "check".to_owned(),
            Self::Build { .. } => "build".to_owned(),
            Self::View { .. } => "view".to_owned(),
            Self::Get { .. } => "get".to_owned(),
            Self::Explain { .. } => "explain".to_owned(),
            Self::WhyCurrent { .. } => "why-current".to_owned(),
            Self::Why { .. } => "why".to_owned(),
            Self::Impact { .. } => "impact".to_owned(),
            Self::ReviewQueue { .. } => "review-queue".to_owned(),
            Self::Lock { .. } => "lock".to_owned(),
            Self::Context { .. } => "context".to_owned(),
            Self::Start { .. } => "start".to_owned(),
            Self::Search { .. } => "search".to_owned(),
            Self::ExportSearch { .. } => "export".to_owned(),
            Self::Import { .. } => "import".to_owned(),
            Self::IngestPreview { .. }
            | Self::IngestStart { .. }
            | Self::IngestShow { .. }
            | Self::IngestMark { .. }
            | Self::IngestApply { .. }
            | Self::IngestClose { .. } => "ingest".to_owned(),
            Self::DiffStaged => "diff".to_owned(),
            Self::ChangeBegin { .. }
            | Self::ChangeShow
            | Self::ChangeAbort
            | Self::ChangePrepare { .. } => "change".to_owned(),
            Self::GitMessage
            | Self::GitCommit { .. }
            | Self::GitLog { .. }
            | Self::GitInstallHooks
            | Self::GitMerge { .. }
            | Self::GitMergeDriver { .. }
            | Self::GitMergeRebuild { .. } => "git".to_owned(),
            Self::GitHook { .. } => "git-hook".to_owned(),
            Self::SourceAdd { .. }
            | Self::SourceList { .. }
            | Self::SourceGet { .. }
            | Self::SourceGetChunk { .. }
            | Self::SourceSearch { .. }
            | Self::SourceVerify
            | Self::SourceSupersede { .. }
            | Self::SourceStatus { .. }
            | Self::SourceDependents { .. }
            | Self::SourceFinalize { .. } => "source".to_owned(),
            Self::Propose { .. } => "propose".to_owned(),
            Self::ProposeMany { .. } => "propose-many".to_owned(),
            Self::Revise { .. } => "revise".to_owned(),
            Self::Supersede { .. } => "supersede".to_owned(),
            Self::Complete { .. } => "complete".to_owned(),
            Self::Abandon { .. } => "abandon".to_owned(),
            Self::Trace { .. } => "trace".to_owned(),
            Self::Papercut { .. } => "papercut".to_owned(),
            Self::PapercutClose { .. } => "papercut close".to_owned(),
            Self::PapercutReopen { .. } => "papercut reopen".to_owned(),
            Self::PapercutReset { .. } => "papercut reset".to_owned(),
            Self::PapercutCollate { .. } => "papercut collate".to_owned(),
            Self::EvidenceAdd { .. } => "evidence add".to_owned(),
            Self::EvidenceAddMany { .. } => "evidence add-many".to_owned(),
            Self::ScratchList => "scratch list".to_owned(),
            Self::ScratchPrune { .. } => "scratch prune".to_owned(),
            Self::ScratchKeep { .. } => "scratch keep".to_owned(),
            Self::HandoffCapsule { .. } => "handoff capsule".to_owned(),
            Self::HandoffSessionBegin(_) => "handoff session begin".to_owned(),
            Self::HandoffSessionShow => "handoff session show".to_owned(),
            Self::HandoffSessionEnd => "handoff session end".to_owned(),
            Self::HandoffCreate(request) => {
                format!("handoff {}", request.mode.as_deref().unwrap_or("create"))
            }
            Self::HandoffList => "handoff list".to_owned(),
            Self::HandoffOpen { .. } => "handoff open".to_owned(),
            Self::HandoffExpand { .. } => "handoff expand".to_owned(),
            Self::HandoffReveal { .. } => "handoff reveal".to_owned(),
            Self::HandoffVerify { .. } => "handoff verify".to_owned(),
            Self::HandoffDiscard { .. } => "handoff discard".to_owned(),
            Self::HandoffResult(_) => "handoff result".to_owned(),
            Self::HandoffResults { .. } => "handoff results".to_owned(),
            Self::HandoffCoverage => "handoff coverage".to_owned(),
        }
    }

    /// Whether the command produces data a JSON envelope can carry.
    ///
    /// `fmt` and `init` do not: their output is a file-system effect rather than data, and
    /// asking for JSON is `AKR-C041` (`docs/07-cli.md` §5).
    #[must_use]
    pub const fn supports_json(&self) -> bool {
        !matches!(self, Self::Fmt { .. } | Self::Init { .. })
    }
}

/// A usage error. Every one exits 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageError {
    /// The `AKR-C0nn` code.
    pub code: &'static str,
    /// The message.
    pub message: String,
    /// The `help:` line.
    pub help: Option<String>,
}

impl UsageError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            help: None,
        }
    }

    fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }
}

/// Every command name, in `--help` order, including the ones the banner does not list.
///
/// This is what `nearest` suggests from and what the help-coverage test walks, so a
/// command missing here is a command no typo ever finds and whose `--help` nobody
/// notices is absent — which is how `git-hook` came to answer "unknown command".
pub const COMMANDS: &[&str] = &[
    "secret",
    "config",
    "init",
    "fmt",
    "check",
    "validate",
    "build",
    "view",
    "get",
    "search",
    "export",
    "start",
    "context",
    "impact",
    "why-current",
    "why",
    "explain",
    "review-queue",
    "import",
    "ingest",
    "lock",
    "source",
    "diff",
    "change",
    "git",
    "git-hook",
    "propose",
    "propose-many",
    "revise",
    "supersede",
    "complete",
    "abandon",
    "trace",
    "papercut",
    "evidence",
    "scratch",
    "handoff",
];

/// Parses an argument list, excluding the program name.
///
/// # Errors
/// [`UsageError`] for an unknown command (`AKR-C001`), an unknown flag (`AKR-C002`), a
/// missing argument (`AKR-C003`), a bad flag value (`AKR-C004`), or mutually exclusive
/// flags (`AKR-C005`).
pub fn parse(argv: &[String]) -> Result<Invocation, UsageError> {
    let mut global = Global::default();
    let mut dir_explicit = false;
    let mut rest: Vec<String> = Vec::new();
    let mut strict_seen = false;
    let mut lenient_seen = false;
    let mut at_seen = false;

    let mut args = argv.iter().peekable();
    let mut command_seen = false;
    while let Some(arg) = args.next() {
        // Global flags are accepted after the command as well as before it. §1's grammar
        // writes them first, but `akr check --format json` is what everybody types, no
        // command flag shares a name with a global one, and a parser that refused it would
        // be enforcing punctuation rather than meaning.
        if command_seen && !arg.starts_with('-') {
            rest.push(arg.clone());
            continue;
        }
        match arg.as_str() {
            "--help" | "-h" => {
                // `akr propose --help` answers for `propose`, not with the top-level
                // list — every flag requirement should be one round trip away.
                if let Some(name) = rest.first() {
                    if help_for(name).is_none() {
                        let mut error =
                            UsageError::new("AKR-C001", format!("unknown command {name:?}"));
                        if let Some(nearest) = nearest(name) {
                            error = error.with_help(format!("did you mean `akr {nearest}`?"));
                        }
                        return Err(error);
                    }
                    return ok(global, Command::HelpFor { name: name.clone() });
                }
                return ok(global, Command::Help);
            }
            "--version" | "-V" => return ok(global, Command::Version),
            "--dir" => {
                global.dir = PathBuf::from(value(&mut args, "--dir")?);
                dir_explicit = true;
            }
            "--strict" => {
                strict_seen = true;
                global.profile = Profile::Strict;
            }
            "--lenient" => {
                lenient_seen = true;
                global.profile = Profile::Lenient;
            }
            "--format" => {
                let text = value(&mut args, "--format")?;
                global.format = match text.as_str() {
                    "text" => Format::Text,
                    "json" => Format::Json,
                    other => {
                        return Err(UsageError::new(
                            "AKR-C004",
                            format!("--format: {other:?} is not `text` or `json`"),
                        ));
                    }
                };
            }
            "--json" => {
                global.format = Format::Json;
            }
            "--at" => {
                at_seen = true;
                let text = value(&mut args, "--at")?;
                global.at = Some(Commit::new(&text).map_err(|_| {
                    UsageError::new(
                        "AKR-C004",
                        format!("--at: {text:?} is not 40 lowercase hex digits"),
                    )
                    .with_help("AKR takes full commit hashes, never abbreviations (D-008)")
                })?);
            }
            "--today" => {
                let text = value(&mut args, "--today")?;
                global.today = Some(Date::parse(&text).map_err(|_| {
                    UsageError::new("AKR-C004", format!("--today: {text:?} is not YYYY-MM-DD"))
                })?);
            }
            "--no-rebuild" => global.no_rebuild = true,
            "--quiet" | "-q" => global.quiet = true,
            "--no-color" => {}
            other if other.starts_with('-') && command_seen => rest.push(other.to_owned()),
            other if other.starts_with('-') => {
                return Err(UsageError::new(
                    "AKR-C002",
                    format!("unknown flag {other:?}"),
                ));
            }
            other => {
                command_seen = true;
                rest.push(other.to_owned());
            }
        }
    }

    if strict_seen && lenient_seen {
        return Err(UsageError::new(
            "AKR-C005",
            "--strict cannot be combined with --lenient",
        ));
    }

    let Some((name, tail)) = rest.split_first() else {
        return ok(global, Command::Help);
    };
    let explicit_dir = dir_explicit.then_some(global.dir.as_path());
    let command = parse_command(name, tail, at_seen, explicit_dir)?;

    if global.format == Format::Json && !command.supports_json() {
        return Err(UsageError::new(
            "AKR-C041",
            format!("{} does not support --format json", command.name()),
        )
        .with_help("its output is a file-system effect rather than data"));
    }

    ok(global, command)
}

fn ok(global: Global, command: Command) -> Result<Invocation, UsageError> {
    Ok(Invocation { global, command })
}

fn value<'a>(
    args: &mut std::iter::Peekable<impl Iterator<Item = &'a String>>,
    flag: &str,
) -> Result<String, UsageError> {
    args.next()
        .map(ToOwned::to_owned)
        .ok_or_else(|| UsageError::new("AKR-C003", format!("{flag} requires a value")))
}

fn parse_command(
    name: &str,
    tail: &[String],
    at_seen: bool,
    dir: Option<&std::path::Path>,
) -> Result<Command, UsageError> {
    let flag_set = |flag: &str| tail.iter().any(|a| a == flag);
    let positional: Vec<&String> = tail.iter().filter(|a| !a.starts_with('-')).collect();

    let known_flags = |allowed: &[&str]| -> Result<(), UsageError> {
        for arg in tail.iter().filter(|a| a.starts_with("--")) {
            let base = arg.split('=').next().unwrap_or(arg);
            if !allowed.contains(&base) {
                let error = UsageError::new(
                    "AKR-C002",
                    format!("unknown flag {base:?} for command {name:?}"),
                );
                return Err(if base == "--path" && allowed.contains(&"--paths") {
                    error.with_help("use --paths <glob>; repeat --paths for multiple paths")
                } else {
                    error
                });
            }
        }
        Ok(())
    };

    let need = |n: usize, what: &str| -> Result<String, UsageError> {
        positional
            .get(n)
            .map(|s| (*s).clone())
            .ok_or_else(|| UsageError::new("AKR-C003", format!("{name} requires {what}")))
    };

    Ok(match name {
        "secret" => {
            known_flags(&["--from", "--reveal"])?;
            if at_seen {
                return Err(UsageError::new(
                    "AKR-C005",
                    "local secret entries have no Git history; --at is not supported",
                ));
            }
            let bare = values_skipped(tail, &["--from"]);
            let sub = bare.first().ok_or_else(|| {
                UsageError::new("AKR-C003", "secret requires put, get or resolve")
            })?;
            let from = || {
                option_value(tail, "--from")
                    .map(PathBuf::from)
                    .ok_or_else(|| {
                        UsageError::new("AKR-C003", "secret put/resolve requires --from <file>")
                    })
            };
            match sub.as_str() {
                "put" if !flag_set("--reveal") && bare.len() == 1 => {
                    Command::SecretPut { from: from()? }
                }
                "get" if option_value(tail, "--from").is_none() && bare.len() == 2 => {
                    Command::SecretGet {
                        reference: bare[1].to_owned(),
                        reveal: flag_set("--reveal"),
                    }
                }
                "resolve" if bare.len() == 1 => Command::SecretResolve {
                    from: from()?,
                    reveal: flag_set("--reveal"),
                },
                _ => {
                    return Err(UsageError::new(
                        "AKR-C004",
                        "use secret put --from <file>, get <citation> [--reveal], or resolve --from <file> [--reveal]",
                    ));
                }
            }
        }
        "config" => match tail.first().map(String::as_str).unwrap_or("show") {
            "show" if tail.len() <= 1 => Command::ConfigShow,
            "set" => {
                known_flags(&["--from"])?;
                let from = option_value(tail, "--from").ok_or_else(|| {
                    UsageError::new("AKR-C003", "config set requires --from <file>")
                })?;
                Command::ConfigSet {
                    from: PathBuf::from(from),
                }
            }
            "untracked" if tail.len() == 3 && matches!(tail[1].as_str(), "add" | "remove") => {
                Command::ConfigUntracked {
                    add: tail[1] == "add",
                    path: tail[2].clone(),
                }
            }
            "moved" if tail.len() == 4 && tail[1] == "add" => Command::ConfigMoved {
                add: true,
                from: tail[2].clone(),
                to: Some(tail[3].clone()),
            },
            "moved" if tail.len() == 3 && tail[1] == "remove" => Command::ConfigMoved {
                add: false,
                from: tail[2].clone(),
                to: None,
            },
            _ => {
                return Err(UsageError::new(
                    "AKR-C004",
                    "use `akr config show`, `akr config set --from <file>`, `akr config untracked add|remove <glob>`, or `akr config moved add <from> <to>` / `remove <from>`",
                ));
            }
        },
        "init" => {
            known_flags(&["--project", "--namespace", "--no-hooks"])?;
            Command::Init {
                project: option_value(tail, "--project"),
                namespaces: repeated(tail, "--namespace"),
                no_hooks: flag_set("--no-hooks"),
            }
        }
        "fmt" => {
            known_flags(&["--check"])?;
            Command::Fmt {
                check: flag_set("--check"),
                paths: positional.iter().map(|p| PathBuf::from(*p)).collect(),
            }
        }
        // `validate` is `check` under the name the MCP surface uses. An agent that had
        // read the protocol — "run knowledge.validate before handing work back" — and
        // then had only a shell reached for `akr validate`, was told there was no such
        // command, and had to work out that `check` was the same thing; it happened often
        // enough to be logged twice from one sister project
        // (`akr.papercut.collated-19-papercuts-from-evidence-intake`). One name per
        // behaviour is the rule the workspace keeps; this is one behaviour that already
        // had two names, in two places, and only one of them worked.
        "check" | "validate" => {
            known_flags(&[
                "--review-clean",
                "--views-current",
                "--scratch-clean",
                "--limit",
                "--offset",
            ])?;
            let limit = match option_value(tail, "--limit") {
                Some(text) => Some(text.parse().map_err(|_| {
                    UsageError::new(
                        "AKR-C004",
                        format!("--limit: {text:?} is not a non-negative integer"),
                    )
                })?),
                None => None,
            };
            let offset = match option_value(tail, "--offset") {
                Some(text) => text.parse().map_err(|_| {
                    UsageError::new(
                        "AKR-C004",
                        format!("--offset: {text:?} is not a non-negative integer"),
                    )
                })?,
                None => 0,
            };
            Command::Check {
                scratch_clean: flag_set("--scratch-clean"),
                review_clean: flag_set("--review-clean"),
                views_current: flag_set("--views-current"),
                limit,
                offset,
            }
        }
        "scratch" => {
            known_flags(&["--older-than", "--dry-run", "--reason", "--forget"])?;
            let sub = need(0, "the `list`, `prune` or `keep` subcommand")?;
            match sub.as_str() {
                "list" => Command::ScratchList,
                "prune" => Command::ScratchPrune {
                    older_than: match option_value(tail, "--older-than") {
                        Some(text) => text.parse().map_err(|_| {
                            UsageError::new(
                                "AKR-C004",
                                format!("--older-than: {text:?} is not a number of days"),
                            )
                        })?,
                        // Two weeks: long enough that a scratch directory in active use
                        // across a few sessions survives, short enough that last month's
                        // never does.
                        None => 14,
                    },
                    dry_run: flag_set("--dry-run"),
                },
                "keep" => Command::ScratchKeep {
                    name: need(1, "the scratch entry to keep")?,
                    reason: option_value(tail, "--reason"),
                    forget: flag_set("--forget"),
                },
                other => {
                    return Err(UsageError::new(
                        "AKR-C001",
                        format!("unknown subcommand {other:?} for command \"scratch\""),
                    )
                    .with_help("the subcommands are `list`, `prune` and `keep`"));
                }
            }
        }
        "build" => {
            known_flags(&["--check"])?;
            Command::Build {
                check: flag_set("--check"),
            }
        }
        "view" => {
            known_flags(&["--local-only"])?;
            Command::View {
                name: need(0, "a view name")?,
                local_only: flag_set("--local-only"),
            }
        }
        "get" => {
            known_flags(&["--history", "--relations", "--rev", "--detail"])?;
            Command::Get {
                reference: need(0, "a reference")?,
                history: flag_set("--history"),
                relations: flag_set("--relations"),
                detail: match option_value(tail, "--detail") {
                    Some(name) => Detail::from_name(&name).ok_or_else(|| {
                        UsageError::new("AKR-C004", format!("`{name}` is not a detail level"))
                            .with_help("summary, body or canonical")
                    })?,
                    None => Detail::default(),
                },
            }
        }
        "explain" => {
            known_flags(&[])?;
            Command::Explain {
                subject: need(0, "a diagnostic code, rule identifier or record kind")?,
            }
        }
        "why-current" => {
            known_flags(&[])?;
            Command::WhyCurrent {
                reference: need(0, "a reference")?,
            }
        }
        "why" => {
            known_flags(&["--all", "--limit"])?;
            let limit = match option_value(tail, "--limit") {
                Some(text) => Some(text.parse().map_err(|_| {
                    UsageError::new(
                        "AKR-C004",
                        format!("--limit: {text:?} is not a non-negative integer"),
                    )
                })?),
                None => None,
            };
            Command::Why {
                path: need(0, "a repository path")?,
                all: flag_set("--all"),
                limit,
            }
        }
        "impact" => {
            known_flags(&["--git-diff", "--depth"])?;
            let git_diff = option_value(tail, "--git-diff");
            if git_diff.is_some() && at_seen {
                return Err(UsageError::new(
                    "AKR-C005",
                    "--at cannot be combined with --git-diff",
                ));
            }
            let reference = positional.first().map(|s| (*s).clone());
            if reference.is_none() && git_diff.is_none() {
                return Err(UsageError::new(
                    "AKR-C003",
                    "impact requires a reference or --git-diff <A>..<B>",
                ));
            }
            Command::Impact {
                reference,
                git_diff,
            }
        }
        "review-queue" => {
            known_flags(&["--stale-only", "--at-risk-only", "--closure-only", "--kind"])?;
            let stale_only = flag_set("--stale-only");
            let at_risk_only = flag_set("--at-risk-only");
            let closure_only = flag_set("--closure-only");
            let active_filters =
                usize::from(stale_only) + usize::from(at_risk_only) + usize::from(closure_only);
            if active_filters > 1 {
                return Err(UsageError::new(
                    "AKR-C005",
                    "--stale-only, --at-risk-only, and --closure-only are mutually exclusive",
                ));
            }
            Command::ReviewQueue {
                stale_only,
                at_risk_only,
                closure_only,
                kinds: repeated(tail, "--kind"),
            }
        }
        "lock" => {
            known_flags(&["--check", "--update"])?;
            Command::Lock {
                check: flag_set("--check"),
            }
        }
        "context" => {
            known_flags(&["--goal", "--paths", "--budget", "--section"])?;
            // `akr context <key>` is what every other record command looks like, and
            // agents reach for it first; the bare key is the goal, as `--goal` is.
            let bare = values_skipped(tail, &["--goal", "--paths", "--budget", "--section"]);
            refuse_stray_paths(&bare)?;
            let goal = match (
                option_value(tail, "--goal"),
                bare.first().map(|s| (*s).clone()),
            ) {
                (Some(_), Some(_)) => {
                    return Err(UsageError::new(
                        "AKR-C005",
                        "context takes either a positional <key> or --goal <key>, not both",
                    ));
                }
                (Some(goal), None) | (None, Some(goal)) => goal,
                (None, None) => {
                    return Err(UsageError::new("AKR-C003", "context requires a goal key")
                        .with_help("akr context <key> [--paths <glob>]... [--budget <tokens>] [--section <name>]"));
                }
            };
            let budget = match option_value(tail, "--budget") {
                Some(text) => Some(text.parse().map_err(|_| {
                    UsageError::new(
                        "AKR-C004",
                        format!("--budget: {text:?} is not a positive integer"),
                    )
                })?),
                None => None,
            };
            Command::Context {
                goal,
                paths: path_globs(tail).iter().map(|p| Glob::new(p)).collect(),
                budget,
                section: option_value(tail, "--section"),
            }
        }
        "start" => {
            known_flags(&["--paths", "--budget", "--task"])?;
            let budget = match option_value(tail, "--budget") {
                Some(text) => Some(text.parse().map_err(|_| {
                    UsageError::new(
                        "AKR-C004",
                        format!("--budget: {text:?} is not a positive integer"),
                    )
                })?),
                None => None,
            };
            // `--task` is what knowledge.start calls the field, so an agent translating
            // from the tool catalogue reaches for it first. The bare positional stays the
            // documented form; a flag's value is never mistaken for it.
            let bare = values_skipped(tail, &["--paths", "--budget", "--task"]);
            refuse_stray_paths(&bare)?;
            let task = match (
                option_value(tail, "--task"),
                bare.first().map(|s| (*s).clone()),
            ) {
                (Some(_), Some(_)) => {
                    return Err(UsageError::new(
                        "AKR-C005",
                        "start takes either a positional <task> or --task <task>, not both",
                    ));
                }
                (Some(task), None) | (None, Some(task)) => task,
                (None, None) => {
                    return Err(
                        UsageError::new("AKR-C003", "start requires a task description").with_help(
                            "akr start \"<the task, in a sentence>\" [--paths <glob>]...",
                        ),
                    );
                }
            };
            Command::Start {
                task,
                paths: path_globs(tail)
                    .iter()
                    .map(|path| Glob::new(path))
                    .collect(),
                budget,
            }
        }
        "search" => {
            known_flags(&[
                "--query", "--kind", "--state", "--slot", "--limit", "--all", "--fts",
            ])?;
            let all = flag_set("--all");
            let limit = match option_value(tail, "--limit") {
                Some(text) => Some(text.parse().map_err(|_| {
                    UsageError::new(
                        "AKR-C004",
                        format!("--limit: {text:?} is not a positive integer"),
                    )
                })?),
                None => None,
            };
            if all && limit.is_some() {
                return Err(UsageError::new(
                    "AKR-C005",
                    "--all and --limit are mutually exclusive",
                ));
            }
            let mut search_positionals = Vec::new();
            let mut index = 0;
            while index < tail.len() {
                let argument = &tail[index];
                if matches!(
                    argument.as_str(),
                    "--query" | "--kind" | "--state" | "--slot" | "--limit"
                ) {
                    index += 2;
                    continue;
                }
                if argument == "--fts" || argument.starts_with("--") {
                    index += 1;
                    continue;
                }
                search_positionals.push(argument.clone());
                index += 1;
            }
            let positional_query = search_positionals.first().cloned();
            let flagged_query = option_value(tail, "--query");
            if positional_query.is_some() && flagged_query.is_some() {
                return Err(UsageError::new(
                    "AKR-C005",
                    "search takes either positional <query> or --query <query>, not both",
                ));
            }
            let kinds = repeated(tail, "--kind");
            let states = repeated(tail, "--state");
            let slot = option_value(tail, "--slot");
            let query = match flagged_query.or(positional_query) {
                Some(q) => q,
                None if !kinds.is_empty() || !states.is_empty() || slot.is_some() => String::new(),
                None => return Err(UsageError::new("AKR-C003", "search requires a query")),
            };
            Command::Search {
                query,
                kinds,
                states,
                slot,
                limit,
                all,
                raw_fts: tail.iter().any(|a| a == "--fts"),
            }
        }
        "import" => {
            known_flags(&["--namespace", "--tracking", "--dry-run"])?;
            Command::Import {
                path: PathBuf::from(need(0, "a source document")?),
                namespace: option_value(tail, "--namespace"),
                tracking: option_value(tail, "--tracking"),
                dry_run: flag_set("--dry-run"),
            }
        }
        "ingest" => parse_ingest(name, &positional, tail)?,
        "source" => parse_source(name, &positional, tail)?,
        "export" => parse_export(name, &positional, tail)?,
        "diff" => {
            // One mode for now, and it is named rather than defaulted: `akr diff` with no
            // flag would eventually mean something else, and a command whose meaning
            // changes under people is worse than one that asks.
            if !tail.iter().any(|a| a == "--staged") {
                return Err(UsageError::new(
                    "AKR-C003",
                    "akr diff requires --staged; the staged tree is the synchronisation \
                     boundary (docs/16-change-protocol.md §3)",
                ));
            }
            Command::DiffStaged
        }
        "handoff" => parse_handoff(name, &positional, tail, dir)?,
        "change" => parse_change(name, &positional, tail)?,
        "git" => parse_git(name, &positional, tail)?,
        "git-hook" => Command::GitHook {
            name: positional
                .first()
                .map(|s| (*s).clone())
                .ok_or_else(|| UsageError::new("AKR-C003", "git-hook requires a hook name"))?,
        },
        "propose" => {
            refuse_edit(tail)?;
            known_flags(&["--kind", "--title", "--from", "--no-acceptance"])?;
            Command::Propose {
                key: need(0, "a key")?,
                kind: option_value(tail, "--kind"),
                title: option_value(tail, "--title"),
                from: option_value(tail, "--from").map(PathBuf::from),
                no_acceptance: option_value(tail, "--no-acceptance"),
            }
        }
        "propose-many" => {
            refuse_edit(tail)?;
            known_flags(&["--from"])?;
            let bare = values_skipped(tail, &["--from"]);
            if let Some(extra) = bare.first() {
                return Err(UsageError::new(
                    "AKR-C002",
                    format!("unexpected argument {extra:?}; propose-many reads keys from --from"),
                ));
            }
            Command::ProposeMany {
                from: option_value(tail, "--from")
                    .map(PathBuf::from)
                    .ok_or_else(|| {
                        UsageError::new("AKR-C003", "propose-many requires --from <file>").with_help(
                            "the file holds one or more `record <key>/1 : <kind> { ... }` blocks",
                        )
                    })?,
            }
        }
        "revise" => {
            refuse_edit(tail)?;
            known_flags(&[
                "--from",
                "--state",
                "--title",
                "--in-place",
                "--disposition",
                "--no-acceptance",
            ])?;
            Command::Revise {
                key: need(0, "a key")?,
                from: option_value(tail, "--from").map(PathBuf::from),
                state: option_value(tail, "--state"),
                title: option_value(tail, "--title"),
                in_place: flag_set("--in-place"),
                dispositions: repeated(tail, "--disposition"),
                no_acceptance: option_value(tail, "--no-acceptance"),
            }
        }
        "supersede" => {
            known_flags(&["--with", "--from", "--title", "--disposition"])?;
            Command::Supersede {
                key: need(0, "a key")?,
                with: option_value(tail, "--with"),
                from: option_value(tail, "--from").map(PathBuf::from),
                title: option_value(tail, "--title"),
                dispositions: repeated(tail, "--disposition"),
            }
        }
        "complete" => {
            known_flags(&["--check", "--pass", "--signoff", "--note", "--partial"])?;
            Command::Complete {
                key: need(0, "a key")?,
                checks: repeated(tail, "--check"),
                passes: repeated(tail, "--pass"),
                signoffs: repeated(tail, "--signoff"),
                note: option_value(tail, "--note"),
                partial: flag_set("--partial"),
            }
        }
        "trace" => {
            // No flags at all, so a reason that happens to start with `--` is an unknown
            // flag rather than a silently dropped entry.
            known_flags(&[])?;
            let entries: Vec<String> = positional.iter().skip(1).map(|s| (*s).clone()).collect();
            if entries.is_empty() {
                return Err(UsageError::new(
                    "AKR-C003",
                    "trace requires the reason, as text: akr trace <work-key> \"<why>\"",
                ));
            }
            Command::Trace {
                key: need(0, "a work key")?,
                entries,
            }
        }
        "abandon" => {
            known_flags(&["--reason", "--disposition"])?;
            Command::Abandon {
                key: need(0, "a key")?,
                reason: option_value(tail, "--reason"),
                dispositions: repeated(tail, "--disposition"),
            }
        }
        "papercut" => {
            // `collate` as the sole positional is the collation subcommand (D-030).
            //
            // It used to be that, *and* the absence of `-m`. The reasoning was that a
            // logged message may legitimately be the word "collate" — but plain
            // `akr papercut` requires `-m`, so supplying it is the natural thing to do,
            // and doing so silently steered the call onto the logging path and recorded a
            // one-word papercut instead of collating. It cost a revert. The positional
            // decides now; `--` is the escape for the message that really is that word,
            // which is the convention every other tool already uses for this.
            let escaped = tail.iter().position(|a| a == "--");
            let first_positional = tail
                .iter()
                .take(escaped.unwrap_or(tail.len()))
                .find(|a| !a.starts_with('-'))
                .map(String::as_str);
            if first_positional == Some("collate") {
                known_flags(&[
                    "--projects",
                    "--namespace",
                    "--about",
                    "--all",
                    "--dry-run",
                    "--close-source",
                    "-m",
                    "--agent",
                ])?;
                let about = repeated(tail, "--about");
                let all = tail.iter().any(|a| a == "--all");
                if !about.is_empty() && all {
                    return Err(UsageError::new(
                        "AKR-C005",
                        "--about and --all are mutually exclusive",
                    ));
                }
                return Ok(Command::PapercutCollate {
                    projects: option_value(tail, "--projects").map(PathBuf::from),
                    namespace: option_value(tail, "--namespace"),
                    about,
                    all,
                    dry_run: tail.iter().any(|a| a == "--dry-run"),
                    close_source: tail.iter().any(|a| a == "--close-source"),
                });
            }
            if first_positional == Some("close") {
                known_flags(&["--closed-at"])?;
                // The subcommand word is skipped in the predicate, not filtered after
                // the find: `find` stops at the first positional, which is `close`
                // itself, so filtering afterwards closed nothing at all.
                let key = tail
                    .iter()
                    .find(|arg| !arg.starts_with('-') && arg.as_str() != "close")
                    .cloned()
                    .ok_or_else(|| UsageError::new("AKR-C003", "papercut close requires a key"))?;
                return Ok(Command::PapercutClose {
                    key,
                    closed_at: option_value(tail, "--closed-at"),
                });
            }
            if first_positional == Some("reopen") {
                known_flags(&[])?;
                let key = tail
                    .iter()
                    .find(|arg| !arg.starts_with('-') && arg.as_str() != "reopen")
                    .cloned()
                    .ok_or_else(|| UsageError::new("AKR-C003", "papercut reopen requires a key"))?;
                return Ok(Command::PapercutReopen { key });
            }
            if first_positional == Some("reset") {
                known_flags(&["--projects", "--namespace", "--dry-run"])?;
                return Ok(Command::PapercutReset {
                    projects: option_value(tail, "--projects").map(PathBuf::from),
                    namespace: option_value(tail, "--namespace"),
                    dry_run: tail.iter().any(|arg| arg == "--dry-run"),
                });
            }
            // Parsed by hand: `-m` takes a value, and the generic positional filter
            // would otherwise mistake that value for the message.
            let mut message: Option<String> = None;
            let mut agent: Option<String> = None;
            let mut namespace: Option<String> = None;
            let mut about: Option<String> = None;
            let mut observed_at: Option<String> = None;
            let mut args = tail.iter();
            let mut only_positionals = false;
            while let Some(arg) = args.next() {
                if only_positionals {
                    if message.is_some() {
                        return Err(UsageError::new(
                            "AKR-C004",
                            format!("papercut takes one message; {arg:?} is a second"),
                        )
                        .with_help("quote the whole message"));
                    }
                    message = Some(arg.clone());
                    continue;
                }
                match arg.as_str() {
                    // Everything after `--` is the message, whatever it spells. This is
                    // the only way to log the literal word "collate", which is otherwise
                    // read as the subcommand.
                    "--" => only_positionals = true,
                    "-m" | "--agent" => {
                        agent = Some(args.next().cloned().ok_or_else(|| {
                            UsageError::new("AKR-C003", "-m requires a value: who hit it")
                        })?);
                    }
                    "--namespace" => {
                        namespace = Some(args.next().cloned().ok_or_else(|| {
                            UsageError::new("AKR-C003", "--namespace requires a value")
                        })?);
                    }
                    "--about" => {
                        about = Some(args.next().cloned().ok_or_else(|| {
                            UsageError::new(
                                "AKR-C003",
                                "--about requires a value: what the friction was with",
                            )
                        })?);
                    }
                    "--observed-at" => {
                        observed_at = Some(args.next().cloned().ok_or_else(|| {
                            UsageError::new(
                                "AKR-C003",
                                "--observed-at requires a value: the full commit hash",
                            )
                        })?);
                    }
                    other if other.starts_with('-') => {
                        return Err(UsageError::new(
                            "AKR-C002",
                            format!("unknown flag {other:?} for command \"papercut\""),
                        ));
                    }
                    other => {
                        if message.is_some() {
                            return Err(UsageError::new(
                                "AKR-C004",
                                format!("papercut takes one message; {other:?} is a second"),
                            )
                            .with_help("quote the whole message"));
                        }
                        message = Some(other.to_owned());
                    }
                }
            }
            Command::Papercut {
                message: message
                    .ok_or_else(|| UsageError::new("AKR-C003", "papercut requires a message"))?,
                agent,
                namespace,
                about,
                observed_at,
            }
        }
        "evidence" => {
            known_flags(&[
                "--result",
                "--method",
                "--command",
                "--artifact",
                "--capture",
                "--summary",
                "--title",
                "--observed-at",
                "--from",
            ])?;
            // Evidence is created, never edited: a revision of an observation is a new
            // observation (D-015). `add-many` is the same creation in one pipeline pass,
            // not a different operation.
            let sub = need(0, "the `add` or `add-many` subcommand")?;
            match sub.as_str() {
                "add" => Command::EvidenceAdd {
                    key: need(1, "a key")?,
                    result: option_value(tail, "--result"),
                    method: option_value(tail, "--method"),
                    command: option_value(tail, "--command"),
                    artifact: option_value(tail, "--artifact"),
                    capture: option_value(tail, "--capture"),
                    summary: option_value(tail, "--summary"),
                    title: option_value(tail, "--title"),
                    observed_at: option_value(tail, "--observed-at"),
                },
                "add-many" => Command::EvidenceAddMany {
                    from: option_value(tail, "--from")
                        .map(PathBuf::from)
                        .ok_or_else(|| {
                            UsageError::new(
                            "AKR-C003",
                            "evidence add-many requires --from <file>",
                        )
                        .with_help(
                            "the file holds one or more `record <key>/1 : evidence { ... }` blocks",
                        )
                        })?,
                },
                other => {
                    return Err(UsageError::new(
                        "AKR-C001",
                        format!("unknown subcommand {other:?} for command \"evidence\""),
                    )
                    .with_help(
                        "the subcommands are `akr evidence add` and `akr evidence add-many`",
                    ));
                }
            }
        }
        other => {
            let mut error = UsageError::new("AKR-C001", format!("unknown command {other:?}"));
            if let Some(equivalent) = mcp_equivalent(other) {
                error = error.with_help(format!(
                    "`{other}` is an MCP tool name, not a CLI command; the CLI equivalent is `akr {equivalent}` (AGENTS.md has the whole mapping)"
                ));
            } else if let Some(nearest) = nearest(other) {
                error = error.with_help(format!("did you mean `akr {nearest}`?"));
            }
            return Err(error);
        }
    })
}

fn parse_ingest(
    name: &str,
    positional: &[&String],
    tail: &[String],
) -> Result<Command, UsageError> {
    let known_flags = |allowed: &[&str], name: &str| -> Result<(), UsageError> {
        for arg in tail.iter().filter(|a| a.starts_with("--")) {
            let base = arg.split('=').next().unwrap_or(arg);
            if !allowed.contains(&base) {
                return Err(UsageError::new(
                    "AKR-C002",
                    format!("unknown flag {base:?} for command {name:?}"),
                ));
            }
        }
        Ok(())
    };

    let flag_set = |flag: &str| tail.iter().any(|a| a == flag);

    let need = |index: usize, what: &str| -> Result<String, UsageError> {
        positional
            .get(index)
            .map(|s| (*s).clone())
            .ok_or_else(|| UsageError::new("AKR-C003", format!("ingest {name} requires {what}")))
    };

    let source_kind = option_value(tail, "--source-kind")
        .unwrap_or_else(|| "internal".to_owned())
        .to_lowercase();
    if !matches!(source_kind.as_str(), "internal" | "external") {
        return Err(UsageError::new(
            "AKR-C004",
            format!("--source-kind {source_kind:?} is not internal|external"),
        ));
    }

    let tables = parse_table_mode(option_value(tail, "--tables"), name)?;

    let sub = need(0, "a subcommand")?;
    let sub = sub.as_str();
    Ok(match sub {
        "preview" => {
            known_flags(&["--source-kind", "--tables"], "ingest preview")?;
            Command::IngestPreview {
                path: PathBuf::from(need(1, "a source document")?),
                source_kind,
                tables,
            }
        }
        "start" => {
            known_flags(&["--source-kind", "--tables"], "ingest start")?;
            Command::IngestStart {
                path: PathBuf::from(need(1, "a source document")?),
                source_kind,
                tables,
            }
        }
        "show" => {
            known_flags(&["--pending", "--limit"], "ingest show")?;
            let limit = match option_value(tail, "--limit") {
                Some(text) => Some(text.parse().map_err(|_| {
                    UsageError::new(
                        "AKR-C004",
                        format!("--limit: {text:?} is not a positive integer"),
                    )
                })?),
                None => None,
            };
            Command::IngestShow {
                ingest_id: need(1, "an ingest id")?,
                pending_only: flag_set("--pending"),
                limit,
            }
        }
        "mark" => {
            known_flags(
                &[
                    "--basis",
                    "--target",
                    "--promote-kind",
                    "--promote-target",
                    "--promote-attach-source",
                    "--relation",
                    "--note",
                    "--base-version",
                ],
                "ingest mark",
            )?;
            Command::IngestMark {
                ingest_id: need(1, "an ingest id")?,
                candidate_id: need(2, "a candidate id")?,
                disposition: need(3, "a disposition")?,
                basis: repeated(tail, "--basis"),
                target: option_value(tail, "--target"),
                promote_kind: option_value(tail, "--promote-kind"),
                promote_target: option_value(tail, "--promote-target"),
                promote_attach: flag_set("--promote-attach-source"),
                relations: repeated(tail, "--relation"),
                note: option_value(tail, "--note"),
                base_version: option_value(tail, "--base-version")
                    .and_then(|text| text.parse::<usize>().ok()),
            }
        }
        "apply" => {
            known_flags(&["--base-version", "--dry-run"], "ingest apply")?;
            let base_version = option_value(tail, "--base-version")
                .map(|text| {
                    text.parse::<usize>().map_err(|_| {
                        UsageError::new(
                            "AKR-C004",
                            format!("--base-version: {text:?} is not a positive integer"),
                        )
                    })
                })
                .transpose()?;
            Command::IngestApply {
                ingest_id: need(1, "an ingest id")?,
                base_version,
                dry_run: flag_set("--dry-run"),
            }
        }
        "close" => {
            known_flags(&["--base-version"], "ingest close")?;
            Command::IngestClose {
                ingest_id: need(1, "an ingest id")?,
                base_version: option_value(tail, "--base-version")
                    .map(|text| {
                        text.parse().map_err(|_| {
                            UsageError::new(
                                "AKR-C004",
                                format!("--base-version: {text:?} is not a positive integer"),
                            )
                        })
                    })
                    .transpose()?,
            }
        }
        _ => {
            return Err(UsageError::new(
                "AKR-C001",
                format!("unknown subcommand {sub:?} for command \"ingest\""),
            )
            .with_help("supported subcommands: preview, start, show, mark, apply, close"));
        }
    })
}

fn parse_source(
    name: &str,
    positional: &[&String],
    tail: &[String],
) -> Result<Command, UsageError> {
    let need = |index: usize, what: &str| -> Result<String, UsageError> {
        positional
            .get(index)
            .map(|s| (*s).clone())
            .ok_or_else(|| UsageError::new("AKR-C003", format!("source {name} requires {what}")))
    };
    let sub = need(0, "a subcommand (add|list|get|search|verify|supersede)")?;
    let sub = sub.as_str();
    Ok(match sub {
        "search" => {
            for arg in tail.iter().filter(|a| a.starts_with("--")) {
                let base = arg.split('=').next().unwrap_or(arg);
                if ![
                    "--literal",
                    "--fts",
                    "--document",
                    "--all-versions",
                    "--limit",
                ]
                .contains(&base)
                {
                    return Err(UsageError::new(
                        "AKR-C002",
                        format!("unknown flag {base:?} for command \"source search\""),
                    ));
                }
            }
            let literal = tail.iter().any(|a| a == "--literal");
            let fts = tail.iter().any(|a| a == "--fts");
            if literal && fts {
                return Err(UsageError::new(
                    "AKR-C005",
                    "--literal and --fts are mutually exclusive",
                ));
            }
            Command::SourceSearch {
                query: need(1, "a query")?,
                mode: if literal {
                    "literal".to_owned()
                } else if fts {
                    "fts".to_owned()
                } else {
                    "text".to_owned()
                },
                documents: repeated(tail, "--document"),
                all_versions: tail.iter().any(|a| a == "--all-versions"),
                limit: option_value(tail, "--limit").and_then(|v| v.parse().ok()),
            }
        }
        "add" => {
            let allowed = ["--id", "--title", "--origin", "--observed-at", "--scope"];
            for arg in tail.iter().filter(|a| a.starts_with("--")) {
                let base = arg.split('=').next().unwrap_or(arg);
                if !allowed.contains(&base) {
                    return Err(UsageError::new(
                        "AKR-C002",
                        format!("unknown flag {base:?} for command \"source add\""),
                    ));
                }
            }
            Command::SourceAdd {
                path: PathBuf::from(need(1, "a source document")?),
                id: option_value(tail, "--id"),
                title: option_value(tail, "--title"),
                origin: option_value(tail, "--origin"),
                observed_at: option_value(tail, "--observed-at"),
                scope: option_value(tail, "--scope"),
            }
        }
        "list" => {
            for arg in tail.iter().filter(|a| a.starts_with("--")) {
                let base = arg.split('=').next().unwrap_or(arg);
                if base != "--all-versions" {
                    return Err(UsageError::new(
                        "AKR-C002",
                        format!("unknown flag {base:?} for command \"source list\""),
                    ));
                }
            }
            Command::SourceList {
                all: tail.iter().any(|a| a == "--all-versions"),
            }
        }
        "get" => {
            for arg in tail.iter().filter(|a| a.starts_with("--")) {
                let base = arg.split('=').next().unwrap_or(arg);
                if !["--whole", "--lines", "--section", "--chunk", "--neighbors"].contains(&base) {
                    return Err(UsageError::new(
                        "AKR-C002",
                        format!("unknown flag {base:?} for command \"source get\""),
                    ));
                }
            }
            // `--chunk` names a unit of the derived index rather than a document, so it
            // takes no source id and pairs only with `--neighbors`.
            if let Some(chunk) = option_value(tail, "--chunk") {
                if ["--whole", "--lines", "--section"]
                    .iter()
                    .any(|flag| tail.iter().any(|a| a.split('=').next() == Some(flag)))
                {
                    return Err(UsageError::new(
                        "AKR-C005",
                        "--chunk cannot be combined with --whole, --lines or --section",
                    ));
                }
                return Ok(Command::SourceGetChunk {
                    chunk,
                    neighbors: option_value(tail, "--neighbors")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0),
                });
            }
            let has_lines = option_value(tail, "--lines").is_some();
            let has_section = option_value(tail, "--section").is_some();
            let has_whole = tail.iter().any(|a| a == "--whole");
            if (has_lines as u8 + has_section as u8 + has_whole as u8) > 1 {
                return Err(UsageError::new(
                    "AKR-C005",
                    "--whole, --lines and --section are mutually exclusive",
                ));
            }
            Command::SourceGet {
                id: need(1, "a source id")?,
                whole: has_whole,
                lines: option_value(tail, "--lines"),
                section: option_value(tail, "--section"),
            }
        }
        "verify" => {
            if let Some(arg) = tail.iter().find(|a| a.starts_with("--")) {
                return Err(UsageError::new(
                    "AKR-C002",
                    format!("unknown flag {arg:?} for command \"source verify\""),
                ));
            }
            Command::SourceVerify
        }
        "supersede" => {
            for arg in tail.iter().filter(|a| a.starts_with("--")) {
                let base = arg.split('=').next().unwrap_or(arg);
                if !["--id"].contains(&base) {
                    return Err(UsageError::new(
                        "AKR-C002",
                        format!("unknown flag {base:?} for command \"source supersede\""),
                    ));
                }
            }
            Command::SourceSupersede {
                old_id: need(1, "an existing source id")?,
                new_path: PathBuf::from(need(2, "a new source document")?),
                new_id: option_value(tail, "--id"),
            }
        }
        "status" => {
            if tail.iter().any(|arg| arg.starts_with("--")) {
                return Err(UsageError::new(
                    "AKR-C002",
                    "source status does not accept flags",
                ));
            }
            Command::SourceStatus {
                id: need(1, "a source id")?,
            }
        }
        "dependents" => {
            if tail.iter().any(|arg| arg.starts_with("--")) {
                return Err(UsageError::new(
                    "AKR-C002",
                    "source dependents does not accept flags",
                ));
            }
            Command::SourceDependents {
                id: need(1, "a source id")?,
            }
        }
        "finalize" => {
            for arg in tail.iter().filter(|a| a.starts_with("--")) {
                let base = arg.split('=').next().unwrap_or(arg);
                if !["--retain", "--context", "--remove-file", "--dry-run"].contains(&base) {
                    return Err(UsageError::new(
                        "AKR-C002",
                        format!("unknown flag {base:?} for command \"source finalize\""),
                    ));
                }
            }
            let retain = option_value(tail, "--retain").unwrap_or_else(|| "cited".into());
            if !["cited", "metadata"].contains(&retain.as_str()) {
                return Err(UsageError::new(
                    "AKR-C004",
                    "source finalize --retain must be cited or metadata",
                ));
            }
            let context = option_value(tail, "--context").unwrap_or_else(|| "block".into());
            if !["exact", "block"].contains(&context.as_str()) {
                return Err(UsageError::new(
                    "AKR-C004",
                    "source finalize --context must be exact or block",
                ));
            }
            Command::SourceFinalize {
                id: need(1, "a source id")?,
                retain,
                context,
                remove_file: tail.iter().any(|arg| arg == "--remove-file"),
                dry_run: tail.iter().any(|arg| arg == "--dry-run"),
            }
        }
        _ => {
            return Err(UsageError::new(
                "AKR-C001",
                format!("unknown subcommand {sub:?} for command \"source\""),
            )
            .with_help("supported subcommands: add, list, get, verify, supersede, status, dependents, finalize"));
        }
    })
}

fn parse_table_mode(value: Option<String>, name: &str) -> Result<TableMode, UsageError> {
    match value.as_deref() {
        None | Some("rows") => Ok(TableMode::Rows),
        Some("support") => Ok(TableMode::Support),
        Some(other) => Err(UsageError::new(
            "AKR-C004",
            format!("{name} --tables: {other:?} is not rows|support"),
        )),
    }
}

/// The value of `--flag value` or `--flag=value`.
/// `akr change <subcommand>`.
/// `akr export search --out <dir>`. One projection today; the subcommand names it so a
/// second can follow without changing what this one means.
fn parse_export(
    name: &str,
    positional: &[&String],
    tail: &[String],
) -> Result<Command, UsageError> {
    let Some(sub) = positional.first().map(|s| s.as_str()) else {
        return Err(UsageError::new(
            "AKR-C003",
            format!("{name} requires a subcommand (search)"),
        ));
    };
    if sub != "search" {
        return Err(UsageError::new(
            "AKR-C003",
            format!("unknown export {sub:?}; the one projection is `search`"),
        ));
    }
    for arg in tail.iter().filter(|a| a.starts_with("--")) {
        let base = arg.split('=').next().unwrap_or(arg);
        if base != "--out" {
            return Err(UsageError::new(
                "AKR-C002",
                format!("unknown flag {base:?} for command \"export search\""),
            ));
        }
    }
    let Some(out) = option_value(tail, "--out") else {
        return Err(UsageError::new(
            "AKR-C003",
            "export search requires --out <dir>",
        ));
    };
    Ok(Command::ExportSearch {
        out: PathBuf::from(out),
    })
}

fn parse_change(
    name: &str,
    positional: &[&String],
    tail: &[String],
) -> Result<Command, UsageError> {
    let sub = positional.first().map(|s| s.as_str()).ok_or_else(|| {
        UsageError::new(
            "AKR-C003",
            format!("{name} requires a subcommand (begin|show|status|prepare|verify|abort)"),
        )
    })?;
    // `akr change` used to accept any flag at all: an unknown one was ignored, so a
    // misspelt `--primry` opened a transaction that named no work and said nothing.
    let allowed: &[&str] = match sub {
        "begin" => &[
            "--summary",
            "--kind",
            "--scope",
            "--primary",
            "--related",
            "--note",
            "--untracked-reason",
            "--why",
        ],
        "prepare" | "verify" => &["--staged"],
        _ => &[],
    };
    for arg in tail.iter().filter(|a| a.starts_with("--")) {
        let base = arg.split('=').next().unwrap_or(arg);
        if !allowed.contains(&base) {
            return Err(UsageError::new(
                "AKR-C002",
                format!("unknown flag {base:?} for command \"{name} {sub}\""),
            ));
        }
    }
    Ok(match sub {
        "begin" => {
            let summary = option_value(tail, "--summary")
                .ok_or_else(|| UsageError::new("AKR-C003", "change begin requires --summary"))?;
            Command::ChangeBegin {
                kind: option_value(tail, "--kind").unwrap_or_else(|| "chore".to_owned()),
                summary,
                scope: option_value(tail, "--scope"),
                primary: option_value(tail, "--primary"),
                related: repeated(tail, "--related"),
                note: option_value(tail, "--note"),
                untracked_reason: option_value(tail, "--untracked-reason"),
                why: repeated(tail, "--why"),
            }
        }
        "show" | "status" => Command::ChangeShow,
        "abort" => Command::ChangeAbort,
        "prepare" | "verify" => {
            if !tail.iter().any(|a| a == "--staged") {
                return Err(UsageError::new(
                    "AKR-C003",
                    format!("change {sub} requires --staged"),
                ));
            }
            Command::ChangePrepare {
                write: sub == "prepare",
            }
        }
        other => {
            return Err(UsageError::new(
                "AKR-C001",
                format!("unknown subcommand {other:?} for command \"change\""),
            )
            .with_help("supported subcommands: begin, show, status, prepare, verify, abort"));
        }
    })
}

/// `akr handoff <subcommand>` (D-040, D-041).
///
/// The mode is the subcommand -- `akr handoff scout ...` rather than
/// `akr handoff create --mode scout` -- because the mode is the whole decision a parent
/// makes when it delegates, and burying it in a flag makes the wrong one easy to leave at
/// its default. `create --mode <m>` is accepted too, so that one MCP tool maps onto all
/// four without the tool catalogue growing a member per mode.
fn parse_handoff(
    name: &str,
    positional: &[&String],
    tail: &[String],
    dir: Option<&std::path::Path>,
) -> Result<Command, UsageError> {
    let sub = positional.first().map(|s| s.as_str()).ok_or_else(|| {
        UsageError::new(
            "AKR-C003",
            format!(
                "{name} requires a subcommand (capsule|session|worker|scout|reviewer|advisor|\
                 list|open|expand|reveal|verify|result|results|coverage|discard)"
            ),
        )
    })?;
    let at = |n: usize, what: &str| -> Result<String, UsageError> {
        positional
            .get(n)
            .map(|s| (*s).clone())
            .ok_or_else(|| UsageError::new("AKR-C003", format!("handoff {sub} requires {what}")))
    };
    let notes = || crate::handoff::packet::WorkerNotes {
        hypotheses: repeated(tail, "--note-hypothesis"),
        examined: repeated(tail, "--note-examined"),
        not_examined: repeated(tail, "--note-unexamined"),
        approaches: repeated(tail, "--note-approach"),
        searches: repeated(tail, "--note-search"),
    };

    let resolve_path = |path: &str| -> PathBuf {
        let candidate = std::path::Path::new(path);
        if candidate.is_relative()
            && let Some(dir) = dir
        {
            return dir.join(candidate);
        }
        candidate.to_path_buf()
    };

    // A verbatim request is often a paragraph with newlines and quotes in it, which a
    // shell mangles. Reading it from a file is the only way to keep "verbatim" literally
    // true for a long one.
    let from_file = |flag: &str| -> Result<Option<String>, UsageError> {
        match option_value(tail, flag) {
            None => Ok(None),
            Some(path) => {
                refuse_private_argument_file(dir, &path)?;
                let resolved = resolve_path(&path);
                Ok(Some(
                    std::fs::read_to_string(&resolved)
                        .map_err(|error| {
                            UsageError::new("AKR-C004", format!("{flag} {path}: {error}"))
                        })?
                        .trim_end_matches(['\n', '\r'])
                        .to_owned(),
                ))
            }
        }
    };
    let one_of = |inline: &str, file: &str| -> Result<Option<String>, UsageError> {
        match (option_value(tail, inline), from_file(file)?) {
            (Some(_), Some(_)) => Err(UsageError::new(
                "AKR-C005",
                format!("{inline} cannot be combined with {file}"),
            )),
            (Some(text), None) | (None, Some(text)) => Ok(Some(text)),
            (None, None) => Ok(None),
        }
    };

    // Every text flag passes through the caller's shell before AKR sees it, and inside
    // double quotes `backticks` and $(...) are command substitution. A `--known` that
    // quoted a build command in backticks ran that build -- 75 minutes of it, into a
    // directory literally named DIR -- and the packet was never cut, because AKR had not
    // started yet. Nothing here can detect that after the fact; what it can do is offer a
    // way in that no shell reads. The file holds the MCP tool's arguments, so the two
    // surfaces share one schema (`CreateRequest::from_json` and its siblings).
    let spec = match option_value(tail, "--spec") {
        None => None,
        Some(path) => {
            let alongside = |arg: &&String| {
                let base = arg.split('=').next().unwrap_or(arg);
                base.starts_with("--") && !matches!(base, "--spec" | "--mode")
            };
            if let Some(other) = tail.iter().find(alongside) {
                let base = other.split('=').next().unwrap_or(other);
                return Err(UsageError::new(
                    "AKR-C005",
                    format!("--spec cannot be combined with {base}"),
                )
                .with_help("put every field in the spec file; it takes the MCP tool's arguments"));
            }
            refuse_private_argument_file(dir, &path)?;
            let resolved = resolve_path(&path);
            let text = std::fs::read_to_string(&resolved)
                .map_err(|error| UsageError::new("AKR-C004", format!("--spec {path}: {error}")))?;
            Some(
                akr_core::json::parse(&text).map_err(|error| {
                    UsageError::new("AKR-C004", format!("--spec {path}: {error}"))
                })?,
            )
        }
    };
    let spec_error = |reason: String| UsageError::new("AKR-C004", format!("--spec: {reason}"));
    let takes_spec = match sub {
        "session" => positional.get(1).map(|s| s.as_str()) == Some("begin"),
        "worker" | "scout" | "reviewer" | "advisor" | "create" | "result" => true,
        _ => false,
    };
    if spec.is_some() && !takes_spec {
        return Err(UsageError::new(
            "AKR-C002",
            format!("--spec is not accepted by `handoff {sub}`"),
        )
        .with_help("--spec is for session begin, worker, scout, reviewer, advisor and result"));
    }

    Ok(match sub {
        "capsule" => Command::HandoffCapsule {
            refresh: tail.iter().any(|a| a == "--refresh"),
            boundaries: repeated(tail, "--boundary"),
        },
        "session" => match positional.get(1).map(|s| s.as_str()) {
            Some("begin") if spec.is_some() => {
                let value = spec.as_ref().expect("guarded by is_some");
                let request =
                    crate::handoff::ops::SessionRequest::from_json(value).map_err(spec_error)?;
                if request.request.trim().is_empty() {
                    return Err(UsageError::new("AKR-C003", "--spec has no `request`")
                        .with_help("pass the user's request verbatim in `request`"));
                }
                Command::HandoffSessionBegin(Box::new(request))
            }
            Some("begin") => {
                let request = one_of("--request", "--request-file")?.ok_or_else(|| {
                    UsageError::new(
                        "AKR-C003",
                        "handoff session begin requires --request <text> or --request-file <path>",
                    )
                    .with_help(
                        "pass the user's request verbatim; every packet cut from this \
                         session inherits it, and a narrowed assignment renders beneath it",
                    )
                })?;
                if request.trim().is_empty() {
                    return Err(UsageError::new("AKR-C004", "--request is empty"));
                }
                let budget = match option_value(tail, "--budget") {
                    Some(raw) => Some(raw.parse::<usize>().map_err(|_| {
                        UsageError::new("AKR-C004", format!("--budget: {raw} is not a token count"))
                    })?),
                    None => None,
                };
                Command::HandoffSessionBegin(Box::new(crate::handoff::ops::SessionRequest {
                    request,
                    goal: option_value(tail, "--goal"),
                    governing: repeated(tail, "--governing"),
                    constraints: repeated(tail, "--constraint"),
                    commands: repeated(tail, "--command"),
                    baselines: repeated(tail, "--baseline"),
                    evidence: repeated(tail, "--evidence"),
                    artifacts: repeated(tail, "--artifact"),
                    budget,
                }))
            }
            Some("show") | Some("status") | None => Command::HandoffSessionShow,
            Some("end") | Some("close") => Command::HandoffSessionEnd,
            Some(other) => {
                return Err(UsageError::new(
                    "AKR-C001",
                    format!("unknown subcommand {other:?} for command \"handoff session\""),
                )
                .with_help("supported subcommands: begin, show, end"));
            }
        },
        "worker" | "scout" | "reviewer" | "advisor" | "create" => {
            let from_spec = match &spec {
                Some(value) => {
                    Some(crate::handoff::ops::CreateRequest::from_json(value).map_err(spec_error)?)
                }
                None => None,
            };
            let spec_mode = from_spec.as_ref().and_then(|request| request.mode.clone());
            let mode = if sub == "create" {
                match (option_value(tail, "--mode"), spec_mode) {
                    (Some(flag), Some(field)) if flag != field => {
                        return Err(UsageError::new(
                            "AKR-C005",
                            format!("--mode {flag} contradicts the spec's mode {field:?}"),
                        ));
                    }
                    (flag, field) => flag.or(field),
                }
                .ok_or_else(|| {
                    UsageError::new("AKR-C003", "handoff create requires --mode <mode>")
                        .with_help("modes are: worker, scout, reviewer, advisor")
                })?
            } else {
                if let Some(field) = spec_mode.filter(|field| field != sub) {
                    return Err(UsageError::new(
                        "AKR-C005",
                        format!("`handoff {sub}` contradicts the spec's mode {field:?}"),
                    ));
                }
                sub.to_owned()
            };
            if crate::handoff::packet::Mode::from_name(&mode).is_none() {
                return Err(
                    UsageError::new("AKR-C004", format!("{mode:?} is not a handoff mode"))
                        .with_help("modes are: worker, scout, reviewer, advisor"),
                );
            }
            if let Some(request) = from_spec {
                return Ok(Command::HandoffCreate(Box::new(
                    crate::handoff::ops::CreateRequest {
                        mode: Some(mode),
                        ..request
                    },
                )));
            }
            Command::HandoffCreate(Box::new(crate::handoff::ops::CreateRequest {
                mode: Some(mode),
                task: one_of("--task", "--task-file")?.unwrap_or_default(),
                role: option_value(tail, "--role"),
                by: option_value(tail, "--by"),
                inherits: repeated(tail, "--inherit"),
                scope: repeated(tail, "--scope"),
                known: repeated(tail, "--known"),
                skip: repeated(tail, "--skip"),
                expect: repeated(tail, "--expect"),
                commands: repeated(tail, "--command"),
                notes: notes(),
            }))
        }
        "list" => Command::HandoffList,
        "open" | "show" => Command::HandoffOpen {
            id: at(1, "a packet id")?,
            reveal: tail.iter().any(|a| a == "--reveal"),
        },
        "expand" => {
            let sections = || format!("sections are: {}", crate::handoff::ops::SECTIONS.join(", "));
            let section = positional.get(2).map(|s| (*s).clone()).ok_or_else(|| {
                UsageError::new("AKR-C003", "handoff expand requires a section")
                    .with_help(sections())
            })?;
            // Checked here rather than only at dispatch so that a mistyped section is
            // exit 2, like every other malformed invocation, instead of exit 3's "the
            // workspace is unusable" (`docs/07-cli.md` §3).
            if !crate::handoff::ops::SECTIONS.contains(&section.as_str()) {
                return Err(UsageError::new(
                    "AKR-C004",
                    format!("{section:?} is not a packet section"),
                )
                .with_help(sections()));
            }
            Command::HandoffExpand {
                id: at(1, "a packet id")?,
                section,
            }
        }
        "reveal" => Command::HandoffReveal {
            id: at(1, "a packet id")?,
        },
        "verify" => Command::HandoffVerify {
            id: at(1, "a packet id")?,
        },
        "discard" => Command::HandoffDiscard {
            id: at(1, "an id")?,
        },
        "result" if spec.is_some() => {
            let value = spec.as_ref().expect("guarded by is_some");
            let request =
                crate::handoff::ops::ResultRequest::from_json(value).map_err(spec_error)?;
            let packet = match (positional.get(1), request.packet.as_str()) {
                (Some(given), field) if !field.is_empty() && given.as_str() != field => {
                    return Err(UsageError::new(
                        "AKR-C005",
                        format!("packet {given} contradicts the spec's packet {field:?}"),
                    ));
                }
                (Some(given), _) => (*given).clone(),
                (None, "") => at(1, "the packet it answers")?,
                (None, field) => field.to_owned(),
            };
            Command::HandoffResult(Box::new(crate::handoff::ops::ResultRequest {
                packet,
                ..request
            }))
        }
        "result" => Command::HandoffResult(Box::new(crate::handoff::ops::ResultRequest {
            packet: at(1, "the packet it answers")?,
            by: option_value(tail, "--by"),
            findings: repeated(tail, "--finding"),
            evidence: repeated(tail, "--evidence"),
            changes: repeated(tail, "--change"),
            uncertainties: repeated(tail, "--uncertainty"),
            follow_up: repeated(tail, "--follow-up"),
            commands: repeated(tail, "--command"),
            read: repeated(tail, "--read"),
            searched: repeated(tail, "--searched"),
            tested: repeated(tail, "--tested"),
            not_examined: repeated(tail, "--not-examined"),
        })),
        "results" => Command::HandoffResults {
            packet: positional.get(1).map(|s| (*s).clone()),
        },
        "coverage" => Command::HandoffCoverage,
        other => {
            return Err(UsageError::new(
                "AKR-C001",
                format!("unknown subcommand {other:?} for command \"handoff\""),
            )
            .with_help(
                "supported subcommands: capsule, session, worker, scout, reviewer, \
                 advisor, list, open, expand, reveal, verify, result, results, coverage, \
                 discard",
            ));
        }
    })
}

/// One `akr git commit --trailer` value, normalised to `Token: value`.
///
/// The `AKR-` trailers are refused: they are generated from the prepared transaction, and
/// a hand-written one would link the commit to work no transaction checked. Anything else
/// — attribution, `Signed-off-by`, `Refs` — is the author's business, which is why
/// amending the message afterwards was the only way to add it.
fn commit_trailer(text: &str) -> Result<String, UsageError> {
    let invalid = |why: &str| {
        UsageError::new(
            "AKR-C004",
            format!("git commit --trailer {text:?} {why}; the form is \"Token: value\""),
        )
    };
    let Some((token, value)) = text.split_once(':') else {
        return Err(invalid("has no colon"));
    };
    let token = token.trim();
    let value = value.trim();
    if token.is_empty() || !token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(invalid("needs a token of letters, digits and hyphens"));
    }
    if value.is_empty() || value.contains(['\n', '\r']) {
        return Err(invalid("needs a one-line value"));
    }
    if token.len() >= 4 && token[..4].eq_ignore_ascii_case("AKR-") {
        return Err(UsageError::new(
            "AKR-C004",
            format!(
                "git commit --trailer {token}: AKR trailers are generated from the prepared \
                 change and cannot be written by hand"
            ),
        ));
    }
    Ok(format!("{token}: {value}"))
}

/// `akr git <subcommand>`.
fn parse_git(name: &str, positional: &[&String], tail: &[String]) -> Result<Command, UsageError> {
    let sub = positional.first().map(|s| s.as_str()).ok_or_else(|| {
        UsageError::new(
            "AKR-C003",
            format!("{name} requires a subcommand (message|commit|log|install-hooks)"),
        )
    })?;
    Ok(match sub {
        "message" => Command::GitMessage,
        "commit" => {
            for arg in tail.iter().filter(|arg| arg.starts_with('-')) {
                let base = arg.split('=').next().unwrap_or(arg);
                if !matches!(base, "-m" | "--message" | "--trailer") {
                    return Err(UsageError::new(
                        "AKR-C002",
                        format!("unknown flag {base:?} for command \"git commit\""),
                    ));
                }
            }
            let mut messages = Vec::new();
            let mut trailers = Vec::new();
            let mut index = 1;
            while index < tail.len() {
                let argument = &tail[index];
                if matches!(argument.as_str(), "-m" | "--message" | "--trailer") {
                    let flag = if argument == "--trailer" {
                        "--trailer"
                    } else {
                        "-m/--message"
                    };
                    let Some(value) = tail.get(index + 1).filter(|value| !value.starts_with('-'))
                    else {
                        return Err(UsageError::new(
                            "AKR-C003",
                            format!("git commit {flag} requires a value"),
                        ));
                    };
                    if argument == "--trailer" {
                        trailers.push(commit_trailer(value)?);
                    } else {
                        messages.push(value.clone());
                    }
                    index += 2;
                    continue;
                }
                if let Some(value) = argument
                    .strip_prefix("-m=")
                    .or_else(|| argument.strip_prefix("--message="))
                {
                    messages.push(value.to_owned());
                }
                if let Some(value) = argument.strip_prefix("--trailer=") {
                    trailers.push(commit_trailer(value)?);
                }
                index += 1;
            }
            if messages.iter().any(|message| message.trim().is_empty()) {
                return Err(UsageError::new(
                    "AKR-C004",
                    "git commit -m/--message may not be empty",
                ));
            }
            Command::GitCommit {
                message: (!messages.is_empty()).then(|| messages.join("\n\n")),
                trailers,
            }
        }
        "install-hooks" => Command::GitInstallHooks,
        "merge" => {
            for arg in tail.iter().filter(|arg| arg.starts_with('-')) {
                let base = arg.split('=').next().unwrap_or(arg);
                if !matches!(base, "--no-ff" | "--no-commit" | "-m" | "--message") {
                    return Err(UsageError::new(
                        "AKR-C002",
                        format!("unknown flag {base:?} for command \"git merge\""),
                    ));
                }
            }
            let bare = values_skipped(&tail[1..], &["-m", "--message"]);
            let branch = bare
                .first()
                .map(|s| (*s).clone())
                .ok_or_else(|| UsageError::new("AKR-C003", "git merge requires a branch name"))?;
            let message = option_value(tail, "-m").or_else(|| option_value(tail, "--message"));
            Command::GitMerge {
                branch,
                no_ff: tail.iter().any(|a| a == "--no-ff"),
                no_commit: tail.iter().any(|a| a == "--no-commit"),
                message,
            }
        }
        "merge-driver" | "merge-rebuild" => {
            let bare = values_skipped(&tail[1..], &["--path"]);
            let base = bare.first().map(|s| PathBuf::from(*s)).ok_or_else(|| {
                UsageError::new(
                    "AKR-C003",
                    format!("git {sub} requires <base> <ours> <theirs>"),
                )
            })?;
            let ours = bare.get(1).map(|s| PathBuf::from(*s)).ok_or_else(|| {
                UsageError::new(
                    "AKR-C003",
                    format!("git {sub} requires <base> <ours> <theirs>"),
                )
            })?;
            let theirs = bare.get(2).map(|s| PathBuf::from(*s)).ok_or_else(|| {
                UsageError::new(
                    "AKR-C003",
                    format!("git {sub} requires <base> <ours> <theirs>"),
                )
            })?;
            let path = option_value(tail, "--path");
            if sub == "merge-driver" {
                Command::GitMergeDriver {
                    base,
                    ours,
                    theirs,
                    path,
                }
            } else {
                Command::GitMergeRebuild {
                    base,
                    ours,
                    theirs,
                    path,
                }
            }
        }
        "log" => Command::GitLog {
            reference: positional
                .get(1)
                .map(|s| (*s).clone())
                .ok_or_else(|| UsageError::new("AKR-C003", "git log requires a record"))?,
        },
        other => {
            return Err(UsageError::new(
                "AKR-C001",
                format!("unknown subcommand {other:?} for command \"git\""),
            )
            .with_help(
                "supported subcommands: message, commit, log, install-hooks, merge, merge-driver, merge-rebuild",
            ));
        }
    })
}

/// Refuses `--edit` before anything is loaded, parsed or written.
///
/// `--edit` is not missing by accident and is not coming: opening an editor is a terminal
/// interaction the MCP surface cannot have, and a flag that works from a shell and fails
/// from an agent is worse than one that is honestly absent. It used to be accepted by the
/// parser and refused later, at the point of building the record — far enough in that the
/// documented path looked supported right up until it was not. Refusing it here says so
/// immediately, and says what to do instead.
fn refuse_edit(tail: &[String]) -> Result<(), UsageError> {
    if tail.iter().any(|a| a == "--edit") {
        return Err(UsageError::new(
            "AKR-C002",
            "`--edit` is not available: opening an editor is a terminal \
             interaction the MCP surface cannot have, so the flag is absent \
             from both rather than working in one",
        )
        .with_help("write the record body to a file and pass `--from <file>`"));
    }
    Ok(())
}

fn option_value(tail: &[String], flag: &str) -> Option<String> {
    let mut args = tail.iter();
    while let Some(arg) = args.next() {
        if arg == flag {
            return args.next().cloned();
        }
        if let Some(value) = arg.strip_prefix(&format!("{flag}=")) {
            return Some(value.to_owned());
        }
    }
    None
}

/// The bare arguments, with every value-taking flag's value removed.
///
/// The general `positional` list keeps flag values, which is right for commands whose
/// flags all come after the positional but turns `--paths src/** "the task"` into a task
/// called `src/**`.
fn values_skipped<'a>(tail: &'a [String], value_flags: &[&str]) -> Vec<&'a String> {
    let mut out = Vec::new();
    let mut args = tail.iter();
    while let Some(arg) = args.next() {
        if value_flags.contains(&arg.as_str()) {
            args.next();
        } else if !arg.starts_with('-') {
            out.push(arg);
        }
    }
    out
}

fn refuse_private_argument_file(
    dir: Option<&std::path::Path>,
    path: &str,
) -> Result<(), UsageError> {
    let root = match dir {
        Some(dir) => dir.to_path_buf(),
        None => std::env::current_dir()
            .map_err(|_| UsageError::new("AKR-C004", "cannot resolve the input-file directory"))?,
    };
    let candidate = std::path::Path::new(path);
    let resolved = if candidate.is_relative() {
        root.join(candidate)
    } else {
        candidate.to_path_buf()
    };
    akr_core::secrets::require_public_input(&root, &resolved).map_err(|_| {
        UsageError::new(
            "AKR-C004",
            "private secret storage cannot be used as a handoff input file",
        )
    })
}

/// Every value of a repeatable flag, in order.
/// `--paths a b` takes `a` and leaves `b` as a second positional, which used to be
/// dropped without a word. One positional is the most either command takes.
fn refuse_stray_paths(bare: &[&String]) -> Result<(), UsageError> {
    match bare.get(1) {
        None => Ok(()),
        Some(extra) => Err(
            UsageError::new("AKR-C002", format!("unexpected argument {extra:?}"))
                .with_help("give each path its own --paths, or separate them with commas"),
        ),
    }
}

/// Every `--paths` value, with comma-separated lists split.
///
/// A comma cannot occur in a glob of the D-008 subset, so `--paths a/**,b/**` can only
/// mean two globs; taken whole it matched nothing, and the bundle silently left both
/// paths out.
fn path_globs(tail: &[String]) -> Vec<String> {
    repeated(tail, "--paths")
        .iter()
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|glob| !glob.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn repeated(tail: &[String], flag: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut args = tail.iter();
    while let Some(arg) = args.next() {
        if arg == flag {
            if let Some(value) = args.next() {
                out.push(value.clone());
            }
        } else if let Some(value) = arg.strip_prefix(&format!("{flag}=")) {
            out.push(value.to_owned());
        }
    }
    out
}

/// The CLI equivalent of an MCP tool name, for the `help:` line of `AKR-C001`.
///
/// `knowledge.*` names are MCP tools, not CLI commands. AGENTS.md carries the whole
/// mapping table and opens by saying exactly that — but an agent working in another
/// project reads that project's guidance, or a global instruction file that spells the
/// operation `knowledge.context`, and never opens this repository's AGENTS.md. So the
/// mapping is written down in the one place the people who need it are not. Saying it at
/// the point of failure costs nothing and saves the round trip that two ledgers have a
/// papercut about.
fn mcp_equivalent(name: &str) -> Option<String> {
    let rest = name
        .strip_prefix("knowledge.")
        .or_else(|| name.strip_prefix("knowledge_"))?;
    let (head, tail) = match rest.split_once('_') {
        Some(("evidence", tail)) => ("evidence", Some(tail.replace('_', "-"))),
        Some(("source", tail)) => ("source", Some(tail.replace('_', "-"))),
        Some(("secret", tail)) => ("secret", Some(tail.replace('_', "-"))),
        Some(("handoff", tail)) => ("handoff", Some(tail.replace('_', "-"))),
        _ => (rest, None),
    };
    let command = match head {
        "validate" => "check",
        other if COMMANDS.contains(&other) => other,
        _ => return None,
    };
    Some(match tail {
        Some(tail) => format!("{command} {tail}"),
        None => command.to_owned(),
    })
}

/// The nearest known command by edit distance, for the `help:` line of `AKR-C001`.
fn nearest(name: &str) -> Option<&'static str> {
    COMMANDS
        .iter()
        .map(|candidate| (distance(name, candidate), *candidate))
        .filter(|(d, _)| *d <= 3)
        .min()
        .map(|(_, candidate)| candidate)
}

fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for (i, x) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let cost = usize::from(x != y);
            current[j + 1] = (previous[j] + cost)
                .min(previous[j + 1] + 1)
                .min(current[j] + 1);
        }
        previous.clone_from(&current);
    }
    previous[b.len()]
}

/// One command's `--help` text, or `None` for a name that is not a command.
///
/// Wording is drawn from `docs/07-cli.md` §6, compressed to what an author mid-command
/// needs: the usage line, what the command does, every flag, and the mistakes the
/// diagnostics most often see.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn help_for(name: &str) -> Option<String> {
    if name == "secret" {
        return Some("akr secret put --from <private-utf8-file>\nakr secret get <citation> [--reveal]\nakr secret resolve --from <document> [--reveal]\n\nLocal-only secret category in .akr/secrets/. put returns an opaque {{secret:<id>}}\ncitation; embed that token in public record text. Public output always shows [*].\nOnly --reveal reads private values. Missing private data also shows [*].\nInput files and revealed output must stay private. Do not reveal credentials to\nremote agents. Share the private store only through a separate trusted channel.\n".to_owned());
    }
    let text = match name {
        "config" => {
            "akr config show\nakr config set --from <file>\nakr config untracked add|remove <glob>\nakr config moved add <from> <to>\nakr config moved remove <from>\n\nRead or edit .akr/project.akr through the locked write pipeline.\nset accepts a complete AKR project file; records and project renames are refused.\nUntracked and moved edits preserve other declarations. Invalid edits write nothing.\nRun `akr build` after changing configuration.\n"
        }
        "init" => {
            "akr init [--project <name>] [--namespace <name> ...] [--no-hooks]\n\
             \n\
             Scaffolds a workspace: .akr/project.akr, .akr/records/, .akr/archive/, an\n\
             AGENTS.md protocol section, and .gitignore entries. Never overwrites an\n\
             existing .akr/ (AKR-C013).\n\
             \n\
             In a git repository it also installs the pre-commit and commit-msg hooks\n\
             (`akr git install-hooks`), so a commit made outside `akr change` is noticed\n\
             (D-049). A hook that is already there and is not AKR's is kept. --no-hooks\n\
             skips the step; `git commit --no-verify` bypasses a hook once.\n\
             \n\
             FLAGS\n\
             \x20   --project <name>      the project name, in key-segment form\n\
             \x20   --namespace <name>    a declared namespace; repeatable\n"
        }
        "fmt" => {
            "akr fmt [--check] [<path> ...]\n\
             \n\
             Parses each .akr file and re-emits it canonically (D-012). With no paths,\n\
             the whole workspace including akr.lock.\n\
             \n\
             FLAGS\n\
             \x20   --check    write nothing; report differences as AKR-F diagnostics, exit 1\n"
        }
        "check" | "validate" => {
            "akr check [--review-clean] [--views-current] [--scratch-clean]\n\
             akr validate [same flags]\n\
             \n\
             Runs stages A-D and reports every diagnostic. The command CI runs.\n\
             `validate` is the same command under the name the MCP tool uses, so a\n\
             protocol that says \"run knowledge.validate\" reads the same from a shell.\n\
             Staleness never changes the exit code (D-024), and neither does what\n\
             is sitting in .agent/scratch (D-036); both are reported as build facts.\n\
             \n\
             FLAGS\n\
             \x20   --review-clean     also fail when the review queue is non-empty (AKR-G041)\n\
             \x20   --views-current    report stage F per view; the comparison itself runs on\n\
             \x20                      every check (AKR-E011..E015), this only shows it\n\
             \x20   --scratch-clean    also fail when .agent/scratch holds prunable\n\
             \x20                      entries (AKR-G042)\n"
        }
        "handoff" => {
            "akr handoff capsule [--refresh] [--boundary <text>]...\n\
             akr handoff session begin --request <text> | --request-file <path>\n\
             \x20                         [--goal <ref>] [--governing <ref>]...\n\
             \x20                         [--constraint <text>]... [--command <cmd>[=<result>]]...\n\
             \x20                         [--baseline <text>]... [--evidence <ref>]...\n\
             \x20                         [--artifact <path>]... [--budget <tokens>]\n\
             akr handoff session begin --spec <file.json>\n\
             akr handoff session show | end\n\
             akr handoff worker | scout | reviewer | advisor\n\
             \x20                  --role <text> --task <text> | --task-file <path>\n\
             \x20                  [--scope <glob>]... [--known <text>]... [--skip <text>]...\n\
             \x20                  [--expect <text>]... [--inherit <id>]... [--by <name>]\n\
             \x20                  [--command <cmd>[=<result>]]...\n\
             \x20                  [--note-hypothesis <text>]... [--note-examined <path>]...\n\
             \x20                  [--note-unexamined <path>]... [--note-approach <text>]...\n\
             \x20                  [--note-search <text>]...\n\
             akr handoff worker | scout | reviewer | advisor --spec <file.json>\n\
             akr handoff list | open <id> [--reveal] | expand <id> <section>\n\
             akr handoff reveal <id> | verify <id> | discard <id>\n\
             akr handoff result <packet> [--finding <text>]... [--evidence <ref>]...\n\
             \x20                  [--change <text>]... [--uncertainty <text>]...\n\
             \x20                  [--follow-up <text>]... [--command <cmd>[=<result>]]...\n\
             \x20                  [--read <path[:range]>]... [--searched <query>]...\n\
             \x20                  [--tested <text>]... [--not-examined <path>]...\n\
             akr handoff result <packet> --spec <file.json>\n\
             akr handoff results [<packet>] | coverage\n\
             \n\
             QUOTING. AKR never executes the text it is given -- but your shell does,\n\
             before AKR starts. Inside double quotes `backticks` and $(...) are command\n\
             substitution: --known \"run `cargo run --release ...`\" RUNS that build,\n\
             and the packet is not cut until it finishes. Single-quote text that names a\n\
             command, or write the fields to a file and pass --spec <file.json>: a JSON\n\
             object with the MCP tool's argument names (knowledge.handoff_create,\n\
             _session_begin, _result), which no shell reads. Unknown fields are refused.\n\
             --spec takes no other content flags; the subcommand is the mode.\n\
             \n\
             A bounded, inheritable context object for transferring work between agents\n\
             (D-040, D-041). Three levels, inherited by reference and never copied:\n\
             \n\
             \x20  PROJECT CAPSULE  pc-...  toolchain, layout, commands, namespaces\n\
             \x20  SESSION CAPSULE  sx-...  HEAD, ledger, the request verbatim, baselines\n\
             \x20  PACKET           wk- sc- rv- ad-  role, task, scope, what not to repeat\n\
             \n\
             Five subagents each re-deriving the toolchain, the module map, the build\n\
             commands and the current plan is one answer paid for five times -- and the\n\
             five do not always agree, which costs more than the tokens. Establish it once,\n\
             inherit it.\n\
             \n\
             MODES decide what a child sees of YOUR judgement, which is the one decision\n\
             delegation actually makes:\n\
             \n\
             \x20  worker    sees your notes. Continuing your job; must not repeat it.\n\
             \x20  scout     notes withheld. Exploring a scope independently.\n\
             \x20  reviewer  notes withheld. Checking what you produced, not your reasoning.\n\
             \x20  advisor   notes withheld, then revealed and compared.\n\
             \n\
             Every mode can reveal, and reveal is recorded, so whether a pass was\n\
             independent stays knowable afterwards.\n\
             \n\
             --task may be narrower than the session request. It never replaces it: the\n\
             request renders above the assignment, so the narrowing is visible to the agent\n\
             it was done to. --scope defaults to ** -- narrowing it to what you examined\n\
             hands the child your blind spot as a boundary.\n\
             \n\
             RESULTS come back as packets too, so a parent reads findings rather than a\n\
             transcript. --read, --searched, --tested and --not-examined build the coverage\n\
             that `akr handoff coverage` rolls up: five agents told to review the whole\n\
             project otherwise all check the same obvious doorway.\n\
             \n\
             AKR builds the packet and does not launch the agent: your harness does that,\n\
             and hands the child `akr handoff open <id>`.\n\
             \n\
             Everything lives in .agent/handoffs/, is gitignored, and is invisible to\n\
             search, context and the compiler. open and verify report exact or drifted and\n\
             name what moved; drift never changes the exit status.\n\
             \n\
             SECTIONS for expand: task, workspace, project, session, scope, assignment,\n\
             inherited, notes (notes is reveal).\n\
             \n\
             --inherit <id> is transitive: a packet reaches what its parents inherited,\n\
             and each inherited packet brings the result filed against it. What that\n\
             predecessor read, ran and changed is fact and every mode sees it; what it\n\
             concluded follows the mode, like your notes. A packet is fingerprinted when\n\
             it is cut, so drift means the tree moved since the child was handed it.\n"
        }
        "scratch" => {
            "akr scratch list\n\
             akr scratch prune [--older-than <days>] [--dry-run]\n\
             akr scratch keep <name> --reason <text> | --forget\n\
             \n\
             .agent/scratch is where working files go, and the one disposable\n\
             directory nothing empties on its own: not the OS, which clears its own\n\
             temp directory, and not the habit that deletes target/ without a\n\
             thought. It is gitignored but it is inside the repository, so it\n\
             survives every session and grows until somebody clears it (D-036).\n\
             \n\
             prune removes top-level entries that are unkept and untouched for at\n\
             least --older-than days, default 14. Age is the newest file beneath an\n\
             entry, so something touched yesterday is a day old however long ago it\n\
             began. --dry-run rehearses it.\n\
             \n\
             keep protects one entry with a reason, in .agent/scratch/KEEP -- one\n\
             `<name> <reason>` per line, editable by hand. A kept entry is never\n\
             pruned at any age, so an agent tidying up cannot delete what the next\n\
             session was told to expect. --forget drops the marker.\n\
             \n\
             `akr check` reports the total as a build fact; --scratch-clean makes it\n\
             an error.\n\
             \n\
             FLAGS\n\
             \x20   --older-than <days>  prune: the age at which an unkept entry may go\n\
             \x20   --dry-run            prune: report what would go, remove nothing\n\
             \x20   --reason <text>      keep: why the next session needs it (required)\n\
             \x20   --forget             keep: remove the marker instead\n"
        }
        "build" => {
            "akr build [--check]\n\
             \n\
             Runs stages A-F: everything `akr check` does, then the index cache, the\n\
             generated views, and akr.lock. Only files whose bytes change are rewritten.\n\
             In --check mode, nothing is written and the command fails on any diagnostic,\n\
             including generated-view mismatches.\n"
        }
        "view" => {
            "akr view <name> [--local-only]\n\
             \n\
             Renders one view to stdout without writing it. Names, case-insensitive,\n\
             with or without .md: roadmap, outstanding-work, current-state, active-work,\n\
             review-required, open-questions, decision-history, papercuts.\n\
             \n\
             FLAGS\n\
             \x20   --local-only   for `papercuts`, hide external (`--about`) entries\n"
        }
        "get" => {
            "akr get <ref> [--history] [--relations] [--detail <level>]\n\
             \n\
             Retrieves one record. <ref> is any of the four D-009 forms: @key (head),\n\
             @key/2 (pinned), @key#anchor, @key/2#anchor. The @ is optional here.\n\
             \n\
             To read a record as it is actually written — which slots it has and\n\
             what they contain — use --detail canonical, which appends the\n\
             canonically formatted AKR source. `akr explain <kind>` is the faster\n\
             answer to \"which slots may this kind have\", and does not need a record\n\
             to exist yet.\n\
             \n\
             FLAGS\n\
             \x20   --history        list every revision with state and supersession edges\n\
             \x20   --relations      include inbound edges, invisible in the source text\n\
             \x20   --detail <level> summary, body (default), or canonical\n"
        }
        "search" => {
            "akr search <query> [--query <query>] [--kind <kind> ...] [--state <state> ...] [--limit <n> | --all]\n\
             \n\
             Full-text search over live revisions, BM25-ranked. Filters apply before\n\
             ranking. Search ranks; it never authorises.\n\
             \n\
             FLAGS\n\
             \x20   --query <query>    MCP-compatible alias for positional <query>\n\
             \x20   --kind <kind>      restrict to a kind; repeatable\n\
             \x20   --state <state>    restrict to a state; repeatable\n\
             \x20   --slot <name>      restrict to records whose named slot matches\n\
             \x20   --limit <n>        maximum results (default 20)\n\
             \x20   --all              return every matching result (no limit)\n"
        }
        "context" => {
            "akr context <key> | --goal <key> [--paths <glob> ...] [--budget <tokens>]\n\
             \n\
             Assembles the deterministic context bundle an agent reads before working.\n\
             <key> is a live milestone, work or track record.\n\
             \n\
             FLAGS\n\
             \x20   --goal <key>        the goal, as knowledge.context names it; instead of <key>\n\
             \x20   --paths <glob>      path globs the work will touch; repeatable\n\
             \x20   --budget <tokens>   approximate token ceiling for the bundle\n"
        }
        "start" => {
            "akr start <task> | --task <task> [--paths <glob> ...] [--budget <tokens>]\n\
             \n\
             Prints a validated project handoff (latest Git/AKR work, outstanding branches,\n\
             review attention and any dirty ledger overlay), then searches live planning\n\
             records and returns a ready-made context request when one result is clear.\n\
             \n\
             FLAGS\n\
             \x20   --task <task>       the task, as knowledge.start names it; instead of <task>\n\
             \x20   --paths <glob>      path globs the work will touch; repeatable\n\
             \x20   --budget <tokens>   approximate token ceiling for the combined response\n"
        }
        "impact" => {
            "akr impact <ref> | --git-diff <A>..<B> [--depth <n>]\n\
             \n\
             Record mode reports what rests on a record (reverse closure along\n\
             supported_by, depends_on, derived_from). Git mode reports what a commit\n\
             range makes stale. The tool to call before proposing a supersession.\n\
             \n\
             FLAGS\n\
             \x20   --git-diff <A>..<B>   full 40-hex commits on both ends\n\
             \x20   --depth <n>           maximum propagation depth\n"
        }
        "why-current" => {
            "akr why-current <ref>\n\
             \n\
             Explains a head resolution and a freshness verdict: the supersession chain,\n\
             the lock entry, and the propagation path when the record is at risk.\n"
        }
        "why" => {
            "akr why <path> [--all] [--limit <n>]\n\
             \n\
             Lists the records that govern a repository file: a record matches when one\n\
             of its scope path terms or watches globs matches <path>. Exact scope paths\n\
             come first, then exact watches, then globs (narrower before broader), and\n\
             within a class by kind (decision, policy, observation, milestone, work, the\n\
             rest, evidence last) and key.\n\
             \n\
             <path> is repo-relative; backslashes, a leading ./ and an absolute path\n\
             inside the workspace are accepted, and the file need not exist.\n\
             \n\
             By default only head revisions in a live state are shown, evidence is left\n\
             out, and the counts say how many. --all includes them. The output is capped\n\
             at 20 records unless --limit says otherwise; the total and the number cut\n\
             are always printed. [STALE] is not shown: marking a record stale is a full\n\
             freshness derivation, too expensive for a path listing.\n\
             \n\
             FLAGS\n\
             \x20   --all              include dead-state heads and evidence records\n\
             \x20   --limit <n>        maximum records to print (default 20)\n"
        }
        "explain" => {
            "akr explain <code> | <rule> | <kind>\n\
             \n\
             Prints the registry entry for a diagnostic code (akr explain AKR-R014), the\n\
             catalogue entry for a validation rule (akr explain V-017), or the schema of\n\
             a record kind (akr explain milestone): class, lifecycle, required and\n\
             optional slots. Needs no workspace.\n"
        }
        "review-queue" => {
            "akr review-queue [--stale-only | --at-risk-only | --closure-only] [--kind <kind> ...]\n\
             \n\
             Lists stale records with their cause, at-risk records by propagation depth,\n\
             and advisory closure/signoff candidates. Exit 0 regardless of queue length;\n\
             a non-empty queue is healthy.\n\
             \n\
             FLAGS\n\
             \x20   --stale-only      only stale records\n\
             \x20   --at-risk-only    only at-risk records\n\
             \x20   --closure-only    only closure, signoff, and acceptance-hygiene candidates\n\
             \x20   --kind <kind>     restrict to a kind; repeatable\n"
        }
        "lock" => {
            "akr lock [--check] [--update]\n\
             \n\
             --check reports drift between akr.lock and the current build without\n\
             writing (AKR-R051, AKR-R052). --update rewrites the lock, which is also\n\
             what `akr build` does at its end.\n"
        }
        "import" => {
            "akr import <path> [--namespace <ns>] [--tracking <key>] [--dry-run]\n\
             \n\
             Reads a legacy Markdown document, proposes one record per durable claim\n\
             with a verbatim source excerpt, and maintains a tracking work record whose\n\
             checks enumerate the claims (D-022). Combine with --lenient for legacy\n\
             material that raises warnings.\n\
             \n\
             FLAGS\n\
             \x20   --namespace <ns>    namespace for proposed keys; defaults to the\n\
             \x20                       document's first path segment\n\
             \x20   --tracking <key>    the tracking work record; created if absent\n\
             \x20   --dry-run           print what would be written, write nothing\n"
        }
        "source" => {
            "akr source add <path> [--id <id>] [--title <title>] [--origin external|internal-reference] [--observed-at <commit>] [--scope <glob>]\n\
             akr source list [--all-versions]\n\
             akr source get <id> [--whole|--lines <a:b>|--section <heading>]\n\
             akr source get --chunk <chunk-id> [--neighbors <n>]\n\
             akr source search <query> [--literal|--fts] [--document <id>] [--all-versions] [--limit <n>]\n\
            akr source verify\n\
            akr source supersede <old-id> <new-path> [--id <new-id>]\n\
             akr source status <id>\n\
             akr source dependents <id>\n\
             akr source finalize <id> [--retain cited|metadata] [--context exact|block] [--remove-file] [--dry-run]\n\
             \n\
             Immutable source library in sources/. `add` copies the file to\n\
             sources/external/<id>--<hash>.md, records its sha256 in\n\
             sources/catalog.json, and creates no ledger records. `verify`\n\
             recomputes hashes and reports AKR-S021 on mismatch; `check` runs\n\
             the same verification. `supersede` adds a new version and preserves\n\
             the old file; the catalog's `supersedes` field links them.\n\
             \n\
             `search` ranks chunks of the registered documents and labels every\n\
             result non-authoritative: a hit says where a passage is, never that\n\
             the project adopted it. Punctuation is escaped into ordinary terms by\n\
             default, so DecodeRequest::default() is a query rather than a parse\n\
             error; --literal verifies an exact substring against the stored bytes\n\
             and --fts passes a raw FTS5 expression through.\n\
             \n\
             FLAGS\n\
             \x20   add --id, --title, --origin, --observed-at, --scope\n\
             \x20   get --whole, --lines, --section, --chunk, --neighbors\n\
             \x20   search --literal, --fts, --document, --all-versions, --limit\n\
             \x20   list --all-versions\n"
        }
        "diff" => {
            "akr diff --staged\n\
             \n\
             The semantic delta between the HEAD ledger and the ledger staged in the\n\
             git index: records added, revisions added, state transitions, evidence\n\
             added, and the implementation files staged beside them.\n\
             \n\
             It parses both trees rather than reading `git diff` text. A reformat, a\n\
             reordering, or a record moved between files is not a semantic change,\n\
             and a textual diff cannot say so (docs/16-change-protocol.md, 4).\n"
        }
        "change" => {
            "akr change begin --summary <text> [--kind <kind>] [--scope <scope>]\n\
             \x20                 [--primary <key>] [--related <key>]... [--note <text>]\n\
             \x20                 [--untracked-reason <text>]\n\
             akr change show\n\
             akr change status\n\
             akr change prepare --staged\n\
             akr change verify --staged\n\
             akr change abort\n\
             \n\
             A change transaction associates the commit you are about to make with the\n\
             AKR work it advances. It lives in this worktree's git directory, is never\n\
             committed, and is invisible to search and context: only the generated\n\
             commit message and its trailers are durable (D-032).\n\
             \n\
             `prepare` refuses a material code change that names neither a work record\n\
             nor --untracked-reason, refuses when several work records moved and none\n\
             was named primary, and records the staged tree so that a tree which moves\n\
             afterwards invalidates the preparation. `verify` runs the same checks and\n\
             writes nothing.\n\
             \n\
             KINDS\n\
             \x20   fix, feat, perf, refactor, test, docs, build, chore\n"
        }
        "export" => {
            "akr export search --out <dir>\n\
             \n\
             Writes the records search ranks -- every live revision, as the search\n\
             cache holds it -- as a DustRAG CEF corpus: corpus.toml, works.jsonl,\n\
             passages.jsonl, and akr-export.json mapping each passage back to its\n\
             key, revision, kind, state and title. corpus.toml's snapshot_id is the\n\
             ledger's source-graph hash, so a reader can tell when it is stale.\n\
             Secrets stay opaque tokens. Needs no git. A ranker built from this\n\
             orders records; it never authorises one.\n"
        }
        "git" => {
            "akr git message\n\
             akr git commit [-m <message>] [--trailer \"<Token>: <value>\"]\n\
             akr git log <record>\n\
             akr git install-hooks\n\
             \n\
             `message` prints the message generated from the prepared transaction and\n\
             the staged semantic delta; `commit` generates it and hands the index to\n\
             git. The durable AKR-to-git link is the commit trailers -- AKR-Change,\n\
             AKR-Work, AKR-Evidence, AKR-Graph, AKR-Tree -- which survive rebases and\n\
             cherry-picks and which `git log` finds. Generated views embed AKR-Graph\n\
             rather than an unknowable future commit hash. Evidence and verified work\n\
             that land in the same prepared commit are current together; genuinely\n\
             older evidence remains too old. `commit -m/--message` replaces the human\n\
             subject and body while retaining those generated trailers; repeat `-m`\n\
             to create separate paragraphs, as with Git. `--trailer \"Token: value\"`,\n\
             repeatable, appends a trailer after the generated ones -- attribution or\n\
             Signed-off-by, say -- so no amend is needed; AKR-* tokens are refused.\n\
             \n\
             `install-hooks` writes two-line wrappers around `akr git-hook`, so the\n\
             checks stay in the binary rather than becoming a second implementation.\n\
             Hooks live in the git directory, which is never cloned: run it once per\n\
             worktree, or the hooks are simply absent rather than failing.\n"
        }
        "git-hook" => {
            "akr git-hook <pre-commit|commit-msg>\n\
             \n\
             What an installed hook calls; not normally run by hand. `pre-commit` runs\n\
             the same verification as `akr change verify --staged` and refuses rather\n\
             than repairing, so a commit with no prepared change transaction is\n\
             rejected (AKR-C031). Hooks are a guardrail and are bypassable; CI remains\n\
             the final authority.\n\
             \n\
             Install them with `akr git install-hooks`.\n"
        }
        "ingest" => {
            "akr ingest preview <path> [--source-kind internal|external] [--tables rows|support]\n\
             \n\
             Candidate-oriented import of a Markdown source for manual review. Use `preview`
             first, `start` to persist, `mark` to add dispositions, and `apply` to
             execute staged operations.\n\
             \n\
             SUBCOMMANDS\n\
             \x20   preview --path <path>   extract candidates (no manifest written)\n\
             \x20   start <path>           create a new manifest and persist the source\n\
             \x20   show <ingest-id>       review candidates and summary\n\
             \x20   mark <ingest-id> <candidate-id> <disposition> ...\n\
             \x20   apply <ingest-id>      apply ready promotion actions\n\
             \x20   close <ingest-id>      finalize and stop accepting edits\n"
        }
        "propose" => {
            "akr propose <key> [--kind <kind>] [--title <text>] [--from <file>]\n\
             akr propose-many --from <file>\n\
             \n\
             Creates revision 1 of a new key in its class's initial state. An existing\n\
             key is an error: use `akr revise`.\n\
             \n\
             To create several connected records in one atomic pass (for example a\n\
             track and milestones linked by `part_of` or `after`), use\n\
             `akr propose-many --from <file>`.\n\
             \n\
             <key> is dot-delimited: namespace.topic.slug — the first segment must be a\n\
             namespace declared in .akr/project.akr. Every segment starts with a\n\
             lowercase letter and holds only lowercase letters, digits and single\n\
             hyphens: `evidence.sept-20-advice`, not `evidence.9-20-advice`.\n\
             \n\
             --from accepts an AKR slot-list fragment, not YAML, Markdown, or an\n\
             unlabelled prose paragraph. A work record looks like:\n\
             \n\
             \x20   intent \"\"\"\n\
             \x20       The work is to ...\n\
             \x20   \"\"\"\n\
             \x20   scope [ path \"src/a/**\", path \"src/b/**\" ]\n\
             \n\
             Every kind requires its prose slot (`intent` for work, `statement` for\n\
             most others), so a propose without --from is refused. Run\n\
             `akr explain <kind>` for the kind's required slots. More than one scope\n\
             term takes the brackets; `akr get` prints the list without them.\n\
             \n\
             FLAGS\n\
             \x20   --kind <kind>     one of the twelve kinds; optional when --from\n\
             \x20                     names a file whose record line declares one\n\
             \x20   --title <text>    the one-line label\n\
             \x20   --from <file>     a file holding an AKR slot-list fragment\n"
        }
        "propose-many" => {
            "akr propose-many --from <file>\n\
             \n\
             Creates revision 1 of several new keys in one atomic pipeline pass: all\n\
             records are parsed, lowered, and validated together before any file is\n\
             written, so forward or mutual references (`part_of`, `after`,\n\
             `depends_on`, `plan_of_record`, `implements`) between records in the\n\
             same batch resolve without sequential round-trips. Either every record\n\
             lands or none does.\n\
             \n\
             The file holds one or more `record <key>/1 : <kind> { ... }` blocks in\n\
             ordinary AKR syntax; the `akr 0.1` / `project` header may be omitted.\n\
             \n\
             FLAGS\n\
             \x20   --from <file>     a file holding one or more `record <key>/1 : <kind> { ... }` blocks\n"
        }
        "revise" => {
            "akr revise <key> [--from <file>] [--state <state>] [--title <text>]\n\
             \x20          [--in-place] [--disposition <child>=<outcome>[:<into>] ...]\n\
             \n\
             Creates revision n+1 by copying the head and applying edits; a sealed old\n\
             head is retired in the same atomic write. A proposed head is edited in\n\
             place instead. Revising a sealed planning head demands a disposition for\n\
             every unfinished part_of child, exactly as supersede does (D-017).\n\
             \n\
             FLAGS\n\
             \x20   --from <file>     a slot-list overlay; unmentioned slots stay on the head\n\
             \x20                     acceptance replaces the entire check set: include all checks\n\
             \x20   --state <state>   move along the class's lifecycle; also honoured from --from\n\
             \x20   --title <text>    replace the title\n\
             \x20   --in-place        force the in-place path; AKR-C032 on a sealed head\n\
             \x20   --disposition     <child>=<outcome>[:<into>]; repeatable\n"
        }
        "supersede" => {
            "akr supersede <old-key> [--with <new-key> [--from <file>] [--title <text>]]\n\
             \x20             [--disposition <child>=<outcome>[:<into>] ...]\n\
             \n\
             Replaces a record in one atomic write: the successor gains a pinned\n\
             `supersedes` edge and the old head moves to `superseded`. Requires a\n\
             disposition for every unfinished part_of child of a planning record\n\
             (D-017); the error lists the children it needs, so answer each one.\n\
             \n\
             Without --with, revision n+1 of <old-key> is the successor. With a\n\
             --with key that does not exist yet, --from and/or --title create it,\n\
             exactly as propose would, in the same write: the way to replace a\n\
             decision on the same topic (no AKR-R002 window) or a verified\n\
             observation or evidence record (no AKR-C032). An existing proposed\n\
             replacement is edited to carry the edge; a sealed one gains revision\n\
             n+1 with its body unchanged. Live references to the old head follow\n\
             onto the successor.\n\
             \n\
             FLAGS\n\
             \x20   --with <key>      the successor key; the same kind as <old-key>\n\
             \x20   --from <file>     the new successor's body (slot list or record)\n\
             \x20   --title <text>    the new successor's title\n\
             \x20   --disposition     <child>=<outcome>[:<into>]; repeatable\n\
             \n\
             Outcomes: completed, carried_forward (with :<into>), intentionally_dropped,\n\
             obsolete.\n"
        }
        "complete" => {
            "akr complete <key> [--partial] [--pass <id>[=<commit>] ...] [--check <id>=<evidence-ref> ...] [--signoff <id>[=<note>] ...] [--note <text>]\n\
             \n\
             Moves a milestone or work record to `completed`. Every acceptance check\n\
             must be satisfied unless `--partial` is given.\n\
             \n\
             --partial stamps supplied --pass / --check / --signoff results onto the\n\
             head without transitioning the record to `completed`, so incremental\n\
             verification is recorded as checks pass rather than reconstructed later.\n\
             --pass is for a `method command` check whose command you ran and saw pass:\n\
             the check records the commit itself (HEAD unless you name one) and no\n\
             evidence record is written (D-048). It is refused for a manual or\n\
             observational check.\n\
             --signoff is for a `method manual` check: it creates a `method manual`,\n\
             `result pass` evidence record carrying the signoff note (inline after `=`\n\
             or via `--note \"...\"`) and binds it to the check in one step.\n\
             --check cites an evidence record with result pass observed after the record\n\
             last changed (D-016) -- for a measurement, a captured artefact, or anything a\n\
             later reader will want to read. Evidence references are D-009 forms:\n\
             --check no-placeholder-assets=@sys.evidence.asset-audit/1\n\
             \n\
             Completing a milestone requires its plan of record to be retired first\n\
             (V-019): complete or abandon the plan, then complete the milestone.\n"
        }
        "trace" => {
            "akr trace <work-or-milestone-key> \"<why>\" [\"<why>\" ...]\n\
             \n\
             Appends reasoning steps to a work or milestone record's trace, in place (D-047).\n\
             No revision is minted and no acceptance check is put back in question, so it\n\
             is cheap to do as the work proceeds.\n\
             \n\
             One entry is one reason or one dead end: why this approach, what the code\n\
             as you found it forced, what you tried and dropped. Not what changed --\n\
             git has the diff. Aim for 25 words; an entry over 40 is refused\n\
             (AKR-T024). Explain in proportion to the expected impact of the change,\n\
             not its line count: more entries, never longer ones.\n\
             \n\
             `akr get <work-key>` shows each entry beside the commit that introduced it.\n\
             A choice that binds the project is a decision; a finding worth re-reading is\n\
             an observation.\n"
        }
        "abandon" => {
            "akr abandon <key> --reason <text>\n\
             \x20           [--disposition <child>=<outcome>[:<into>] ...]\n\
             \n\
             Moves a planning record to `abandoned`. Requires --reason, which lands in\n\
             the durable note slot and is rendered by the views, and a disposition for\n\
             every unfinished child, like supersede.\n"
        }
        "papercut" => {
            "akr papercut -m <agent> \"message\" [--about <subject>] [--namespace <ns>]\n\
             \x20                    [--observed-at <commit>]\n\
             akr papercut close <key> [--closed-at <YYYY-MM-DD>]\n\
             akr papercut reopen <key>\n\
             akr papercut reset [--projects <dir>] [--namespace <ns>] [--dry-run]\n\
             akr papercut collate [--projects <dir>] [--about <subject>]... [--all]\n\
             \x20                    [--namespace <ns>] [--dry-run] [--close-source]\n\
             \n\
             Logs a small friction hit while working — a tool call that missed and had\n\
             to be retried, a confusing setup step, a flaky command, a stale cache, a\n\
             misleading error, a non-obvious gotcha. One or two sentences: what you\n\
             were doing, what got in the way (a guess at the cause/fix is a bonus).\n\
             Log it proactively, in the moment; together these show where the project\n\
             needs sanding down (D-027).\n\
             \n\
             The message is the whole ceremony: the key, the commit, the author and\n\
             the date are filled in automatically, and the aggregate is rendered to\n\
             docs/generated/PAPERCUTS.md by `akr build`.\n\
             \n\
             --about says what the friction was *with*, when that is not this project:\n\
             `--about akr` on a papercut about AKR's own behaviour, hit while working\n\
             somewhere else. Absent means this project's own code or setup (D-033).\n\
             \n\
             `reopen` clears `closed_at` in a new revision when a papercut was closed\n\
             erroneously, preserving the closed revision in history.\n\
             \n\
             `collate` reads the live papercut heads of every workspace under a scan\n\
             directory (default: the siblings of the workspace root) and gathers those\n\
             not already absorbed into one master papercut record, whose collated slot\n\
             is the dedup set for the next run (D-030). Sister projects are read, never\n\
             written unless `--close-source` is explicitly passed. It absorbs the ones\n\
             aimed at this project by default; --about narrows to the subjects you name\n\
             and --all takes everything.\n\
             \n\
             --about is repeatable and ignores case and punctuation, because one tool\n\
             is not one name: the subject on a papercut is whatever the agent that\n\
             logged it typed, so `akr`, `AKR` and `akr-mcp` are three strings for work\n\
             you own. Whatever the filter leaves behind is reported broken down by\n\
             subject, with the count for each — that is the list to read your own\n\
             tool's other names out of. Nothing is ever dropped silently.\n\
             \n\
             --dry-run prints what would be absorbed and writes nothing. Worth doing\n\
             before --all: the scan is global and the record it produces is one big\n\
             one.\n\
             \n\
             The word `collate` alone is the subcommand, whatever other flags are\n\
             present. To log a papercut whose message really is that word, use `--`:\n\
             akr papercut -m claude -- collate\n\
             \n\
             FLAGS\n\
             \x20   -m, --agent <name>    required to log; who hit it (a model or harness name)\n\
             \x20   --about <subject>     what the friction was with, if not this project;\n\
             \x20                         repeatable, and the collate filter\n\
             \x20   --projects <dir>      collate: a directory of sibling workspaces to scan\n\
             \x20   --all                 collate: absorb every subject, not just this project's\n\
             \x20   --dry-run             collate: report what would be absorbed, write nothing\n\
             \x20   --namespace <ns>      where the key goes; defaults to where this project's\n\
             \x20                         papercuts already go\n"
        }
        "evidence" | "evidence add" => {
            "akr evidence add <key> --result pass|fail|inconclusive\n\
             \x20                   --method manual|command|observation\n\
             \x20                   [--command <text>] [--artifact <path>] [--capture <path>]\n\
             \x20                   [--summary <text>] [--title <text>] [--observed-at <commit>]\n\
             akr evidence add-many --from <file>\n\
             \n\
             Creates an evidence record. A `method command` check that simply passed\n\
             does not need one: `akr complete <key> --pass <check>` (D-048). Evidence is\n\
             for a measurement, a failure, an artefact, or a manual observation.\n\
             --summary says what was observed; without --title its opening words become\n\
             the title, and a summary that only repeats the title is not stored twice.\n\
              --capture streams a raw file into a summary with\n\
             SHA-256 and byte count; it requires --summary and stores no artifact\n\
             dependency. Raw captures may stay in scratch. Prefer this over committing\n\
             large captures. --observed-at defaults to HEAD and must be a\n\
             full 40-hex commit in the repository.\n\
             \n\
             There is deliberately no flag for what the evidence verifies (D-016): the\n\
             link is authored on the check (verified_by [ @key/n ]) or supplied to\n\
             `akr complete --check <id>=@key/n`.\n\
             \n\
             add-many writes several records in one pipeline pass: the ledger is\n\
             parsed, validated and formatted once, so a verification run that\n\
             produced six results costs one pass rather than six. Either all of them\n\
             land or none does. The file is an ordinary AKR fragment holding\n\
             `record <key>/1 : evidence { ... }` blocks — the same syntax and the\n\
             same parser as --from elsewhere, and the header may be omitted.\n\
             \n\
             FLAGS\n\
             \x20   --from <file>    add-many: the evidence records to write\n"
        }
        _ => return None,
    };
    Some(format!(
        "{text}\nGLOBAL FLAGS are listed by `akr --help`; they are accepted before or \
         after the command.\n"
    ))
}

/// The `--help` text.
#[must_use]
pub fn help() -> String {
    let mut out = String::from(
        "akr — a versioned project-knowledge ledger\n\
         \n\
         USAGE\n    \
             akr [GLOBAL FLAGS] <command> [COMMAND FLAGS] [ARGUMENTS]\n\
         \n\
         GLOBAL FLAGS\n\
         \x20   --dir <path>          where to look for the workspace (default: .)\n\
         \x20   --strict | --lenient  warnings are errors (default: --strict)\n\
         \x20   --format text|json    output form (default: text)\n\
         \x20   --at <commit>         resolve against this commit instead of HEAD\n\
         \x20   --today <date>        the date review_after is compared against\n\
         \x20   --no-rebuild          fail rather than rebuild the index\n\
         \x20   --quiet, -q           suppress progress lines\n\
         \x20   --version, -V         print the version\n\
         \x20   --help, -h            print this\n\
         \n\
         COMMANDS\n",
    );
    for (name, summary) in [
        (
            "secret",
            "local-only secret entries and opaque citations; put, get, resolve",
        ),
        ("init", "scaffold a workspace"),
        (
            "config",
            "read or edit project configuration; show, set, untracked, moved",
        ),
        ("fmt", "canonically format, or --check"),
        (
            "check",
            "run stages A-D; --review-clean, --views-current (alias: validate)",
        ),
        ("build", "run stages A-F: index, views, lock; --check"),
        ("view", "render one view to stdout"),
        ("get", "retrieve one record"),
        ("search", "full-text search (P7)"),
        (
            "export",
            "write the search projection as a DustRAG CEF corpus",
        ),
        ("start", "orient an ambiguous task to planning records"),
        ("context", "assemble a context bundle"),
        (
            "impact",
            "what rests on a record, or what a range invalidates",
        ),
        (
            "why-current",
            "explain a head resolution and a freshness verdict",
        ),
        ("why", "which records govern a file"),
        ("explain", "print a code, rule, or record-kind schema"),
        ("review-queue", "list the stale and at-risk records"),
        ("import", "draft proposed records from a legacy document"),
        (
            "ingest",
            "extract candidates from markdown and review dispositions",
        ),
        ("lock", "verify or rewrite akr.lock"),
        (
            "source",
            "immutable source library in sources/; add, search, get",
        ),
        ("diff", "the semantic delta of the staged ledger; --staged"),
        (
            "change",
            "the change transaction; begin, prepare, show, status, abort",
        ),
        ("git", "generate and make the commit; message, commit, log"),
        ("propose", "create a record; --kind, --title, --from"),
        (
            "propose-many",
            "create several connected records in one atomic pass; --from",
        ),
        (
            "revise",
            "create the next revision; --from, --state, --title",
        ),
        (
            "supersede",
            "replace a record; --disposition <child>=<outcome>[:<into>]",
        ),
        (
            "complete",
            "finish a milestone or work; --pass <id>, --check <id>=<evidence-ref>",
        ),
        ("trace", "append why to a work record, a line at a time"),
        ("abandon", "abandon a planning record; --reason is required"),
        (
            "papercut",
            "log a small friction, in the moment; -m <agent>",
        ),
        (
            "evidence add",
            "record what was observed; --result, --method",
        ),
        (
            "scratch",
            "the working directory nothing else empties; list, prune, keep",
        ),
        (
            "handoff",
            "hand work to another agent; session, worker, scout, advisor, result",
        ),
    ] {
        out.push_str(&format!("    {name:<16}{summary}\n"));
    }
    out.push_str("\nEXIT CODES\n    0 ok    1 diagnostics    2 usage    3 environment\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(args: &[&str]) -> Result<Invocation, UsageError> {
        let argv: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        parse(&argv)
    }

    #[test]
    fn start_and_context_accept_flag_or_positional_equivalently() {
        let s_flag = parse_strs(&["start", "--task", "renderer boundary", "--paths", "src/**"])
            .expect("flagged start");
        let s_pos = parse_strs(&["start", "--paths", "src/**", "renderer boundary"])
            .expect("positional start");
        assert_eq!(s_flag.command, s_pos.command);
        let s_both = parse_strs(&["start", "--task", "a", "b"]).expect_err("both rejected");
        assert_eq!(s_both.code, "AKR-C005");

        let c_flag = parse_strs(&["context", "--goal", "sys.milestone.m3-playable-day"])
            .expect("flagged context");
        let c_pos = parse_strs(&[
            "context",
            "--paths",
            "src/**",
            "sys.milestone.m3-playable-day",
        ])
        .expect("positional context");
        let c_bare =
            parse_strs(&["context", "sys.milestone.m3-playable-day"]).expect("bare context");
        assert_eq!(c_flag.command, c_bare.command);
        assert!(matches!(
            c_pos.command,
            Command::Context { ref goal, ref paths, .. }
            if goal == "sys.milestone.m3-playable-day"
                && paths == &[Glob::new("src/**")]
        ));
        let c_both =
            parse_strs(&["context", "--goal", "a.b.c", "d.e.f"]).expect_err("both rejected");
        assert_eq!(c_both.code, "AKR-C005");
    }

    #[test]
    fn paths_take_commas_and_reject_stray_positionals() {
        let sep = parse_strs(&[
            "context",
            "sys.milestone.m3-playable-day",
            "--paths",
            "sim/**",
            "--paths",
            "lege/**",
        ])
        .expect("repeated --paths");
        let comma = parse_strs(&[
            "context",
            "sys.milestone.m3-playable-day",
            "--paths",
            "sim/**,lege/**",
        ])
        .expect("comma --paths");
        assert_eq!(sep.command, comma.command);

        let stray = parse_strs(&[
            "context",
            "sys.milestone.m3-playable-day",
            "--paths",
            "sim/**",
            "lege/**",
        ])
        .expect_err("stray second positional");
        assert_eq!(stray.code, "AKR-C002");
    }

    #[test]
    fn usage_contracts_and_aliases_parse_without_a_workspace() {
        let help = help_for("propose").expect("propose help");
        assert!(help.contains("slot-list"), "{help}");
        assert!(help.contains("intent"), "{help}");

        for args in [
            vec!["--format", "json", "fmt", "--check"],
            vec!["--format", "json", "init"],
        ] {
            let err = parse_strs(&args).expect_err("json unsupported");
            assert_eq!(err.code, "AKR-C041");
        }

        let check = parse_strs(&["check", "--review-clean"]).expect("check");
        let validate = parse_strs(&["validate", "--review-clean"]).expect("validate");
        assert_eq!(check.command, validate.command);
        assert!(help_for("validate").is_some_and(|h| h.contains("akr validate")));

        let diff_err = parse_strs(&["diff"]).expect_err("diff requires --staged");
        assert_eq!(diff_err.code, "AKR-C003");
        assert!(diff_err.message.contains("--staged"));

        let s_pos = parse_strs(&["search", "playable day"]).expect("positional search");
        let s_flag = parse_strs(&["search", "--query", "playable day"]).expect("flagged search");
        assert_eq!(s_pos.command, s_flag.command);
        let s_both = parse_strs(&["search", "playable day", "--query", "other"]).expect_err("both");
        assert_eq!(s_both.code, "AKR-C005");

        for args in [vec!["propose-many"], vec!["evidence", "add-many"]] {
            let err = parse_strs(&args).expect_err("missing required option");
            assert_eq!(err.code, "AKR-C003");
        }
        assert!(matches!(
            parse_strs(&["evidence", "add", "sys.evidence.asset-audit"])
                .expect("parses before workspace check")
                .command,
            Command::EvidenceAdd { result: None, .. }
        ));
        let bad_cmd = parse_strs(&["chekc"]).expect_err("unknown command");
        assert_eq!(bad_cmd.code, "AKR-C001");
        let bad_flag = parse_strs(&["--bogus-flag", "check"]).expect_err("unknown flag");
        assert_eq!(bad_flag.code, "AKR-C002");
    }
}
