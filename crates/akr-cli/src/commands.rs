//! The read and build commands of `docs/07-cli.md` §6.
//!
//! Each returns its own text, its own JSON `result` object, and an [`Exit`]. Printing and
//! the envelope belong to `main`, so a command never has to know which form was asked for
//! until the last moment.

use crate::args::{Command, Profile};
use crate::session::{
    EnvError, Exit, GRAMMAR_VERSION, Session, TOOL_VERSION, VOCABULARY_VERSION, diagnostic_json,
    is_fatal, report,
};
use akr_core::context::{Request, assemble, render_json, render_text};
use akr_core::diagnostics::{Diagnostic, RuleId, Subject};
use akr_core::json::Value;
use akr_core::model::{Date, Kind, Reference, Relation, RevisionId};
use akr_core::render::{View, check_views_current, render, write_views};
use std::collections::BTreeSet;
use std::path::Path;

/// What a command produced.
pub struct Output {
    /// The human-readable form.
    pub text: String,
    /// The `result` object of the JSON envelope.
    pub result: Value,
    /// Diagnostics, already span-attached.
    pub diagnostics: Vec<Diagnostic>,
    /// The process exit status.
    pub exit: Exit,
    /// The commit the build resolved against, for the envelope.
    pub commit: Option<String>,
    /// The source-graph hash of the inputs, for the envelope.
    pub source_graph: String,
}

impl Output {
    fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            result: Value::Object(Vec::new()),
            diagnostics: Vec::new(),
            exit: Exit::Ok,
            commit: None,
            source_graph: String::new(),
        }
    }

    /// Text plus a JSON `result`, for sibling modules.
    pub(crate) fn plain(text: impl Into<String>, result: Value) -> Self {
        Self::text(text).with_result(result)
    }

    fn with_result(mut self, result: Value) -> Self {
        self.result = result;
        self
    }

    pub(crate) fn with_diagnostics(mut self, diagnostics: Vec<Diagnostic>, exit: Exit) -> Self {
        self.diagnostics = diagnostics;
        self.exit = exit;
        self
    }
}

/// Runs a command that needs no workspace.
///
/// # Errors
/// Never; the signature matches [`run`] so `main` can treat them alike.
pub fn run_standalone(
    command: &Command,
    dir: &std::path::Path,
) -> Option<Result<Output, EnvError>> {
    let resolve = |p: &std::path::Path| -> std::path::PathBuf {
        if p.is_relative() && dir != std::path::Path::new(".") {
            dir.join(p)
        } else {
            p.to_path_buf()
        }
    };
    match command {
        Command::Help => Some(Ok(Output::text(crate::args::help()))),
        Command::HelpFor { name } => Some(Ok(Output::text(
            crate::args::help_for(name).unwrap_or_else(crate::args::help),
        ))),
        Command::Version => Some(Ok(Output::text(format!("akr {TOOL_VERSION}\n")))),
        Command::Explain { subject } => Some(Ok(explain(subject))),
        Command::Init {
            project,
            namespaces,
            no_hooks,
        } => Some(crate::init::run(project.as_deref(), namespaces, !*no_hooks)),
        Command::GitMergeDriver {
            base,
            ours,
            theirs,
            path,
        } => Some(crate::change::merge_driver(
            &resolve(base),
            &resolve(ours),
            &resolve(theirs),
            path.as_deref(),
        )),
        Command::GitMergeRebuild {
            base,
            ours,
            theirs,
            path,
        } => Some(crate::change::merge_rebuild(
            &resolve(base),
            &resolve(ours),
            &resolve(theirs),
            path.as_deref(),
        )),
        _ => None,
    }
}

/// Runs a command against a loaded workspace.
///
/// # Errors
/// [`EnvError`] when the environment is unusable.
pub fn run(session: &mut Session, command: &Command) -> Result<Output, EnvError> {
    // A standalone command answers from the vocabulary tables and has no arm in
    // `dispatch`, so a caller that holds a session and routes one here used to reach an
    // `unreachable!` rather than the answer. Answering it is always correct: holding a
    // session does not change what `explain` or `--version` says.
    if let Some(answer) = run_standalone(command, &session.root) {
        return answer;
    }
    if command.needs_git_facts() {
        session.ensure_git_facts()?;
    }
    // The envelope's `commit` and `source_graph_hash` are properties of the build, not of
    // any one command, so they are filled in once here rather than by each command that
    // happens to remember.
    let mut output = dispatch(session, command)?;
    // Public reads never consult private storage. Only the dedicated secret surface
    // returns citation identities or explicitly requested local values.
    if !matches!(
        command,
        Command::SecretPut { .. }
            | Command::SecretGet { .. }
            | Command::SecretResolve { .. }
            | Command::Get {
                detail: crate::args::Detail::Canonical,
                ..
            }
    ) {
        output.text = akr_core::secrets::redact(&output.text);
        akr_core::secrets::redact_json(&mut output.result);
    }
    output.commit = session
        .inputs
        .commit
        .as_ref()
        .map(|c| c.as_str().to_owned());
    output.source_graph = session.source_graph();
    Ok(output)
}

fn dispatch(session: &mut Session, command: &Command) -> Result<Output, EnvError> {
    // All generic input-file routes stay on the public side of the boundary.
    match command {
        Command::ConfigSet { from }
        | Command::ProposeMany { from }
        | Command::EvidenceAddMany { from } => crate::secrets::public_input(&session.root, from)?,
        Command::Propose {
            from: Some(from), ..
        }
        | Command::Revise {
            from: Some(from), ..
        }
        | Command::Supersede {
            from: Some(from), ..
        } => crate::secrets::public_input(&session.root, from)?,
        Command::Fmt { paths, .. } => {
            for path in paths {
                crate::secrets::public_input(&session.root, path)?;
            }
        }
        Command::EvidenceAdd {
            artifact, capture, ..
        } => {
            for path in artifact.iter().chain(capture) {
                crate::secrets::public_input(&session.root, Path::new(path))?;
            }
        }
        _ => (),
    }
    match command {
        Command::SecretPut { from } => crate::secrets::put(session, from),
        Command::SecretGet { reference, reveal } => {
            crate::secrets::get(session, reference, *reveal)
        }
        Command::SecretResolve { from, reveal } => crate::secrets::resolve(session, from, *reveal),
        Command::ConfigShow => crate::config::show(session),
        Command::ConfigSet { from } => {
            let path = if from.is_absolute() {
                from.clone()
            } else {
                session.root.join(from)
            };
            let text = std::fs::read_to_string(&path).map_err(|error| {
                EnvError::new(
                    "AKR-C042",
                    format!("cannot read {}: {error}", path.display()),
                )
            })?;
            crate::config::edit(session, &akr_core::ops::ProjectEdit::Replace(text))
        }
        Command::ConfigUntracked { add, path } => crate::config::edit(
            session,
            &if *add {
                akr_core::ops::ProjectEdit::AddUntracked(path.clone())
            } else {
                akr_core::ops::ProjectEdit::RemoveUntracked(path.clone())
            },
        ),
        Command::ConfigMoved { add, from, to } => crate::config::edit(
            session,
            &if *add {
                akr_core::ops::ProjectEdit::AddMoved {
                    from: from.clone(),
                    to: to.clone().unwrap_or_default(),
                }
            } else {
                akr_core::ops::ProjectEdit::RemoveMoved { from: from.clone() }
            },
        ),
        Command::Check {
            scratch_clean,
            review_clean,
            views_current,
            limit,
            offset,
        } => check(
            session,
            *scratch_clean,
            *review_clean,
            *views_current,
            *limit,
            *offset,
        ),
        Command::HandoffCapsule {
            refresh,
            boundaries,
        } => crate::handoff::ops::capsule_show(session, *refresh, boundaries),
        Command::HandoffSessionBegin(request) => {
            crate::handoff::ops::session_begin(session, request)
        }
        Command::HandoffSessionShow => crate::handoff::ops::session_show(session),
        Command::HandoffSessionEnd => crate::handoff::ops::session_end(session),
        Command::HandoffCreate(request) => crate::handoff::ops::create(session, request),
        Command::HandoffList => crate::handoff::ops::list(session),
        Command::HandoffOpen { id, reveal } => crate::handoff::ops::open(session, id, *reveal),
        Command::HandoffExpand { id, section } => crate::handoff::ops::expand(session, id, section),
        Command::HandoffReveal { id } => crate::handoff::ops::reveal(session, id),
        Command::HandoffVerify { id } => crate::handoff::ops::verify(session, id),
        Command::HandoffDiscard { id } => crate::handoff::ops::discard(session, id),
        Command::HandoffResult(request) => crate::handoff::ops::file_result(session, request),
        Command::HandoffResults { packet } => {
            crate::handoff::ops::results(session, packet.as_deref())
        }
        Command::HandoffCoverage => crate::handoff::ops::coverage(session),
        Command::ScratchList => scratch_list(session),
        Command::ScratchPrune {
            older_than,
            dry_run,
        } => scratch_prune(session, *older_than, *dry_run),
        Command::ScratchKeep {
            name,
            reason,
            forget,
        } => scratch_keep(session, name, reason.as_deref(), *forget),
        Command::Build { check } => build(session, *check),
        Command::Fmt { check, paths } => crate::fmt::run(session, *check, paths),
        Command::View { name, local_only } => view(session, name, *local_only),
        Command::Get {
            reference,
            history,
            relations,
            detail,
        } => get(session, reference, *history, *relations, *detail),
        Command::WhyCurrent { reference } => why_current(session, reference),
        Command::Why { path, all, limit } => why(session, path, *all, *limit),
        Command::Impact {
            reference,
            git_diff,
        } => impact(session, reference.as_deref(), git_diff.as_deref()),
        Command::ReviewQueue {
            stale_only,
            at_risk_only,
            closure_only,
            kinds,
        } => review_queue(session, *stale_only, *at_risk_only, *closure_only, kinds),
        Command::Lock { check } => lock(session, *check),
        Command::Context {
            goal,
            paths,
            budget,
            section,
        } => {
            let paths = normalize_query_paths(paths, &session.root)?;
            context(session, goal, &paths, *budget, section.as_deref())
        }
        Command::Start {
            task,
            paths,
            budget,
        } => {
            let paths = normalize_query_paths(paths, &session.root)?;
            start(session, task, &paths, *budget)
        }
        Command::ExportSearch { out } => export_search(session, out),
        Command::Search {
            query,
            raw_fts,
            kinds,
            states,
            slot,
            limit,
            all,
        } => search(
            session,
            query,
            *raw_fts,
            kinds,
            states,
            slot.as_deref(),
            *limit,
            *all,
        ),
        Command::Import {
            path,
            namespace,
            tracking,
            dry_run,
        } => crate::import::run(
            session,
            path,
            namespace.as_deref(),
            tracking.as_deref(),
            *dry_run,
        ),
        Command::IngestPreview {
            path,
            source_kind,
            tables,
        } => crate::ingest::preview(session, path, source_kind, *tables),
        Command::IngestStart {
            path,
            source_kind,
            tables,
        } => crate::ingest::start(session, path, source_kind, *tables),
        Command::IngestShow {
            ingest_id,
            pending_only,
            limit,
        } => crate::ingest::show(session, ingest_id, *pending_only, *limit),
        Command::IngestMark {
            ingest_id,
            candidate_id,
            disposition,
            basis,
            target,
            promote_kind,
            promote_target,
            promote_attach,
            relations,
            note,
            base_version,
        } => crate::ingest::mark(
            session,
            ingest_id,
            candidate_id,
            disposition,
            basis,
            target.as_deref(),
            promote_kind,
            promote_target.as_ref(),
            *promote_attach,
            relations,
            note.as_deref(),
            *base_version,
        ),
        Command::IngestApply {
            ingest_id,
            base_version,
            dry_run,
        } => crate::ingest::apply(session, ingest_id, *base_version, *dry_run),
        Command::IngestClose {
            ingest_id,
            base_version,
        } => crate::ingest::close(session, ingest_id, *base_version),
        Command::SourceAdd {
            path,
            id,
            title,
            origin,
            observed_at,
            scope,
        } => crate::source::add(
            session,
            path,
            id.as_deref(),
            title.as_deref(),
            origin.as_deref(),
            observed_at.as_deref(),
            scope.as_deref(),
        ),
        Command::SourceList { all } => crate::source::list(session, *all),
        Command::SourceGet {
            id,
            whole,
            lines,
            section,
        } => crate::source::get(session, id, *whole, lines.as_deref(), section.as_deref()),
        #[cfg(feature = "fts5")]
        Command::SourceGetChunk { chunk, neighbors } => {
            crate::source::get_chunk(session, chunk, *neighbors)
        }
        #[cfg(feature = "fts5")]
        Command::SourceSearch {
            query,
            mode,
            documents,
            all_versions,
            limit,
        } => {
            let mode = match mode.as_str() {
                "literal" => akr_core::store::QueryMode::Literal,
                "fts" => akr_core::store::QueryMode::Fts,
                _ => akr_core::store::QueryMode::Text,
            };
            crate::source::search(session, query, mode, documents, *all_versions, *limit)
        }
        // `akr search` degrades the same way when the binary carries no FTS5, so the
        // source surface degrades with it rather than disappearing silently.
        #[cfg(not(feature = "fts5"))]
        Command::SourceGetChunk { .. } | Command::SourceSearch { .. } => Err(EnvError::new(
            "AKR-I022",
            "source search requires a full-text index; this binary was built without FTS5",
        )),
        Command::DiffStaged => crate::change::diff_staged(session),
        Command::ChangeBegin {
            kind,
            summary,
            scope,
            primary,
            related,
            note,
            untracked_reason,
            why,
        } => crate::change::begin(
            session,
            kind,
            summary,
            scope.as_deref(),
            primary.as_deref(),
            related,
            note.as_deref(),
            untracked_reason.as_deref(),
            why,
        ),
        Command::ChangeShow => crate::change::show(session),
        Command::ChangeAbort => crate::change::abort(session),
        Command::ChangePrepare { write } => crate::change::prepare(session, *write),
        Command::GitMessage => crate::change::message(session),
        Command::GitCommit { message, trailers } => {
            crate::change::commit(session, message.as_deref(), trailers)
        }
        Command::GitLog { reference } => crate::change::log(session, reference),
        Command::GitInstallHooks => crate::change::install_hooks(session),
        Command::GitMerge {
            branch,
            no_ff,
            no_commit,
            message,
        } => crate::change::merge_branch(session, branch, *no_ff, *no_commit, message.as_deref()),
        Command::GitMergeDriver { .. } | Command::GitMergeRebuild { .. } => {
            unreachable!("merge drivers are dispatched in run_standalone")
        }
        Command::GitHook { name } => crate::change::git_hook(session, name),
        Command::SourceVerify => crate::source::verify(session),
        Command::SourceSupersede {
            old_id,
            new_path,
            new_id,
        } => crate::source::supersede(session, old_id, new_path, new_id.as_deref()),
        Command::SourceStatus { id } => crate::source::status(session, id),
        Command::SourceDependents { id } => crate::source::dependents(session, id),
        Command::SourceFinalize {
            id,
            retain,
            context,
            remove_file,
            dry_run,
        } => crate::source::finalize(session, id, retain, context, *remove_file, *dry_run),
        Command::Propose { .. }
        | Command::ProposeMany { .. }
        | Command::Revise { .. }
        | Command::Supersede { .. }
        | Command::Complete { .. }
        | Command::Abandon { .. }
        | Command::Trace { .. }
        | Command::Papercut { .. }
        | Command::PapercutClose { .. }
        | Command::PapercutReopen { .. }
        | Command::PapercutReset { .. }
        | Command::PapercutCollate { .. }
        | Command::EvidenceAdd { .. }
        | Command::EvidenceAddMany { .. } => crate::write::run(session, command),
        Command::Help
        | Command::HelpFor { .. }
        | Command::Version
        | Command::Explain { .. }
        | Command::Init { .. } => {
            unreachable!("handled by run_standalone")
        }
    }
}

/// Normalizes `--paths` / MCP `paths` query arguments (`akr context`, `akr start`, and their
/// `knowledge.*` MCP equivalents, which are the same function called through
/// [`commands::run`](run)): native separators become `/`, and an absolute path inside the
/// repository becomes repo-root-relative. One call site for both surfaces, ahead of the one
/// place D-008 validation happens ([`akr_core::context::assemble`]), so the two never
/// disagree about what a `--paths`/`paths` argument means.
///
/// # Errors
/// [`EnvError`] `AKR-X013` when an absolute path does not lie inside `root`.
fn normalize_query_paths(
    paths: &[akr_core::model::Glob],
    root: &Path,
) -> Result<Vec<akr_core::model::Glob>, EnvError> {
    paths
        .iter()
        .map(|glob| {
            akr_core::model::normalize_query_path(glob.as_str(), root).map_err(|error| {
                EnvError::new("AKR-X013", format!("--paths {error}")).help(
                    "paths are matched against the repository; pass one inside it, relative or absolute",
                )
            })
        })
        .collect()
}

// -------------------------------------------------------------------------------------
// check
// -------------------------------------------------------------------------------------

// -------------------------------------------------------------------------------------
// `akr scratch` (D-036): the one directory nothing else empties
// -------------------------------------------------------------------------------------

/// The default age, in days, at which an unkept scratch entry may go.
const SCRATCH_DEFAULT_AGE: u64 = 14;

/// The build-fact line `akr check` prints for scratch.
///
/// A line rather than a diagnostic, and printed even when there is nothing to say, because
/// the whole problem is that scratch is invisible: an agent that never sees the directory
/// mentioned has no reason to believe it persists.
/// The build-fact line for scope paths git cannot answer for.
///
/// Not a diagnostic. An ignored path or a submodule may be exactly what the author
/// meant, so this reports rather than fails — but it does report, because staying silent
/// is what let 103 of them accumulate unseen across fifteen ledgers (V-102, D-024).
/// Whether any `.akr/` record file has uncommitted changes.
///
/// The discriminator between "this session has unsaved work" and "this repository ships
/// views that do not match its ledger". Best effort: when git cannot answer, the answer is
/// "committed", which keeps the stricter reading rather than silently softening the gate.
fn ledger_is_uncommitted(session: &Session) -> bool {
    session.repository.as_ref().is_some_and(|repository| {
        repository.working_tree_changes().is_ok_and(|changed| {
            changed
                .iter()
                .any(|path| path.starts_with(".akr/") && path.ends_with(".akr"))
        })
    })
}

/// The one-line view-currency fact for the default check's build-facts block.
///
/// Silent when the views are current, so the ordinary case stays quiet; otherwise it says
/// how many views are stale and which kind of stale, because the fix differs: a `tool:`
/// stamp needs a rebuild whenever convenient, a content difference needs one now.
fn views_fact(diagnostics: &[Diagnostic]) -> String {
    let stamp = diagnostics
        .iter()
        .filter(|d| d.code.as_str() == "AKR-E015")
        .count();
    let stale = diagnostics.len() - stamp;
    match (stale, stamp) {
        (0, 0) => String::new(),
        (0, n) => format!("    {n} view(s) carry an older `tool:` stamp — run `akr build`\n"),
        (n, 0) => format!("    {n} view(s) do not match the ledger — run `akr build`\n"),
        (n, m) => format!(
            "    {n} view(s) do not match the ledger, {m} carry an older `tool:` stamp \
             — run `akr build`\n"
        ),
    }
}

fn unverifiable_scope_fact(scopes: &[akr_core::freshness::UnverifiableScope]) -> String {
    use akr_core::freshness::UnverifiableReason;
    if scopes.is_empty() {
        return String::new();
    }
    // Counted per reason rather than by subtracting from the total: with three reasons a
    // subtraction silently files every new one under whichever arm it was written against.
    let count = |reason: UnverifiableReason| scopes.iter().filter(|s| s.reason == reason).count();
    let ignored = count(UnverifiableReason::Ignored);
    let submodule = count(UnverifiableReason::Submodule);
    let declared = count(UnverifiableReason::Declared);
    let records = scopes
        .iter()
        .map(|s| &s.id.key)
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    let mut parts = Vec::new();
    if ignored > 0 {
        parts.push(format!("{ignored} the repository ignores"));
    }
    if submodule > 0 {
        parts.push(format!("{submodule} inside a submodule"));
    }
    if declared > 0 {
        parts.push(format!("{declared} declared untracked in project.akr"));
    }
    // Named, not just counted. The staleness fact earns its one line by ending in
    // `see `akr review-queue``; this one has no such command, and a fact nobody can act
    // on decays into a number people stop reading — which is how these globs accumulated.
    // A few examples cost four lines and make it actionable; the rest are a count.
    const SHOWN: usize = 4;
    let mut text = format!(
        "    {} scope path(s) on {records} record(s) git cannot answer for — {} — so those scopes cannot be verified\n",
        scopes.len(),
        parts.join(", ")
    );
    for scope in scopes.iter().take(SHOWN) {
        text.push_str(&format!(
            "      {} — {:?}, {}\n",
            scope.id, scope.glob, scope.reason
        ));
    }
    if scopes.len() > SHOWN {
        text.push_str(&format!("      … and {} more\n", scopes.len() - SHOWN));
    }
    text
}

