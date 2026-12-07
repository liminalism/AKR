//! The write commands of `docs/07-cli.md` §6, over `akr_core::ops`.
//!
//! Every one of them delegates the whole of §4's pipeline — parse, apply, validate,
//! format, write — to the library, and does three things of its own: turn command-line
//! strings into the library's request types, render an [`Applied`] or a [`Refused`], and
//! choose an exit status.
//!
//! # Refusals are rendered from structure, never from prose
//!
//! [`Refused`] carries `unfinished_children` and `unsatisfied_checks` as vectors. The
//! §6 samples — the list of children a supersession must dispose of, the `--disposition`
//! lines to copy — are built from those vectors here. Nothing parses a message string,
//! so a refusal renders identically however the library words it, and the MCP surface
//! can render the same data differently without either drifting.
//!
//! # Nothing here writes
//!
//! Not one line of this module touches the filesystem. That is not a stylistic
//! preference: `docs/07` §4 guarantees that a refused write leaves the working tree
//! byte-identical, and the guarantee is only checkable if there is exactly one writer.
//! `tests/writes.rs` hashes every source file around each refusing path.

use crate::args::Command;
use crate::commands::Output;
use crate::session::{EnvError, Exit, Session};
use akr_core::json::Value;
use akr_core::model::{
    Commit, ContentSlot, ContentValue, Date, EvidenceResult, Kind, LogicalKey,
    Outcome as DispositionOutcome, Record, Reference, Relation, RevisionId, State,
};
use akr_core::ops::{
    Applied, Change, ChangeKind, DispositionRequest, Edits, Refused, ReviseMode, WriteContext,
    WriteResult,
};
use std::collections::BTreeSet;
use std::path::Path;

fn missing_commit(session: &Session, suggest_flag: bool) -> EnvError {
    let hint = if suggest_flag {
        "make an initial commit, or pass --observed-at <commit>"
    } else {
        "make an initial commit, or pass observed_at"
    };
    if session.repository.is_some() {
        // No --observed-at here: a repository with no commits has nothing it could name,
        // and suggesting one sent a caller looking for a commit that does not exist.
        EnvError::new(
            "AKR-G001",
            "no commit to record: the repository has no commits yet",
        )
        .help(
            "an empirical record is anchored to a commit and this repository has none; \
             `git commit --allow-empty -m root` makes one, then retry",
        )
    } else if let Some(reason) = &session.git_unavailable {
        EnvError::new(
            "AKR-G002",
            format!("no commit to record: git could not be used: {reason}"),
        )
        .help(hint)
    } else {
        EnvError::new(
            "AKR-G001",
            "no commit to record: not inside a git repository",
        )
        .help(hint)
    }
}

/// Runs a write command.
///
/// # Errors
/// [`EnvError`] when an argument cannot be turned into a request at all — a malformed
/// key, an unknown kind, an unreadable `--from` file. A refusal from the library is not
/// an error here: it is an [`Output`] with exit 1, because the tool did its job.
pub fn run(session: &Session, command: &Command) -> Result<Output, EnvError> {
    let context = context_of(session);
    match command {
        Command::Propose {
            key,
            kind,
            title,
            from,
            no_acceptance,
        } => {
            let key = parse_key(key)?;
            let kind = match kind {
                Some(text) => parse_kind(text)?,
                None => kind_from_file(session, from.as_deref())?,
            };
            let mut template =
                body_from(session, from.as_deref(), &key, kind)?.map(|body| body.record);
            if let Some(reason) = no_acceptance {
                if reason.trim().is_empty() {
                    return Err(EnvError::new(
                        "AKR-C004",
                        "--no-acceptance requires a non-empty reason",
                    ));
                }
                let record = template.get_or_insert_with(|| {
                    let mut blank = akr_core::model::RecordBuilder::new(&key.to_string(), 1, kind)
                        .state(kind.class().initial()[0])
                        .build();
                    if let Some(t) = title.as_deref() {
                        blank.title = t.to_owned();
                    }
                    blank
                });
                akr_core::ops::apply_no_acceptance_opt_out(record, reason);
            }
            if let Some(record) = &template {
                ensure_commits_exist(session, &commits_named_by(record))?;
            }
            let mut result = akr_core::ops::propose(
                &context,
                &key,
                kind,
                title.as_deref().unwrap_or_default(),
                template.clone(),
            );
            note_unmatched_watches(session, &mut result, &key, template.as_ref());
            render(session, result)
        }
        Command::ProposeMany { from } => {
            let records = propose_records_from_file(session, from)?;
            propose_many(session, &context, &records)
        }
        Command::Revise {
            key,
            from,
            state,
            title,
            in_place,
            dispositions,
            no_acceptance,
        } => {
            let key = parse_key(key)?;
            let mode = if *in_place {
                ReviseMode::InPlace
            } else {
                ReviseMode::Auto
            };
            let mut edits = Edits {
                title: title.clone(),
                state: state.as_deref().map(parse_state).transpose()?,
                replace_with: None,
            };
            // `--from` is a slot-list overlay onto the head, the same merge
            // `knowledge.revise` already does. A replacement of the whole record is how
            // unspecified slots vanish (slice-8 acceptance, phase-4 depends_on, Candidate
            // D's scope) and how a body that said `state completed` still landed proposed.
            let kind = session
                .ledger
                .head(&key)
                .map(|head| head.kind)
                .unwrap_or(Kind::Work);
            if let Some(body) = body_from(session, from.as_deref(), &key, kind)? {
                ensure_commits_exist(
                    session,
                    &commits_introduced_by(session.ledger.head(&key).ok(), &body.record),
                )?;
                if let Ok(head) = session.ledger.head(&key) {
                    if edits.state.is_none() && body.mentioned.contains("state") {
                        edits.state = Some(body.record.state);
                    }
                    edits.replace_with =
                        Some(Box::new(overlay_from(head, &body.record, &body.mentioned)));
                } else {
                    edits.replace_with = Some(Box::new(body.record));
                }
            }
            if let Some(reason) = no_acceptance {
                if reason.trim().is_empty() {
                    return Err(EnvError::new(
                        "AKR-C004",
                        "--no-acceptance requires a non-empty reason",
                    ));
                }
                let mut target = edits
                    .replace_with
                    .take()
                    .map(|b| *b)
                    .or_else(|| session.ledger.head(&key).ok().cloned())
                    .ok_or_else(|| EnvError::new("AKR-L001", format!("{key} does not resolve")))?;
                akr_core::ops::apply_no_acceptance_opt_out(&mut target, reason);
                edits.replace_with = Some(Box::new(target));
            }
            let dispositions = parse_dispositions(dispositions)?;
            render(
                session,
                akr_core::ops::revise_with_dispositions(
                    &context,
                    &key,
                    mode,
                    &edits,
                    &dispositions,
                ),
            )
        }
        Command::Supersede {
            key,
            with,
            from,
            title,
            dispositions,
        } => {
            let key = parse_key(key)?;
            let replacement = with
                .as_deref()
                .map(parse_key)
                .transpose()?
                .unwrap_or_else(|| key.clone());
            let dispositions = parse_dispositions(dispositions)?;
            // `--from`/`--title` ask for the successor to be created in this write. The
            // body is read as propose reads one, with the old record's kind for a slot
            // list: `supersedes` replaces like with like, and the library refuses a file
            // that declares another kind.
            let successor = if from.is_some() || title.is_some() {
                let kind = session
                    .ledger
                    .head(&key)
                    .map(|head| head.kind)
                    .unwrap_or(Kind::Work);
                let template = body_from(session, from.as_deref(), &replacement, kind)?
                    .map(|body| body.record);
                if let Some(record) = &template {
                    ensure_commits_exist(session, &commits_named_by(record))?;
                }
                Some(akr_core::ops::NewSuccessor {
                    title: title.clone().unwrap_or_default(),
                    template,
                })
            } else {
                None
            };
            let template = successor.as_ref().and_then(|s| s.template.clone());
            let mut result = akr_core::ops::supersede_into(
                &context,
                &key,
                &replacement,
                successor,
                &dispositions,
            );
            note_unmatched_watches(session, &mut result, &replacement, template.as_ref());
            render(session, result)
        }
        Command::Complete {
            key,
            checks,
            passes,
            signoffs,
            note,
            partial,
        } => complete(
            session,
            &context,
            key,
            checks,
            passes,
            signoffs,
            note.as_deref(),
            *partial,
        ),
        Command::Trace { key, entries } => trace(session, &context, key, entries),
        Command::Abandon {
            key,
            reason,
            dispositions,
        } => {
            let key = parse_key(key)?;
            let dispositions = parse_dispositions(dispositions)?;
            render(
                session,
                akr_core::ops::abandon(
                    &context,
                    &key,
                    reason.as_deref().unwrap_or_default(),
                    &dispositions,
                ),
            )
        }
        Command::Papercut {
            message,
            agent,
            namespace,
            about,
            observed_at,
        } => papercut(
            session,
            &context,
            message,
            agent.as_deref(),
            namespace.as_deref(),
            about.as_deref(),
            observed_at.as_deref(),
        ),
        Command::PapercutClose { key, closed_at } => {
            papercut_close(session, &context, key, closed_at.as_deref())
        }
        Command::PapercutReopen { key } => papercut_reopen(session, &context, key),
        Command::PapercutReset {
            projects,
            namespace,
            dry_run,
        } => papercut_reset(
            session,
            &context,
            projects.as_deref(),
            namespace.as_deref(),
            *dry_run,
        ),
        Command::PapercutCollate {
            projects,
            namespace,
            about,
            all,
            dry_run,
            close_source,
        } => papercut_collate(
            session,
            &context,
            projects.as_deref(),
            namespace.as_deref(),
            about,
            *all,
            *dry_run,
            *close_source,
        ),
        Command::EvidenceAdd {
            key,
            result,
            method,
            command,
            artifact,
            capture,
            summary,
            title,
            observed_at,
        } => evidence_add(
            session,
            &context,
            &EvidenceRequest {
                key: key.clone(),
                result: result.clone(),
                method: method.clone(),
                title: title.clone(),
                command: command.clone(),
                artifact: artifact.clone(),
                capture: capture.clone(),
                summary: summary.clone(),
                observed_at: observed_at.clone(),
            },
        ),
        Command::EvidenceAddMany { from } => {
            let records = evidence_records_from_file(session, from)?;
            evidence_add_many(session, &context, &records)
        }
        _ => unreachable!("run is only called for write commands"),
    }
}

