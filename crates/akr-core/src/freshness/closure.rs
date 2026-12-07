//! Advisory closure-review queue (`akr review-queue --closure-only`, `REVIEW-REQUIRED.md`,
//! `OUTSTANDING-WORK.md`, `akr start`).
//!
//! Closure candidates are **advisory only**: AKR never transitions a planning record to
//! `completed` automatically based on time, git history, or child state. Instead, this
//! module surfaces deterministic signals from the resolved model so a human or agent can
//! make an explicit, evidence-backed terminal transition.

use crate::model::{CheckMethod, ContentSlot, ContentValue, Kind, Record, Relation, RevisionId, State};
use crate::ops::has_no_acceptance_opt_out;
use crate::resolve::ResolvedModel;
use std::collections::BTreeMap;

/// Why a live planning head is surfaced in the closure review queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClosureReason {
    /// Every acceptance check on this live planning record is satisfied, yet it is still
    /// open.
    AllChecksSatisfied {
        /// Number of satisfied checks.
        check_count: usize,
    },
    /// Every remaining unsatisfied check on an active (or partially verified) planning
    /// record is `method manual`.
    AwaitingHumanSignoff {
        /// Identifiers of the remaining unsatisfied `method manual` checks.
        manual_checks: Vec<String>,
        /// Number of checks already satisfied.
        satisfied: usize,
        /// Total number of checks on the record.
        total: usize,
    },
    /// Every child planning record (`part_of`) under this live milestone is in a terminal
    /// state.
    MilestoneChildrenTerminal {
        /// Number of terminal child records.
        child_count: usize,
    },
    /// An `active` work record has no `trace` entries and no satisfied acceptance checks.
    ActiveWithoutTrace,
    /// An `active` or `ready` work record has no acceptance checks and no explicit
    /// `no_acceptance:` opt-out.
    ActiveMissingAcceptance,
}

impl ClosureReason {
    /// High-signal actionable closure or human-signoff triggers (shown by default in
    /// `REVIEW-REQUIRED.md`, `OUTSTANDING-WORK.md`, `akr start`, and default
    /// `akr review-queue`).
    #[must_use]
    pub const fn is_actionable(&self) -> bool {
        matches!(
            self,
            Self::AllChecksSatisfied { .. }
                | Self::AwaitingHumanSignoff { .. }
                | Self::MilestoneChildrenTerminal { .. }
        )
    }

    /// Stable machine-readable tag.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::AllChecksSatisfied { .. } => "all_checks_satisfied",
            Self::AwaitingHumanSignoff { .. } => "awaiting_human_signoff",
            Self::MilestoneChildrenTerminal { .. } => "milestone_children_terminal",
            Self::ActiveWithoutTrace => "active_without_trace",
            Self::ActiveMissingAcceptance => "active_missing_acceptance",
        }
    }

    /// Priority rank for deterministic queue ordering (lower comes first).
    #[must_use]
    const fn priority(&self) -> u8 {
        match self {
            Self::AllChecksSatisfied { .. } => 0,
            Self::AwaitingHumanSignoff { .. } => 1,
            Self::MilestoneChildrenTerminal { .. } => 2,
            Self::ActiveMissingAcceptance => 3,
            Self::ActiveWithoutTrace => 4,
        }
    }

    /// Human-readable one-line summary of the signal.
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::AllChecksSatisfied { check_count } => format!(
                "all {check_count} acceptance check{} satisfied, still open",
                if *check_count == 1 { "" } else { "s" }
            ),
            Self::AwaitingHumanSignoff {
                manual_checks,
                satisfied,
                total,
            } => format!(
                "awaiting human signoff ({satisfied}/{total} satisfied; manual check{}: {})",
                if manual_checks.len() == 1 { "" } else { "s" },
                manual_checks.join(", ")
            ),
            Self::MilestoneChildrenTerminal { child_count } => format!(
                "all {child_count} child record{} are terminal",
                if *child_count == 1 { "" } else { "s" }
            ),
            Self::ActiveWithoutTrace => {
                "active work has no trace entries or verified checks yet".to_owned()
            }
            Self::ActiveMissingAcceptance => {
                "active/ready work has no acceptance checks and no `no_acceptance:` opt-out"
                    .to_owned()
            }
        }
    }
}

/// One advisory entry in the closure review queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosureCandidate {
    /// The live planning head.
    pub id: RevisionId,
    /// Its kind (`work`, `milestone`, `track`).
    pub kind: Kind,
    /// Its current non-terminal state.
    pub state: State,
    /// Its one-line title.
    pub title: String,
    /// Why it was surfaced.
    pub reason: ClosureReason,
    /// Suggested next command for a human or agent.
    pub hint: String,
}