/// The build fact for a V-105 check that did not run, or nothing when it did.
///
/// V-105 searches tracked source at the commit that holds the loaded ledger, so a ledger
/// with uncommitted record edits, or one no commit contains, has nowhere to search from.
/// Until 0.6 that skip said nothing, and the same ledger exited 1 clean and 0 mid-edit
/// (akr.decision.a-check-says-what-it-looked-at).
fn recorded_commands_fact(session: &Session) -> String {
    if session.repository.is_none() || session.inputs.commit.is_some() {
        return String::new();
    }
    "    recorded commands were not checked against tracked source (V-105): no commit holds the ledger as loaded — commit the record files to include it\n".to_owned()
}

fn scratch_fact(scratch: &akr_core::scratch::Scratch) -> String {
    use akr_core::scratch::human_bytes;
    if !scratch.present {
        return "    no .agent/scratch — nothing to prune\n".to_owned();
    }
    let prunable: Vec<_> = scratch.prunable(SCRATCH_DEFAULT_AGE).collect();
    let kept = scratch.kept().count();
    let mut line = format!(
        "    {} of scratch in {} entries",
        human_bytes(scratch.total_bytes()),
        scratch.entries.len()
    );
    if kept > 0 {
        line.push_str(&format!(", {kept} kept"));
    }
    if prunable.is_empty() {
        line.push_str(" — nothing prunable\n");
    } else {
        line.push_str(&format!(
            " — {} in {} prunable, see `akr scratch prune`\n",
            human_bytes(prunable.iter().map(|entry| entry.bytes).sum()),
            prunable.len()
        ));
    }
    line
}

/// `AKR-G042`, raised only under `akr check --scratch-clean`.
fn scratch_clean_diagnostic(
    scratch: &akr_core::scratch::Scratch,
) -> Option<akr_core::diagnostics::Diagnostic> {
    use akr_core::scratch::human_bytes;
    let prunable: Vec<_> = scratch.prunable(SCRATCH_DEFAULT_AGE).collect();
    if prunable.is_empty() {
        return None;
    }
    Some(
        akr_core::diagnostics::Diagnostic {
            code: akr_core::diagnostics::Code::new("AKR-G042"),
            severity: akr_core::diagnostics::Severity::Error,
            rule: None,
            message: format!(
                "scratch holds {} in {} prunable {}",
                human_bytes(prunable.iter().map(|entry| entry.bytes).sum()),
                prunable.len(),
                if prunable.len() == 1 {
                    "entry"
                } else {
                    "entries"
                }
            ),
            primary: akr_core::diagnostics::Label::new(akr_core::diagnostics::Subject::Ledger),
            notes: Vec::new(),
            help: None,
        }
        .help(
            "run `akr scratch prune`, or `akr scratch keep <name> --reason <why>` for the \
             ones the next session needs",
        ),
    )
}

/// `akr scratch list`
fn scratch_list(session: &mut Session) -> Result<Output, EnvError> {
    use akr_core::scratch::human_bytes;
    let scratch = akr_core::scratch::scan(&session.root, std::time::SystemTime::now());
    if !scratch.present {
        return Ok(Output::plain(
            "no .agent/scratch in this workspace\n",
            Value::object(vec![
                ("present", Value::bool(false)),
                ("entries", Value::array(Vec::new())),
                ("total_bytes", Value::integer(0)),
            ]),
        ));
    }

    let mut text = format!(
        "{} in {} entries under .agent/scratch\n",
        human_bytes(scratch.total_bytes()),
        scratch.entries.len()
    );
    for entry in &scratch.entries {
        let mark = match &entry.kept {
            Some(reason) if reason.is_empty() => "  keep".to_owned(),
            Some(reason) => format!("  keep: {reason}"),
            None if entry.is_prunable(SCRATCH_DEFAULT_AGE) => "  prunable".to_owned(),
            None => String::new(),
        };
        text.push_str(&format!(
            "  {:>9}  {:>4}d  {}{}\n",
            human_bytes(entry.bytes),
            entry.age_days,
            entry.name,
            mark
        ));
    }
    for name in &scratch.stale_keeps {
        text.push_str(&format!(
            "  KEEP names {name:?}, which is no longer there\n"
        ));
    }

    let entries = Value::array(
        scratch
            .entries
            .iter()
            .map(|entry| {
                Value::object(vec![
                    ("name", Value::string(entry.name.clone())),
                    (
                        "bytes",
                        Value::integer(i64::try_from(entry.bytes).unwrap_or(i64::MAX)),
                    ),
                    (
                        "age_days",
                        Value::integer(i64::try_from(entry.age_days).unwrap_or(i64::MAX)),
                    ),
                    (
                        "kept",
                        entry
                            .kept
                            .as_ref()
                            .map_or(Value::Null, |reason| Value::string(reason.clone())),
                    ),
                    (
                        "prunable",
                        Value::bool(entry.is_prunable(SCRATCH_DEFAULT_AGE)),
                    ),
                ])
            })
            .collect(),
    );
    Ok(Output::plain(
        text,
        Value::object(vec![
            ("present", Value::bool(true)),
            ("entries", entries),
            (
                "total_bytes",
                Value::integer(i64::try_from(scratch.total_bytes()).unwrap_or(i64::MAX)),
            ),
            (
                "prunable_bytes",
                Value::integer(
                    i64::try_from(scratch.prunable_bytes(SCRATCH_DEFAULT_AGE)).unwrap_or(i64::MAX),
                ),
            ),
        ]),
    ))
}

/// `akr scratch prune [--older-than <days>] [--dry-run]`
///
/// Removes only what the scan called prunable: unkept, and untouched for at least the
/// threshold. Everything named in `KEEP` survives regardless, which is the whole point of
/// the marker — an agent running this at the end of a session must not be able to delete
/// the thing the next session was told to expect.
///
/// The same command retires live evidence citations of those entries, and of scratch
/// paths that are already gone, in one ledger write. The citation is detached before any
/// file is deleted: a refused write leaves the files where they are. `--dry-run` reports
/// both and writes nothing. An empty scratch directory whose citations are already
/// dangling is still a repair, not "nothing to prune".
fn scratch_prune(
    session: &mut Session,
    older_than: u64,
    dry_run: bool,
) -> Result<Output, EnvError> {
    use akr_core::scratch::human_bytes;
    let scratch = akr_core::scratch::scan(&session.root, std::time::SystemTime::now());
    let doomed: Vec<_> = scratch.prunable(older_than).cloned().collect();
    let doomed_names: BTreeSet<String> = doomed.iter().map(|entry| entry.name.clone()).collect();
    let plan = akr_core::ops::plan_scratch_detaches(&session.ledger, &session.root, &doomed_names);
    if doomed.is_empty() && plan.is_empty() {
        return Ok(Output::plain(
            format!("nothing to prune: no unkept entry is {older_than} days old or more\n"),
            Value::object(vec![
                ("pruned", Value::integer(0)),
                ("bytes", Value::integer(0)),
                ("detached", Value::integer(0)),
                ("dry_run", Value::bool(dry_run)),
            ]),
        ));
    }

    if dry_run {
        let mut text = String::new();
        let mut bytes = 0u64;
        for entry in &doomed {
            text.push_str(&format!(
                "would remove  {:>9}  {:>4}d  {}\n",
                human_bytes(entry.bytes),
                entry.age_days,
                entry.name
            ));
            bytes += entry.bytes;
        }
        if !doomed.is_empty() {
            text.push_str(&format!(
                "would free {} in {} entries\n",
                human_bytes(bytes),
                doomed.len()
            ));
        }
        if !plan.is_empty() {
            text.push_str(&format!(
                "would detach {} scratch citation{}\n",
                plan.len(),
                if plan.len() == 1 { "" } else { "s" }
            ));
            for item in &plan {
                text.push_str(&format!(
                    "  {}/{} -> /{}\n",
                    item.key, item.from_revision, item.to_revision
                ));
            }
        }
        return Ok(Output::plain(
            text,
            Value::object(vec![
                (
                    "pruned",
                    Value::integer(i64::try_from(doomed.len()).unwrap_or(0)),
                ),
                ("bytes", Value::integer(i64::try_from(bytes).unwrap_or(0))),
                (
                    "detached",
                    Value::integer(i64::try_from(plan.len()).unwrap_or(0)),
                ),
                ("dry_run", Value::bool(true)),
            ]),
        ));
    }

    // Detach first. Deleting first is how a ledger ends up citing files that are gone.
    let context = crate::write::context_of(session);
    let applied = match akr_core::ops::detach_scratch_citations(&context, &doomed_names) {
        Ok(applied) => applied,
        Err(refused) => return crate::write::render(session, Err(refused)),
    };

    let root = akr_core::scratch::dir(&session.root);
    let mut text = String::new();
    let mut removed = 0usize;
    let mut bytes = 0u64;
    for entry in &doomed {
        let path = root.join(&entry.name);
        let outcome = if entry.is_dir {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        match outcome {
            Ok(()) => {
                text.push_str(&format!(
                    "removed  {:>9}  {}\n",
                    human_bytes(entry.bytes),
                    entry.name
                ));
                removed += 1;
                bytes += entry.bytes;
            }
            // One locked file must not abandon the rest: report it and carry on, so the
            // command is worth running again rather than being all-or-nothing. The
            // citation is already detached, which is the state a later retry expects.
            Err(error) => text.push_str(&format!("kept  {}: {error}\n", entry.name)),
        }
    }
    if removed > 0 {
        text.push_str(&format!(
            "freed {} in {removed} entries\n",
            human_bytes(bytes)
        ));
    }

    let mut rendered = crate::write::render(session, Ok(applied))?;
    if !text.is_empty() {
        rendered.text.insert_str(0, &text);
    }
    Ok(rendered)
}

/// `akr scratch keep <name> --reason <text>` / `--forget`
fn scratch_keep(
    session: &mut Session,
    name: &str,
    reason: Option<&str>,
    forget: bool,
) -> Result<Output, EnvError> {
    let root = akr_core::scratch::dir(&session.root);
    let keep_path = akr_core::scratch::keep_path(&session.root);
    if !forget && !root.join(name).exists() {
        return Err(EnvError::new(
            "AKR-C042",
            format!("there is no {name:?} in .agent/scratch"),
        )
        .help("run `akr scratch list` to see what is there"));
    }
    let reason = match (forget, reason) {
        (true, _) => None,
        (false, Some(reason)) if !reason.trim().is_empty() => Some(reason.trim()),
        // A marker with no reason outlives whatever made it necessary, and the next person
        // has no way to judge it. This is the one piece of ceremony worth insisting on.
        (false, _) => {
            return Err(EnvError::new(
                "AKR-C003",
                "scratch keep requires --reason <text>: why the next session needs it",
            ));
        }
    };

    let existing = std::fs::read_to_string(&keep_path).unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    let mut replaced = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        let this = trimmed
            .split_once(char::is_whitespace)
            .map_or(trimmed, |(name, _)| name);
        if !trimmed.starts_with('#') && this == name {
            replaced = true;
            if let Some(reason) = reason {
                lines.push(format!("{name} {reason}"));
            }
            continue;
        }
        lines.push(line.to_owned());
    }
    if !replaced {
        if forget {
            return Err(EnvError::new(
                "AKR-C042",
                format!("KEEP does not name {name:?}"),
            ));
        }
        if lines.is_empty() {
            lines.push(
                "# Scratch entries the next session still needs, and why (D-036).".to_owned(),
            );
            lines.push("# One `<name> <reason>` per line. Anything not listed here is".to_owned());
            lines.push("# prunable once it goes untouched. Edit by hand freely.".to_owned());
        }
        lines.push(format!(
            "{name} {}",
            reason.expect("a reason was required above")
        ));
    }

    if let Some(parent) = keep_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| EnvError::new("AKR-C042", format!("cannot create .agent/scratch: {e}")))?;
    }
    let mut text = lines.join("\n");
    text.push('\n');
    std::fs::write(&keep_path, &text)
        .map_err(|e| EnvError::new("AKR-C042", format!("cannot write KEEP: {e}")))?;

    let message = if forget {
        format!("{name} is no longer kept; it prunes with everything else\n")
    } else {
        format!("{name} will survive `akr scratch prune`\n")
    };
    Ok(Output::plain(
        message,
        Value::object(vec![
            ("name", Value::string(name.to_owned())),
            ("kept", Value::bool(!forget)),
        ]),
    ))
}

pub(crate) fn check(
    session: &mut Session,
    scratch_clean: bool,
    review_clean: bool,
    views_current: bool,
    limit: Option<usize>,
    offset: usize,
) -> Result<Output, EnvError> {
    crate::secrets::ensure_untracked(session)?;
    session.attach_lock();
    let model = session.resolve();
    let mut diagnostics = session.diagnostics(&model);
    let queue = session.checked_review_queue();
    let scratch = akr_core::scratch::scan(&session.root, std::time::SystemTime::now());
    diagnostics.extend(queue.diagnostics.clone());

    // Immutable source library verification (AKR-S021).
    for diag in akr_core::source::verify_catalog(&session.root) {
        diagnostics.push(akr_core::diagnostics::Diagnostic {
            code: akr_core::diagnostics::Code::new("AKR-S021"),
            severity: akr_core::diagnostics::Severity::Error,
            rule: None,
            message: diag.to_string(),
            primary: akr_core::diagnostics::Label::new(akr_core::diagnostics::Subject::Ledger),
            notes: Vec::new(),
            help: None,
        });
    }
    diagnostics.extend(citation_diagnostics(session));

    let mut text = String::new();
    text.push_str(&format!("akr check — {}\n", session.ledger.project.name));
    text.push_str(&summary_lines(session, &model));
    text.push('\n');

    // View currency is part of every check, not an opt-in (A1/A2). `akr check` reporting
    // "no diagnostics" on a workspace whose committed views do not match its ledger was
    // the single most common defect in a 2026-09 sweep of fifteen workspaces: ten were
    // shipping mismatched views and every one of them passed a plain check. The two
    // causes are separated by severity, not by flag — a `tool:`-only difference is
    // AKR-E015 (warning, never fatal), anything else is AKR-E011/E012 (error). `--views-
    // current` now selects the per-view stage-F REPORT; it no longer decides whether the
    // comparison happens, because a gate you have to remember to ask for is not a gate.
    //
    // A ledger with no records owes no projections. `akr init` scaffolds a workspace and
    // tells the reader to write a record next; greeting them with seven missing-view
    // errors before they have written anything would make a correct scaffold look broken.
    // Views become owed at the first record, which is also the first moment a view could
    // say anything.
    let freshness = session.freshness(&queue);
    let context = akr_core::render::RenderContext::new(&model, &freshness);
    let mut view_diagnostics = if counts_of(session, &model).records == 0 {
        Vec::new()
    } else {
        check_views_relative(session, context)?
    };

    // An agent that has just written a record has stale views BY CONSTRUCTION, and has not
    // reached the point in its session where it would rebuild. Failing here would make
    // "akr check is clean" unreachable mid-task and leave the same two bad ways out that
    // AKR-G004 was exempted for: rebuild prematurely, or drop to --lenient and lose every
    // other signal. So while the ledger itself is uncommitted, a stale view is AKR-E016 at
    // warning severity — you have unsaved work — rather than AKR-E011/E012.
    //
    // A COMMITTED ledger whose committed views do not match it is the defect A1 is about,
    // and stays a hard error. `akr build --check` is unaffected either way: it is the CI
    // gate of D-025 and reports the difference regardless of what is committed.
    if ledger_is_uncommitted(session) {
        for diagnostic in &mut view_diagnostics {
            if matches!(diagnostic.code.as_str(), "AKR-E011" | "AKR-E012") {
                diagnostic.code = akr_core::diagnostics::Code::new("AKR-E016");
                diagnostic.severity = akr_core::diagnostics::Severity::Warning;
                // Say WHICH of the two situations this is. A reader who cannot tell
                // "behind my own unsaved edits" from "this repository ships views that do
                // not match its ledger" has been told nothing useful.
                if let akr_core::diagnostics::Subject::File(path) = &diagnostic.primary.subject {
                    diagnostic.message =
                        format!("{path} is behind uncommitted ledger changes in the working tree");
                }
                diagnostic.help = Some(
                    "run `akr build` before committing; until then the views describe the \
                     ledger as it was last built, not as it stands"
                        .to_owned(),
                );
            }
        }
    }

    if views_current {
        text.push_str("  stages A-D                                 ok\n");
        text.push_str(&format!(
            "  stage F  emit (in memory)   {} views        {}\n",
            View::ALL.len(),
            if view_diagnostics.is_empty() {
                "ok"
            } else {
                "FAILED"
            }
        ));
        for &view in View::ALL {
            let state = if view_diagnostics
                .iter()
                .any(|d| d.message.contains(view.file_name()))
            {
                "DIFFERS"
            } else {
                "current"
            };
            text.push_str(&format!("    {:<24} {state}\n", view.file_name()));
        }
    } else {
        text.push_str(&stage_lines(session, &model));
        text.push('\n');
        text.push_str(&resolve_detail(session, &model));
        text.push('\n');
        text.push_str("  build facts (not diagnostics):\n");
        text.push_str(&format!(
            "    {} records stale, {} at risk — see `akr review-queue`\n",
            queue.stale.len(),
            queue.at_risk.len()
        ));
        text.push_str(&scratch_fact(&scratch));
        text.push_str(&recorded_commands_fact(session));
        text.push_str(&unverifiable_scope_fact(&session.unverifiable_scopes()));
        text.push_str(&retired_kinds_fact(&model));
        let missing = crate::init::missing_gitignore_entries(&session.root);
        if !missing.is_empty() {
            text.push_str(&format!(
                "    .gitignore is missing {} entry(ies) `akr init` now writes: {} — add them, or these paths accumulate untracked\n",
                missing.len(),
                missing.join(", ")
            ));
        }
        text.push_str(&views_fact(&view_diagnostics));
    }

    diagnostics.extend(view_diagnostics);

    // V-105: a recorded command that names a test which no longer exists (AKR-G024) or
    // whose exit status cannot be trusted (AKR-G025). Always run against HEAD
    // (`session.commit`) even when `.akr/` has uncommitted edits so V-105 is never
    // silently skipped mid-session.
    if let (Some(repository), Some(head)) = (session.repository.as_ref(), session.commit.as_ref()) {
        let cache = akr_core::cache::FactCache::new(&session.akr_dir);
        match akr_core::gate::phantom_command_tokens(
            &session.ledger,
            repository,
            head,
            Some(&cache),
        ) {
            Ok(gate_diagnostics) => diagnostics.extend(gate_diagnostics),
            // A check may not silently skip (akr.decision.a-check-says-what-it-looked-at).
            Err(error) => diagnostics.push(
                Diagnostic::warning(
                    akr_core::git::codes::G001,
                    akr_core::diagnostics::RuleId(105),
                    akr_core::diagnostics::Subject::Ledger,
                    format!(
                        "recorded commands could not be checked against tracked source: {error}"
                    ),
                )
                .help("V-105 did not run; the rest of this check is unaffected"),
            ),
        }
    }

    // Scratch is a fact about the working tree, never a ledger contradiction, so it is
    // reported always and fails only when asked — exactly the shape `--review-clean` has
    // for staleness (D-024, D-036).
    if scratch_clean && let Some(diagnostic) = scratch_clean_diagnostic(&scratch) {
        diagnostics.push(diagnostic);
    }

    if review_clean && let Some(diagnostic) = queue.review_clean_diagnostic() {
        let mut diagnostic = diagnostic;
        // Point at the first stale record, so the caret lands on something actionable.
        if let Some(first) = queue.stale.first() {
            diagnostic.primary.subject = akr_core::diagnostics::Subject::Revision(first.id.clone());
            diagnostic.primary.message = Some(format!(
                "stale: {}",
                cause_text(&first.cause, session.today)
            ));
            session.spans.attach(&mut diagnostic);
        }
        diagnostics.push(diagnostic);
    }

    diagnostics.sort_by_key(Diagnostic::sort_key);
    let total_diagnostics = diagnostics.len();
    let fatal = diagnostics
        .iter()
        .filter(|d| is_fatal(d, session.global.profile))
        .count();
    let exit = if fatal > 0 {
        Exit::Diagnostics
    } else {
        Exit::Ok
    };

    let paged: Vec<Diagnostic> = match limit {
        Some(n) => diagnostics.iter().skip(offset).take(n).cloned().collect(),
        None if offset > 0 => diagnostics.iter().skip(offset).cloned().collect(),
        None => diagnostics.clone(),
    };
    let returned = paged.len();
    let next_offset = offset.saturating_add(returned);
    let has_more = next_offset < total_diagnostics;

    text.push('\n');
    if total_diagnostics == 0 {
        text.push_str("no diagnostics\n");
    } else {
        let (rendered, _) = report(&paged, &session.sources, session.global.profile);
        text.push_str(&rendered);
        if limit.is_some() || offset > 0 {
            text.push_str(&format!(
                "showing {returned} of {total_diagnostics} diagnostic(s) (offset {offset}{})\n",
                if has_more {
                    format!(", next: --offset {next_offset}")
                } else {
                    String::new()
                }
            ));
        }
    }

    let counts = counts_of(session, &model);
    let mut result_fields = vec![
        ("records", Value::integer(counts.records as i64)),
        ("revisions", Value::integer(counts.revisions as i64)),
        ("files", Value::integer(counts.files as i64)),
        ("references", Value::integer(counts.references as i64)),
        ("heads", Value::integer(counts.heads as i64)),
        (
            "checks",
            Value::object(vec![
                ("total", Value::integer(counts.checks as i64)),
                ("satisfied", Value::integer(counts.satisfied as i64)),
            ]),
        ),
        ("stale", Value::integer(queue.stale.len() as i64)),
        ("at_risk", Value::integer(queue.at_risk.len() as i64)),
    ];
    if limit.is_some() || offset > 0 {
        result_fields.push((
            "diagnostics_total",
            Value::integer(total_diagnostics as i64),
        ));
        result_fields.push(("diagnostics_returned", Value::integer(returned as i64)));
        result_fields.push(("diagnostics_offset", Value::integer(offset as i64)));
        result_fields.push(("has_more", Value::bool(has_more)));
        result_fields.push((
            "next_offset",
            if has_more {
                Value::integer(next_offset as i64)
            } else {
                Value::Null
            },
        ));
    }
    let result = Value::object(result_fields);

    Ok(Output::text(text)
        .with_result(result)
        .with_diagnostics(paged, exit))
}