/// Closes one papercut by adding a date-only marker in a successor revision. No
/// explanatory relation is required: the marker is deliberately enough to keep routine
/// closure cheap while preserving the original report in history.
fn papercut_close(
    session: &Session,
    context: &WriteContext,
    key: &str,
    closed_at: Option<&str>,
) -> Result<Output, EnvError> {
    let key = parse_key(key)?;
    let head = session
        .ledger
        .head(&key)
        .map_err(|error| EnvError::new("AKR-L001", error.to_string()))?;
    if head.kind != Kind::Papercut {
        return Err(EnvError::new(
            "AKR-C004",
            format!("{key} is a {}, not a papercut", head.kind),
        ));
    }
    if head.get(ContentSlot::ClosedAt).is_some() {
        return Ok(Output::plain(
            format!("{key} is already closed\n"),
            Value::object(vec![("closed", Value::bool(false))]),
        ));
    }
    let date = match closed_at {
        Some(value) => {
            Date::parse(value).map_err(|error| EnvError::new("AKR-C004", error.to_string()))?
        }
        None => session.today,
    };
    let mut replacement = head.clone();
    replacement
        .content
        .insert(ContentSlot::ClosedAt, ContentValue::Date(date));
    render(
        session,
        akr_core::ops::revise_with_dispositions(
            context,
            &key,
            ReviseMode::Auto,
            &Edits {
                replace_with: Some(Box::new(replacement)),
                ..Edits::default()
            },
            &[],
        ),
    )
}

/// Reopens a closed papercut by removing `closed_at` in a successor revision, preserving
/// the closed revision in history.
fn papercut_reopen(
    session: &Session,
    context: &WriteContext,
    key: &str,
) -> Result<Output, EnvError> {
    let key = parse_key(key)?;
    let head = session
        .ledger
        .head(&key)
        .map_err(|error| EnvError::new("AKR-L001", error.to_string()))?;
    if head.kind != Kind::Papercut {
        return Err(EnvError::new(
            "AKR-C004",
            format!("{key} is a {}, not a papercut", head.kind),
        ));
    }
    if head.get(ContentSlot::ClosedAt).is_none() {
        return Ok(Output::plain(
            format!("{key} is already open\n"),
            Value::object(vec![("reopened", Value::bool(false))]),
        ));
    }
    let mut replacement = head.clone();
    replacement.content.remove(&ContentSlot::ClosedAt);
    render(
        session,
        akr_core::ops::revise_with_dispositions(
            context,
            &key,
            ReviseMode::Auto,
            &Edits {
                replace_with: Some(Box::new(replacement)),
                ..Edits::default()
            },
            &[],
        ),
    )
}

/// Establishes a new papercut baseline without editing sister workspaces. The baseline's
/// `collated` slot makes every currently visible report part of the dedup set, while its
/// `closed_at` marker records that this was an intentional reset rather than a normal
/// collation. Future reports remain visible to the ordinary collate command.
fn papercut_reset(
    session: &Session,
    context: &WriteContext,
    projects: Option<&Path>,
    namespace: Option<&str>,
    dry_run: bool,
) -> Result<Output, EnvError> {
    let scan_dir = projects
        .map(Path::to_path_buf)
        .or_else(|| session.root.parent().map(Path::to_path_buf))
        .ok_or_else(|| {
            EnvError::new("AKR-G001", "cannot find the siblings of the workspace root")
        })?;
    if !scan_dir.is_dir() {
        return Err(EnvError::new(
            "AKR-C011",
            format!("{} is not a directory to scan", scan_dir.display()),
        ));
    }
    let already = akr_core::papercut::collate::already_collated(&session.ledger);
    let collate = akr_core::papercut::collate::collect(
        &scan_dir,
        &session.root,
        &already,
        &akr_core::papercut::collate::Subject::Any,
    );
    let keys: Vec<String> = collate
        .entries
        .iter()
        .map(|entry| entry.key.to_string())
        .collect();
    let projects: Vec<String> = collate
        .entries
        .iter()
        .map(|entry| entry.project.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let text = format!(
        "{} papercut{} would be reset from {} — nothing written\n",
        keys.len(),
        if keys.len() == 1 { "" } else { "s" },
        projects.join(", ")
    );
    if dry_run {
        return Ok(Output::plain(
            text,
            Value::object(vec![
                ("would_reset", Value::integer(keys.len() as i64)),
                ("written", Value::bool(false)),
            ]),
        ));
    }
    if keys.is_empty() {
        return Ok(Output::plain(
            "no uncollated papercuts to reset\n",
            Value::object(vec![("reset", Value::integer(0))]),
        ));
    }
    let namespace = akr_core::papercut::select_namespace(&session.ledger, namespace)
        .map_err(|error| EnvError::new("AKR-C004", error.to_string()))?;
    let commit = session
        .commit
        .clone()
        .ok_or_else(|| missing_commit(session, false))?;
    let title = format!("Papercut baseline reset on {}", session.today);
    let key = akr_core::papercut::allocate_key(&session.ledger, Some(&namespace), &title)
        .map_err(|error| EnvError::new("AKR-C004", error.to_string()))?;
    let mut content = std::collections::BTreeMap::new();
    content.insert(
        ContentSlot::Statement,
        ContentValue::Prose(format!(
            "Reset the papercut backlog on {} without reviewing each existing report. The {} source keys below are the baseline; future papercuts remain collatable.",
            session.today,
            keys.len()
        )),
    );
    content.insert(ContentSlot::ObservedAt, ContentValue::Commit(commit));
    content.insert(ContentSlot::Collated, ContentValue::Strings(keys));
    content.insert(ContentSlot::ClosedAt, ContentValue::Date(session.today));
    let record = Record {
        id: RevisionId::new(key.clone(), 1),
        kind: Kind::Papercut,
        title: title.clone(),
        state: State::Verified,
        scope: Vec::new(),
        topic: None,
        content,
        claims: Vec::new(),
        retired_claims: Vec::new(),
        acceptance: None,
        dispositions: Vec::new(),
        relations: std::collections::BTreeMap::new(),
        acknowledged: false,
        author: context.author.clone(),
        created_at: Some(session.today),
        sources: Vec::new(),
        file: None,
    };
    render(
        session,
        akr_core::ops::propose(context, &key, Kind::Papercut, &title, Some(record)),
    )
}

/// One evidence record, in the surface-agnostic form both surfaces reduce to.
///
/// The fields are strings because that is what a command line and a JSON payload both
/// have; turning them into a validated request is the job of [`evidence_record`], which is
/// the *one* place it happens. It used to happen twice — once here from flags, once in
/// `akr-mcp` from JSON — and the second copy is how `knowledge.evidence_add_many` came to
/// exist with no command-line equivalent and with ledger logic living in the MCP crate,
/// against both invariants in CLAUDE.md.
#[derive(Debug, Clone, Default)]
pub struct EvidenceRequest {
    /// The key for the new record.
    pub key: String,
    /// `pass`, `fail` or `inconclusive`.
    pub result: Option<String>,
    /// `manual`, `command` or `observation`.
    pub method: Option<String>,
    /// The one-line label; defaults to the summary, then to the key.
    pub title: Option<String>,
    /// The exact command, where there was one.
    pub command: Option<String>,
    /// A recorded artefact.
    pub artifact: Option<String>,
    /// A raw capture to hash into the summary; the file need not persist.
    pub capture: Option<String>,
    /// What was seen.
    pub summary: Option<String>,
    /// The commit the check was run at; defaults to HEAD.
    pub observed_at: Option<String>,
}

/// Turns one [`EvidenceRequest`] into the record it describes, and the commit it names.
///
/// Evidence is created through [`akr_core::evidence::AddEvidence`] rather than through
/// `propose`, because an evidence record has required slots a blank template cannot
/// invent — a result, a method, and the commit it was observed at.
///
/// This does not check that the commit exists: a batch verifies its distinct commits once
/// rather than once per record, and doing it here would make that impossible.
///
/// # Errors
/// [`EnvError`] when a field is missing or not one of its accepted words.
pub fn evidence_record(
    session: &Session,
    context: &WriteContext,
    request: &EvidenceRequest,
) -> Result<(LogicalKey, Record, Commit), EnvError> {
    let key = parse_key(&request.key)?;
    let result = request.result.as_deref();
    let method = request.method.as_deref();
    let command = request.command.as_deref();
    let artifact = request.artifact.as_deref();
    let capture_summary;
    let summary = if let Some(path) = &request.capture {
        let summary = request
            .summary
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| {
                EnvError::new(
                    "AKR-C003",
                    "--capture requires a summary of what was observed",
                )
            })?;
        capture_summary = format!("{summary}\n{}", capture_digest(&session.root, path)?);
        Some(capture_summary.as_str())
    } else {
        request.summary.as_deref()
    };
    let observed_at = request.observed_at.as_deref();
    let result = match result {
        Some("pass") => EvidenceResult::Pass,
        Some("fail") => EvidenceResult::Fail,
        Some("inconclusive") => EvidenceResult::Inconclusive,
        Some(other) => {
            return Err(EnvError::new(
                "AKR-C004",
                format!("--result: {other:?} is not `pass`, `fail` or `inconclusive`"),
            ));
        }
        None => {
            return Err(EnvError::new(
                "AKR-C003",
                "evidence add requires --result pass|fail|inconclusive",
            ));
        }
    };
    let method = match method {
        Some("manual") => akr_core::model::CheckMethod::Manual,
        Some("command") => akr_core::model::CheckMethod::Command,
        Some("observation") => akr_core::model::CheckMethod::Observation,
        Some(other) => {
            return Err(EnvError::new(
                "AKR-C004",
                format!("--method: {other:?} is not `manual`, `command` or `observation`"),
            ));
        }
        None => {
            return Err(EnvError::new(
                "AKR-C003",
                "evidence add requires --method manual|command|observation",
            ));
        }
    };

    // `--observed-at` defaults to HEAD (§6). An evidence record with no commit cannot be
    // tested for descendancy, so D-016's acceptance rule would never be satisfiable.
    let commit = match observed_at {
        Some(text) => Commit::new(text).map_err(|_| {
            EnvError::new(
                "AKR-C004",
                format!("--observed-at: {text:?} is not 40 lowercase hex digits"),
            )
            .help("AKR takes full commit hashes, never abbreviations (D-008)")
        })?,
        None => session
            .commit
            .clone()
            .ok_or_else(|| missing_commit(session, true))?,
    };
    // D-048: a title and a summary that say the same thing are one statement stored twice.
    // Half of all evidence records in the audited ledgers were exactly that, because the
    // title used to default to the whole summary and the summary was stored as well.
    let (title, summary) = evidence_title_and_summary(
        request.title.as_deref(),
        request.summary.as_deref(),
        summary,
        &key,
    );
    let mut built =
        akr_core::evidence::AddEvidence::new(key.clone(), &title, result, method, commit.clone());
    if let Some(command) = command {
        built = built.command(command);
    }
    if let Some(artifact) = artifact {
        built = built.artifact(artifact);
    }
    if let Some(summary) = summary {
        built = built.summary(summary);
    }
    if let Some(author) = &context.author {
        built.author = Some(author.clone());
    }
    Ok((key, built.to_record(), commit))
}