/// Computes deterministic advisory closure candidates for a resolved model.
#[must_use]
pub fn closure_candidates(model: &ResolvedModel<'_>) -> Vec<ClosureCandidate> {
    let ledger = model.ledger();

    // Map milestone key -> (total_children, non_terminal_children) across all head revisions.
    let mut milestone_children: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for id in model.heads.values() {
        let Some(record) = ledger.get(id) else {
            continue;
        };
        if !matches!(record.kind, Kind::Work | Kind::Milestone | Kind::Track) {
            continue;
        }
        for target in record.targets(Relation::PartOf) {
            let parent_key = target.key.to_string();
            let entry = milestone_children.entry(parent_key).or_insert((0, 0));
            entry.0 += 1;
            if record.is_live() {
                entry.1 += 1;
            }
        }
    }

    let mut out = Vec::new();
    for id in model.heads.values() {
        let Some(record) = ledger.get(id) else {
            continue;
        };
        if !matches!(record.kind, Kind::Work | Kind::Milestone | Kind::Track)
            || !record.is_live()
            || is_archived(record)
        {
            continue;
        }
        let key = record.id.key.to_string();
        let verdicts = model.checks_of(&record.id);
        let total = verdicts.len();
        let satisfied = verdicts.iter().filter(|v| v.verdict.is_satisfied()).count();

        if total > 0 && satisfied == total {
            out.push(ClosureCandidate {
                id: record.id.clone(),
                kind: record.kind,
                state: record.state,
                title: record.title.clone(),
                reason: ClosureReason::AllChecksSatisfied { check_count: total },
                hint: format!("akr complete {key}"),
            });
            continue;
        }

        if total > 0 && satisfied < total && (record.state == State::Active || satisfied > 0) {
            let check_methods: BTreeMap<&str, CheckMethod> = record
                .acceptance
                .as_ref()
                .map(|acc| {
                    acc.checks
                        .iter()
                        .map(|c| (c.id.as_str(), c.method))
                        .collect()
                })
                .unwrap_or_default();
            let unsatisfied: Vec<&str> = verdicts
                .iter()
                .filter(|v| !v.verdict.is_satisfied())
                .map(|v| v.check.as_str())
                .collect();
            if !unsatisfied.is_empty()
                && unsatisfied
                    .iter()
                    .all(|check_id| check_methods.get(check_id) == Some(&CheckMethod::Manual))
            {
                let manual_checks: Vec<String> =
                    unsatisfied.iter().map(|s| (*s).to_owned()).collect();
                let first = manual_checks[0].clone();
                out.push(ClosureCandidate {
                    id: record.id.clone(),
                    kind: record.kind,
                    state: record.state,
                    title: record.title.clone(),
                    reason: ClosureReason::AwaitingHumanSignoff {
                        manual_checks,
                        satisfied,
                        total,
                    },
                    hint: format!("akr complete {key} --signoff {first} --note \"<verified>\""),
                });
                continue;
            }
        }

        if record.kind == Kind::Milestone
            && let Some(&(child_count, live_children)) = milestone_children.get(&key)
            && child_count > 0
            && live_children == 0
        {
            out.push(ClosureCandidate {
                id: record.id.clone(),
                kind: record.kind,
                state: record.state,
                title: record.title.clone(),
                reason: ClosureReason::MilestoneChildrenTerminal { child_count },
                hint: format!("verify milestone checks and run `akr complete {key}`"),
            });
            continue;
        }

        if record.kind == Kind::Work
            && matches!(record.state, State::Active | State::Ready)
            && total == 0
            && !has_no_acceptance_opt_out(record)
        {
            out.push(ClosureCandidate {
                id: record.id.clone(),
                kind: record.kind,
                state: record.state,
                title: record.title.clone(),
                reason: ClosureReason::ActiveMissingAcceptance,
                hint: format!(
                    "add acceptance checks via `akr revise {key}` or opt out with `--no-acceptance \"<reason>\"`"
                ),
            });
            continue;
        }

        if record.kind == Kind::Work
            && record.state == State::Active
            && satisfied == 0
            && trace_is_empty(record)
        {
            out.push(ClosureCandidate {
                id: record.id.clone(),
                kind: record.kind,
                state: record.state,
                title: record.title.clone(),
                reason: ClosureReason::ActiveWithoutTrace,
                hint: format!(
                    "record progress with `akr trace {key} \"<why>\"` or `akr complete {key} --partial ...`"
                ),
            });
        }
    }

    out.sort_by(|a, b| {
        a.reason
            .priority()
            .cmp(&b.reason.priority())
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

fn trace_is_empty(record: &Record) -> bool {
    match record.get(ContentSlot::Trace) {
        Some(ContentValue::Strings(entries)) => entries.is_empty(),
        _ => true,
    }
}

fn is_archived(record: &Record) -> bool {
    record
        .file
        .as_deref()
        .is_some_and(|path| path.starts_with("archive/") || path.starts_with("archive\\"))
}