struct Counts {
    records: usize,
    revisions: usize,
    files: usize,
    references: usize,
    heads: usize,
    checks: usize,
    satisfied: usize,
}

fn check_views_relative(
    session: &Session,
    context: akr_core::render::RenderContext<'_>,
) -> Result<Vec<akr_core::diagnostics::Diagnostic>, EnvError> {
    let mut diagnostics = check_views_current(&session.view_dir(), context)
        .map_err(|e| EnvError::new("AKR-E001", format!("cannot read the view directory: {e}")))?;
    let root_prefix = format!("{}/", session.root.to_string_lossy().replace('\\', "/"));
    for diagnostic in &mut diagnostics {
        if let akr_core::diagnostics::Subject::File(path) = &mut diagnostic.primary.subject
            && let Some(rel) = path.strip_prefix(&root_prefix)
        {
            let rel = rel.to_owned();
            diagnostic.message = diagnostic.message.replace(path.as_str(), &rel);
            *path = rel;
        }
    }
    Ok(diagnostics)
}

fn counts_of(session: &Session, model: &akr_core::resolve::ResolvedModel<'_>) -> Counts {
    Counts {
        records: session.ledger.keys().len(),
        revisions: session.ledger.records().len(),
        // Source files only. The lock is build output, not input, and the lock's own
        // `source` list is the count this has to agree with (`spec/akr-lock.md` §2).
        files: session.inputs.sources.len(),
        references: model.edges.len(),
        heads: model.heads.len(),
        checks: model.acceptance.len(),
        satisfied: model
            .acceptance
            .iter()
            .filter(|v| v.verdict.is_satisfied())
            .count(),
    }
}

/// Whether a diagnostic is about the lock being out of date rather than about the ledger.
fn is_lock_currency(diagnostic: &Diagnostic) -> bool {
    matches!(
        diagnostic.code.as_str(),
        "AKR-R051" | "AKR-R052" | "AKR-R053"
    )
}

fn summary_lines(session: &Session, model: &akr_core::resolve::ResolvedModel<'_>) -> String {
    let counts = counts_of(session, model);
    let commit = session
        .inputs
        .commit
        .as_ref()
        .map_or_else(|| "(none)".to_owned(), |c| c.as_str()[..8].to_owned());
    format!(
        "  {} records, {} revisions, {} files\n  commit {commit}, grammar {GRAMMAR_VERSION}, \
         vocabulary {VOCABULARY_VERSION}, today {}\n",
        counts.records, counts.revisions, counts.files, session.today
    )
}

fn stage_lines(session: &Session, model: &akr_core::resolve::ResolvedModel<'_>) -> String {
    let counts = counts_of(session, model);
    let mark = |bad: bool| if bad { "FAILED" } else { "ok" };
    let parse_failed = !session.parse_diagnostics.is_empty();
    let stage_failed = |stage: akr_core::diagnostics::Stage| {
        model
            .diagnostics
            .iter()
            .any(|d| d.code.stage() == Some(stage))
    };
    format!(
        "  stage A  parse          {:>2} revisions       {}\n\
         \x20 stage B  type-check     {:>2} revisions       {}\n\
         \x20 stage C  link          {:>3} references      {}\n\
         \x20 stage D  resolve        {:>2} heads           {}\n",
        counts.revisions,
        mark(parse_failed),
        counts.revisions,
        mark(stage_failed(akr_core::diagnostics::Stage::Type)),
        counts.references,
        mark(stage_failed(akr_core::diagnostics::Stage::Link)),
        counts.heads,
        mark(stage_failed(akr_core::diagnostics::Stage::Resolve)),
    )
}

fn resolve_detail(session: &Session, model: &akr_core::resolve::ResolvedModel<'_>) -> String {
    let ledger = &session.ledger;
    let live_heads = model
        .heads
        .values()
        .filter(|id| ledger.get(id).is_some_and(akr_core::model::Record::is_live))
        .count();
    let chain_heads = model.heads.len() - live_heads;

    let chains: Vec<String> = model
        .supersession
        .iter()
        .filter(|(_, chain)| chain.len() > 1)
        .map(|(key, _)| key.to_string())
        .collect();

    let unfinished: usize = ledger.records().iter().map(|r| r.dispositions.len()).sum();

    let topics: BTreeSet<String> = ledger
        .records()
        .iter()
        .filter(|r| r.is_live())
        .filter_map(|r| r.topic.as_ref().map(ToString::to_string))
        .collect();

    let plans_live = ledger
        .records()
        .iter()
        .filter(|r| r.is_live() && !r.targets(Relation::PlanOfRecord).is_empty())
        .count();
    let plans_total = ledger
        .records()
        .iter()
        .filter(|r| !r.targets(Relation::PlanOfRecord).is_empty())
        .count();

    let sealed = ledger.records().iter().filter(|r| r.is_sealed()).count();
    let matched = ledger
        .facts
        .seals
        .values()
        .filter(|fact| match (&fact.recorded, &fact.computed) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        })
        .count();

    let contradictions: usize = ledger
        .records()
        .iter()
        .map(|r| r.targets(Relation::Contradicts).len())
        .sum();
    let acknowledged: usize = ledger
        .records()
        .iter()
        .filter(|r| r.acknowledged && !r.targets(Relation::Contradicts).is_empty())
        .count();

    let counts = counts_of(session, model);
    let mut out = String::from("  resolve detail\n");
    out.push_str(&format!(
        "    heads                        {live_heads} live, {chain_heads} resolved by supersession chain\n"
    ));
    out.push_str(&format!(
        "    supersession chains          {:>2} ({})\n",
        chains.len(),
        wrap_list(&chains, 37)
    ));
    out.push_str(&format!(
        "    dispositions checked          {unfinished} unfinished children, {unfinished} dispositioned\n"
    ));
    out.push_str(&format!(
        "    topics                        {} on live records, no overlapping pair\n",
        topics.len()
    ));
    out.push_str(&format!(
        "    plan_of_record                {plans_live} live, {} superseded\n",
        plans_total - plans_live
    ));
    out.push_str(&format!(
        "    acceptance                    {} checks, {} satisfied\n",
        counts.checks, counts.satisfied
    ));
    out.push_str(&format!(
        "    sealed revisions             {sealed} hashed, {matched} match akr.lock\n"
    ));
    out.push_str(&format!(
        "    contradictions                {contradictions} declared, {acknowledged} acknowledged\n"
    ));
    out
}

/// Wraps a comma-separated list, continuing under the opening parenthesis.
fn wrap_list(items: &[String], indent: usize) -> String {
    let joined = items.join(", ");
    if joined.len() <= 40 {
        return joined;
    }
    let pad = " ".repeat(indent);
    items.join(&format!(",\n{pad}"))
}

fn cause_text(cause: &akr_core::freshness::StaleCause, today: Date) -> String {
    match cause {
        akr_core::freshness::StaleCause::Watch { glob, commit, .. } => format!(
            "watches {:?} matched by {}",
            glob.as_str(),
            &commit.as_str()[..8]
        ),
        akr_core::freshness::StaleCause::ReviewAfter { date } => {
            let days = days_between(*date, today);
            format!("review_after {date} passed {days} days ago")
        }
    }
}

/// Whole days from `from` to `to`, proleptic Gregorian.
///
/// Hand-rolled because the tool has no dependencies (`docs/13-implementation-roadmap.md`
/// §4) and because a day count is the whole of the calendar arithmetic AKR needs.
fn days_between(from: Date, to: Date) -> i64 {
    days_from_civil(to) - days_from_civil(from)
}