/// The longest title derived from a summary, in characters.
const DERIVED_TITLE_CHARS: usize = 80;

/// Chooses an evidence record's title and what, if anything, stays in `summary`.
///
/// - A title was given: it is the title, and a summary that only repeats it is dropped.
/// - No title, a short one-line summary: the summary is the title and is not stored again.
/// - No title, a longer summary: the title is its opening words and the summary is kept,
///   because then they are no longer the same text.
/// - Neither: the key.
///
/// `stored` is the summary as it would be written — with the capture digest appended when
/// there is one — and `given` is what the caller typed.
fn evidence_title_and_summary<'a>(
    title: Option<&str>,
    given: Option<&str>,
    stored: Option<&'a str>,
    key: &LogicalKey,
) -> (String, Option<&'a str>) {
    let title = title.map(str::trim).filter(|text| !text.is_empty());
    let given = given.map(str::trim).filter(|text| !text.is_empty());
    match (title, given) {
        (Some(title), _) => {
            let repeats = stored.is_some_and(|summary| summary.trim() == title);
            (title.to_owned(), if repeats { None } else { stored })
        }
        (None, Some(given)) => {
            let derived = derived_title(given);
            let whole = derived == given && stored.is_some_and(|summary| summary.trim() == given);
            (derived, if whole { None } else { stored })
        }
        (None, None) => (key.to_string(), stored),
    }
}

/// A title from the opening of a summary: its first line, cut at a word boundary.
fn derived_title(summary: &str) -> String {
    let line = summary.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= DERIVED_TITLE_CHARS {
        return line.to_owned();
    }
    let mut title = String::new();
    for word in line.split_whitespace() {
        if title.chars().count() + word.chars().count() + 1 > DERIVED_TITLE_CHARS - 1 {
            break;
        }
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
    }
    if title.is_empty() {
        title = line.chars().take(DERIVED_TITLE_CHARS - 1).collect();
    }
    title.push('\u{2026}');
    title
}

/// `akr complete`: evidence references, command passes, and manual signoffs.
#[allow(clippy::too_many_arguments)]
fn complete(
    session: &Session,
    context: &WriteContext,
    key: &str,
    checks: &[String],
    passes: &[String],
    signoffs: &[String],
    note: Option<&str>,
    partial: bool,
) -> Result<Output, EnvError> {
    let key = parse_key(key)?;
    let mut checks = parse_checks(checks)?;
    let passes = parse_passes(session, passes)?;
    let signoffs = parse_signoffs(signoffs, note)?;
    let commits: Vec<Commit> = passes.iter().map(|(_, commit)| commit.clone()).collect();
    ensure_commits_exist(session, &commits)?;
    if !signoffs.is_empty() {
        let signoff_refs = apply_signoffs(session, context, &key, &signoffs)?;
        checks.extend(signoff_refs);
    }
    render(
        session,
        akr_core::ops::complete_with_options(context, &key, &checks, &passes, partial),
    )
}

/// Parses `--signoff <check-id>[=<note>]` combined with optional `--note <text>`.
pub fn parse_signoffs(
    raw: &[String],
    shared_note: Option<&str>,
) -> Result<Vec<(String, String)>, EnvError> {
    if raw.is_empty() && shared_note.is_some() {
        return Err(EnvError::new(
            "AKR-C004",
            "--note on `akr complete` requires at least one --signoff <check-id>",
        ));
    }
    let mut out = Vec::with_capacity(raw.len());
    for text in raw {
        let (id, inline_note) = match text.split_once('=') {
            Some((id, note)) => (id.trim(), Some(note.trim())),
            None => (text.trim(), None),
        };
        if id.is_empty() {
            return Err(EnvError::new(
                "AKR-C004",
                format!("--signoff {text:?}: expected <check-id>[=<note>]"),
            ));
        }
        let note = inline_note
            .filter(|n| !n.is_empty())
            .or_else(|| shared_note.map(str::trim).filter(|n| !n.is_empty()))
            .ok_or_else(|| {
                EnvError::new(
                    "AKR-C003",
                    format!(
                        "--signoff {id}: requires a signoff note via --signoff {id}=\"<note>\" or --note \"<note>\""
                    ),
                )
            })?;
        out.push((id.to_owned(), note.to_owned()));
    }
    Ok(out)
}

/// Validates manual signoff requests, records one `method manual`, `result pass` evidence
/// record per check, and returns `(check_id, @evidence/1)` pairs to pass to `complete`.
pub fn apply_signoffs(
    session: &Session,
    context: &WriteContext,
    key: &LogicalKey,
    signoffs: &[(String, String)],
) -> Result<Vec<(String, Reference)>, EnvError> {
    let head = session
        .ledger
        .head(key)
        .map_err(|error| EnvError::new("AKR-L001", error.to_string()))?;
    if !matches!(head.kind, Kind::Milestone | Kind::Work) {
        return Err(EnvError::new(
            "AKR-T011",
            format!("{} is a {}; only milestone and work records complete", head.id, head.kind),
        ));
    }
    for (id, note) in signoffs {
        let check = head
            .acceptance
            .as_ref()
            .and_then(|acc| acc.checks.iter().find(|c| c.id.as_str() == id));
        let Some(check) = check else {
            return Err(EnvError::new(
                "AKR-L012",
                format!("{} has no acceptance check `{id}`", head.id),
            )
            .help(format!("`akr get {key}` lists its checks; --signoff names a manual check")));
        };
        if check.method != akr_core::model::CheckMethod::Manual {
            return Err(EnvError::new(
                "AKR-T013",
                format!(
                    "check `{id}` of {} is `method {}`; --signoff is only for `method manual` checks",
                    head.id,
                    check.method.name()
                ),
            )
            .help(format!(
                "use --pass {id} for a `command` check, or `akr evidence add` + --check {id}=<ref> for an `observation` check"
            )));
        }
        if note.trim().is_empty() {
            return Err(EnvError::new(
                "AKR-C003",
                format!("--signoff {id}: note must not be empty"),
            ));
        }
    }

    let commit = session
        .commit
        .clone()
        .ok_or_else(|| missing_commit(session, false))?;
    let namespace = key.namespace().to_owned();
    let key_text = key.to_string();
    let work_slug = akr_core::import::slug_of(&key_text);
    let mut taken: std::collections::BTreeSet<String> = session
        .ledger
        .records()
        .iter()
        .map(|r| r.id.key.to_string())
        .collect();

    let mut records = Vec::with_capacity(signoffs.len());
    let mut refs = Vec::with_capacity(signoffs.len());
    for (id, note) in signoffs {
        let check_slug = akr_core::import::slug_of(id);
        let base = format!("{namespace}.evidence.signoff-{work_slug}-{check_slug}");
        let mut candidate = base.clone();
        let mut n = 1usize;
        while taken.contains(&candidate) {
            n += 1;
            candidate = format!("{base}-{n}");
        }
        taken.insert(candidate.clone());
        let ev_key = LogicalKey::parse(&candidate)
            .map_err(|e| EnvError::new("AKR-C004", format!("invalid signoff evidence key: {e}")))?;
        let ev_title = format!("Manual signoff for `{id}` on {key}");
        let mut ev = akr_core::evidence::AddEvidence::new(
            ev_key.clone(),
            &ev_title,
            EvidenceResult::Pass,
            akr_core::model::CheckMethod::Manual,
            commit.clone(),
        )
        .summary(note.clone());
        if let Some(author) = &context.author {
            ev.author = Some(author.clone());
        }
        let mut ev_record = ev.to_record();
        ev_record.created_at = Some(session.today);
        records.push(ev_record);
        let reference = Reference::parse(&format!("@{ev_key}/1"))
            .map_err(|e| EnvError::new("AKR-C004", e.to_string()))?;
        refs.push((id.clone(), reference));
    }

    if let Err(refused) = akr_core::ops::propose_many(context, &records) {
        return Err(EnvError::new(refused.code.as_str(), refused.message));
    }
    Ok(refs)
}

/// `--pass <check>[=<commit>]`, the commit defaulting to HEAD (D-048).
///
/// # Errors
/// `AKR-C004` for a malformed commit; `AKR-G001` when there is no commit to default to.
pub fn parse_passes(session: &Session, raw: &[String]) -> Result<Vec<(String, Commit)>, EnvError> {
    raw.iter()
        .map(|text| {
            let (id, commit) = match text.split_once('=') {
                Some((id, commit)) => (id, Some(commit)),
                None => (text.as_str(), None),
            };
            if id.trim().is_empty() {
                return Err(EnvError::new(
                    "AKR-C004",
                    format!("--pass {text:?}: expected <check-id>[=<commit>]"),
                ));
            }
            let commit = match commit {
                Some(hex) => {
                    Commit::new(hex.strip_prefix("git:").unwrap_or(hex)).map_err(|_| {
                        EnvError::new(
                            "AKR-C004",
                            format!("--pass: {hex:?} is not 40 lowercase hex digits"),
                        )
                        .help("AKR takes full commit hashes, never abbreviations (D-008)")
                    })?
                }
                None => session
                    .commit
                    .clone()
                    .ok_or_else(|| missing_commit(session, false))?,
            };
            Ok((id.trim().to_owned(), commit))
        })
        .collect()
}

/// `akr trace`: reasoning steps appended to a work record, in place (D-047).
///
/// # Errors
/// [`EnvError`] for a malformed key; a library refusal is an [`Output`] with exit 1.
pub fn trace(
    session: &Session,
    context: &WriteContext,
    key: &str,
    entries: &[String],
) -> Result<Output, EnvError> {
    let key = parse_key(key)?;
    render(session, akr_core::ops::trace_append(context, &key, entries))
}

fn capture_digest(root: &Path, path: &str) -> Result<String, EnvError> {
    use std::io::Read as _;
    let full = root.join(path);
    let error = |error| EnvError::new("AKR-C042", format!("cannot hash capture {path:?}: {error}"));
    let mut file = std::fs::File::open(&full).map_err(error)?;
    if !file.metadata().map_err(error)?.is_file() {
        return Err(EnvError::new("AKR-C004", "capture must be a regular file"));
    }
    let mut hasher = akr_core::hash::Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    let mut size = 0_u64;
    loop {
        let read = file.read(&mut buffer).map_err(error)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size += read as u64;
    }
    Ok(format!(
        "Capture {path:?}: {size} bytes; sha256:{} (identity only; raw capture is not a retained artifact).",
        hasher.finish().to_hex()
    ))
}

/// Every commit a record's slots name, for [`ensure_commits_exist`].
///
/// `akr evidence add` has refused an absent `observed_at` since 0.4; `akr propose` and
/// `akr revise` did not, so a well-formed 40-hex string that names no commit landed
/// without a word and surfaced later as an AKR-G011 on the next `akr check` — on a write
/// the author had already moved on from. Two write paths, one rule; this is the rule.
pub fn commits_named_by(record: &akr_core::model::Record) -> Vec<Commit> {
    record
        .content
        .values()
        .filter_map(|value| match value {
            akr_core::model::ContentValue::Commit(commit) => Some(commit.clone()),
            _ => None,
        })
        .collect()
}