/// Howard Hinnant's `days_from_civil`, the inverse of the one in `session.rs`.
fn days_from_civil(date: Date) -> i64 {
    let y = i64::from(date.year) - i64::from(date.month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(date.month);
    let d = i64::from(date.day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

// -------------------------------------------------------------------------------------
// build
// -------------------------------------------------------------------------------------

pub(crate) fn build(session: &mut Session, check: bool) -> Result<Output, EnvError> {
    crate::secrets::ensure_untracked(session)?;
    session.attach_lock();
    let model = session.resolve();
    let mut diagnostics = session.diagnostics(&model);
    let queue = session.review_queue();
    let lock_path = session.akr_dir.join("akr.lock");
    let lock = model.to_lock();
    let rendered = lock.render();
    let lock_changed = std::fs::read_to_string(&lock_path).ok().as_deref() != Some(&rendered);

    if check {
        let lock_changed = session
            .lock_text
            .as_deref()
            .and_then(|text| akr_core::lock::Lock::parse(text).ok())
            .is_none_or(|recorded| !recorded.currency_mismatches(&lock).is_empty());
        let mut text = String::new();
        text.push_str(&format!(
            "akr build --check — {}\n",
            session.ledger.project.name
        ));
        text.push_str(&summary_lines(session, &model));
        text.push('\n');
        text.push_str(&stage_lines(session, &model));
        text.push('\n');
        text.push_str(&resolve_detail(session, &model));
        text.push('\n');
        text.push_str("  build facts (not diagnostics):\n");
        text.push_str(&format!(
            "    {} records stale, {} at risk (see akr review-queue)\n",
            queue.stale.len(),
            queue.at_risk.len()
        ));

        let freshness = session.freshness(&queue);
        let context = akr_core::render::RenderContext::new(&model, &freshness);
        let view_diagnostics = check_views_relative(session, context)?;
        let views_current = view_diagnostics.is_empty();
        text.push_str(&format!(
            "  stage E  emit (in memory)      {} views        {}\n",
            View::ALL.len(),
            if views_current { "ok" } else { "FAILED" }
        ));
        for &view in View::ALL {
            let state = if view_diagnostics
                .iter()
                .any(|d| d.message.contains(view.file_name()))
            {
                "DIFFERS"
            } else {
                "current"
            };
            text.push_str(&format!("    {:<24} {state}\n", view.file_name()));
        }
        diagnostics.extend(view_diagnostics);

        diagnostics.extend(build_lock_check_diagnostics(session, &lock));

        let index_inputs = akr_core::store::IndexInputs {
            model: &model,
            queue: &queue,
            spans: &session.spans,
            diagnostics: &diagnostics,
            today: &session.today.to_string(),
        };
        let index_path = temporary_index_path();
        let index = match akr_core::store::build(&index_path, &index_inputs) {
            Ok(stats) => {
                text.push_str(&format!(
                    "  stage F  index (in memory)   {} revisions, {} indexed    ok\n",
                    stats.revisions, stats.indexed
                ));
                Some(stats)
            }
            Err(error) => {
                text.push_str("  stage F  index (in memory)   FAILED\n");
                diagnostics.push(error.diagnostic());
                None
            }
        };
        let _ = std::fs::remove_file(&index_path);

        text.push_str(&format!(
            "  lock check                   {}\n",
            if lock_changed { "changed" } else { "current" }
        ));

        diagnostics.sort_by_key(Diagnostic::sort_key);
        let fatal = diagnostics
            .iter()
            .filter(|d| is_fatal(d, session.global.profile))
            .count();

        if diagnostics.is_empty() {
            text.push_str("no diagnostics\n");
        } else {
            let (rendered, _) = report(&diagnostics, &session.sources, session.global.profile);
            text.push_str(&rendered);
        }

        let result = Value::object(vec![
            ("check", Value::bool(true)),
            ("views_written", Value::integer(0)),
            ("views_current", Value::bool(views_current)),
            ("lock_changed", Value::bool(lock_changed)),
            (
                "indexed",
                Value::integer(index.map_or(0, |s| s.revisions as i64)),
            ),
            ("stale", Value::integer(queue.stale.len() as i64)),
            ("at_risk", Value::integer(queue.at_risk.len() as i64)),
        ]);
        let exit = if fatal > 0 {
            Exit::Diagnostics
        } else {
            Exit::Ok
        };
        return Ok(Output::text(text)
            .with_result(result)
            .with_diagnostics(diagnostics, exit));
    }

    // Only lock-currency diagnostics are excluded from the halt decision when the command is
    // expected to write the lock; here, every error must stop the check.
    let filtered: Vec<_> = diagnostics
        .iter()
        .filter(|d| !is_lock_currency(d))
        .cloned()
        .collect();
    let fatal = filtered
        .iter()
        .filter(|d| is_fatal(d, session.global.profile))
        .count();
    if fatal > 0 {
        let (mut rendered, _) = report(&filtered, &session.sources, session.global.profile);
        // Per-record degradation (`@akr.work.per-record-build-degradation/1`): when the
        // ledger parsed cleanly and only record-level diagnostics failed, still refresh
        // the generated views so one unrelated broken record (e.g. a gone scratch
        // citation or stale V-020) does not halt every view. `akr.lock` and the cache are
        // deliberately NOT updated so an invalid ledger is never certified clean.
        if session.parse_diagnostics.is_empty() {
            let freshness = session.freshness(&queue);
            let context = akr_core::render::RenderContext::new(&model, &freshness);
            if let Ok(written) = write_views(&session.view_dir(), context) {
                rendered.push_str(&format!(
                    "degraded build: wrote docs/generated/ ({} views, {} changed) despite {fatal} fatal diagnostic(s); akr.lock not updated\n",
                    View::ALL.len(),
                    written.len()
                ));
            }
        }
        return Ok(Output::text(rendered).with_diagnostics(filtered, Exit::Diagnostics));
    }

    let freshness = session.freshness(&queue);
    let context = akr_core::render::RenderContext::new(&model, &freshness);
    let written = write_views(&session.view_dir(), context)
        .map_err(|e| EnvError::new("AKR-E001", format!("cannot write views: {e}")))?;

    if lock_changed {
        std::fs::write(&lock_path, &rendered)
            .map_err(|e| EnvError::new("AKR-C042", format!("cannot write akr.lock: {e}")))?;
    }

    let counts = counts_of(session, &model);
    let mut text = String::new();
    text.push_str(&format!(
        "parsed {} revisions in {} files\n",
        counts.revisions, counts.files
    ));
    text.push_str(&format!(
        "resolved {} heads, {} superseded revisions\n",
        counts.heads,
        counts.revisions - counts.heads
    ));
    text.push_str(&format!(
        "{} stale records, {} at risk (see akr review-queue)\n",
        queue.stale.len(),
        queue.at_risk.len()
    ));
    text.push_str(&format!(
        "wrote docs/generated/ ({} views, {} changed)\n",
        View::ALL.len(),
        written.len()
    ));
    text.push_str(if lock_changed {
        "wrote .akr/akr.lock\n"
    } else {
        "akr.lock unchanged\n"
    });

    // Stage E, last: the cache is derived from everything above it, so a build that failed
    // earlier never gets as far as writing one (`docs/06-compiler-pipeline.md` §7).
    let index = index_build(session, &model, &queue, &diagnostics)?;
    search_index_build(session)?;
    match index {
        Some(stats) if stats.rebuilt => text.push_str(&format!(
            "indexed {} revisions ({} full-text)\n",
            stats.revisions, stats.indexed
        )),
        Some(_) => text.push_str("index cache current\n"),
        None => text.push_str("index cache not written (--no-rebuild)\n"),
    }

    // The source library's own generation, synced beside the record cache and never with
    // it (D-031). Silent when there is no catalog: most workspaces register no sources.
    #[cfg(feature = "fts5")]
    let source_index = source_index_build(session)?;
    #[cfg(feature = "fts5")]
    match source_index {
        Some(stats) if stats.added > 0 || stats.removed > 0 || stats.rebuilt => {
            text.push_str(&format!(
                "chunked {} source documents into {} chunks ({} added, {} removed)\n",
                stats.documents, stats.chunks, stats.added, stats.removed
            ));
        }
        Some(stats) if stats.documents > 0 => text.push_str("source index current\n"),
        _ => {}
    }

    let result = Value::object(vec![
        ("check", Value::bool(false)),
        ("views_written", Value::integer(written.len() as i64)),
        ("lock_changed", Value::bool(lock_changed)),
        ("stale", Value::integer(queue.stale.len() as i64)),
        ("at_risk", Value::integer(queue.at_risk.len() as i64)),
        (
            "indexed",
            Value::integer(index.map_or(0, |s| s.revisions as i64)),
        ),
        #[cfg(feature = "fts5")]
        (
            "source_chunks",
            Value::integer(source_index.map_or(0, |s| s.chunks as i64)),
        ),
    ]);
    Ok(Output::text(text).with_result(result))
}

fn build_lock_check_diagnostics(
    session: &Session,
    computed: &akr_core::lock::Lock,
) -> Vec<Diagnostic> {
    const V024: RuleId = RuleId(24);
    let Some(text) = session.lock_text.as_deref() else {
        return vec![
            Diagnostic::error(
                akr_core::diagnostics::codes::R052,
                V024,
                Subject::File(".akr/akr.lock".to_owned()),
                "akr.lock is missing".to_owned(),
            )
            .help("run `akr build`"),
        ];
    };

    let recorded = match akr_core::lock::Lock::parse(text) {
        Ok(lock) => lock,
        Err(error) => {
            return vec![
                Diagnostic::error(
                    akr_core::diagnostics::codes::R052,
                    V024,
                    Subject::File(".akr/akr.lock".to_owned()),
                    format!("akr.lock does not parse: {error}"),
                )
                .help("run `akr build`; never hand-merge a lock"),
            ];
        }
    };

    akr_core::lock::currency_diagnostics(&recorded, computed, ".akr/akr.lock")
}

fn temporary_index_path() -> std::path::PathBuf {
    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!("akr-build-check-{suffix}.sqlite",))
}

/// Runs stage E, honouring `--no-rebuild`.
///
/// `--no-rebuild` exists for read-only checkouts, where writing a cache is not merely
/// unwanted but impossible. It suppresses the write rather than failing the build: on
/// `akr build` the flag is a contradiction in terms, and `AKR-I031` belongs to the read
/// command that needed a rebuild it was not allowed to do.
fn index_build(
    session: &Session,
    model: &akr_core::resolve::ResolvedModel,
    queue: &akr_core::freshness::ReviewQueue,
    diagnostics: &[akr_core::diagnostics::Diagnostic],
) -> Result<Option<akr_core::store::IndexStats>, EnvError> {
    if session.global.no_rebuild {
        return Ok(None);
    }
    let inputs = akr_core::store::IndexInputs {
        model,
        queue,
        spans: &session.spans,
        diagnostics,
        today: &session.today.to_string(),
    };
    let path = akr_core::store::cache_path(&session.akr_dir);
    akr_core::store::build(&path, &inputs)
        .map(Some)
        .map_err(|error| EnvError::new(error.code.as_str(), error.message))
}

/// `AKR-S022` for every record whose `source` block cites the library and misses.
///
/// This runs in `akr check` rather than as a V-rule because it is the one provenance
/// question that cannot be answered from the ledger alone: it needs the registered bytes.
/// A workspace with no catalog produces nothing, which is most workspaces.
fn citation_diagnostics(session: &Session) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let library = akr_core::source::CitationLibrary::new(&session.root);
    for record in session.ledger.records() {
        for source in &record.sources {
            for problem in library.check(source) {
                out.push(Diagnostic {
                    code: akr_core::diagnostics::Code::new("AKR-S022"),
                    severity: akr_core::diagnostics::Severity::Error,
                    rule: None,
                    message: format!("{}: {problem}", record.id),
                    primary: akr_core::diagnostics::Label::new(
                        akr_core::diagnostics::Subject::Revision(record.id.clone()),
                    ),
                    notes: Vec::new(),
                    help: Some(
                        "record citations name a registered document and an exact byte \
                         range; `akr source search` prints both"
                            .to_owned(),
                    ),
                });
            }
        }
    }
    out
}

/// Brings the source-library index into agreement with `sources/catalog.json`.
///
/// Separate from [`index_build`] on purpose, and that separation is the point of D-031:
/// the record cache is stamped with the ledger's source-graph hash and the source index
/// with the corpus hash, so a record write leaves the chunk tables untouched and a source
/// registration leaves the record tables untouched.
///
/// A source whose bytes no longer match its registration is an error here, because
/// serving a passage from a file that has been edited is the one thing the library exists
/// to prevent.
#[cfg(feature = "fts5")]
pub(crate) fn source_index_build(
    session: &Session,
) -> Result<Option<akr_core::store::SourceIndexStats>, EnvError> {
    if session.global.no_rebuild {
        return Ok(None);
    }
    let corpus = akr_core::source::load_corpus(&session.root)
        .map_err(|d| EnvError::new("AKR-S021", d.to_string()))?;
    let path = akr_core::store::sources_cache_path(&session.akr_dir);
    if corpus.is_empty() && !path.exists() {
        return Ok(None);
    }
    akr_core::store::sync_sources(
        &path,
        &corpus,
        crate::session::TOOL_VERSION,
        &session.today.to_string(),
    )
    .map(Some)
    .map_err(|error| EnvError::new(error.code.as_str(), error.message))
}

// -------------------------------------------------------------------------------------
// view, get, why-current
// -------------------------------------------------------------------------------------

fn view(session: &Session, name: &str, local_only: bool) -> Result<Output, EnvError> {
    let Some(view) = View::from_name(name) else {
        return Err(EnvError::new(
            "AKR-E003",
            format!(
                "unknown view {name:?}; known views are {}",
                View::ALL
                    .iter()
                    .map(|v| v.name())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    };
    if local_only && view != View::Papercuts {
        return Err(EnvError::new(
            "AKR-C004",
            format!(
                "--local-only is only valid for the `papercuts` view, not `{}`",
                view.name()
            ),
        ));
    }
    let model = session.resolve();
    let queue = session.review_queue();
    let freshness = session.freshness(&queue);
    let context = akr_core::render::RenderContext::new(&model, &freshness);
    // Every view renders `Some`, except `PAPERCUTS.md`, which is emitted only once the
    // ledger holds a papercut (D-027).
    let rendered = if local_only {
        akr_core::render::render_papercuts_filtered(context, true)
            .map(|text| akr_core::secrets::redact(&text))
    } else {
        render(view, context)
    };
    let Some(text) = rendered else {
        return Err(EnvError::new(
            "AKR-E003",
            "no papercuts logged; PAPERCUTS.md is emitted once one exists (D-027)",
        )
        .help("log one with `akr papercut -m <agent> \"message\"`"));
    };
    Ok(Output::text(text.clone()).with_result(Value::object(vec![
        ("view", Value::string(view.name())),
        ("text", Value::string(text)),
    ])))
}

/// Resolves a reference the way `get`, `why-current` and `impact` take one.
///
/// A short name -- `foot-ray-geometry`, `constraint.foot-ray-geometry` -- is what a
/// briefing or a person naturally writes, and it fails because a key is exact. It stays
/// a failure: guessing would make a reference mean different records as the ledger
/// grows. But the keys it is a whole-segment suffix of are the answer to the retry, so
/// the error names them.
fn resolve_reference<'a>(
    ledger: &'a akr_core::model::Ledger,
    reference: &str,
) -> Result<&'a akr_core::model::Record, EnvError> {
    let resolved = Reference::parse(reference)
        .map_err(|e| format!("{reference}: {e}"))
        .and_then(|parsed| {
            ledger
                .resolve(&parsed)
                .ok()
                .flatten()
                .ok_or_else(|| format!("{reference} does not resolve to a record"))
        });
    resolved.map_err(|message| {
        let error = EnvError::new("AKR-L001", message);
        let short = reference.trim_start_matches('@');
        let short = short.split('/').next().unwrap_or(short);
        let suffix = format!(".{short}");
        let mut keys: Vec<String> = ledger
            .records()
            .iter()
            .map(|record| record.id.key.to_string())
            .filter(|key| key.ends_with(&suffix))
            .collect();
        keys.sort();
        keys.dedup();
        match keys.as_slice() {
            [] => error,
            [only] => error.help(format!("did you mean @{only}?")),
            many => {
                let shown: Vec<String> = many.iter().take(8).map(|key| format!("@{key}")).collect();
                let more = many.len().saturating_sub(shown.len());
                error.help(format!(
                    "it is the end of {} keys: {}{}",
                    many.len(),
                    shown.join(", "),
                    if more > 0 {
                        format!(", and {more} more")
                    } else {
                        String::new()
                    }
                ))
            }
        }
    })
}

fn get(
    session: &Session,
    reference: &str,
    history: bool,
    relations: bool,
    detail: crate::args::Detail,
) -> Result<Output, EnvError> {
    use crate::args::Detail;
    let model = session.resolve();
    let ledger = &session.ledger;
    let record = resolve_reference(ledger, reference)?;

    let queue = session.review_queue();
    let freshness = session.freshness(&queue);
    // Re-derived from the record's source file, and only when asked for.
    let canonical = (detail == Detail::Canonical)
        .then(|| session.canonical_text(&record.id))
        .flatten();
    let mut text = format!(
        "{} : {}    state {}    {}\n",
        record.id,
        record.kind.name(),
        record.state.name(),
        if model.is_head(&record.id) {
            "head"
        } else {
            "not head"
        }
    );
    text.push_str(&format!("  title    {}\n", record.title));
    if !record.scope.is_empty() {
        text.push_str(&format!(
            "  scope    {}\n",
            record
                .scope
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(topic) = &record.topic {
        text.push_str(&format!("  topic    {topic}\n"));
    }
    if freshness.is_stale(&record.id) {
        text.push_str("  freshness  stale\n");
    } else if let Some(flag) = freshness.at_risk(&record.id) {
        text.push_str(&format!(
            "  freshness  at_risk (depth {}, via {} -> {})\n",
            flag.depth,
            flag.via,
            flag.path
                .iter()
                .map(|id| format!("@{id}"))
                .collect::<Vec<_>>()
                .join(" -> ")
        ));
    }
    if detail != Detail::Summary
        && let Some((slot, body)) = akr_core::context::named_body_of(record)
    {
        text.push_str(&format!("\n  {}\n", slot.name()));
        for line in body.lines() {
            text.push_str(&format!("    {line}\n"));
        }
    }
    // The note, which used to be invisible here. `akr revise --from` is a slot overlay
    // and keeps every slot the overlay does not mention — but a reader who cannot see
    // `note` reads a preserved note as a lost one, and diagnoses a merge bug that is not
    // there. It is also the slot that says why a plan stopped (D-026).
    if detail != Detail::Summary
        && let Some(note) = match record.get(akr_core::model::ContentSlot::Note) {
            Some(
                akr_core::model::ContentValue::Prose(text)
                | akr_core::model::ContentValue::Text(text),
            ) if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        }
    {
        text.push_str("\n  note\n");
        for line in note.lines() {
            text.push_str(&format!("    {line}\n"));
        }
    }
    // D-047: the reasoning, each step beside the commit that introduced it. The commit is
    // derived from git history and never stored (D-032), so it survives a rebase and
    // costs the ledger nothing. An entry not yet committed has none.
    let trace = trace_with_commits(session, record);
    if detail != Detail::Summary && !trace.is_empty() {
        text.push_str("\n  trace\n");
        for (entry, commit) in &trace {
            let at = commit
                .as_ref()
                .map_or_else(|| "(new)   ".to_owned(), |c| c.as_str()[..8].to_owned());
            text.push_str(&format!("    {at}  {entry}\n"));
        }
    }
    if detail != Detail::Summary && !record.claims.is_empty() {
        text.push_str("\n  claims\n");
        for claim in &record.claims {
            let first = claim.text.lines().next().unwrap_or_default();
            text.push_str(&format!("    #{:<14} {first}\n", claim.anchor.as_str()));
        }
    }
    // Acceptance, because `complete` demands a mapping for every check and a reader who
    // cannot see the checks cannot supply one. The block used to appear only under
    // `--detail canonical`, so the first `knowledge.complete` on a ten-check work item
    // was always refused for the ten mappings its author had never been shown
    // (`saveyourskin.papercut.knowledge-get-detail-body-omitted-a-work-record`).
    if detail != Detail::Summary
        && let Some(acceptance) = &record.acceptance
        && !acceptance.checks.is_empty()
    {
        let verdicts = akr_core::resolve::acceptance_verdicts(ledger);
        text.push_str("\n  acceptance\n");
        for check in &acceptance.checks {
            let verdict = verdicts
                .iter()
                .find(|v| v.owner == record.id && v.check == check.id)
                .map_or_else(|| "no evidence".to_owned(), |v| verdict_line(&v.verdict));
            text.push_str(&format!(
                "    #{:<14} {} — {verdict}\n",
                check.id.as_str(),
                check.method.name()
            ));
            for line in check.statement.lines() {
                text.push_str(&format!("      {line}\n"));
            }
            if let Some(command) = &check.command {
                text.push_str(&format!("      command  {command}\n"));
            }
            for reference in &check.verified_by {
                text.push_str(&format!("      verified_by  {reference}\n"));
            }
            if let Some(commit) = &check.passed_at {
                text.push_str(&format!("      passed_at  {commit}\n"));
            }
        }
    }
    // Provenance, printed rather than left in the file. `sources/akr-ingest-and-mcp-fix-advice.md`:
    // an agent should never have to open a `.akr` file to find out where a record came
    // from, and the locator is the thing that makes the difference between "this came
    // from the audit somewhere" and "this came from these bytes of that audit".
    if !record.sources.is_empty() {
        text.push_str("\n  sources\n");
        for source in &record.sources {
            let kind = match source.kind {
                akr_core::model::SourceKind::Legacy => "legacy",
                akr_core::model::SourceKind::External => "external",
                akr_core::model::SourceKind::Internal => "internal",
            };
            let where_ = source
                .document
                .as_ref()
                .map(|document| format!("source:{document}"))
                .or_else(|| source.path.clone())
                .or_else(|| source.url.clone())
                .unwrap_or_else(|| "(no locator)".to_owned());
            text.push_str(&format!("    {kind:<9} {where_}\n"));
            if let Some(range) = &source.range {
                text.push_str(&format!(
                    "              lines {}-{}  bytes {}..{}\n",
                    range.start_line, range.end_line, range.start_byte, range.end_byte
                ));
                text.push_str("              non-authoritative; `akr source get` prints it\n");
            }
        }
    }
    if relations && detail == Detail::Summary {
        // A count rather than the edges: summary is for deciding whether to fetch the
        // record, and "seven things depend on this" answers that as well as seven lines
        // would, for a twentieth of the payload.
        let outbound: usize = record.relations.values().map(Vec::len).sum();
        text.push_str(&format!("\n  relations  {outbound} outbound\n"));
    } else if relations {
        text.push_str("\n  relations (outbound)\n");
        for (relation, references) in &record.relations {
            for target in references {
                text.push_str(&format!("    {:<14} -> {target}\n", relation.name()));
            }
        }
        text.push_str("  relations (inbound)\n");
        for other in ledger.records() {
            for (relation, references) in &other.relations {
                for reference in references {
                    if ledger
                        .resolve(reference)
                        .ok()
                        .flatten()
                        .is_some_and(|t| t.id == record.id)
                    {
                        text.push_str(&format!("    {:<14} <- @{}\n", relation.name(), other.id));
                    }
                }
            }
        }
    }
    if history {
        text.push_str("\n  history\n");
        for revision in ledger.revisions_of(&record.id.key) {
            text.push_str(&format!(
                "    /{}  {:<12} {}\n",
                revision.id.revision,
                revision.state.name(),
                revision.title
            ));
        }
    }

    // `--detail canonical` used to add the source text to the JSON result and nothing
    // else, so asking for it at a terminal printed exactly what the default already did.
    // A flag named for a thing has to show that thing in the form it was asked in.
    if let Some(source) = &canonical {
        text.push_str("\n  canonical source\n");
        for line in source.lines() {
            text.push_str(&format!("    {line}\n"));
        }
    }

    // The JSON form is the record, not a summary of it: `docs/08-mcp.md` §3 shows scope,
    // claims, relations, freshness and the canonical source text, and `knowledge.get`
    // returns this object verbatim. An agent that had to make a second call for the body
    // would be paying for a distinction between the two surfaces that should not exist.
    let mut fields = vec![
        ("key", Value::string(record.id.key.to_string())),
        ("rev", Value::integer(i64::from(record.id.revision))),
        ("kind", Value::string(record.kind.name())),
        ("class", Value::string(record.kind.class().name())),
        ("state", Value::string(record.state.name())),
        ("is_head", Value::bool(model.is_head(&record.id))),
        ("title", Value::string(record.title.clone())),
        (
            "scope",
            Value::array(record.scope.iter().map(scope_json).collect()),
        ),
    ];
    if let Some(topic) = &record.topic {
        fields.push(("topic", Value::string(topic.to_string())));
    }
    fields.push(("detail", Value::string(detail.as_str())));
    if detail == Detail::Summary {
        // Relation *summaries*: one count per relation name. Enough to know the record is
        // connected and to what sort of thing, without the closure.
        fields.push((
            "relation_counts",
            Value::Object(
                record
                    .relations
                    .iter()
                    .map(|(relation, targets)| {
                        (
                            relation.name().to_owned(),
                            Value::integer(i64::try_from(targets.len()).unwrap_or(0)),
                        )
                    })
                    .collect(),
            ),
        ));
        fields.push((
            "claim_count",
            Value::integer(i64::try_from(record.claims.len()).unwrap_or(0)),
        ));
        fields.push(("freshness", freshness_json(&freshness, &record.id)));
        fields.push(("sources", sources_json(record)));
        return Ok(Output::text(text).with_result(Value::object(fields)));
    }
    fields.push((
        "slots",
        Value::Object(
            record
                .content
                .iter()
                .map(|(slot, value)| (slot.name().to_owned(), content_json(value)))
                .collect(),
        ),
    ));
    fields.push((
        "claims",
        Value::array(
            record
                .claims
                .iter()
                .map(|claim| {
                    Value::object(vec![
                        ("anchor", Value::string(claim.anchor.to_string())),
                        ("text", Value::string(claim.text.clone())),
                        (
                            "retired",
                            Value::bool(record.retired_claims.contains(&claim.anchor)),
                        ),
                    ])
                })
                .collect(),
        ),
    ));
    if let Some(acceptance) = &record.acceptance
        && !acceptance.checks.is_empty()
    {
        let verdicts = akr_core::resolve::acceptance_verdicts(ledger);
        fields.push((
            "acceptance",
            Value::array(
                acceptance
                    .checks
                    .iter()
                    .map(|check| {
                        let mut check_fields = vec![
                            ("id", Value::string(check.id.to_string())),
                            ("statement", Value::string(check.statement.clone())),
                            ("method", Value::string(check.method.name())),
                        ];
                        if let Some(command) = &check.command {
                            check_fields.push(("command", Value::string(command.clone())));
                        }
                        check_fields.push((
                            "verified_by",
                            Value::array(
                                check
                                    .verified_by
                                    .iter()
                                    .map(|r| Value::string(r.to_string()))
                                    .collect(),
                            ),
                        ));
                        check_fields.push((
                            "verdict",
                            Value::string(
                                verdicts
                                    .iter()
                                    .find(|v| v.owner == record.id && v.check == check.id)
                                    .map_or_else(
                                        || "no evidence".to_owned(),
                                        |v| verdict_line(&v.verdict),
                                    ),
                            ),
                        ));
                        Value::object(check_fields)
                    })
                    .collect(),
            ),
        ));
    }
    if relations {
        fields.push(("relations", relations_json(session, record)));
    }
    fields.push(("freshness", freshness_json(&freshness, &record.id)));
    if history {
        fields.push((
            "history",
            Value::array(
                ledger
                    .revisions_of(&record.id.key)
                    .iter()
                    .map(|revision| {
                        Value::object(vec![
                            ("rev", Value::integer(i64::from(revision.id.revision))),
                            ("state", Value::string(revision.state.name())),
                            ("title", Value::string(revision.title.clone())),
                        ])
                    })
                    .collect(),
            ),
        ));
    }
    fields.push(("sources", sources_json(record)));
    // Canonical syntax is the biggest thing in the payload and the least often wanted, so
    // it is an explicit request rather than the default (`sources/context-reduction.md`).
    if let Some(source) = canonical {
        fields.push(("source_text", Value::string(source)));
    }
    Ok(Output::text(text).with_result(Value::object(fields)))
}

/// A work record's trace entries, each with the commit that introduced it when git can
/// say (D-047). Empty for a record with no trace.
fn trace_with_commits(
    session: &Session,
    record: &akr_core::model::Record,
) -> Vec<(String, Option<akr_core::model::Commit>)> {
    let Some(akr_core::model::ContentValue::Strings(entries)) =
        record.get(akr_core::model::ContentSlot::Trace)
    else {
        return Vec::new();
    };
    let commits = match (&session.repository, record.file.as_deref()) {
        (Some(repository), Some(path)) => {
            akr_core::git::trace_introductions(repository, path, &record.id.key, entries)
                .unwrap_or_default()
        }
        _ => Vec::new(),
    };
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.clone(), commits.get(index).cloned().flatten()))
        .collect()
}

/// One acceptance verdict, in plain terminal words.
///
/// The Markdown renderer's phrasing without its backticks: `get` prints to a terminal and
/// feeds a JSON field, and neither wants `**satisfied**`.
fn verdict_line(verdict: &akr_core::resolve::Verdict) -> String {
    use akr_core::resolve::Verdict;
    match verdict {
        Verdict::Satisfied { by, .. } => format!("satisfied by @{by}"),
        Verdict::Passed { at } => format!("satisfied — passed at {}", &at.as_str()[..8]),
        Verdict::NoEvidence => "not satisfied — no evidence".to_owned(),
        Verdict::Unresolved => "not satisfied — the cited evidence does not resolve".to_owned(),
        Verdict::Failing { by, result } => format!(
            "not satisfied — @{by} reports {}",
            result.map_or("no result", akr_core::model::EvidenceResult::name)
        ),
        Verdict::TooOld { by, .. } => format!("not satisfied — @{by} predates the last change"),
        Verdict::TooOldUncommitted { by, .. } => {
            format!("not satisfied — @{by} predates the uncommitted change to this record")
        }
    }
}

/// A record's provenance, as locators rather than copied text.
///
/// A citation into the registered library renders as its document and range; the excerpt
/// is not repeated, because `akr source get` can produce it from the exact bytes and a
/// second copy in every record is a second copy to keep honest (D-031).
fn sources_json(record: &akr_core::model::Record) -> Value {
    Value::array(
        record
            .sources
            .iter()
            .map(|source| {
                let mut fields = vec![(
                    "kind",
                    Value::string(match source.kind {
                        akr_core::model::SourceKind::Legacy => "legacy",
                        akr_core::model::SourceKind::External => "external",
                        akr_core::model::SourceKind::Internal => "internal",
                    }),
                )];
                if let Some(document) = &source.document {
                    fields.push(("document", Value::string(document.clone())));
                    fields.push(("standing", Value::string("non_authoritative")));
                }
                if let Some(path) = &source.path {
                    fields.push(("path", Value::string(path.clone())));
                }
                if let Some(url) = &source.url {
                    fields.push(("url", Value::string(url.clone())));
                }
                if let Some(range) = &source.range {
                    fields.push(("start_byte", Value::integer(range.start_byte as i64)));
                    fields.push(("end_byte", Value::integer(range.end_byte as i64)));
                    fields.push(("start_line", Value::integer(i64::from(range.start_line))));
                    fields.push(("end_line", Value::integer(i64::from(range.end_line))));
                }
                Value::object(fields)
            })
            .collect(),
    )
}

/// One scope term, in the object form of `docs/08-mcp.md` §3.
fn scope_json(term: &akr_core::model::ScopeTerm) -> Value {
    match term {
        akr_core::model::ScopeTerm::All => Value::object(vec![("form", Value::string("all"))]),
        akr_core::model::ScopeTerm::Path(glob) => Value::object(vec![
            ("form", Value::string("path")),
            ("glob", Value::string(glob.as_str())),
        ]),
        akr_core::model::ScopeTerm::Ref(reference) => Value::object(vec![
            ("form", Value::string("ref")),
            ("ref", Value::string(reference.to_string())),
        ]),
    }
}

/// A content slot's value, as JSON. Arrays stay arrays; everything else is a string.
fn content_json(value: &akr_core::model::ContentValue) -> Value {
    use akr_core::model::ContentValue;
    match value {
        ContentValue::Prose(text) | ContentValue::Text(text) => Value::string(text.clone()),
        ContentValue::Date(date) => Value::string(date.to_string()),
        ContentValue::Commit(commit) => Value::string(format!("git:{}", commit.as_str())),
        ContentValue::Enum(word) => Value::string(word.to_string()),
        ContentValue::Strings(items) => {
            Value::array(items.iter().map(|s| Value::string(s.clone())).collect())
        }
        ContentValue::Globs(items) => {
            Value::array(items.iter().map(|g| Value::string(g.as_str())).collect())
        }
        ContentValue::Refs(items) => {
            Value::array(items.iter().map(|r| Value::string(r.to_string())).collect())
        }
    }
}

/// Outbound and inbound relations, both resolved.
fn relations_json(session: &Session, record: &akr_core::model::Record) -> Value {
    let ledger = &session.ledger;
    let mut outbound = Vec::new();
    for (relation, references) in &record.relations {
        for target in references {
            outbound.push(Value::object(vec![
                ("relation", Value::string(relation.name())),
                ("ref", Value::string(target.to_string())),
            ]));
        }
    }
    let mut inbound = Vec::new();
    // Key order, so two runs agree (`docs/06-compiler-pipeline.md` §11).
    let mut others: Vec<&akr_core::model::Record> = ledger.records().iter().collect();
    others.sort_by(|a, b| a.id.cmp(&b.id));
    for other in others {
        for (relation, references) in &other.relations {
            for reference in references {
                if ledger
                    .resolve(reference)
                    .ok()
                    .flatten()
                    .is_some_and(|t| t.id == record.id)
                {
                    inbound.push(Value::object(vec![
                        ("relation", Value::string(relation.name())),
                        ("ref", Value::string(format!("@{}", other.id))),
                    ]));
                }
            }
        }
    }
    Value::object(vec![
        ("outbound", Value::array(outbound)),
        ("inbound", Value::array(inbound)),
    ])
}

/// A record's freshness, as `docs/08-mcp.md` §3 shows it.
fn freshness_json(freshness: &akr_core::render::Freshness, id: &RevisionId) -> Value {
    let mut fields = vec![
        ("stale", Value::bool(freshness.is_stale(id))),
        ("at_risk", Value::bool(freshness.at_risk(id).is_some())),
    ];
    if let Some(entry) = freshness.at_risk(id) {
        fields.push(("depth", Value::integer(entry.depth as i64)));
        fields.push((
            "path",
            Value::array(
                entry
                    .path
                    .iter()
                    .map(|step| Value::string(format!("@{step}")))
                    .collect(),
            ),
        ));
    }
    Value::object(fields)
}

fn why_current(session: &Session, reference: &str) -> Result<Output, EnvError> {
    let model = session.resolve();
    let ledger = &session.ledger;
    let record = resolve_reference(ledger, reference)?;
    let key = &record.id.key;

    let mut text = format!("{key} — head is revision {}\n", record.id.revision);
    text.push_str("\n  head resolution\n");
    for revision in ledger.revisions_of(key) {
        let marker = if model.is_head(&revision.id) {
            "  -> head"
        } else {
            ""
        };
        text.push_str(&format!(
            "    revision {}  {:<12} {}{marker}\n",
            revision.id.revision,
            revision.state.name(),
            if revision.is_live() { "LIVE" } else { "    " }
        ));
    }
    if let Some(hash) = model.content_hash(&record.id) {
        text.push_str(&format!(
            "    lock: resolved to /{}, hash {}\n",
            record.id.revision,
            &hash.0[..20]
        ));
    }

    let queue = session.review_queue();
    let freshness = session.freshness(&queue);
    text.push_str("\n  freshness\n");
    if let Some(stale) = queue.stale.iter().find(|s| s.id == record.id) {
        text.push_str(&format!(
            "    STALE: {}\n",
            cause_text(&stale.cause, session.today)
        ));
    } else if let Some(flag) = freshness.at_risk(&record.id) {
        text.push_str(&format!("    AT RISK (depth {})\n", flag.depth));
        for hop in &flag.path {
            text.push_str(&format!("      via {} -> @{hop}\n", flag.via));
        }
    } else {
        text.push_str("    not stale, not at risk\n");
    }

    Ok(Output::text(text).with_result(Value::object(vec![
        ("key", Value::string(key.to_string())),
        ("head", Value::integer(i64::from(record.id.revision))),
    ])))
}

// -------------------------------------------------------------------------------------
// why
// -------------------------------------------------------------------------------------

/// The default cap on `akr why` lines.
const WHY_DEFAULT_LIMIT: usize = 20;
/// Longest title kept on one line, in characters.
const WHY_TITLE_WIDTH: usize = 100;

/// One record that governs the queried path, and how it matched.
struct WhyEntry<'a> {
    record: &'a akr_core::model::Record,
    /// 1 exact path in `scope`, 2 exact path in `watches`, 3 a glob.
    class: u8,
    /// The glob that matched, narrowest first.
    glob: akr_core::model::Glob,
    /// Characters before the first wildcard: longer is narrower.
    prefix: usize,
    /// Whether only the glob's moved target matched.
    moved: bool,
}

impl WhyEntry<'_> {
    /// The stable name of the match class, for the JSON result.
    fn class_name(&self) -> &'static str {
        match self.class {
            1 => "scope_exact",
            2 => "watches_exact",
            _ => "glob",
        }
    }
}