/// Adds a note for each `watches` glob of a record this write created that matches no
/// path at the resolved commit.
///
/// That is `AKR-G022` (V-102) waiting to happen: the write validates stages A–D, which
/// never look at the tree, so a watch over files that exist only in the working tree is
/// accepted here and first reported by the next `akr check`, after the record is sealed
/// — and an observation is sealed from the moment it exists. Saying so now is the one
/// moment the author can still commit the files first or correct the glob. A note, never
/// a refusal: the files being uncommitted is usually just the order of work.
pub fn note_unmatched_watches(
    session: &Session,
    result: &mut WriteResult,
    key: &LogicalKey,
    template: Option<&Record>,
) {
    let (Ok(applied), Some(template)) = (result.as_mut(), template) else {
        return;
    };
    if akr_core::freshness::watches(template).is_empty() {
        return;
    }
    let (Some(repository), Some(commit)) = (&session.repository, &session.commit) else {
        return;
    };
    let Some(created) = applied
        .changes
        .iter()
        .find(|change| change.id.key == *key && matches!(change.kind, ChangeKind::Created))
    else {
        return;
    };
    let mut record = template.clone();
    record.id = created.id.clone();
    let mut ledger = akr_core::model::Ledger::new(session.ledger.project.clone());
    ledger.insert(record);
    let Ok(diagnostics) = akr_core::freshness::unmatched_watches(&ledger, repository, commit)
    else {
        return;
    };
    for diagnostic in diagnostics
        .iter()
        .filter(|d| [akr_core::git::codes::G022, akr_core::git::codes::G027].contains(&d.code))
    {
        let help = diagnostic
            .help
            .as_deref()
            .map(|help| format!("; {help}"))
            .unwrap_or_default();
        applied.notes.push(format!(
            "warning[{}]: {}{help}",
            diagnostic.code, diagnostic.message
        ));
    }
}

/// The commits a revision names that the revision it replaces did not, for
/// [`ensure_commits_exist`] on every revise path.
///
/// `knowledge.revise` merges its slots onto the head, so the record it writes names every
/// commit the head already named as well as any the caller supplied, and checking all of
/// them would refuse a retitle of a record whose `observed_at` a rewritten history has
/// since stranded — the AKR-G011 the build already reports, and one a write that does not
/// touch the slot cannot repair. A write answers for what it introduces, not for what it
/// inherits (D-039), so only the commits this write brings in are checked; with no head
/// (revise of a key that does not resolve yet) that is all of them.
pub fn commits_introduced_by(
    head: Option<&akr_core::model::Record>,
    record: &akr_core::model::Record,
) -> Vec<Commit> {
    let inherited = head.map(commits_named_by).unwrap_or_default();
    commits_named_by(record)
        .into_iter()
        .filter(|commit| !inherited.contains(commit))
        .collect()
}

/// Refuses a commit the repository does not have, checking each distinct one once.
///
/// # Errors
/// `AKR-G011` naming the first commit that is not present.
pub fn ensure_commits_exist(session: &Session, commits: &[Commit]) -> Result<(), EnvError> {
    let Some(repository) = &session.repository else {
        return Ok(());
    };
    let mut seen = std::collections::BTreeSet::new();
    for commit in commits {
        if !seen.insert(commit.clone()) {
            continue;
        }
        if !repository.contains(commit) {
            return Err(EnvError::new(
                "AKR-G011",
                format!("observed_at {commit} is not present in this repository"),
            ));
        }
    }
    Ok(())
}

/// `akr evidence add`: one record, through the ordinary single-write pipeline.
///
/// # Errors
/// [`EnvError`] for a malformed request or an absent commit; a library refusal is an
/// [`Output`] with exit 1 rather than an error.
pub fn evidence_add(
    session: &Session,
    context: &WriteContext,
    request: &EvidenceRequest,
) -> Result<Output, EnvError> {
    let (key, record, commit) = evidence_record(session, context, request)?;
    ensure_commits_exist(session, &[commit])?;
    let title = record.title.clone();
    render(
        session,
        akr_core::ops::propose(context, &key, Kind::Evidence, &title, Some(record)),
    )
}

/// `akr propose-many` / `knowledge.propose_many`: several records in one atomic pass.
///
/// Proposing a plan or feature often means writing connected records together — a parent
/// track, ordered milestones linked by `after` / `part_of`, or initial work records —
/// where each record cites siblings from the same batch. `propose_many` resolves and
/// validates the *resulting* ledger once, so either every record lands or none does.
///
/// # Errors
/// [`EnvError`] for an empty batch or a commit the repository does not have.
pub fn propose_many(
    session: &Session,
    context: &WriteContext,
    records: &[Record],
) -> Result<Output, EnvError> {
    if records.is_empty() {
        return Err(EnvError::new(
            "AKR-C003",
            "propose-many needs at least one record",
        ));
    }
    let commits: Vec<Commit> = records.iter().flat_map(commits_named_by).collect();
    ensure_commits_exist(session, &commits)?;
    let count = records.len();
    let mut result = akr_core::ops::propose_many(context, records);
    for record in records {
        note_unmatched_watches(session, &mut result, &record.id.key, Some(record));
    }
    render(session, result).map(|mut output| {
        if output.exit == Exit::Ok {
            output
                .text
                .push_str(&format!("{count} records written in one pass\n"));
        }
        output
    })
}

/// Reads a file of arbitrary records for `akr propose-many --from`.
///
/// Accepts both AKR record syntax (`record <key>/1 : <kind> { ... }`) and the MCP JSON
/// payload shape (a JSON array of record objects, or `{"records": [...]}`).
///
/// # Errors
/// [`EnvError`] when the file cannot be read, does not parse, or holds no records.
pub fn propose_records_from_file(session: &Session, path: &Path) -> Result<Vec<Record>, EnvError> {
    let resolved = resolve_in_session(session, path);
    let raw = read_input_text(&resolved)?;
    let looks_json = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        || matches!(raw.trim_start().as_bytes().first(), Some(b'{' | b'['));
    if looks_json {
        return json_records_from_text(session, path, &raw);
    }
    records_from_text(
        session,
        path,
        &raw,
        "records",
        "the file holds one or more `record <key>/1 : <kind> { ... }` blocks (or a JSON array / `{\"records\": [...]}`)",
    )
}

/// `akr evidence add-many` / `knowledge.evidence_add_many`: one atomic pipeline pass.
///
/// A verification run produces several evidence records at once, and writing them one at a
/// time re-derived the whole ledger per record — the friction behind
/// `akr.papercut.writing-several-evidence-and-lifecycle-records`. `propose_many` validates
/// the *resulting* ledger once, so either every record lands or none does.
///
/// Takes records rather than requests because the two surfaces arrive with different
/// things in hand: the command line parses a file that already holds evidence records,
/// while a JSON payload builds them field by field through [`evidence_record`]. They meet
/// here, which is what keeps one write pipeline under both.
///
/// # Errors
/// [`EnvError`] for an empty batch or a commit the repository does not have.
pub fn evidence_add_many(
    session: &Session,
    context: &WriteContext,
    records: &[Record],
) -> Result<Output, EnvError> {
    if records.is_empty() {
        return Err(EnvError::new(
            "AKR-C003",
            "evidence add-many needs at least one evidence record",
        ));
    }
    let commits: Vec<Commit> = records
        .iter()
        .filter_map(|record| match record.get(ContentSlot::ObservedAt) {
            Some(akr_core::model::ContentValue::Commit(commit)) => Some(commit.clone()),
            _ => None,
        })
        .collect();
    ensure_commits_exist(session, &commits)?;
    let count = records.len();
    render(session, akr_core::ops::propose_many(context, records)).map(|mut output| {
        if output.exit == Exit::Ok {
            output
                .text
                .push_str(&format!("{count} evidence records written in one pass\n"));
        }
        output
    })
}

/// Reads a file of evidence records for `akr evidence add-many`.
///
/// The file is an ordinary AKR fragment holding one or more `evidence` records — the same
/// syntax `akr propose --from` accepts, and the same parser, so there is no second grammar
/// to keep honest. Anything that is not an evidence record is refused by name rather than
/// skipped: a batch that silently wrote four of five records would be worse than one that
/// wrote none.
///
/// # Errors
/// [`EnvError`] when the file cannot be read, does not parse, or holds a record of another
/// kind.
pub fn evidence_records_from_file(session: &Session, path: &Path) -> Result<Vec<Record>, EnvError> {
    let records = records_from_file(
        session,
        path,
        "evidence",
        "the file holds one or more `record <key>/1 : evidence { ... }` blocks, each with result, method and observed_at",
    )?;
    if let Some(other) = records.iter().find(|r| r.kind != Kind::Evidence) {
        return Err(EnvError::new(
            "AKR-C031",
            format!(
                "{} holds {}, which is a {} record; evidence add-many writes evidence only",
                path.display(),
                other.id,
                other.kind.name()
            ),
        ));
    }
    Ok(records)
}

fn resolve_in_session(session: &Session, path: &Path) -> std::path::PathBuf {
    if path.is_relative() {
        session.root.join(path)
    } else {
        path.to_path_buf()
    }
}

/// Reads a user-supplied `--from` input file, stripping any leading UTF-8 BOM and
/// normalising Windows CRLF line endings to LF so overlay files authored in Windows
/// editors or PowerShell do not trip `AKR-P003`. Committed `.akr` files in the ledger
/// continue to enforce LF strictly in the lexer.
fn read_input_text(resolved: &Path) -> Result<String, EnvError> {
    let raw = std::fs::read_to_string(resolved).map_err(|e| {
        EnvError::new(
            "AKR-C042",
            format!("cannot read {}: {e}", resolved.display()),
        )
    })?;
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    Ok(stripped.replace("\r\n", "\n").replace('\r', "\n"))
}

fn records_from_file(
    session: &Session,
    path: &Path,
    expected: &str,
    help: &str,
) -> Result<Vec<Record>, EnvError> {
    let resolved = resolve_in_session(session, path);
    let raw = read_input_text(&resolved)?;
    records_from_text(session, path, &raw, expected, help)
}

fn records_from_text(
    session: &Session,
    path: &Path,
    raw: &str,
    expected: &str,
    help: &str,
) -> Result<Vec<Record>, EnvError> {
    let text = with_header(raw, session);

    let mut sources = akr_core::diagnostics::SourceMap::new();
    let display_path = path.to_string_lossy().into_owned();
    let file = sources.add(&display_path, &text);
    let parsed = akr_core::syntax::parse(&text, file);
    let refuse = |message: String| {
        EnvError::new(
            "AKR-C031",
            format!("{} does not parse as {expected}: {message}", path.display()),
        )
        .help(help)
    };
    let Some(tree) = parsed.file else {
        let first = parsed
            .diagnostics
            .first()
            .map_or_else(|| "no records".to_owned(), |d| d.message.clone());
        return Err(refuse(first));
    };
    let (ledger, lowered) = akr_core::syntax::lower::lower_all(&[(display_path, tree)]);
    if let Some(fatal) = parsed
        .diagnostics
        .iter()
        .chain(lowered.iter())
        .find(|d| d.severity == akr_core::diagnostics::Severity::Error)
    {
        return Err(refuse(fatal.message.clone()));
    }

    let records: Vec<Record> = ledger.records().to_vec();
    if records.is_empty() {
        return Err(EnvError::new(
            "AKR-C031",
            format!("{} holds no records", path.display()),
        ));
    }
    Ok(records)
}

/// Converts a JSON batch (`[ { ... } ]` or `{"records": [ { ... } ]}`) into `Record`s
/// by rendering each object into canonical AKR syntax and running it through the parser.
fn json_records_from_text(
    session: &Session,
    path: &Path,
    raw: &str,
) -> Result<Vec<Record>, EnvError> {
    let value = akr_core::json::parse(raw).map_err(|e| {
        EnvError::new(
            "AKR-C031",
            format!("{} is not valid JSON: {e}", path.display()),
        )
    })?;
    let items = match &value {
        Value::Array(items) => items.as_slice(),
        Value::Object(_) => value
            .get("records")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                EnvError::new(
                    "AKR-C031",
                    format!(
                        "{}: JSON object must hold a `records` array (or pass a top-level array)",
                        path.display()
                    ),
                )
            })?,
        _ => {
            return Err(EnvError::new(
                "AKR-C031",
                format!(
                    "{}: expected a JSON array of records or `{{\"records\": [...]}}`",
                    path.display()
                ),
            ));
        }
    };
    if items.is_empty() {
        return Err(EnvError::new(
            "AKR-C031",
            format!("{} holds no records", path.display()),
        ));
    }

    let mut combined = format!(
        "akr {}\nproject {}\n\n",
        crate::session::GRAMMAR_VERSION,
        session.ledger.project.name
    );
    for (idx, item) in items.iter().enumerate() {
        combined.push_str(&json_record_to_akr(item, idx)?);
        combined.push('\n');
    }
    records_from_text(
        session,
        path,
        &combined,
        "records",
        "check each JSON record's `key`, `kind`, `title`, `slots`, `scope`, and `relations` fields",
    )
}

fn json_record_to_akr(item: &Value, index: usize) -> Result<String, EnvError> {
    let key_str = item.get("key").and_then(Value::as_str).ok_or_else(|| {
        EnvError::new(
            "AKR-C031",
            format!("record[{index}] is missing string `key`"),
        )
    })?;
    let kind_str = item.get("kind").and_then(Value::as_str).ok_or_else(|| {
        EnvError::new(
            "AKR-C031",
            format!("record[{index}] ({key_str}) is missing string `kind`"),
        )
    })?;
    let kind = Kind::from_name(kind_str).ok_or_else(|| {
        EnvError::new(
            "AKR-C004",
            format!("record[{index}] ({key_str}): `{kind_str}` is not a record kind"),
        )
    })?;
    let title = item.get("title").and_then(Value::as_str).ok_or_else(|| {
        EnvError::new(
            "AKR-C031",
            format!("record[{index}] ({key_str}) is missing string `title`"),
        )
    })?;
    let state = item
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or_else(|| kind.class().initial()[0].name());

    let mut out = format!("record {key_str}/1 : {} {{\n", kind.name());
    out.push_str(&format!(
        "    title \"{}\"\n",
        akr_core::syntax::cst::escape(title)
    ));
    out.push_str(&format!("    state {state}\n"));
    if let Some(Value::Array(terms)) = item.get("scope") {
        let mut rendered = Vec::new();
        for term in terms {
            if let Some(s) = term.as_str() {
                if s == "all" {
                    rendered.push("all".to_owned());
                } else if let Some(rest) = s.strip_prefix("ref ") {
                    rendered.push(format!("ref {rest}"));
                } else if let Some(rest) = s.strip_prefix("path ") {
                    let unquoted = rest.trim().trim_matches('"');
                    rendered.push(format!(
                        "path \"{}\"",
                        akr_core::syntax::cst::escape(unquoted)
                    ));
                } else if s.starts_with('@') {
                    rendered.push(format!("ref {s}"));
                } else {
                    rendered.push(format!("path \"{}\"", akr_core::syntax::cst::escape(s)));
                }
            }
        }
        if !rendered.is_empty() {
            out.push_str(&format!("    scope [ {} ]\n", rendered.join(", ")));
        }
    }
    if let Some(topic) = item.get("topic").and_then(Value::as_str) {
        out.push_str(&format!("    topic {topic}\n"));
    }
    if let Some(Value::Object(slots)) = item.get("slots") {
        for (name, val) in slots {
            let Some(slot) = ContentSlot::from_name(name) else {
                let legal = kind
                    .content_slots()
                    .iter()
                    .map(|spec| format!("{} ({})", spec.slot, spec.slot.value_type()))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(EnvError::new(
                    "AKR-T002",
                    format!(
                        "record[{index}] ({key_str}): {kind} has no slot `{name}` (valid {kind} slots: {legal})"
                    ),
                ));
            };
            match val {
                Value::String(s) => match slot {
                    ContentSlot::Intent
                    | ContentSlot::Statement
                    | ContentSlot::Rule
                    | ContentSlot::Decision
                    | ContentSlot::Definition
                    | ContentSlot::Question
                    | ContentSlot::Context
                    | ContentSlot::Consequences
                    | ContentSlot::Note => {
                        out.push_str(&format!("    {name} \"\"\"\n"));
                        for line in s.lines() {
                            if line.is_empty() {
                                out.push('\n');
                            } else {
                                out.push_str(&format!("        {line}\n"));
                            }
                        }
                        out.push_str("        \"\"\"\n");
                    }
                    ContentSlot::ObservedAt => {
                        let c = if s.starts_with("git:") {
                            s.clone()
                        } else {
                            format!("git:{s}")
                        };
                        out.push_str(&format!("    {name} {c}\n"));
                    }
                    ContentSlot::ReviewAfter
                    | ContentSlot::Target
                    | ContentSlot::ClosedAt
                    | ContentSlot::Method
                    | ContentSlot::Result => {
                        out.push_str(&format!("    {name} {s}\n"));
                    }
                    _ => {
                        out.push_str(&format!(
                            "    {name} \"{}\"\n",
                            akr_core::syntax::cst::escape(s)
                        ));
                    }
                },
                Value::Array(arr) => {
                    let parts: Vec<String> = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|s| {
                            if slot == ContentSlot::Exceptions {
                                if s.starts_with('@') {
                                    s.to_owned()
                                } else {
                                    format!("@{s}")
                                }
                            } else {
                                format!("\"{}\"", akr_core::syntax::cst::escape(s))
                            }
                        })
                        .collect();
                    out.push_str(&format!("    {name} [ {} ]\n", parts.join(", ")));
                }
                _ => {}
            }
        }
    }
    if let Some(Value::Object(rels)) = item.get("relations") {
        for (name, val) in rels {
            if let Value::Array(targets) = val {
                let parts: Vec<String> = targets
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|s| {
                        if s.starts_with('@') {
                            s.to_owned()
                        } else {
                            format!("@{s}")
                        }
                    })
                    .collect();
                if !parts.is_empty() {
                    out.push_str(&format!("    {name} [ {} ]\n", parts.join(", ")));
                }
            }
        }
    }
    if let Some(Value::Array(checks)) = item.get("acceptance")
        && !checks.is_empty()
    {
        out.push_str("    acceptance {\n");
        for check in checks {
            let cid = check.get("id").and_then(Value::as_str).unwrap_or("check");
            let stmt = check
                .get("statement")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let method = check
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("manual");
            out.push_str(&format!("        check {cid} {{\n"));
            out.push_str(&format!(
                "            statement \"{}\"\n",
                akr_core::syntax::cst::escape(stmt)
            ));
            out.push_str(&format!("            method {method}\n"));
            if let Some(cmd) = check.get("command").and_then(Value::as_str) {
                out.push_str(&format!(
                    "            command \"{}\"\n",
                    akr_core::syntax::cst::escape(cmd)
                ));
            }
            if let Some(Value::Array(vrefs)) = check.get("verified_by")
                && !vrefs.is_empty()
            {
                let parts: Vec<String> = vrefs
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|s| {
                        if s.starts_with('@') {
                            s.to_owned()
                        } else {
                            format!("@{s}")
                        }
                    })
                    .collect();
                out.push_str(&format!(
                    "            verified_by [ {} ]\n",
                    parts.join(", ")
                ));
            }
            out.push_str("        }\n");
        }
        out.push_str("    }\n");
    }
    if let Some(Value::Array(claims)) = item.get("claims") {
        for claim in claims {
            let anchor = claim
                .get("anchor")
                .and_then(Value::as_str)
                .unwrap_or("claim");
            let text = claim
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default();
            out.push_str(&format!("    claim {anchor} {{\n"));
            out.push_str(&format!(
                "        text \"{}\"\n",
                akr_core::syntax::cst::escape(text)
            ));
            if let Some(Value::Array(srefs)) = claim.get("supported_by")
                && !srefs.is_empty()
            {
                let parts: Vec<String> = srefs
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|s| {
                        if s.starts_with('@') {
                            s.to_owned()
                        } else {
                            format!("@{s}")
                        }
                    })
                    .collect();
                out.push_str(&format!("        supported_by [ {} ]\n", parts.join(", ")));
            }
            out.push_str("    }\n");
        }
    }
    if item.get("acknowledged").and_then(Value::as_bool) == Some(true) {
        out.push_str("    acknowledged true\n");
    }
    out.push_str("}\n");
    Ok(out)
}

/// The `akr`/`project` header a bare fragment is missing, so a caller need not repeat it.
fn with_header(text: &str, session: &Session) -> String {
    if text.trim_start().starts_with("akr ") {
        return text.to_owned();
    }
    format!("akr 0.1\nproject {}\n\n{text}", session.ledger.project.name)
}