/// `akr why <path>`: the records that govern a repository file.
///
/// No freshness is derived. Marking a record stale means walking git history for every
/// watched record, which is the expensive half of a build; a path listing that took
/// seconds to answer would be worse than one without `[STALE]`.
fn why(session: &Session, path: &str, all: bool, limit: Option<usize>) -> Result<Output, EnvError> {
    let path = why_path(path, &session.root)?;
    let ledger = &session.ledger;

    let mut entries: Vec<WhyEntry<'_>> = Vec::new();
    for key in ledger.keys() {
        let head = match ledger.head(key) {
            Ok(head) => head,
            // A key with no single head is already a diagnostic the write pipeline
            // reports. Here the newest revision is a deterministic stand-in, so a read
            // never silently drops the key.
            Err(_) => match ledger.revisions_of(key).last() {
                Some(last) => last,
                None => continue,
            },
        };
        if let Some(entry) = why_entry(head, &path, &ledger.project.moved) {
            entries.push(entry);
        }
    }
    entries.sort_by(why_order);

    let total = entries.len();
    let mut dead = 0usize;
    let mut evidence = 0usize;
    let mut kept: Vec<&WhyEntry<'_>> = Vec::new();
    for entry in &entries {
        if !all && why_is_dead(entry.record.state) {
            dead += 1;
            continue;
        }
        if !all && entry.record.kind == Kind::Evidence {
            evidence += 1;
            continue;
        }
        kept.push(entry);
    }

    let limit = limit.unwrap_or(WHY_DEFAULT_LIMIT);
    let shown: Vec<&WhyEntry<'_>> = kept.iter().take(limit).copied().collect();
    let cut = kept.len() - shown.len();

    let text = if total == 0 {
        format!(
            "no records govern {path}\n\n\
             akr search {path:?} searches the ledger by text instead.\n"
        )
    } else {
        let mut text = format!(
            "{path}  governs {total} record{}\n\n",
            if total == 1 { "" } else { "s" }
        );
        for entry in &shown {
            text.push_str(&why_line(entry));
            text.push('\n');
        }
        if shown.is_empty() {
            text.push_str("  (nothing to show)\n");
        }
        text.push('\n');
        text.push_str(&format!("showing {} of {total}", shown.len()));
        if cut > 0 {
            text.push_str(&format!(" ({cut} cut by the limit of {limit})"));
        }
        text.push('\n');
        if dead > 0 {
            text.push_str(&format!(
                "{dead} head{} in a dead state left out\n",
                if dead == 1 { "" } else { "s" }
            ));
        }
        if evidence > 0 {
            text.push_str(&format!(
                "{evidence} evidence record{} left out\n",
                if evidence == 1 { "" } else { "s" }
            ));
        }
        if dead + evidence > 0 {
            text.push_str("  --all includes them\n");
        }
        let key = kept
            .first()
            .copied()
            .or_else(|| entries.first())
            .map(|entry| entry.record.id.key.to_string())
            .unwrap_or_else(|| "<key>".to_owned());
        text.push_str(&format!("akr get {key} reads one.\n"));
        text
    };

    let records = Value::array(
        shown
            .iter()
            .map(|entry| {
                Value::object(vec![
                    ("key", Value::string(entry.record.id.key.to_string())),
                    ("rev", Value::integer(i64::from(entry.record.id.revision))),
                    ("kind", Value::string(entry.record.kind.name())),
                    ("state", Value::string(entry.record.state.name())),
                    ("title", Value::string(entry.record.title.clone())),
                    ("match", Value::string(entry.class_name())),
                    ("glob", Value::string(entry.glob.as_str())),
                ])
            })
            .collect(),
    );
    let result = Value::object(vec![
        ("path", Value::string(path)),
        (
            "total",
            Value::integer(i64::try_from(total).unwrap_or(i64::MAX)),
        ),
        (
            "returned",
            Value::integer(i64::try_from(shown.len()).unwrap_or(i64::MAX)),
        ),
        (
            "limit",
            Value::integer(i64::try_from(limit).unwrap_or(i64::MAX)),
        ),
        ("has_more", Value::bool(cut > 0)),
        (
            "omitted",
            Value::object(vec![
                (
                    "dead",
                    Value::integer(i64::try_from(dead).unwrap_or(i64::MAX)),
                ),
                (
                    "evidence",
                    Value::integer(i64::try_from(evidence).unwrap_or(i64::MAX)),
                ),
                (
                    "over_limit",
                    Value::integer(i64::try_from(cut).unwrap_or(i64::MAX)),
                ),
            ]),
        ),
        ("records", records),
    ]);
    Ok(Output::text(text).with_result(result))
}

/// Normalises a query-time path the way `--paths` does, then the two spellings it does
/// not: a leading `./` and a trailing `/`.
fn why_path(text: &str, root: &Path) -> Result<String, EnvError> {
    let glob = akr_core::model::normalize_query_path(text, root)
        .map_err(|error| EnvError::new("AKR-C004", error.to_string()))?;
    let mut path = glob.as_str();
    while let Some(rest) = path.strip_prefix("./") {
        path = rest;
    }
    Ok(path.trim_end_matches('/').to_owned())
}

/// The best match of one record against a path, or `None`.
///
/// Exact scope paths beat exact watches, which beat glob matches; within a record the
/// narrowest matching glob (the longest literal prefix) is the one reported.
///
/// A glob covers its moved target too. The entry keeps the glob as written, so the output
/// still reads as the record's scope, and sets `moved` only when the original matched
/// nothing and the mapped glob is what found the path.
fn why_entry<'a>(
    record: &'a akr_core::model::Record,
    path: &str,
    moved: &[akr_core::model::Moved],
) -> Option<WhyEntry<'a>> {
    fn matched(glob: &akr_core::model::Glob, path: &str, exact_class: u8) -> Option<u8> {
        if glob.as_str() == path {
            Some(exact_class)
        } else if akr_core::freshness::glob_matches(glob, path) {
            Some(3)
        } else {
            None
        }
    }
    fn prefix_of(glob: &akr_core::model::Glob) -> usize {
        glob.literal_prefix().iter().map(|s| s.len() + 1).sum()
    }

    let mut best: Option<(u8, usize, akr_core::model::Glob, bool)> = None;
    let mut consider = |glob: &akr_core::model::Glob, exact_class: u8| {
        let original = matched(glob, path, exact_class);
        let covered = akr_core::freshness::covered_globs(moved, glob);
        let mapped = covered.get(1);
        let mapped_match = mapped.and_then(|g| matched(g, path, exact_class));
        let (class, prefix, moved_only) = match (original, mapped_match) {
            // A mapped exact match improves on an original glob match, but `, moved` is
            // only claimed when the original matched nothing at all.
            (Some(_), Some(mapped_class)) if mapped_class < original.unwrap() => (
                mapped_class,
                prefix_of(mapped.expect("mapped match")),
                false,
            ),
            (Some(class), _) => (class, prefix_of(glob), false),
            (None, Some(mapped_class)) => {
                (mapped_class, prefix_of(mapped.expect("mapped match")), true)
            }
            (None, None) => return,
        };
        let better = match &best {
            None => true,
            Some((current_class, current_prefix, _, _)) => {
                class < *current_class || (class == *current_class && prefix > *current_prefix)
            }
        };
        if better {
            best = Some((class, prefix, glob.clone(), moved_only));
        }
    };
    for term in &record.scope {
        if let akr_core::model::ScopeTerm::Path(glob) = term {
            consider(glob, 1);
        }
    }
    for glob in akr_core::freshness::watches(record) {
        consider(&glob, 2);
    }
    best.map(|(class, prefix, glob, moved)| WhyEntry {
        record,
        class,
        glob,
        prefix,
        moved,
    })
}

/// The deterministic order: match class, narrower glob, kind, key, revision.
fn why_order(a: &WhyEntry<'_>, b: &WhyEntry<'_>) -> std::cmp::Ordering {
    a.class
        .cmp(&b.class)
        .then_with(|| b.prefix.cmp(&a.prefix))
        .then_with(|| why_kind_rank(a.record.kind).cmp(&why_kind_rank(b.record.kind)))
        .then_with(|| a.record.id.key.cmp(&b.record.id.key))
        .then_with(|| a.record.id.revision.cmp(&b.record.id.revision))
}

/// The kind order within a match class: the named kinds first, evidence last.
fn why_kind_rank(kind: Kind) -> u8 {
    match kind {
        Kind::Decision => 0,
        Kind::Policy => 1,
        Kind::Observation => 2,
        Kind::Milestone => 3,
        Kind::Work => 4,
        Kind::Evidence => 6,
        _ => 5,
    }
}

/// Whether a head in this state is one the default listing leaves out.
fn why_is_dead(state: akr_core::model::State) -> bool {
    use akr_core::model::State;
    matches!(
        state,
        State::Superseded | State::Withdrawn | State::Rejected | State::Abandoned
    )
}

/// One printed line: `@key/rev  kind  state  title  (scope "<glob>"[, moved])`.
fn why_line(entry: &WhyEntry<'_>) -> String {
    format!(
        "@{}  {}  {}  {}  (scope {:?}{})",
        entry.record.id,
        entry.record.kind.name(),
        entry.record.state.name(),
        why_title(&entry.record.title),
        entry.glob.as_str(),
        if entry.moved { ", moved" } else { "" },
    )
}

/// A title cut to [`WHY_TITLE_WIDTH`] characters, with an ellipsis when it was cut.
fn why_title(title: &str) -> String {
    if title.chars().count() <= WHY_TITLE_WIDTH {
        return title.to_owned();
    }
    let mut short: String = title.chars().take(WHY_TITLE_WIDTH - 1).collect();
    short.push('…');
    short
}

// -------------------------------------------------------------------------------------
// impact, review-queue
// -------------------------------------------------------------------------------------

fn impact(
    session: &Session,
    reference: Option<&str>,
    git_diff: Option<&str>,
) -> Result<Output, EnvError> {
    let ledger = &session.ledger;
    if let Some(range) = git_diff {
        return impact_range(session, range);
    }

    let reference = reference.expect("argument parsing requires one of the two");
    let record = resolve_reference(ledger, reference)?;
    let queue = session.review_queue();
    let stale: BTreeSet<RevisionId> = [record.id.clone()].into();
    let dependents = akr_core::graph::propagate_staleness(ledger, &stale);

    let flag = if queue.stale_set().contains(&record.id) {
        "  [STALE]"
    } else {
        ""
    };
    let mut text = format!(
        "@{}  {}  {}{flag}\n\ndependents along supported_by, depends_on, derived_from\n\n",
        record.id,
        record.kind.name(),
        record.state.name()
    );
    let id_width = width(dependents.iter().map(|d| d.id.to_string().len() + 1), 3);
    let kind_width = width(
        dependents
            .iter()
            .filter_map(|d| ledger.get(&d.id))
            .map(|r| r.kind.name().len()),
        2,
    );
    for entry in &dependents {
        let dependent = ledger.get(&entry.id);
        text.push_str(&format!(
            "  depth {}  {:<id_width$}{:<kind_width$}{}\n",
            entry.depth,
            format!("@{}", entry.id),
            dependent.map_or("", |r| r.kind.name()),
            dependent.map_or("", |r| r.state.name()),
        ));
        text.push_str(&via_lines(&entry.via, &entry.path, 13));
    }
    if dependents.is_empty() {
        text.push_str("  (none)\n");
    }
    text.push_str(&format!(
        "\n{} dependent{}, maximum depth {}\n",
        dependents.len(),
        if dependents.len() == 1 { "" } else { "s" },
        dependents.iter().map(|d| d.depth).max().unwrap_or(0)
    ));

    let result = Value::object(vec![
        ("mode", Value::string("ref")),
        ("key", Value::string(record.id.key.to_string())),
        ("rev", Value::integer(i64::from(record.id.revision))),
        (
            "dependents",
            Value::array(
                dependents
                    .iter()
                    .map(|d| {
                        Value::object(vec![
                            ("key", Value::string(d.id.key.to_string())),
                            ("rev", Value::integer(i64::from(d.id.revision))),
                            ("depth", Value::integer(d.depth as i64)),
                            ("via", Value::string(d.via.name())),
                            (
                                "path",
                                Value::array(
                                    d.path
                                        .iter()
                                        .map(|id| Value::string(id.key.to_string()))
                                        .collect(),
                                ),
                            ),
                        ])
                    })
                    .collect(),
            ),
        ),
    ]);
    Ok(Output::text(text).with_result(result))
}

/// `akr impact --git-diff A..B`: what a range would make questionable
/// (`docs/10-freshness-and-git.md` §6).
fn impact_range(session: &Session, range: &str) -> Result<Output, EnvError> {
    let ledger = &session.ledger;
    let Some(repository) = &session.repository else {
        return Err(EnvError::new("AKR-G001", "not inside a git repository"));
    };
    // An unresolvable end is a diagnostic, not an environment failure: the checkout is
    // fine, the argument is not. `docs/07-cli.md` §3 puts `AKR-G013` outside both the
    // usage list and the environment list, which leaves exit 1.
    let Some((from, to)) = range.split_once("..") else {
        return Ok(revision_error(range, "expected A..B"));
    };
    // `git rev-parse` resolves a branch or `HEAD`; a 40-hex commit that is not in the
    // repository resolves too, so both ends are checked for membership as well.
    let resolve = |text: &str| -> Option<akr_core::model::Commit> {
        let commit = repository.rev_parse(text).ok()?;
        repository.contains(&commit).then_some(commit)
    };
    let (Some(from), Some(to)) = (resolve(from), resolve(to)) else {
        let bad = if resolve(from).is_none() { from } else { to };
        return Ok(revision_error(
            bad,
            &format!("{bad:?} is not a commit in this repository"),
        ));
    };

    // The baseline is A, not HEAD. Impact asks what the range *would* make questionable,
    // so a record that this very range invalidated must not be filtered out for being
    // stale at HEAD — which it is precisely because the range happened.
    let already = akr_core::freshness::derive(ledger, repository, &from, session.today)
        .map(|queue| queue.stale_set())
        .unwrap_or_default();
    let impact = akr_core::freshness::impact_of_range(ledger, repository, &from, &to, &already)
        .map_err(|e| EnvError::new("AKR-G002", e.to_string()))?;

    let mut text = format!(
        "range {}..{}, {} commit{}\n\n",
        &from.as_str()[..8],
        &to.as_str()[..8],
        impact.commits,
        if impact.commits == 1 { "" } else { "s" }
    );
    text.push_str("touched paths\n");
    for path in &impact.touched {
        text.push_str(&format!("  {path}\n"));
    }

    if impact.newly_stale.is_empty() {
        text.push_str("\nnewly stale:   none\n");
    } else {
        text.push_str(&format!("\nnewly stale ({})\n", impact.newly_stale.len()));
        let id_width = width(
            impact
                .newly_stale
                .iter()
                .map(|s| s.id.to_string().len() + 1),
            3,
        );
        let kind_width = width(
            impact
                .newly_stale
                .iter()
                .filter_map(|s| ledger.get(&s.id))
                .map(|r| r.kind.name().len()),
            2,
        );
        for entry in &impact.newly_stale {
            let record = ledger.get(&entry.id);
            text.push_str(&format!(
                "  {:<id_width$}{:<kind_width$}{}\n",
                format!("@{}", entry.id),
                record.map_or("", |r| r.kind.name()),
                record.map_or("", |r| r.state.name()),
            ));
            text.push_str(&format!(
                "      {}\n",
                cause_text(&entry.cause, session.today)
            ));
            if let (Some(observed), akr_core::freshness::StaleCause::Watch { commit, .. }) =
                (&entry.observed_at, &entry.cause)
            {
                text.push_str(&format!(
                    "      observed_at {}, which {} descends from\n",
                    &observed.as_str()[..8],
                    &commit.as_str()[..8]
                ));
            }
        }
    }

    if impact.newly_at_risk.is_empty() {
        text.push_str("newly at risk: none\n");
    } else {
        text.push_str(&format!(
            "\nnewly at risk ({})\n",
            impact.newly_at_risk.len()
        ));
        let id_width = width(
            impact
                .newly_at_risk
                .iter()
                .map(|r| r.id.to_string().len() + 1),
            3,
        );
        for entry in &impact.newly_at_risk {
            text.push_str(&format!(
                "  {:<id_width$}depth {}\n",
                format!("@{}", entry.id),
                entry.depth
            ));
            text.push_str(&via_lines_bare(&entry.via, &entry.path, 6));
        }
    }

    let result = Value::object(vec![
        ("mode", Value::string("git_diff")),
        (
            "range",
            Value::object(vec![
                ("from", Value::string(from.as_str())),
                ("to", Value::string(to.as_str())),
                ("commits", Value::integer(impact.commits as i64)),
            ]),
        ),
        (
            "touched_paths",
            Value::array(impact.touched.iter().map(Value::string).collect()),
        ),
        (
            "newly_stale",
            Value::array(
                impact
                    .newly_stale
                    .iter()
                    .map(|s| stale_json(session, s))
                    .collect(),
            ),
        ),
        (
            "newly_at_risk",
            Value::array(
                impact
                    .newly_at_risk
                    .iter()
                    .map(|r| at_risk_json(session, r))
                    .collect(),
            ),
        ),
    ]);
    Ok(Output::text(text).with_result(result))
}

/// The `AKR-G013` diagnostic a bad `--git-diff` end raises.
fn revision_error(argument: &str, message: &str) -> Output {
    let diagnostic = Diagnostic {
        code: akr_core::git::codes::G013,
        severity: akr_core::diagnostics::Severity::Error,
        rule: None,
        message: format!("--git-diff: {message}"),
        primary: akr_core::diagnostics::Label::new(akr_core::diagnostics::Subject::File(
            argument.to_owned(),
        )),
        notes: Vec::new(),
        help: Some("AKR takes full 40-hex commits, never abbreviations (D-008)".to_owned()),
    };
    let text = format!(
        "{}\n1 error\n",
        akr_core::diagnostics::render(&diagnostic, &akr_core::diagnostics::SourceMap::new())
    );
    Output {
        text,
        result: Value::Object(Vec::new()),
        diagnostics: vec![diagnostic],
        exit: Exit::Diagnostics,
        commit: None,
        source_graph: String::new(),
    }
}

/// A column width: the widest entry plus a gap, or nothing when there are no entries.
fn width(lengths: impl Iterator<Item = usize>, gap: usize) -> usize {
    lengths.max().map_or(0, |longest| longest + gap)
}

/// `via <relation> -> @a` and, for a deeper path, the continuation lines under it.
fn via_lines(via: &akr_core::model::Relation, path: &[RevisionId], indent: usize) -> String {
    let pad = " ".repeat(indent);
    let relation = format!("{:<12}", via.to_string());
    let hang = " ".repeat(indent + 4 + 12 + 1);
    let mut out = String::new();
    for (index, id) in path.iter().enumerate() {
        if index == 0 {
            out.push_str(&format!("{pad}via {relation} -> @{id}\n"));
        } else {
            out.push_str(&format!("{hang}-> @{id}\n"));
        }
    }
    out
}

/// The same, without the leading `via` keyword.
fn via_lines_bare(via: &akr_core::model::Relation, path: &[RevisionId], indent: usize) -> String {
    let pad = " ".repeat(indent);
    let hang = " ".repeat(indent + 12 + 1);
    let mut out = String::new();
    for (index, id) in path.iter().enumerate() {
        if index == 0 {
            out.push_str(&format!("{pad}{:<12} -> @{id}\n", via.to_string()));
        } else {
            out.push_str(&format!("{hang}-> @{id}\n"));
        }
    }
    out
}

fn review_queue(
    session: &Session,
    stale_only: bool,
    at_risk_only: bool,
    closure_only: bool,
    kinds: &[String],
) -> Result<Output, EnvError> {
    let ledger = &session.ledger;
    let queue = session.review_queue();
    let model = session.resolve();
    let wanted: Vec<Kind> = kinds.iter().filter_map(|k| Kind::from_name(k)).collect();
    let keep = |id: &RevisionId| {
        wanted.is_empty()
            || ledger
                .get(id)
                .is_some_and(|record| wanted.contains(&record.kind))
    };

    let show_stale = !at_risk_only && !closure_only;
    let show_at_risk = !stale_only && !closure_only;
    let show_closure = !stale_only && !at_risk_only;

    let stale: Vec<_> = queue
        .stale
        .iter()
        .filter(|s| show_stale && keep(&s.id))
        .collect();
    let at_risk: Vec<_> = queue
        .at_risk
        .iter()
        .filter(|r| show_at_risk && keep(&r.id))
        .collect();
    let closure: Vec<_> = if show_closure {
        akr_core::freshness::closure_candidates(&model)
            .into_iter()
            .filter(|c| (closure_only || c.reason.is_actionable()) && keep(&c.id))
            .collect()
    } else {
        Vec::new()
    };

    let mut text = format!(
        "review queue at {}, today {}\n",
        session
            .commit
            .as_ref()
            .map_or_else(|| "(no commit)".to_owned(), |c| c.as_str()[..8].to_owned()),
        session.today
    );

    if show_stale {
        prime_distance_notes(session, &stale);
        text.push_str(&format!("\nSTALE ({})\n", stale.len()));
        let id_width = width(stale.iter().map(|s| s.id.to_string().len()), 3);
        let kind_width = width(
            stale
                .iter()
                .filter_map(|s| ledger.get(&s.id))
                .map(|r| r.kind.name().len()),
            2,
        );
        for entry in &stale {
            let Some(record) = ledger.get(&entry.id) else {
                continue;
            };
            text.push_str(&format!(
                "\n  {:<id_width$}{:<kind_width$}{}\n",
                entry.id.to_string(),
                record.kind.name(),
                record.state.name()
            ));
            text.push_str(&format!(
                "      cause      {}\n",
                cause_text(&entry.cause, session.today)
            ));
            if let Some(observed) = &entry.observed_at {
                text.push_str(&format!(
                    "      observed   {}{}\n",
                    &observed.as_str()[..8],
                    distance_note(session, observed, &entry.cause)
                ));
            }
            // Every watch glob, not only the one that matched: a reader deciding whether
            // to re-observe needs to know what else the record is watching.
            for glob in akr_core::freshness::watches(record) {
                let matched = matches!(
                    &entry.cause,
                    akr_core::freshness::StaleCause::Watch { glob: g, .. } if *g == glob
                );
                text.push_str(&format!(
                    "      watches    {:?}{}\n",
                    glob.as_str(),
                    if matched {
                        String::new()
                    } else {
                        " — not matched since observed_at".to_owned()
                    }
                ));
            }
            if let Some(date) = akr_core::freshness::review_after(record)
                && !matches!(
                    entry.cause,
                    akr_core::freshness::StaleCause::ReviewAfter { .. }
                )
            {
                text.push_str(&format!("      review     {date} (not yet due)\n"));
            }
            let contradicts: Vec<String> = record
                .targets(akr_core::model::Relation::Contradicts)
                .iter()
                .map(std::string::ToString::to_string)
                .collect();
            if !contradicts.is_empty() {
                text.push_str(&format!(
                    "      note       contradicts {}\n                 ({})\n",
                    contradicts.join(", "),
                    if record.acknowledged {
                        "acknowledged"
                    } else {
                        "not acknowledged"
                    }
                ));
            }
        }
    }
    if show_at_risk {
        text.push_str(&format!("\nAT RISK ({})\n", at_risk.len()));
        let id_width = width(at_risk.iter().map(|r| r.id.to_string().len()), 3);
        let kind_width = width(
            at_risk
                .iter()
                .filter_map(|r| ledger.get(&r.id))
                .map(|r| r.kind.name().len()),
            2,
        );
        for entry in &at_risk {
            let record = ledger.get(&entry.id);
            text.push_str(&format!(
                "\n  depth {}  {:<id_width$}{:<kind_width$}{}\n",
                entry.depth,
                entry.id.to_string(),
                record.map_or("", |r| r.kind.name()),
                record.map_or("", |r| r.state.name())
            ));
            text.push_str(&via_lines(&entry.via, &entry.path, 13));
        }
    }
    if closure_only || (show_closure && !closure.is_empty()) {
        text.push_str(&format!("\nCLOSURE CANDIDATES ({})\n", closure.len()));
        let id_width = width(closure.iter().map(|c| c.id.to_string().len()), 3);
        let kind_width = width(closure.iter().map(|c| c.kind.name().len()), 2);
        for candidate in &closure {
            text.push_str(&format!(
                "\n  {:<id_width$}{:<kind_width$}{}\n",
                candidate.id.to_string(),
                candidate.kind.name(),
                candidate.state.name()
            ));
            text.push_str(&format!(
                "      signal     {} ({})\n",
                candidate.reason.summary(),
                candidate.reason.code()
            ));
            text.push_str(&format!("      next       {}\n", candidate.hint));
        }
    }
    let mut summary = Vec::new();
    if show_stale {
        summary.push(format!("{} stale", stale.len()));
    }
    if show_at_risk {
        summary.push(format!("{} at risk", at_risk.len()));
        if let Some(depth) = at_risk.iter().map(|r| r.depth).max() {
            summary.push(format!("maximum propagation depth {depth}"));
        }
    }
    if closure_only || (show_closure && !closure.is_empty()) {
        summary.push(format!("{} closure candidates", closure.len()));
    }
    text.push_str(&format!("\n{}\n", summary.join(", ")));

    let closure_json: Vec<Value> = closure.iter().map(closure_candidate_json).collect();
    let result = Value::object(vec![
        ("today", Value::string(session.today.to_string())),
        (
            "stale",
            Value::array(stale.iter().map(|s| stale_json(session, s)).collect()),
        ),
        (
            "at_risk",
            Value::array(at_risk.iter().map(|r| at_risk_json(session, r)).collect()),
        ),
        ("closure_candidates", Value::array(closure_json)),
        (
            "counts",
            Value::object(vec![
                ("stale", Value::integer(stale.len() as i64)),
                ("at_risk", Value::integer(at_risk.len() as i64)),
                ("closure_candidates", Value::integer(closure.len() as i64)),
                (
                    "max_depth",
                    Value::integer(at_risk.iter().map(|r| r.depth).max().unwrap_or(0) as i64),
                ),
            ]),
        ),
    ]);
    // Exit 0 regardless of queue length: a non-empty queue is normal and healthy.
    Ok(Output::text(text).with_result(result))
}

fn closure_candidate_json(candidate: &akr_core::freshness::ClosureCandidate) -> Value {
    Value::object(vec![
        ("id", Value::string(candidate.id.to_string())),
        ("key", Value::string(candidate.id.key.to_string())),
        ("kind", Value::string(candidate.kind.name())),
        ("state", Value::string(candidate.state.name())),
        ("title", Value::string(candidate.title.clone())),
        ("reason", Value::string(candidate.reason.code())),
        ("summary", Value::string(candidate.reason.summary())),
        ("actionable", Value::bool(candidate.reason.is_actionable())),
        ("hint", Value::string(candidate.hint.clone())),
    ])
}

/// Counts every [`distance_note`] range in one walk, rather than one `rev-list` each.
fn prime_distance_notes(session: &Session, stale: &[&akr_core::freshness::Stale]) {
    let Some(repository) = &session.repository else {
        return;
    };
    let pairs: Vec<(akr_core::model::Commit, akr_core::model::Commit)> = stale
        .iter()
        .filter_map(|entry| match (&entry.observed_at, &entry.cause) {
            (Some(observed), akr_core::freshness::StaleCause::Watch { commit, .. }) => {
                Some((observed.clone(), commit.clone()))
            }
            _ => None,
        })
        .collect();
    repository.prime_commit_counts(&pairs);
}

/// How far the observation sits behind the commit that invalidated it.
///
/// Purely informative, and silently absent when git cannot answer — a missing count is
/// better than an impact report that fails because a commit was garbage-collected.
fn distance_note(
    session: &Session,
    observed: &akr_core::model::Commit,
    cause: &akr_core::freshness::StaleCause,
) -> String {
    let akr_core::freshness::StaleCause::Watch { commit, .. } = cause else {
        return String::new();
    };
    let Some(repository) = &session.repository else {
        return String::new();
    };
    match repository.commit_count_in(observed, commit) {
        Ok(count) if count > 0 => format!(
            " ({count} commit{} behind the match)",
            if count == 1 { "" } else { "s" }
        ),
        _ => String::new(),
    }
}

/// The JSON form of a stale entry (`docs/07-cli.md` §5).
fn stale_json(session: &Session, entry: &akr_core::freshness::Stale) -> Value {
    let record = session.ledger.get(&entry.id);
    let mut fields = vec![
        ("key", Value::string(entry.id.key.to_string())),
        ("rev", Value::integer(i64::from(entry.id.revision))),
        ("kind", Value::string(record.map_or("", |r| r.kind.name()))),
        (
            "state",
            Value::string(record.map_or("", |r| r.state.name())),
        ),
        ("cause", Value::string(entry.cause.name())),
    ];
    match &entry.cause {
        akr_core::freshness::StaleCause::Watch { glob, commit, path } => {
            fields.push(("glob", Value::string(glob.as_str())));
            fields.push(("matched_by", Value::string(commit.as_str())));
            fields.push(("matched_path", Value::string(path.clone())));
        }
        akr_core::freshness::StaleCause::ReviewAfter { date } => {
            fields.push(("review_after", Value::string(date.to_string())));
            fields.push((
                "days_overdue",
                Value::integer(days_between(*date, session.today)),
            ));
        }
    }
    if let Some(observed) = &entry.observed_at {
        fields.push(("observed_at", Value::string(observed.as_str())));
    }
    Value::object(fields)
}

/// The JSON form of an at-risk entry.
fn at_risk_json(session: &Session, entry: &akr_core::graph::AtRisk) -> Value {
    let record = session.ledger.get(&entry.id);
    Value::object(vec![
        ("key", Value::string(entry.id.key.to_string())),
        ("rev", Value::integer(i64::from(entry.id.revision))),
        ("kind", Value::string(record.map_or("", |r| r.kind.name()))),
        ("depth", Value::integer(entry.depth as i64)),
        ("via", Value::string(entry.via.name())),
        (
            "path",
            Value::array(
                entry
                    .path
                    .iter()
                    .map(|id| Value::string(id.key.to_string()))
                    .collect(),
            ),
        ),
    ])
}

// -------------------------------------------------------------------------------------
// lock, context
// -------------------------------------------------------------------------------------

fn lock(session: &mut Session, check_only: bool) -> Result<Output, EnvError> {
    session.attach_lock();
    let model = session.resolve();
    let computed = model.to_lock();

    if !check_only {
        let path = session.akr_dir.join("akr.lock");
        std::fs::write(&path, computed.render())
            .map_err(|e| EnvError::new("AKR-C042", format!("cannot write akr.lock: {e}")))?;
        return Ok(Output::text("wrote .akr/akr.lock\n"));
    }

    let Some(text) = &session.lock_text else {
        return Err(EnvError::new("AKR-R052", "akr.lock is missing").help("run `akr build`"));
    };
    let recorded = akr_core::lock::Lock::parse(text)
        .map_err(|e| EnvError::new("AKR-R052", format!("akr.lock does not parse: {e}")))?;
    let mut diagnostics =
        akr_core::lock::currency_diagnostics(&recorded, &computed, ".akr/akr.lock");
    diagnostics.extend(
        model
            .diagnostics
            .iter()
            .filter(|d| {
                d.code == akr_core::diagnostics::codes::R051
                    || d.code == akr_core::diagnostics::codes::R052
            })
            .cloned(),
    );
    session.spans.attach_all(&mut diagnostics);

    let exit = if diagnostics.is_empty() {
        Exit::Ok
    } else {
        Exit::Diagnostics
    };
    let out = if diagnostics.is_empty() {
        "akr.lock is current\n".to_owned()
    } else {
        report(&diagnostics, &session.sources, session.global.profile).0
    };
    Ok(Output::text(out)
        .with_result(Value::object(vec![(
            "mismatches",
            Value::integer(diagnostics.len() as i64),
        )]))
        .with_diagnostics(diagnostics, exit))
}

/// `akr search` — the one command that reads the index cache.
///
/// **Search ranks; it never authorises** (`docs/09-context-assembly.md` §1). Nothing here
/// feeds `akr context`: this is a navigation aid for somebody who already knows roughly
/// what they are looking for, and the separation is structural — the assembler does not
/// call this function and could not, because ranking lives in the store module and
/// assembly does not import it.
///
/// Exit 0 even with zero results. An empty result set is an answer.
#[cfg(feature = "fts5")]
fn ensure_search_index(session: &Session, path: &Path) -> Result<(), EnvError> {
    let source_graph = session.source_graph();
    let stamp = search_stamp(&source_graph);
    if akr_core::store::search_cache_current(path, &stamp) {
        return Ok(());
    }
    if session.global.no_rebuild {
        // A cache file with a stamp but no full-text table is what a binary without FTS5
        // leaves, or a table somebody dropped: say so, because the fix is a binary that
        // has the extension, not a source write.
        if akr_core::store::lacks_full_text(path) {
            return Err(EnvError::new(
                "AKR-I031",
                "index is stale and rebuilding is disabled: the cache was built without FTS5",
            )
            .help(
                "the cache at .akr/cache/search.sqlite has no full-text table; run \
                 `akr build` (or drop `--no-rebuild`) with this binary to rebuild it with \
                 full-text search",
            ));
        }
        return Err(EnvError::new(
            "AKR-I031",
            "index is missing or stale and rebuilding is disabled",
        )
        .help("drop `--no-rebuild` to refresh the disposable cache, or run `akr build`"));
    }

    // The search cache is a function of the parsed ledger alone, so a stale one is rebuilt
    // from what this session already holds: no git, no freshness, no resolved model. That
    // is the whole of the difference between ~0.1 s and the ~3 s (21 s before the
    // freshness fixes) that rebuilding the full index cost on SaveYourSkin.
    akr_core::store::sync_search(path, &session.ledger, &stamp)
        .map(|_| ())
        .map_err(|error| EnvError::new(error.code.as_str(), error.message))
}

/// `akr export search --out <dir>`: the search projection as a DustRAG CEF corpus.
///
/// The rows are [`akr_core::store::search_rows`], the same function the search cache is
/// built from, so an outside ranker indexes exactly what `akr search` ranks. The corpus
/// carries the source-graph hash as its `snapshot_id`; `akr-export.json` maps every
/// passage back to the record it came from, which is how a ranked hit regains its key,
/// revision, kind and state without a second call.
#[cfg(feature = "fts5")]
fn export_search(session: &Session, out: &Path) -> Result<Output, EnvError> {
    use akr_core::json::Value;
    let out = if out.is_absolute() {
        out.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| EnvError::new("AKR-I003", format!("no current directory: {error}")))?
            .join(out)
    };
    std::fs::create_dir_all(&out).map_err(|error| {
        EnvError::new(
            "AKR-I003",
            format!("cannot create {}: {error}", out.display()),
        )
    })?;
    let source_graph = session.source_graph();
    let graph = source_graph
        .strip_prefix("sha256:")
        .unwrap_or(&source_graph)
        .to_owned();
    let namespace = session
        .ledger
        .project
        .namespaces
        .iter()
        .next()
        .map_or_else(|| "ledger".to_owned(), ToString::to_string);
    let corpus_id = format!("akr-{namespace}");
    let rows = akr_core::store::search_rows(&session.ledger);

    let corpus = format!(
        "schema = \"gd-cef-v1\"\ncorpus_id = {}\nname = {}\nlanguage = \"en\"\n\
         snapshot_id = \"{graph}\"\nrights_id = \"private\"\ntext_profile = \"words\"\n",
        toml_string(&corpus_id),
        toml_string(&format!("AKR ledger {namespace}")),
    );
    let mut works = String::new();
    let mut passages = String::new();
    let mut mapping = Vec::with_capacity(rows.len());
    for row in &rows {
        let work_id = format!("{}@{}", row.key, row.rev);
        let passage_id = format!("{work_id}#record");
        let text = [
            row.title.as_str(),
            row.body.as_str(),
            row.claims.as_str(),
            row.aliases.as_str(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
        works.push_str(
            &Value::object(vec![
                ("work_id", Value::string(work_id.clone())),
                ("title_zh", Value::string(row.title.clone())),
                ("title_en", Value::string(row.title.clone())),
            ])
            .to_compact(),
        );
        works.push('\n');
        passages.push_str(
            &Value::object(vec![
                ("passage_id", Value::string(passage_id.clone())),
                ("work_id", Value::string(work_id)),
                ("text", Value::string(text)),
                (
                    "heading_path",
                    Value::string(format!("{} > {} > {}", row.kind, row.state, row.key)),
                ),
            ])
            .to_compact(),
        );
        passages.push('\n');
        mapping.push(Value::object(vec![
            ("passage_id", Value::string(passage_id)),
            ("key", Value::string(row.key.clone())),
            ("rev", Value::integer(i64::from(row.rev))),
            ("kind", Value::string(row.kind)),
            ("state", Value::string(row.state)),
            ("title", Value::string(row.title.clone())),
        ]));
    }
    let manifest = Value::object(vec![
        ("schema", Value::string("akr-search-export-v1")),
        ("source_graph_hash", Value::string(graph.clone())),
        ("records", Value::integer(rows.len() as i64)),
        ("rows", Value::array(mapping)),
    ]);
    for (name, contents) in [
        ("corpus.toml", corpus),
        ("works.jsonl", works),
        ("passages.jsonl", passages),
        ("akr-export.json", manifest.to_compact()),
    ] {
        let path = out.join(name);
        std::fs::write(&path, contents).map_err(|error| {
            EnvError::new(
                "AKR-I002",
                format!("cannot write {}: {error}", path.display()),
            )
        })?;
    }
    Ok(Output::text(format!(
        "exported {} records to {} (corpus {corpus_id}, snapshot {})\n",
        rows.len(),
        out.display(),
        &graph[..graph.len().min(12)],
    ))
    .with_result(Value::object(vec![
        ("out", Value::string(out.display().to_string())),
        ("corpus_id", Value::string(corpus_id)),
        (
            "source_graph_hash",
            Value::string(format!("sha256:{graph}")),
        ),
        ("records", Value::integer(rows.len() as i64)),
    ])))
}

#[cfg(not(feature = "fts5"))]
fn export_search(_session: &Session, _out: &Path) -> Result<Output, EnvError> {
    Err(EnvError::new(
        "AKR-I022",
        "export search requires a full-text index; this binary was built without FTS5",
    ))
}

/// A TOML basic string: quoted, with backslashes, quotes and control characters escaped.
#[cfg(feature = "fts5")]
fn toml_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// What the search cache is current against, for this binary and this ledger.
#[cfg(feature = "fts5")]
fn search_stamp(source_graph: &str) -> akr_core::store::SearchStamp<'_> {
    akr_core::store::SearchStamp {
        tool: TOOL_VERSION,
        grammar: GRAMMAR_VERSION,
        vocabulary: VOCABULARY_VERSION,
        source_graph,
    }
}