/// `akr papercut -m <agent> "message"`, over [`akr_core::papercut`] (D-027).
///
/// The message is the whole ceremony: the key, the slug, the commit, the author and the
/// date are all filled in here, because a log that asks for more does not get written in
/// the moment.
pub fn papercut(
    session: &Session,
    context: &WriteContext,
    message: &str,
    agent: Option<&str>,
    namespace: Option<&str>,
    about: Option<&str>,
    observed_at: Option<&str>,
) -> Result<Output, EnvError> {
    let agent = match agent {
        Some(agent) => agent.to_owned(),
        None => {
            return Err(EnvError::new(
                "AKR-C003",
                "papercut requires -m <agent>: who hit it (a model or harness name)",
            ));
        }
    };
    // `--observed-at` pins the observation to a commit other than HEAD — the escape
    // the no-commit refusal already names, though the flag did not exist until now.
    // The commit must still be real: the same existence rule `evidence add` keeps,
    // so a repository with no commits at all still has nothing to log against.
    let commit = match observed_at {
        Some(text) => Commit::new(text)
            .map_err(|_| {
                EnvError::new(
                    "AKR-C004",
                    format!("--observed-at: {text:?} is not 40 lowercase hex digits"),
                )
                .help("AKR takes full commit hashes, never abbreviations (D-008)")
            })
            .and_then(|commit| {
                ensure_commits_exist(session, std::slice::from_ref(&commit))?;
                Ok(commit)
            })?,
        None => session
            .commit
            .clone()
            .ok_or_else(|| missing_commit(session, true))?,
    };
    let key = akr_core::papercut::allocate_key(&session.ledger, namespace, message)
        .map_err(|e| EnvError::new("AKR-C004", e.to_string()))?;
    let request = akr_core::papercut::LogPapercut {
        message: message.to_owned(),
        agent,
        observed_at: commit,
        created_at: Some(session.today),
        about: about.map(ToOwned::to_owned),
    };
    let record = request.to_record(key.clone());
    let title = record.title.clone();
    render(
        session,
        akr_core::ops::propose(
            context,
            &key,
            akr_core::model::Kind::Papercut,
            &title,
            Some(record),
        ),
    )
}

/// `akr papercut collate`, over [`akr_core::papercut::collate`] (D-030).
///
/// Reads the live papercut heads of every workspace under a scan directory — the
/// siblings of the workspace root, or `--projects` — and proposes one master papercut
/// record for every key not already listed in any collation's `collated` slot. The
/// sisters are read, never written. Nothing new is not a refusal: the command exits 0
/// and writes nothing.
#[allow(clippy::too_many_arguments)]
fn papercut_collate(
    session: &Session,
    context: &WriteContext,
    projects: Option<&Path>,
    namespace: Option<&str>,
    about: &[String],
    all: bool,
    dry_run: bool,
    close_source: bool,
) -> Result<Output, EnvError> {
    let scan_dir = match projects {
        Some(path) => path.to_path_buf(),
        None => session
            .root
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| {
                EnvError::new("AKR-G001", "cannot find the siblings of the workspace root")
            })?,
    };
    if !scan_dir.is_dir() {
        return Err(EnvError::new(
            "AKR-C011",
            format!("{} is not a directory to scan", scan_dir.display()),
        ));
    }

    // With no filter, collate reports aimed at the namespace this master record belongs
    // to. Taking unrelated sister-project friction requires the explicit `--all`; this is
    // the distinction promised by the CLI help and D-033.
    let subjects: Vec<String> = if about.is_empty() && !all {
        vec![
            akr_core::papercut::select_namespace(&session.ledger, namespace)
                .map_err(|e| EnvError::new("AKR-C004", e.to_string()))?,
        ]
    } else {
        about.to_vec()
    };
    let subject = if all {
        akr_core::papercut::collate::Subject::Any
    } else {
        akr_core::papercut::collate::Subject::Named(subjects.clone())
    };
    // The record's own `about` names one subject (D-033). Several were asked for only
    // because one tool answers to several names, so the first is the one it is filed
    // under and the rest are spellings of it.
    let effective_about = if all {
        None
    } else {
        subjects.first().map(String::as_str)
    };
    let already = akr_core::papercut::collate::already_collated(&session.ledger);
    let collate =
        akr_core::papercut::collate::collect(&scan_dir, &session.root, &already, &subject);

    // Whatever the filter left behind is reported, never dropped in silence: a collation
    // that looked complete while ignoring two thirds of what it read would be worse than
    // none at all.
    let mut trailer = String::new();
    if collate.filtered_out > 0 {
        trailer.push_str(&format!(
            "  {} left behind by the subject filter:\n",
            collate.filtered_out
        ));
        // Broken down, not totalled. A bare count tells a reader they have missed
        // something and nothing about what to do next; the breakdown is what turns the
        // leftovers into a decision — which of these spellings are also this project, and
        // which belong to whoever owns that tool.
        let mut left: Vec<&akr_core::papercut::collate::SubjectTally> = collate
            .subjects_seen
            .iter()
            .filter(|tally| tally.left_behind > 0)
            .collect();
        left.sort_by(|a, b| {
            b.left_behind
                .cmp(&a.left_behind)
                .then(a.subject.cmp(&b.subject))
        });
        for tally in &left {
            trailer.push_str(&format!(
                "    {:>4}  {}\n",
                tally.left_behind,
                tally.subject.as_deref().unwrap_or("(no subject)")
            ));
        }
        if let Some(first) = left.first().and_then(|t| t.subject.as_deref()) {
            trailer.push_str(&format!(
                "  add one with `--about {}`, or take everything with `--all`\n",
                shell_quote(first)
            ));
        }
    }
    if !collate.skipped.is_empty() {
        trailer.push_str(&format!(
            "  {} workspace{} did not load and were skipped\n",
            collate.skipped.len(),
            if collate.skipped.len() == 1 { "" } else { "s" }
        ));
    }

    if collate.entries.is_empty() {
        let mut text = format!("scanned {} — nothing new to collate\n", collate.source);
        text.push_str(&trailer);
        return Ok(Output::plain(
            text,
            Value::object(vec![
                ("scanned", Value::integer(collate.projects.len() as i64)),
                ("collated", Value::integer(0)),
                ("filtered_out", Value::integer(collate.filtered_out as i64)),
                ("subjects_seen", subjects_value(&collate.subjects_seen)),
            ]),
        ));
    }

    let mut entry_projects: Vec<String> = collate
        .entries
        .iter()
        .map(|entry| entry.project.clone())
        .collect();
    entry_projects.sort();
    entry_projects.dedup();

    // A collation is a write whose shape you cannot see until it has happened: the scan
    // is global, the filter is a guess at how other people spelled a subject, and the
    // result is one record holding everything it matched. Getting that wrong means a
    // revert, which is how the `--all` run that swept in 155 unrelated papercuts ended.
    // So there is a way to look first.
    if dry_run {
        let mut text = format!(
            "would collate {} papercut{} from {} into this ledger — nothing written\n",
            collate.entries.len(),
            if collate.entries.len() == 1 { "" } else { "s" },
            entry_projects.join(", ")
        );
        for entry in &collate.entries {
            text.push_str(&format!(
                "  {} @{}{}\n",
                entry.project,
                entry.key,
                entry
                    .about
                    .as_deref()
                    .map_or_else(String::new, |about| format!(" [about {about}]"))
            ));
        }
        text.push_str(&trailer);
        return Ok(Output::plain(
            text,
            Value::object(vec![
                ("scanned", Value::integer(collate.projects.len() as i64)),
                (
                    "would_collate",
                    Value::integer(collate.entries.len() as i64),
                ),
                ("written", Value::bool(false)),
                ("filtered_out", Value::integer(collate.filtered_out as i64)),
                ("subjects_seen", subjects_value(&collate.subjects_seen)),
            ]),
        ));
    }

    let commit = session
        .commit
        .clone()
        .ok_or_else(|| missing_commit(session, false))?;
    let message = format!(
        "collated {} papercuts from {}",
        collate.entries.len(),
        entry_projects.join(", ")
    );
    let key = akr_core::papercut::allocate_key(&session.ledger, namespace, &message)
        .map_err(|e| EnvError::new("AKR-C004", e.to_string()))?;
    let source_targets: Vec<(std::path::PathBuf, String, LogicalKey)> = if close_source {
        collate
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.workspace_root.clone(),
                    entry.project.clone(),
                    entry.key.clone(),
                )
            })
            .collect()
    } else {
        Vec::new()
    };
    let request = akr_core::papercut::collate::CollateRequest {
        source: collate.source,
        projects: entry_projects,
        entries: collate.entries,
        observed_at: commit,
        created_at: session.today,
        author: context.author.clone(),
        about: effective_about.map(ToOwned::to_owned),
    };
    let record = request.to_record(key.clone());
    let title = record.title.clone();
    let mut output = render(
        session,
        akr_core::ops::propose(
            context,
            &key,
            akr_core::model::Kind::Papercut,
            &title,
            Some(record),
        ),
    )?;
    if close_source && !source_targets.is_empty() {
        let mut closed_count = 0usize;
        let mut close_errors: Vec<String> = Vec::new();
        let mut by_root: std::collections::BTreeMap<std::path::PathBuf, (String, Vec<LogicalKey>)> =
            std::collections::BTreeMap::new();
        for (root, project, source_key) in source_targets {
            by_root
                .entry(root)
                .or_insert_with(|| (project, Vec::new()))
                .1
                .push(source_key);
        }
        for (root, (project, keys)) in by_root {
            let sister_global = crate::args::Global {
                dir: root.clone(),
                today: Some(session.today),
                ..crate::args::Global::default()
            };
            match Session::open(&sister_global) {
                Ok(sister_session) => {
                    let sister_ctx = context_of(&sister_session);
                    for source_key in keys {
                        match sister_session.ledger.head(&source_key) {
                            Ok(head) if head.get(ContentSlot::ClosedAt).is_none() => {
                                let mut replacement = head.clone();
                                replacement.content.insert(
                                    ContentSlot::ClosedAt,
                                    ContentValue::Date(session.today),
                                );
                                match akr_core::ops::revise_with_dispositions(
                                    &sister_ctx,
                                    &source_key,
                                    ReviseMode::Auto,
                                    &Edits {
                                        replace_with: Some(Box::new(replacement)),
                                        ..Edits::default()
                                    },
                                    &[],
                                ) {
                                    Ok(_) => closed_count += 1,
                                    Err(err) => {
                                        close_errors.push(format!(
                                            "{project} {source_key}: {}",
                                            err.message
                                        ));
                                    }
                                }
                            }
                            Ok(_) => {}
                            Err(err) => {
                                close_errors.push(format!("{project} {source_key}: {err}"));
                            }
                        }
                    }
                }
                Err(err) => close_errors.push(format!("{project}: {err}")),
            }
        }
        output.text.push_str(&format!(
            "closed {closed_count} absorbed source papercut{} in sister workspaces\n",
            if closed_count == 1 { "" } else { "s" }
        ));
        for err in &close_errors {
            output.text.push_str(&format!("  warning: could not close {err}\n"));
        }
        if let Value::Object(fields) = &mut output.result {
            fields.push((
                "sources_closed".into(),
                Value::integer(closed_count as i64),
            ));
            if !close_errors.is_empty() {
                fields.push((
                    "source_close_warnings".into(),
                    Value::array(close_errors.into_iter().map(Value::string).collect()),
                ));
            }
        }
    }
    // The trailer goes on the successful path too, not only the empty one: the run that
    // absorbed something is exactly the run where "and here is what I did not absorb"
    // matters, because it is the one a reader will take as complete.
    output.text.push_str(&trailer);
    Ok(output)
}