/// Brings the search cache in line with the ledger after `akr build` wrote the full index,
/// so the first search after a build is already warm.
#[cfg(feature = "fts5")]
fn search_index_build(session: &Session) -> Result<(), EnvError> {
    if session.global.no_rebuild {
        return Ok(());
    }
    let path = akr_core::store::search_cache_path(&session.akr_dir);
    let source_graph = session.source_graph();
    akr_core::store::sync_search(&path, &session.ledger, &search_stamp(&source_graph))
        .map(|_| ())
        .map_err(|error| EnvError::new(error.code.as_str(), error.message))
}

#[cfg(not(feature = "fts5"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "same signature as the fts5 build, so the caller has no cfg in it"
)]
fn search_index_build(_session: &Session) -> Result<(), EnvError> {
    Ok(())
}

#[cfg(feature = "fts5")]
#[allow(clippy::too_many_arguments)]
fn search(
    session: &mut Session,
    query: &str,
    raw_fts: bool,
    kinds: &[String],
    states: &[String],
    slot: Option<&str>,
    limit: Option<usize>,
    all: bool,
) -> Result<Output, EnvError> {
    let effective_query = if !raw_fts && query.trim() == "*" {
        ""
    } else {
        query
    };
    let fetch_limit = if slot.is_some() || all {
        Some(0)
    } else {
        limit
    };
    let request = akr_core::store::Request {
        query: effective_query.to_owned(),
        raw_fts,
        kinds: kinds.to_vec(),
        states: states.to_vec(),
        limit: fetch_limit,
    };
    let path = akr_core::store::search_cache_path(&session.akr_dir);
    ensure_search_index(session, &path)?;
    let page = akr_core::store::search_page(&path, &request)
        .map_err(|error| EnvError::new(error.code.as_str(), error.message))?;
    let mut hits = page.hits;
    let total_count = if let Some(slot_name) = slot {
        let needle = effective_query.trim().to_ascii_lowercase();
        let wanted_slot = akr_core::model::ContentSlot::from_name(slot_name);
        hits.retain(|hit| {
            let Ok(key) = akr_core::model::LogicalKey::parse(&hit.key) else {
                return false;
            };
            let Some(record) = session.ledger.get(&RevisionId::new(key, hit.rev)) else {
                return false;
            };
            slot_matches(record, slot_name, wanted_slot, &needle)
        });
        let matched = hits.len();
        if !all {
            let cap = limit.unwrap_or(20);
            hits.truncate(cap);
        }
        matched
    } else {
        page.total
    };
    let truncated = total_count > hits.len();

    // Columns are padded to the widest cell, as `docs/07-cli.md` §6 shows them. Results are
    // read down the page rather than across, and ragged columns make that work.
    let reference: Vec<String> = hits
        .iter()
        .map(|hit| format!("{}/{}", hit.key, hit.rev))
        .collect();
    let widest = |cells: &[String]| cells.iter().map(String::len).max().unwrap_or(0);
    let kinds: Vec<String> = hits.iter().map(|hit| hit.kind.clone()).collect();
    let states: Vec<String> = hits.iter().map(|hit| hit.state.clone()).collect();
    let (key_width, kind_width, state_width) =
        (widest(&reference), widest(&kinds), widest(&states));

    let mut text = String::new();
    for (index, hit) in hits.iter().enumerate() {
        text.push_str(&format!(
            "  {:.2}  {:key_width$}  {:kind_width$} {:state_width$}  {}\n",
            hit.score, reference[index], kinds[index], states[index], hit.title
        ));
    }
    if truncated {
        text.push_str(&format!(
            "{} of {} results (truncated; pass --all or --limit {})\n",
            hits.len(),
            total_count,
            total_count
        ));
    } else {
        text.push_str(&format!(
            "{} result{}\n",
            hits.len(),
            if hits.len() == 1 { "" } else { "s" }
        ));
    }
    if hits.is_empty() {
        text.push_str("help: use an empty query to list heads with these filters; widen --kind/--state or try fewer search terms\n");
    }

    let results: Vec<Value> = hits
        .iter()
        .map(|hit| {
            Value::object(vec![
                ("key", Value::string(hit.key.clone())),
                ("rev", Value::integer(i64::from(hit.rev))),
                ("kind", Value::string(hit.kind.clone())),
                ("state", Value::string(hit.state.clone())),
                ("title", Value::string(hit.title.clone())),
                ("score", Value::string(format!("{:.2}", hit.score))),
            ])
        })
        .collect();
    Ok(Output::text(text).with_result(Value::object(vec![
        ("query", Value::string(query.to_owned())),
        ("results", Value::array(results)),
        ("count", Value::integer(hits.len() as i64)),
        ("total_count", Value::integer(total_count as i64)),
        ("truncated", Value::bool(truncated)),
        ("index_stale", Value::bool(false)),
        ("cache_stale", Value::bool(false)),
        ("backend", Value::string("fts_index")),
        ("ledger_revision", Value::string(session.source_graph())),
        (
            "cache_revision",
            Value::string(
                akr_core::store::cached_source_graph_hash(&path)
                    .map(|hash| format!("sha256:{hash}"))
                    .unwrap_or_else(|| "unknown".to_owned()),
            ),
        ),
    ])))
}

/// `akr start` — orient an ambiguous task before committing to a context anchor.
#[cfg(feature = "fts5")]
fn start(
    session: &mut Session,
    task: &str,
    paths: &[akr_core::model::Glob],
    budget: Option<usize>,
) -> Result<Output, EnvError> {
    let handoff = crate::handoff::assemble(session, budget)?;
    let output = if let Some(ledger) = &handoff.fallback_ledger {
        planning_search_fallback(ledger, task)
    } else {
        search(
            session,
            task,
            false,
            &["milestone".into(), "work".into(), "track".into()],
            &[],
            None,
            None,
            false,
        )?
    };
    let actionable_closure: Vec<_> = {
        let model = session.resolve();
        akr_core::freshness::closure_candidates(&model)
            .into_iter()
            .filter(|c| c.reason.is_actionable())
            .collect()
    };
    Ok(finish_start(
        output,
        &session.root,
        task,
        paths,
        budget,
        handoff,
        &actionable_closure,
    ))
}

fn finish_start(
    mut output: Output,
    root: &Path,
    task: &str,
    paths: &[akr_core::model::Glob],
    budget: Option<usize>,
    handoff: crate::handoff::Handoff,
    closure_candidates: &[akr_core::freshness::ClosureCandidate],
) -> Output {
    let results = output
        .result
        .get("results")
        .and_then(Value::as_array)
        .map(|results| results.to_vec())
        .unwrap_or_default();
    if let Value::Object(fields) = &mut output.result {
        if results.is_empty() {
            let (fallback, hit_count) = workspace_fallback(root, task);
            output.text.push_str(
                "\nNo live AKR planning record matched this task. This does not mean no plan exists.\n\
                 Next: read any user-supplied plan, inspect Git history, register outside advice\n\
                 with `akr source add`, then adopt the governing intent into an AKR record.\n",
            );
            if hit_count > 0 {
                output.text.push_str(&format!(
                    "Workspace fallback found {hit_count} non-authoritative text hit(s); inspect them before adopting a plan.\n"
                ));
            }
            fields.push((
                "coverage".into(),
                Value::object(vec![
                    ("status", Value::string("no_planning_match")),
                    (
                        "message",
                        Value::string(
                            "No live AKR planning record matched this task; this is a ledger-coverage result, not proof that no plan exists.",
                        ),
                    ),
                    (
                        "next_steps",
                        Value::array(vec![
                            Value::string("Read any user-supplied plan or path before broadening the query."),
                            Value::string("Inspect relevant Git history and the current worktree."),
                            Value::string("Register outside advice with `akr source add` (or `knowledge.source_add`) when it should remain provenance."),
                            Value::string("Adopt the governing intent into a self-contained AKR planning record before continuing implementation."),
                        ]),
                    ),
                ]),
            ));
            fields.push(("workspace_fallback".into(), fallback));
        } else {
            fields.push(("planning_candidates".into(), Value::array(results.clone())));
            if task.contains('/') || task.contains('\\') {
                let (fallback, hit_count) = workspace_fallback(root, task);
                if hit_count > 0 {
                    output.text.push_str(&format!(
                        "Workspace fallback also found {hit_count} non-authoritative text hit(s) for the supplied path; inspect them before adopting a plan.\n"
                    ));
                    fields.push(("workspace_fallback".into(), fallback));
                }
            }
        }
        let lone = (results.len() == 1)
            .then(|| results[0].get("key").and_then(Value::as_str))
            .flatten();
        let weak = lone.is_some_and(|goal| {
            let title = results[0]
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("");
            !names_the_task(task, &format!("{goal} {title}"))
        });
        if weak {
            output.text.push_str(
                "\nThe only candidate shares fewer than two of the task's words in its key and\n\
                 title, so it is listed, not recommended. Confirm it governs this task before\n\
                 reading its context; otherwise treat this as no planning match.\n",
            );
            fields.push((
                "coverage".into(),
                Value::object(vec![
                    ("status", Value::string("weak_match")),
                    (
                        "message",
                        Value::string(
                            "The only planning candidate matched on few task words; it is not recommended as this task's context.",
                        ),
                    ),
                ]),
            ));
        }
        if let Some(goal) = lone.filter(|_| !weak) {
            let mut arguments = vec![("goal".into(), Value::string(goal.to_owned()))];
            if !paths.is_empty() {
                arguments.push((
                    "paths".into(),
                    Value::array(
                        paths
                            .iter()
                            .map(|path| Value::string(path.as_str()))
                            .collect(),
                    ),
                ));
            }
            if let Some(budget) = budget {
                arguments.push(("budget".into(), Value::integer(budget as i64)));
            }
            fields.push((
                "recommended_context".into(),
                Value::object(vec![
                    ("command", Value::string("akr context")),
                    ("arguments", Value::Object(arguments)),
                ]),
            ));
        }
        fields.push(("handoff".into(), handoff.value));
        if !closure_candidates.is_empty() {
            let shown = closure_candidates.len().min(5);
            output.text.push_str(&format!(
                "\nClosure candidates ({} actionable; see `akr review-queue --closure-only`):\n",
                closure_candidates.len()
            ));
            for candidate in closure_candidates.iter().take(shown) {
                output.text.push_str(&format!(
                    "  {} — {} (next: {})\n",
                    candidate.id,
                    candidate.reason.summary(),
                    candidate.hint
                ));
            }
            if closure_candidates.len() > shown {
                output.text.push_str(&format!(
                    "  … and {} more\n",
                    closure_candidates.len() - shown
                ));
            }
            fields.push((
                "closure_candidates".into(),
                Value::array(
                    closure_candidates
                        .iter()
                        .take(shown)
                        .map(closure_candidate_json)
                        .collect(),
                ),
            ));
        }
        if let Some((line, value)) = delegation_notice(root) {
            output.text.push_str(&line);
            fields.push(("handoff_session".into(), value));
        }
    }
    output.text = format!("{}{}", handoff.text, output.text);
    output
}

/// Whether a lone planning hit names the task, rather than sharing one stray word with it.
///
/// Search joins the task's words with OR, so a single generic word ("state", "audit")
/// is enough to return a record, and a lone result used to be recommended as the task's
/// context on that alone — an interaction-state audit was pointed at a raster SIMD
/// proposal (`pixelkit.papercut.during-an-interaction-state-audit-knowledge`). Two
/// shared words, or the only one a one-word task has, is the bar for a recommendation.
fn names_the_task(task: &str, label: &str) -> bool {
    const STOP: &[&str] = &["the", "and", "for", "with", "from", "into", "this", "that"];
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_alphanumeric())
            .map(str::to_lowercase)
            .filter(|word| word.len() >= 3 && !STOP.contains(&word.as_str()))
            .collect()
    };
    let mut terms = words(task);
    terms.sort();
    terms.dedup();
    let label = words(label);
    let shared = terms
        .iter()
        .filter(|term| {
            label.iter().any(|word| {
                word == *term
                    || (word.len().min(term.len()) >= 4
                        && (word.starts_with(term.as_str()) || term.starts_with(word.as_str())))
            })
        })
        .count();
    shared >= terms.len().min(2)
}

/// The line `akr start` prints when a handoff session is open.
///
/// A child agent should open the packet it was given rather than re-deriving the project
/// from scratch: that re-derivation is the whole cost the capsules exist to remove, and
/// five children paying it produce five accounts of one answer that do not always agree
/// (D-041). AKR cannot see process ancestry, so it cannot *know* that this caller is a
/// child — but the harness can say so, and when `AKR_HANDOFF_PACKET` names a packet this
/// says exactly what to run instead. Without it, the conditional is the honest form.
///
/// It is a line rather than a diagnostic. What is open in `.agent/handoffs/` is a fact
/// about the working tree, not a contradiction in the ledger, and facts about the working
/// tree never change an exit code (D-024, D-036).
fn delegation_notice(root: &Path) -> Option<(String, Value)> {
    let session = crate::handoff::packet::current_session(root)?;
    let assigned = std::env::var("AKR_HANDOFF_PACKET")
        .ok()
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty());
    let line = match &assigned {
        Some(packet) => format!(
            "\nhandoff      you hold packet {packet} — `akr handoff open {packet}` carries \
             this orientation already;\n             this call re-derived it.\n"
        ),
        None => format!(
            "\nhandoff      session {session} is open. If you were given a packet id, \
             `akr handoff open <id>`\n             instead: it inherits this orientation \
             and names what not to repeat.\n"
        ),
    };
    let value = Value::object(vec![
        ("session", Value::string(session)),
        (
            "assigned_packet",
            assigned.map_or(Value::Null, Value::string),
        ),
    ]);
    Some((line, value))
}

/// A deterministic ledger-only orientation when the working ledger is invalid and the
/// handoff has deliberately fallen back to the separately parsed HEAD snapshot. The
/// normal path remains FTS5; this path exists so an invalid overlay cannot force start to
/// query or rebuild an index from knowledge it has just declined to trust.
fn planning_search_fallback(ledger: &akr_core::model::Ledger, task: &str) -> Output {
    let terms: Vec<String> = task
        .split(|character: char| !character.is_alphanumeric())
        .map(|term| term.to_ascii_lowercase())
        .filter(|term| term.len() >= 3)
        .collect();
    let mut hits: Vec<(usize, &akr_core::model::Record)> = ledger
        .records()
        .iter()
        .filter(|record| {
            matches!(
                record.kind,
                akr_core::model::Kind::Milestone
                    | akr_core::model::Kind::Work
                    | akr_core::model::Kind::Track
            ) && record.is_live()
                && ledger
                    .head(&record.id.key)
                    .is_ok_and(|head| head.id == record.id)
        })
        .filter_map(|record| {
            let searchable = format!(
                "{} {} {}",
                record.id.key,
                record.title,
                record
                    .get(akr_core::model::ContentSlot::Intent)
                    .map_or("", |value| match value {
                        akr_core::model::ContentValue::Text(text)
                        | akr_core::model::ContentValue::Prose(text) => text,
                        _ => "",
                    })
            )
            .to_ascii_lowercase();
            let score = terms
                .iter()
                .filter(|term| searchable.contains(term.as_str()))
                .count();
            (score > 0).then_some((score, record))
        })
        .collect();
    hits.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.id.cmp(&right.1.id))
    });
    hits.truncate(20);

    let mut text = String::new();
    let results: Vec<Value> = hits
        .iter()
        .map(|(score, record)| {
            text.push_str(&format!(
                "  {:.2}  {}/{}  {} {}  {}\n",
                *score as f64,
                record.id.key,
                record.id.revision,
                record.kind.name(),
                record.state.name(),
                record.title
            ));
            Value::object(vec![
                ("key", Value::string(record.id.key.to_string())),
                ("rev", Value::integer(i64::from(record.id.revision))),
                ("kind", Value::string(record.kind.name())),
                ("state", Value::string(record.state.name())),
                ("title", Value::string(record.title.clone())),
                ("score", Value::string(format!("{:.2}", *score as f64))),
            ])
        })
        .collect();
    text.push_str(&format!("{} results\n", results.len()));
    Output::text(text).with_result(Value::object(vec![
        ("query", Value::string(task)),
        ("results", Value::array(results)),
        ("count", Value::integer(hits.len() as i64)),
        ("index_stale", Value::bool(false)),
        ("cache_stale", Value::bool(false)),
        ("backend", Value::string("validated_head_fallback")),
    ]))
}

/// A bounded, non-authoritative fallback for a task that has no ledger planning match.
///
/// This deliberately scans the working tree itself instead of invoking an MCP connector or
/// shell utility: it is available on every supported platform and can reveal untracked intake
/// documents without claiming that their contents are adopted project knowledge.
fn workspace_fallback(root: &Path, task: &str) -> (Value, usize) {
    const MAX_FILES: usize = 10_000;
    const MAX_FILE_BYTES: u64 = 1_000_000;
    const MAX_HITS: usize = 12;
    let mut terms: Vec<String> = task
        .split(|c: char| !c.is_alphanumeric())
        .map(|term| term.to_ascii_lowercase())
        .filter(|term| term.len() >= 4)
        .filter(|term| {
            !matches!(
                term.as_str(),
                "with"
                    | "from"
                    | "that"
                    | "this"
                    | "while"
                    | "into"
                    | "their"
                    | "which"
                    | "before"
                    | "after"
            )
        })
        .collect();
    terms.sort();
    terms.dedup();
    // A multi-word task needs corroboration from more than one useful term. This keeps a
    // generic word such as "work" from drowning out a specific untracked plan document.
    let minimum_score = if terms.len() > 1 { 2 } else { 1 };
    let mut pending = vec![root.to_path_buf()];
    let mut scanned = 0usize;
    let mut hits: Vec<(usize, String, usize, String)> = Vec::new();
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                if !matches!(
                    name.as_ref(),
                    ".git" | ".akr" | "target" | "node_modules" | ".agent" | ".agents"
                ) {
                    pending.push(path);
                }
                continue;
            }
            if scanned >= MAX_FILES
                || entry
                    .metadata()
                    .map(|meta| meta.len() > MAX_FILE_BYTES)
                    .unwrap_or(true)
            {
                continue;
            }
            scanned += 1;
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let searchable = format!(
                "{}\n{}",
                relative.to_ascii_lowercase(),
                text.to_ascii_lowercase()
            );
            let score = terms
                .iter()
                .filter(|term| searchable.contains(term.as_str()))
                .count();
            if score < minimum_score {
                continue;
            }
            let best_line = text.lines().enumerate().max_by_key(|(_, line)| {
                let lower = line.to_ascii_lowercase();
                terms
                    .iter()
                    .filter(|term| lower.contains(term.as_str()))
                    .count()
            });
            let (line_index, line) = best_line.unwrap_or((0, ""));
            let excerpt: String = line.trim().chars().take(240).collect();
            hits.push((score, relative, line_index + 1, excerpt));
        }
    }
    hits.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.2.cmp(&right.2))
    });
    hits.truncate(MAX_HITS);
    let hit_count = hits.len();
    (
        Value::object(vec![
            (
                "provenance",
                Value::string("workspace text scan; non-authoritative and not AKR knowledge"),
            ),
            ("scanned_files", Value::integer(scanned as i64)),
            (
                "terms",
                Value::array(terms.into_iter().map(Value::string).collect()),
            ),
            (
                "hits",
                Value::array(
                    hits.into_iter()
                        .map(|(score, path, line, excerpt)| {
                            Value::object(vec![
                                ("path", Value::string(path)),
                                ("line", Value::integer(line as i64)),
                                ("excerpt", Value::string(excerpt)),
                                ("matched_terms", Value::integer(score as i64)),
                            ])
                        })
                        .collect(),
                ),
            ),
        ]),
        hit_count,
    )
}

#[cfg(not(feature = "fts5"))]
fn start(
    session: &mut Session,
    task: &str,
    paths: &[akr_core::model::Glob],
    budget: Option<usize>,
) -> Result<Output, EnvError> {
    let handoff = crate::handoff::assemble(session, budget)?;
    let ledger = handoff.fallback_ledger.as_ref().unwrap_or(&session.ledger);
    let output = planning_search_fallback(ledger, task);
    let actionable_closure: Vec<_> = {
        let model = session.resolve();
        akr_core::freshness::closure_candidates(&model)
            .into_iter()
            .filter(|c| c.reason.is_actionable())
            .collect()
    };
    Ok(finish_start(
        output,
        &session.root,
        task,
        paths,
        budget,
        handoff,
        &actionable_closure,
    ))
}

/// The same command in a binary built without FTS5.
///
/// P7 exit criterion 4: the failure is `AKR-I022` and it affects nothing else. Every other
/// command in this file is reachable and correct in this configuration, because none of
/// them reads the index.
#[cfg(not(feature = "fts5"))]
#[allow(clippy::too_many_arguments)]
fn search(
    _session: &mut Session,
    _query: &str,
    _raw_fts: bool,
    _kinds: &[String],
    _states: &[String],
    _slot: Option<&str>,
    _limit: Option<usize>,
    _all: bool,
) -> Result<Output, EnvError> {
    Err(EnvError::new(
        "AKR-I022",
        "search requires a full-text index; this cache was built without FTS5",
    )
    .help("use `akr get` for a known key, or `akr context` for a whole bundle"))
}

#[cfg(feature = "fts5")]
fn slot_matches(
    record: &akr_core::model::Record,
    slot_name: &str,
    content_slot: Option<akr_core::model::ContentSlot>,
    needle: &str,
) -> bool {
    let contains = |text: &str| {
        if needle.is_empty() {
            return !text.trim().is_empty();
        }
        let lower = text.to_ascii_lowercase();
        needle.split_whitespace().any(|word| lower.contains(word))
    };
    if let Some(slot) = content_slot {
        return match record.get(slot) {
            Some(
                akr_core::model::ContentValue::Prose(t) | akr_core::model::ContentValue::Text(t),
            ) => contains(t),
            Some(akr_core::model::ContentValue::Strings(items)) => {
                items.iter().any(|s| contains(s))
            }
            Some(akr_core::model::ContentValue::Globs(items)) => {
                items.iter().any(|g| contains(g.as_str()))
            }
            Some(akr_core::model::ContentValue::Refs(items)) => {
                items.iter().any(|r| contains(&r.to_string()))
            }
            Some(akr_core::model::ContentValue::Commit(c)) => contains(c.as_str()),
            Some(akr_core::model::ContentValue::Date(d)) => contains(&d.to_string()),
            Some(akr_core::model::ContentValue::Enum(e)) => contains(e.as_str()),
            None => false,
        };
    }
    match slot_name {
        "title" => contains(&record.title),
        "topic" => record.topic.as_ref().is_some_and(|t| contains(t.as_str())),
        "scope" => record
            .scope
            .iter()
            .any(|term| contains(&format!("{term:?}"))),
        "acceptance" => record.acceptance.as_ref().is_some_and(|a| {
            a.checks.iter().any(|c| {
                contains(c.id.as_str())
                    || contains(&c.statement)
                    || c.command.as_deref().is_some_and(contains)
            })
        }),
        "claims" | "claim" => record
            .claims
            .iter()
            .any(|c| contains(c.anchor.as_str()) || contains(&c.text)),
        other => akr_core::model::Relation::from_name(other)
            .is_some_and(|rel| record.targets(rel).iter().any(|r| contains(&r.to_string()))),
    }
}

fn context(
    session: &Session,
    goal: &str,
    paths: &[akr_core::model::Glob],
    budget: Option<usize>,
    section: Option<&str>,
) -> Result<Output, EnvError> {
    if session.ledger.records().is_empty() {
        return Err(EnvError::new(
            "AKR-X001",
            "knowledge ledger has no records yet",
        )
        .help("create the first planning record with `knowledge.propose`, then use its key as the context goal"));
    }
    let section_filter = match section {
        Some(name) => Some(akr_core::context::Section::from_id(name).ok_or_else(|| {
            EnvError::new(
                "AKR-C004",
                format!(
                    "--section: {name:?} is not a context section; valid sections are {}",
                    akr_core::context::Section::ALL
                        .iter()
                        .map(|s| s.id())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )
        })?),
        None => None,
    };
    let model = session.resolve();
    let queue = session.review_queue();
    let freshness = session.freshness(&queue);

    let mut request = Request::new(goal);
    request.paths = paths.to_vec();
    request.budget = budget;
    request.section = section_filter;

    let bundle = assemble(&model, &freshness, &request).map_err(|error| {
        let code = match &error {
            akr_core::context::ContextError::GoalUnresolved(_) => "AKR-X001",
            akr_core::context::ContextError::GoalTerminal { id, .. } => {
                return EnvError::new("AKR-X002", error.to_string())
                    .help(format!("retrieve it with `akr get {id}`; use `akr start <task>` to find live work"));
            }
            akr_core::context::ContextError::GoalKind { id, .. } => {
                return EnvError::new("AKR-X003", error.to_string())
                    .help(format!("retrieve it with `akr get {id}`; context requires a live milestone, work or track"));
            }
            akr_core::context::ContextError::GoalRevision { head, .. } => {
                return EnvError::new("AKR-X004", error.to_string())
                    .help(format!("use the current head with `akr context --goal {head}`; retrieve history with `akr get {} --history`", head.key));
            }
            akr_core::context::ContextError::GoalAnchor(goal) => {
                return EnvError::new("AKR-X005", error.to_string())
                    .help(format!("retrieve the anchor with `akr get {goal}`; remove the #anchor for context"));
            }
            akr_core::context::ContextError::BadPath { .. } => "AKR-X011",
            akr_core::context::ContextError::BudgetTooSmall { required, .. } => {
                return EnvError::new("AKR-X021", error.to_string()).help(format!(
                    "retry with --budget (budget_tokens over MCP) >= {required}, or narrow --paths; the mandatory graph and acceptance sections cannot be truncated"
                ));
            }
        };
        EnvError::new(code, error.to_string())
    })?;

    let text = render_text(&bundle, &model, &freshness);
    let result = render_json(&bundle, &model);
    let delivered = delivered_tokens(&text, &result);
    let result = match budget {
        Some(requested) if requested > 0 => {
            with_budget_accounting(result, requested, delivered, &bundle)
        }
        _ => result,
    };
    Ok(Output::text(text).with_result(result))
}

/// What a bundle costs to deliver: the rendered text and the JSON half, which MCP sends
/// together and which the budget is stated in. The estimator is the one assembly budgets
/// with, so the figure reported is the figure that was enforced.
fn delivered_tokens(text: &str, result: &Value) -> usize {
    akr_core::context::estimate_tokens(text)
        + akr_core::context::estimate_tokens(&result.to_pretty())
}

/// States what the budget asked for and what it got, on every budgeted bundle.
///
/// Assembly measures the rendered bundle and reduces it to fit (`docs/09-context-assembly.md`
/// §6): prose first, then whole records withheld by name, the goal never. What it reduced
/// is stated here with the way back to it, and a bundle that stays irreducible above the
/// request — the goal, plan, acceptance, contradictions and staleness alone exceed it —
/// says so too. Doing either silently is how a caller ends up trusting a number the result
/// never honoured.
fn with_budget_accounting(
    result: Value,
    requested: usize,
    delivered: usize,
    bundle: &akr_core::context::Bundle,
) -> Value {
    let mut accounting = vec![
        (
            "requested_tokens",
            Value::integer(i64::try_from(requested).unwrap_or(i64::MAX)),
        ),
        (
            "delivered_tokens",
            Value::integer(i64::try_from(delivered).unwrap_or(i64::MAX)),
        ),
    ];
    let withheld = bundle.withheld_count();
    if withheld > 0 || !bundle.truncated.is_empty() {
        accounting.push((
            "withheld_records",
            Value::integer(i64::try_from(withheld).unwrap_or(i64::MAX)),
        ));
        accounting.push((
            "truncated_records",
            Value::integer(i64::try_from(bundle.truncated.len()).unwrap_or(i64::MAX)),
        ));
        accounting.push((
            "continue",
            Value::string(
                "records under `withheld` were left out whole and records under \
                 `truncated_prose` lost their prose, to fit the budget; read any of them \
                 with `knowledge.get` / `akr get <key>`, or narrow `paths` to keep them in \
                 the bundle. The goal is never reduced.",
            ),
        ));
    }
    if delivered > requested || bundle.budget_exceeded {
        accounting.push(("budget_exceeded", Value::bool(true)));
        if let Some(req) = bundle.required_tokens {
            accounting.push((
                "required_tokens",
                Value::integer(i64::try_from(req).unwrap_or(i64::MAX)),
            ));
        }
        accounting.push((
            "note",
            Value::string(
                "the bundle's mandatory content — the goal, its immediate parent milestone/track, \
                 the goal's own acceptance verdicts, and contradictions — exceeds the requested \
                 budget. Raise `budget_tokens` or request one section via `section` / `--section`.",
            ),
        ));
    }
    let Value::Object(mut fields) = result else {
        return result;
    };
    fields.retain(|(name, _)| name != "budget");
    fields.push(("budget".to_owned(), Value::object(accounting)));
    Value::Object(fields)
}

// -------------------------------------------------------------------------------------
// explain
// -------------------------------------------------------------------------------------

const CODES_LANG: &str = include_str!("../../../spec/diagnostics/codes-lang.md");
const CODES_RUNTIME: &str = include_str!("../../../spec/diagnostics/codes-runtime.md");
const DECISIONS: &str = include_str!("../../../docs/DECISIONS.md");

/// Prints a registry entry for a code, or a catalogue entry for a rule.
///
/// The registries are compiled in: `akr explain` needs no workspace, which is the point —
/// somebody reading a CI log should be able to look a code up without a checkout.
fn explain(subject: &str) -> Output {
    if subject.eq_ignore_ascii_case("secret") || subject.eq_ignore_ascii_case("secrets") {
        return Output::plain(
            format!(
                "secret — local-only category outside the public record graph\n\n{}\nReference: docs/18-private-secrets.md\n",
                crate::args::help_for("secret").unwrap_or_default()
            ),
            Value::object(vec![
                ("category", Value::string("secret")),
                ("storage", Value::string(akr_core::secrets::DIRECTORY)),
                (
                    "citation",
                    Value::string("{{secret:<32 lowercase hex digits>}}"),
                ),
                (
                    "public_rendering",
                    Value::string(akr_core::secrets::REDACTED),
                ),
                ("public_record_kind", Value::bool(false)),
            ]),
        );
    }
    if subject.eq_ignore_ascii_case("claim") || subject.eq_ignore_ascii_case("claims") {
        return Output::plain(
            "claim — addressable normative statements inside a record (D-011)\n\nclaim stable-anchor {\n    text \"\"\"\n        One self-contained normative statement that other records can cite.\n    \"\"\"\n    supported_by [ @project.obs.measurement/1 ]\n}\n\nretired_claims [ old-anchor ]\n\nAnchors are lowercase segments (letters, digits, hyphens) cited as @key#anchor or @key/rev#anchor.\nRetiring a claim removes its block and records its anchor in retired_claims so historical citations stay explicable.\nReference: docs/02-data-model.md, docs/DECISIONS.md (D-011).\n",
            Value::object(vec![
                ("subject", Value::string("claim")),
                ("decision", Value::string("D-011")),
            ]),
        );
    }
    if subject.eq_ignore_ascii_case("acceptance") {
        return Output::plain(
            "acceptance — checks on milestone/work records\n\nacceptance {\n    check smoke {\n        statement \"The command passes on the implementation.\"\n        method command\n        command \"cargo test -p my-crate smoke\"\n        verified_by [ @project.evidence.smoke/1 ]\n    }\n}\n\nMethods: manual, command, observation. A command check requires command.\nverified_by cites passing evidence; evidence describes observations, not what it verifies.\ncomplete --check smoke=@project.evidence.smoke/1 can attach evidence at completion.\nA revise acceptance overlay replaces the entire check set; include all checks to retain.\nReference: docs/02-data-model.md, docs/07-cli.md.\n",
            Value::object(vec![
                ("subject", Value::string("acceptance")),
                (
                    "methods",
                    Value::array(
                        ["manual", "command", "observation"]
                            .iter()
                            .map(|method| Value::string(*method))
                            .collect(),
                    ),
                ),
            ]),
        );
    }
    let wanted = subject.to_uppercase();
    let code_cell = format!("`{wanted}`");
    for registry in [CODES_LANG, CODES_RUNTIME] {
        for line in registry.lines() {
            if line.starts_with('|') {
                let cells: Vec<&str> = line.split('|').map(str::trim).collect();
                if cells.get(1) != Some(&code_cell.as_str()) {
                    continue;
                }
                let mut text = format!("{wanted}\n");
                for (label, cell) in ["title", "severity", "rule", "message", "cause"]
                    .iter()
                    .zip(cells.iter().skip(2))
                {
                    if !cell.is_empty() {
                        text.push_str(&format!("  {label:<10} {cell}\n"));
                    }
                }
                let registry_name = if std::ptr::eq(registry, CODES_LANG) {
                    "spec/diagnostics/codes-lang.md"
                } else {
                    "spec/diagnostics/codes-runtime.md"
                };
                text.push_str(&format!("  registry   {registry_name}\n"));
                return Output::text(text).with_result(Value::object(vec![
                    ("code", Value::string(wanted.clone())),
                    ("registry", Value::string(registry_name)),
                ]));
            }
        }
    }

    if let Some(rule) = akr_core::validate::RULES
        .iter()
        .find(|r| r.id.to_string() == wanted)
    {
        let text = format!(
            "{}\n  title      {}\n  code       {}\n  stage      {:?}\n  catalogue  docs/05-validation-rules.md\n",
            rule.id, rule.title, rule.code, rule.stage
        );
        return Output::text(text).with_result(Value::object(vec![
            ("rule", Value::string(rule.id.to_string())),
            ("code", Value::string(rule.code.as_str())),
        ]));
    }

    if let Some(kind) = akr_core::model::Kind::from_name(&subject.to_lowercase()) {
        return explain_kind(kind);
    }

    if wanted.starts_with("D-")
        && let Some(heading) = DECISIONS
            .lines()
            .find(|line| line.starts_with("## ") && line.contains(&wanted))
    {
        let title = heading.trim_start_matches("## ");
        return Output::text(format!(
            "{title}\n  catalogue  docs/DECISIONS.md\n  help       decision identifiers document design history; use `akr get` for ledger records\n"
        ))
        .with_result(Value::object(vec![
            ("decision", Value::string(wanted)),
            ("catalogue", Value::string("docs/DECISIONS.md")),
        ]));
    }

    Output {
        text: format!(
            "error[AKR-C004]: {subject:?} is neither a registered diagnostic code, a known \
             rule, nor a record kind\n"
        ),
        result: Value::Object(Vec::new()),
        diagnostics: Vec::new(),
        exit: Exit::Usage,
        commit: None,
        source_graph: String::new(),
    }
}

/// How many live records still carry a retired kind (D-046), as a build fact.
///
/// A fact and not a diagnostic: those records are valid, and a ledger is not in error for
/// holding its own history. The line is how a project learns it has folding it could do.
/// Silent when there are none.
fn retired_kinds_fact(model: &akr_core::resolve::ResolvedModel) -> String {
    let mut counts: std::collections::BTreeMap<akr_core::model::Kind, usize> =
        std::collections::BTreeMap::new();
    for record in model.ledger().records() {
        if record.is_live() && record.kind.is_retired() {
            *counts.entry(record.kind).or_default() += 1;
        }
    }
    if counts.is_empty() {
        return String::new();
    }
    let total: usize = counts.values().sum();
    let detail = counts
        .iter()
        .map(|(kind, count)| {
            format!(
                "{count} {kind} -> {}",
                kind.folds_into().map_or("?", akr_core::model::Kind::name)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "    {total} live record(s) of retired kinds ({detail}) — still valid; fold with `akr supersede <key> --with <new-key> --from <body>` when it is worth it (D-046)\n"
    )
}

/// The schema of one record kind: class, lifecycle, and slots, from the same tables the
/// type-checker reads. This is how an author learns what a kind requires *before* the
/// first `AKR-T001` rather than from it.
fn explain_kind(kind: akr_core::model::Kind) -> Output {
    let class = kind.class();
    let mut text = format!("{} — a record kind\n", kind.name());
    // What it is for, in the vocabulary's own words (D-049). The slot tables below say
    // what a kind accepts; nothing used to say what it was meant to hold.
    text.push_str(&format!("  purpose    {}\n", kind.purpose()));
    if let Some(into) = kind.folds_into() {
        text.push_str(&format!(
            "  retired    no new record may take this kind (AKR-T008, D-046). Write a `{into}` \
             instead; an existing {} stays readable, may be revised, and folds with \
             `akr supersede <key> --with <new-{into}-key> --from <body>`\n",
            kind.name()
        ));
    }
    text.push_str(&format!("  class      {}\n", class.name()));
    text.push_str(&format!(
        "  lifecycle  {}   (initial: {})\n",
        class
            .states()
            .iter()
            .map(|s| s.name())
            .collect::<Vec<_>>()
            .join(", "),
        class
            .initial()
            .iter()
            .map(|s| s.name())
            .collect::<Vec<_>>()
            .join(", "),
    ));

    let (required, optional): (Vec<_>, Vec<_>) =
        kind.content_slots().iter().partition(|spec| spec.required);
    // A closed slot prints its members, not the word `enum`. `explain` is the command the
    // write surfaces point at for "which slots may this kind have", and answering that
    // with a type name for the one slot that has a fixed vocabulary sends the author back
    // to guessing — `measurement` for an observation's `method` is the obvious guess, and
    // it is wrong (`akr.papercut.collated-19-papercuts-from-evidence-intake`).
    let names = |specs: &[&akr_core::model::ContentSlotSpec]| {
        specs
            .iter()
            .map(|spec| match kind.content_enum_values(spec.slot) {
                Some(values) => format!("{}: {}", spec.slot.name(), values.join("|")),
                None => format!("{}: {}", spec.slot.name(), spec.slot.value_type()),
            })
            .collect::<Vec<_>>()
    };
    let required = names(&required);
    let mut optional = names(&optional);
    text.push_str(&format!(
        "  required   {}{}\n",
        if required.is_empty() {
            "(no kind-specific slots)".to_owned()
        } else {
            required.join(", ")
        },
        if kind.requires_acceptance() {
            " — plus a non-empty acceptance block (V-008)"
        } else {
            ""
        },
    ));
    if kind.allows_acceptance() && !kind.requires_acceptance() {
        optional.push("acceptance".to_owned());
    }
    if !optional.is_empty() {
        text.push_str(&format!("  optional   {}\n", optional.join(", ")));
    }
    // What each slot is for (D-049) — the same lines the MCP slot schema carries.
    for spec in kind.content_slots() {
        if let Some(doc) = kind.slot_doc(spec.slot) {
            text.push_str(&format!("  {:<10} {doc}\n", spec.slot.name()));
        }
    }
    // `topic` either way round. Listing only what a kind accepts leaves an author who has
    // seen `topic` on the write surface to assume it is universal, and the refusal arrives
    // as an `AKR-C004` from a rule `explain` had every chance to mention
    // (`orderflower.papercut.while-proposing-a-work-record-the-generic`).
    if class.scope_required() {
        text.push_str("  scope      required; `topic` marks normative exclusivity (D-004b)\n");
    } else {
        text.push_str(&format!(
            "  topic      not accepted; a {} is not normative, and `topic` on one is \
             AKR-C004 (D-004b)\n",
            kind.name()
        ));
    }
    let relations = akr_core::model::Relation::ALL
        .iter()
        .filter(|relation| relation.domain().accepts(kind))
        .map(|relation| relation.name())
        .collect::<Vec<_>>();
    text.push_str(&format!("  relations  {}\n", relations.join(", ")));
    // How to write one. Without this line an agent learned the slot-list form by reading
    // record files, which the workflow forbids (Lege-ecosystem papercut
    // `akr-explain-decision-lists-relation-names`).
    if !relations.is_empty() {
        text.push_str(
            "  syntax     in a `--from` fragment, `<relation> [ @namespace.kind.slug/1, \
             @namespace.kind.slug/2 ]`; `supersedes` must name a revision (D-044)\n",
        );
    }
    if kind == akr_core::model::Kind::Observation {
        text.push_str(
            "  standing   verified requires provenance: `method`, a source block, or supporting evidence (V-022)\n",
        );
    }
    // The state-entry rules. V-021 refused the first `active` decision an author wrote
    // because `explain` had listed `supported_by` and `implements` among seven optional
    // relations and said nothing about one of them being required to leave `proposed`
    // (`akr.papercut.collated-19-papercuts-from-evidence-intake`, from Lege-ecosystem).
    if kind == akr_core::model::Kind::Decision {
        text.push_str(
            "  standing   active requires a live `implements`, `depends_on` or `supported_by` \
             edge to a requirement, policy, constraint or evidence-bearing record (V-021); \
             `proposed` carries no such requirement\n",
        );
    }
    if relations.contains(&"contradicts") {
        text.push_str(
            "  conflict   a `contradicts` edge between two live records needs `acknowledged true` \
             on one of them, or one side superseded (V-023)\n",
        );
    }
    text.push_str("  reference  docs/02-data-model.md; spec/tables/vocabulary.json\n");

    Output::text(text).with_result(Value::object(vec![
        ("kind", Value::string(kind.name())),
        ("class", Value::string(class.name())),
        (
            "required_slots",
            Value::array(required.into_iter().map(Value::string).collect()),
        ),
        (
            "optional_slots",
            Value::array(optional.into_iter().map(Value::string).collect()),
        ),
        ("accepts_topic", Value::bool(class.scope_required())),
        (
            "lifecycle",
            Value::array(
                class
                    .states()
                    .iter()
                    .map(|state| Value::string(state.name()))
                    .collect(),
            ),
        ),
    ]))
}

/// Turns a session's diagnostics into JSON, for the envelope.
#[must_use]
pub fn diagnostics_json(
    diagnostics: &[Diagnostic],
    sources: &akr_core::diagnostics::SourceMap,
    profile: Profile,
) -> Vec<Value> {
    diagnostics
        .iter()
        .map(|d| diagnostic_json(d, sources, profile))
        .collect()
}