/// The `subjects_seen` tallies, for the machine-readable result.
fn subjects_value(tallies: &[akr_core::papercut::collate::SubjectTally]) -> Value {
    Value::array(
        tallies
            .iter()
            .map(|tally| {
                Value::object(vec![
                    (
                        "subject",
                        tally
                            .subject
                            .as_ref()
                            .map_or(Value::Null, |s| Value::string(s.clone())),
                    ),
                    ("total", Value::integer(tally.total as i64)),
                    ("left_behind", Value::integer(tally.left_behind as i64)),
                ])
            })
            .collect(),
    )
}

/// Quotes a subject for the copyable `--about` hint, when it needs it.
fn shell_quote(subject: &str) -> String {
    if subject
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        subject.to_owned()
    } else {
        format!("\"{}\"", subject.replace('"', "\\\""))
    }
}

// -------------------------------------------------------------------------------------
// argument conversion
// -------------------------------------------------------------------------------------

/// The write context both surfaces use, author and strictness included.
///
/// Public because `akr-mcp` needs the *same* one. It used to build its own, which set no
/// author at all — so the identical record written over MCP and from the command line
/// differed by an `author` line, and nothing noticed until the two were compared byte for
/// byte.
pub fn context_of(session: &Session) -> WriteContext {
    let mut context = WriteContext::new(&session.akr_dir);
    context.strict = session.global.profile == crate::args::Profile::Strict;
    // The author is whatever git thinks, because AKR is not an identity system (D-005)
    // and the one honest source of a name in a repository is the repository's own config.
    if let Some(author) = git_author(session) {
        context = context.with_author(author);
    }
    context
}

/// The author to record, from `git config user.name`.
///
/// AKR is not an identity system (D-005): `author` is free text, and the one honest source
/// of a name inside a repository is the repository's own configuration. Absent is fine.
fn git_author(session: &Session) -> Option<String> {
    let output = akr_core::git::command()
        .args(["config", "user.name"])
        .current_dir(&session.root)
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!name.is_empty()).then_some(name)
}

pub(crate) fn parse_key(text: &str) -> Result<LogicalKey, EnvError> {
    // `akr propose` answers with the revision it wrote (`created sys.term.day/1`),
    // and that whole form is what gets pasted into the next command. The revision
    // is noise on this surface — the CLI has no `--base-rev`, every write acts on
    // the head — so it is stripped, as `knowledge.*` already does. A revision that
    // is not the head is therefore silently accepted; naming one never pins.
    let trimmed = text.strip_prefix('@').unwrap_or(text);
    let trimmed = trimmed.split_once('/').map_or(trimmed, |(key, _)| key);
    LogicalKey::parse(trimmed).map_err(|e| {
        EnvError::new("AKR-C004", format!("{text:?} is not a key: {e}")).help(
            "keys are dot-delimited — namespace.topic.slug — and the first segment must \
             be a namespace declared in .akr/project.akr",
        )
    })
}

fn parse_kind(text: &str) -> Result<Kind, EnvError> {
    Kind::from_name(text).ok_or_else(|| {
        let written = Kind::written()
            .iter()
            .map(|kind| kind.name())
            .collect::<Vec<_>>()
            .join(", ");
        EnvError::new("AKR-C004", format!("--kind: {text:?} is not a record kind"))
            .help(format!("one of {written}"))
    })
}

fn parse_state(text: &str) -> Result<State, EnvError> {
    State::from_name(text)
        .ok_or_else(|| EnvError::new("AKR-C004", format!("--state: {text:?} is not a state")))
}

/// `child=outcome[:into][,note]` — the form §6 shows.
fn parse_dispositions(raw: &[String]) -> Result<Vec<DispositionRequest>, EnvError> {
    raw.iter().map(|text| parse_disposition(text)).collect()
}

fn parse_disposition(text: &str) -> Result<DispositionRequest, EnvError> {
    let (child, rest) = text.split_once('=').ok_or_else(|| {
        EnvError::new(
            "AKR-C004",
            format!("--disposition {text:?}: expected <child>=<outcome>[:<into>]"),
        )
    })?;
    let (outcome, into) = match rest.split_once(':') {
        Some((outcome, into)) => (outcome, Some(into)),
        None => (rest, None),
    };
    let outcome = DispositionOutcome::ALL
        .iter()
        .copied()
        .find(|candidate| candidate.name() == outcome)
        .ok_or_else(|| {
            EnvError::new(
                "AKR-C004",
                format!("--disposition: {outcome:?} is not a disposition outcome"),
            )
            .help(format!(
                "one of {}",
                DispositionOutcome::ALL
                    .iter()
                    .map(|o| o.name())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })?;
    Ok(DispositionRequest {
        child: parse_key(child)?,
        outcome,
        into: into.map(parse_key).transpose()?,
        note: None,
    })
}

/// `check=@evidence` — the form `akr complete --check` takes.
fn parse_checks(raw: &[String]) -> Result<Vec<(String, Reference)>, EnvError> {
    raw.iter()
        .map(|text| {
            let (id, reference) = text.split_once('=').ok_or_else(|| {
                EnvError::new(
                    "AKR-C004",
                    format!("--check {text:?}: expected <check-id>=<evidence-reference>"),
                )
            })?;
            let reference = Reference::parse(reference).map_err(|e| {
                EnvError::new(
                    "AKR-C004",
                    format!("--check: {reference:?} is not a reference: {e}"),
                )
            })?;
            Ok((id.to_owned(), reference))
        })
        .collect()
}

/// A `--from` file: the lowered record, and the slot names the file actually wrote.
///
/// The names are the merge mask. A lowered record cannot tell "acceptance was omitted"
/// from "acceptance is empty", and treating the two as one is how a partial fragment
/// dropped unspecified slots.
struct FromBody {
    record: Record,
    mentioned: BTreeSet<String>,
}

/// The record body a `--from` file holds, if one was given.
///
/// There is deliberately no `--edit`: it is refused at parse time by `args::refuse_edit`,
/// which carries the reasoning.
fn body_from(
    session: &Session,
    from: Option<&Path>,
    key: &LogicalKey,
    kind: Kind,
) -> Result<Option<FromBody>, EnvError> {
    let Some(path) = from else {
        return Ok(None);
    };
    let resolved = resolve_in_session(session, path);
    let text = read_input_text(&resolved)?;
    // The command already knows the project, the key and the kind — it is being told them
    // on the command line — so demanding that the file repeat all three was ceremony that
    // sent people to `akr fmt` to find out what a file header looks like. A file that
    // brings its own header is still taken verbatim.
    let text = complete_body(&text, session, key, kind);

    let mut sources = akr_core::diagnostics::SourceMap::new();
    let display_path = path.to_string_lossy().into_owned();
    let file = sources.add(&display_path, &text);
    let parsed = akr_core::syntax::parse(&text, file);
    // `akr get` prints scope as `path "a", path "b"`, and that is the form people copy;
    // unbracketed, the parser takes one term and stops at the comma.
    let bare_scope = text.lines().map(str::trim).any(|line| {
        line.strip_prefix("scope")
            .is_some_and(|rest| rest.starts_with(char::is_whitespace) && !rest.contains('['))
    });
    let refuse = |message: String| {
        EnvError::new(
            "AKR-C031",
            format!("{} does not parse as a record: {message}", path.display()),
        )
        .help(if bare_scope {
            "scope is a bracketed list: `scope [ path \"a/**\", path \"b/**\" ]`; `akr get` \
             prints it without the brackets"
        } else {
            "pass an AKR slot-list (`intent \"\"\" ... \"\"\"` for work, `statement \"\"\" \
             ... \"\"\"` for most other kinds), not YAML or Markdown"
        })
    };
    let Some(tree) = parsed.file else {
        let first = parsed
            .diagnostics
            .first()
            .map_or_else(|| "no records".to_owned(), |d| d.message.clone());
        return Err(refuse(first));
    };
    let mentioned = mentioned_slots(&tree);
    let (ledger, lowered) = akr_core::syntax::lower::lower_all(&[(display_path, tree)]);
    if let Some(fatal) = parsed
        .diagnostics
        .iter()
        .chain(lowered.iter())
        .find(|d| d.severity == akr_core::diagnostics::Severity::Error)
    {
        return Err(refuse(fatal.message.clone()));
    }
    let mut record = ledger
        .records()
        .iter()
        .find(|r| r.id.key == *key)
        .or_else(|| ledger.records().first())
        .cloned()
        .ok_or_else(|| EnvError::new("AKR-C031", format!("{} holds no record", path.display())))?;
    // If the fragment omitted `state`, default to the kind's initial state so bare slot
    // lists work while an explicit illegal `state` is left intact for V-007 (AKR-T011).
    if !mentioned.contains("state") {
        record.state = record.kind.class().initial()[0];
    }
    Ok(Some(FromBody { record, mentioned }))
}

/// The kind a propose takes from its `--from` file when `--kind` is absent.
///
/// A whole file or a bare `record … : <kind> { … }` block already declares the
/// kind on its record line, so demanding the flag as well was ceremony — and the
/// documented `akr propose <key> --from <file>` form failed `AKR-C003` for it
/// (`akr.papercut.agents-md-maps-knowledge-propose-to-akr-propose`). A slot list
/// declares nothing and still needs the flag, as does a file that does not parse
/// (whose real diagnostic [`body_from`] reports once the flag is supplied).
fn kind_from_file(session: &Session, from: Option<&Path>) -> Result<Kind, EnvError> {
    let Some(path) = from else {
        return Err(EnvError::new("AKR-C003", "propose requires --kind <kind>")
            .help("or pass --from <file> with a record that declares one"));
    };
    let resolved = resolve_in_session(session, path);
    let text = read_input_text(&resolved)?;
    let first = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'));
    let with_header = match first {
        Some(line) if line.starts_with("akr ") || line.starts_with("akr-lock ") => text,
        Some(line) if line.starts_with("record ") => format!(
            "akr {}\nproject {}\n\n{text}",
            crate::session::GRAMMAR_VERSION,
            session.ledger.project.name
        ),
        _ => {
            return Err(EnvError::new(
                "AKR-C003",
                format!("propose needs a kind: {} declares none", path.display()),
            )
            .help(
                "pass --kind <kind>, or a --from file starting with `record <key>/1 : <kind> {`",
            ));
        }
    };
    let mut sources = akr_core::diagnostics::SourceMap::new();
    let display_path = path.to_string_lossy().into_owned();
    let file = sources.add(&display_path, &with_header);
    let parsed = akr_core::syntax::parse(&with_header, file);
    let kind = parsed.file.and_then(|tree| {
        akr_core::syntax::lower::lower_all(&[(display_path, tree)])
            .0
            .records()
            .first()
            .map(|record| record.kind)
    });
    kind.ok_or_else(|| {
        EnvError::new(
            "AKR-C003",
            format!("propose needs a kind: {} declares none", path.display()),
        )
        .help("pass --kind <kind>, or a --from file starting with `record <key>/1 : <kind> {`")
    })
}

fn mentioned_slots(tree: &akr_core::syntax::cst::File) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for item in &tree.items {
        if let akr_core::syntax::cst::Item::Record(record) = item {
            for body in &record.body {
                names.insert(body.name().to_owned());
            }
        }
    }
    names
}

/// Overlay the slots a `--from` file named onto the live head.
///
/// Unmentioned heading slots, content slots, relations, acceptance, claims and
/// provenance stay. A named slot is replaced, including with emptiness. This is the
/// CLI form of `akr_mcp::tools::merged`.
fn overlay_from(head: &Record, fragment: &Record, mentioned: &BTreeSet<String>) -> Record {
    let mut record = head.clone();
    if mentioned.contains("title") {
        record.title.clone_from(&fragment.title);
    }
    if mentioned.contains("state") {
        record.state = fragment.state;
    }
    if mentioned.contains("scope") {
        record.scope.clone_from(&fragment.scope);
    }
    if mentioned.contains("topic") {
        record.topic.clone_from(&fragment.topic);
    }
    if mentioned.contains("author") {
        record.author.clone_from(&fragment.author);
    }
    if mentioned.contains("created_at") {
        record.created_at = fragment.created_at;
    }
    if mentioned.contains("acknowledged") {
        record.acknowledged = fragment.acknowledged;
    }
    if mentioned.contains("acceptance") || mentioned.contains("check") {
        record.acceptance.clone_from(&fragment.acceptance);
    }
    if mentioned.contains("claim") || mentioned.contains("claims") {
        record.claims.clone_from(&fragment.claims);
    }
    if mentioned.contains("retired_claims") {
        record.retired_claims.clone_from(&fragment.retired_claims);
    }
    if mentioned.contains("source") || mentioned.contains("sources") {
        record.sources.clone_from(&fragment.sources);
    }
    if mentioned.contains("disposition") {
        record.dispositions.clone_from(&fragment.dispositions);
    }
    for name in mentioned {
        if let Some(slot) = ContentSlot::from_name(name) {
            match fragment.content.get(&slot) {
                Some(value) => {
                    record.content.insert(slot, value.clone());
                }
                None => {
                    record.content.remove(&slot);
                }
            }
        }
        if let Some(relation) = Relation::from_name(name) {
            match fragment.relations.get(&relation) {
                Some(targets) => {
                    record.relations.insert(relation, targets.clone());
                }
                None => {
                    record.relations.remove(&relation);
                }
            }
        }
    }
    record
}

/// Wraps a partial `--from` body in whatever it is missing.
///
/// Three shapes are accepted, cheapest first:
///
/// * a whole file, with its `akr <version>` header — used as it stands;
/// * a bare `record … { … }` block — the header is prepended;
/// * a bare slot list — the header *and* the record line are supplied from the key and
///   kind the command was given.
///
/// The last case is the one worth having. Writing three lines of slots and being told the
/// file "does not parse as a record" is a poor trade for information the caller has
/// already typed.
fn complete_body(text: &str, session: &Session, key: &LogicalKey, kind: Kind) -> String {
    let first = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'));
    let header = format!(
        "akr {}\nproject {}\n\n",
        crate::session::GRAMMAR_VERSION,
        session.ledger.project.name
    );
    match first {
        Some(line) if line.starts_with("akr ") || line.starts_with("akr-lock ") => text.to_owned(),
        Some(line) if line.starts_with("record ") => format!("{header}{text}"),
        // A slot list. The revision number is 1 because a template is a body, not a
        // history: `revise` renumbers it against the head it is replacing.
        Some(_) => {
            let indented: String = text
                .lines()
                .map(|line| {
                    if line.trim().is_empty() {
                        String::new()
                    } else {
                        format!("    {line}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            format!(
                "{header}record {key}/1 : {} {{\n{indented}\n}}\n",
                kind.name()
            )
        }
        None => text.to_owned(),
    }
}

// -------------------------------------------------------------------------------------
// rendering
// -------------------------------------------------------------------------------------

pub(crate) fn render(session: &Session, result: WriteResult) -> Result<Output, EnvError> {
    match result {
        Ok(applied) => Ok(render_applied(session, &applied)),
        Err(refused) => Ok(render_refused(session, &refused)),
    }
}

fn render_applied(session: &Session, applied: &Applied) -> Output {
    let mut text = String::new();
    for change in &applied.changes {
        text.push_str(&change_line(change));
    }
    for file in &applied.files {
        text.push_str(&format!("wrote {}\n", display(session, file)));
    }
    if applied.lock_stale {
        // Every write invalidates the lock's seals and its source-graph hash, and no
        // write operation may invent a build (D-014). Saying so is the difference between
        // an expected `AKR-R052` on the next check and a confusing one.
        text.push_str("akr.lock is now stale; run `akr build` to refresh it\n");
    }
    for diagnostic in &applied.diagnostics {
        text.push_str(&akr_core::diagnostics::render(diagnostic, &session.sources));
    }
    for note in &applied.notes {
        text.push_str(note);
        text.push('\n');
    }

    Output {
        text,
        result: Value::object(vec![
            ("operation", Value::string(applied.operation.name())),
            (
                "changes",
                Value::array(applied.changes.iter().map(change_json).collect()),
            ),
            (
                "files",
                Value::array(
                    applied
                        .files
                        .iter()
                        .map(|f| Value::string(display(session, f)))
                        .collect(),
                ),
            ),
            ("lock_stale", Value::bool(applied.lock_stale)),
            (
                "notes",
                Value::array(applied.notes.iter().cloned().map(Value::string).collect()),
            ),
        ]),
        diagnostics: applied.diagnostics.clone(),
        exit: Exit::Ok,
        commit: session.commit.as_ref().map(|c| c.as_str().to_owned()),
        source_graph: session.source_graph(),
    }
}

fn change_line(change: &Change) -> String {
    match &change.kind {
        ChangeKind::Created => format!("created {}\n", change.id),
        ChangeKind::Edited => format!("edited {}\n", change.id),
        ChangeKind::StateChanged { from, to } => {
            format!("{} {from} -> {to}\n", change.id)
        }
    }
}

fn change_json(change: &Change) -> Value {
    let (kind, from, to) = match &change.kind {
        ChangeKind::Created => ("created", None, None),
        ChangeKind::Edited => ("edited", None, None),
        ChangeKind::StateChanged { from, to } => {
            ("state_changed", Some(from.name()), Some(to.name()))
        }
    };
    let mut fields = vec![
        ("key", Value::string(change.id.key.to_string())),
        ("rev", Value::integer(i64::from(change.id.revision))),
        ("change", Value::string(kind)),
        ("file", Value::string(change.file.to_string_lossy())),
    ];
    if let (Some(from), Some(to)) = (from, to) {
        fields.push(("from", Value::string(from)));
        fields.push(("to", Value::string(to)));
    }
    Value::object(fields)
}

/// A refusal, rendered from [`Refused`]'s structured fields.
fn render_refused(session: &Session, refused: &Refused) -> Output {
    // The refusal line first, then the structure, then the help — §6's sample order. The
    // help line names the fix, and a fix reads better after the thing it fixes than before
    // it, so the diagnostic is rendered without its help and the help is added at the end.
    let mut headline = refused.diagnostic();
    headline.help = None;
    let mut text = akr_core::diagnostics::render(&headline, &session.sources);

    if !refused.unfinished_children.is_empty() {
        let width = refused
            .unfinished_children
            .iter()
            .map(|child| child.key.to_string().len() + 1)
            .max()
            .map_or(0, |longest| longest + 3);
        text.push_str(&format!(
            "  {} unfinished {}:\n",
            refused.unfinished_children.len(),
            if refused.unfinished_children.len() == 1 {
                "child"
            } else {
                "children"
            }
        ));
        for child in &refused.unfinished_children {
            text.push_str(&format!(
                "    {:<width$}{}\n",
                format!("@{}", child.key),
                child.state.name()
            ));
        }
    }
    if !refused.unsatisfied_checks.is_empty() {
        let width = refused
            .unsatisfied_checks
            .iter()
            .map(|check| check.id.len())
            .max()
            .map_or(0, |longest| longest + 3);
        text.push_str(&format!(
            "  {} unsatisfied {}:\n",
            refused.unsatisfied_checks.len(),
            if refused.unsatisfied_checks.len() == 1 {
                "check"
            } else {
                "checks"
            }
        ));
        for check in &refused.unsatisfied_checks {
            text.push_str(&format!("    {:<width$}{}\n", check.id, check.reason));
        }
    }
    // The validation diagnostics are the information only when there is no structure: a
    // refusal that already listed its unfinished children would otherwise say the same
    // thing twice, in two voices.
    if refused.unfinished_children.is_empty() && refused.unsatisfied_checks.is_empty() {
        for diagnostic in &refused.diagnostics {
            text.push_str(&akr_core::diagnostics::render(diagnostic, &session.sources));
        }
    }
    if let Some(help) = &refused.help {
        text.push_str(&format!("help: {help}\n"));
    }
    if !refused.unfinished_children.is_empty() {
        for child in &refused.unfinished_children {
            text.push_str(&format!(
                "  --disposition {}=intentionally_dropped\n",
                child.key
            ));
        }
    }
    text.push_str("nothing written\n");

    let mut diagnostics = vec![refused.diagnostic()];
    diagnostics.extend(refused.diagnostics.clone());
    Output {
        text,
        result: Value::object(vec![
            ("operation", Value::string(refused.operation.name())),
            ("refused", Value::bool(true)),
            ("code", Value::string(refused.code.as_str())),
            (
                "unfinished_children",
                Value::array(
                    refused
                        .unfinished_children
                        .iter()
                        .map(|child| {
                            Value::object(vec![
                                ("key", Value::string(child.key.to_string())),
                                ("state", Value::string(child.state.name())),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "unsatisfied_checks",
                Value::array(
                    refused
                        .unsatisfied_checks
                        .iter()
                        .map(|check| {
                            Value::object(vec![
                                ("id", Value::string(check.id.clone())),
                                ("reason", Value::string(check.reason.clone())),
                            ])
                        })
                        .collect(),
                ),
            ),
        ]),
        diagnostics,
        exit: Exit::Diagnostics,
        commit: session.commit.as_ref().map(|c| c.as_str().to_owned()),
        source_graph: session.source_graph(),
    }
}

fn display(session: &Session, path: &Path) -> String {
    let full = session.akr_dir.join(path);
    full.strip_prefix(&session.root)
        .unwrap_or(&full)
        .to_string_lossy()
        .replace('\\', "/")
}
