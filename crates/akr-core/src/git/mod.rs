//! Git, through the subprocess: commits, ancestry, and changed paths.
//!
//! Git is the clock. AKR has no notion of time other than commits and two dates, and
//! "is this observation still current?" is answered as "did any commit between its
//! `observed_at` and `HEAD` touch a path it watches?" — a question git answers exactly
//! (`docs/01-architecture.md` §5).
//!
//! # Subprocess, not a library
//!
//! `docs/13-implementation-roadmap.md` §4: "Git is invoked as a subprocess or through a
//! library; either is fine, and the subprocess route is one fewer build-time dependency."
//! Every call here is a plumbing command with a stable, machine-oriented output format —
//! `rev-parse`, `merge-base --is-ancestor`, `rev-list`, `log --name-status`, `status
//! --porcelain`, `cat-file` — and each is wrapped so that a failure becomes an
//! `AKR-G`-coded diagnostic rather than a panic.
//!
//! # Read-only, always
//!
//! Nothing in this module writes to the repository. The build never commits, never
//! stages, and never touches a `.akr` file (D-003, `docs/10-freshness-and-git.md` §8).
//! Every subcommand used here is a query.

use crate::diagnostics::{Diagnostic, RuleId, Subject};
use crate::model::{Commit, IdentError};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

/// The freshness diagnostics this module raises.
///
/// Registered in `spec/diagnostics/codes-runtime.md`; the `G` range belongs to the runtime
/// half of the design set (`spec/diagnostics/README.md` §2), so they live here rather than
/// in [`crate::diagnostics::codes`], which is asserted to be language-stage only.
pub mod codes {
    use crate::diagnostics::Code;

    /// Not a git repository.
    pub const G001: Code = Code::new("AKR-G001");
    /// A git invocation failed.
    pub const G002: Code = Code::new("AKR-G002");
    /// History is shallow; ancestry is undecidable.
    pub const G003: Code = Code::new("AKR-G003");
    /// The working tree has uncommitted changes to watched paths.
    pub const G004: Code = Code::new("AKR-G004");
    /// An `observed_at` commit is not in the repository.
    pub const G011: Code = Code::new("AKR-G011");
    /// An `observed_at` commit is not an ancestor of HEAD.
    pub const G012: Code = Code::new("AKR-G012");
    /// An unknown revision argument.
    pub const G013: Code = Code::new("AKR-G013");
    /// A malformed explicit commit-rewrite map.
    pub const G014: Code = Code::new("AKR-G014");
    /// A malformed watch glob.
    pub const G021: Code = Code::new("AKR-G021");
    /// A watch glob that matches nothing.
    pub const G022: Code = Code::new("AKR-G022");
    /// A scope glob that matches nothing.
    pub const G023: Code = Code::new("AKR-G023");
    /// A recorded command names a test that exists nowhere in tracked source.
    pub const G024: Code = Code::new("AKR-G024");
    /// A recorded command's exit status cannot mean what the check rests on.
    pub const G025: Code = Code::new("AKR-G025");
    /// `project.akr` declares a tree untracked that git in fact tracks.
    pub const G026: Code = Code::new("AKR-G026");
    /// A watch glob that matches nothing at HEAD but does match uncommitted paths.
    pub const G027: Code = Code::new("AKR-G027");
    /// `review_after` precedes `created_at`.
    pub const G031: Code = Code::new("AKR-G031");
    /// The review queue is not empty, under `--review-clean`.
    pub const G041: Code = Code::new("AKR-G041");

    /// Every freshness code this crate can raise.
    pub const ALL: &[Code] = &[
        G001, G002, G003, G004, G011, G012, G013, G014, G021, G022, G023, G024, G025, G026, G027,
        G031, G041,
    ];
}

/// V-101 through V-104 (`docs/10-freshness-and-git.md` §9).
pub(crate) const V101: RuleId = RuleId(101);
pub(crate) const V102: RuleId = RuleId(102);
pub(crate) const V103: RuleId = RuleId(103);
pub(crate) const V104: RuleId = RuleId(104);

// -------------------------------------------------------------------------------------
// Errors
// -------------------------------------------------------------------------------------

/// Why a git query could not be answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitError {
    /// The path is not inside a git repository (`AKR-G001`).
    NotARepository(PathBuf),
    /// A `git` subcommand failed, or `git` is not installed (`AKR-G002`).
    CommandFailed {
        /// The subcommand, for the message.
        subcommand: String,
        /// What git said.
        stderr: String,
    },
    /// The repository has a truncated history (`AKR-G003`).
    ShallowHistory,
    /// A revision argument does not name a commit (`AKR-G013`).
    UnknownRevision(String),
    /// `.akr-commit-map` does not contain valid old/replacement pairs (`AKR-G014`).
    InvalidRewriteMap {
        /// One-based source line, or zero for a file-level error.
        line: usize,
        /// What was wrong.
        message: String,
    },
    /// Git returned something this module could not read as a commit.
    MalformedOutput(String),
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotARepository(path) => {
                write!(f, "{} is not inside a git repository", path.display())
            }
            Self::CommandFailed { subcommand, stderr } => {
                write!(f, "git {subcommand} failed: {}", stderr.trim())
            }
            Self::ShallowHistory => f.write_str("repository history is shallow"),
            Self::UnknownRevision(rev) => write!(f, "{rev} is not a commit in this repository"),
            Self::InvalidRewriteMap { line, message } if *line > 0 => {
                write!(f, ".akr-commit-map line {line}: {message}")
            }
            Self::InvalidRewriteMap { message, .. } => {
                write!(f, ".akr-commit-map: {message}")
            }
            Self::MalformedOutput(text) => write!(f, "unreadable git output: {text}"),
        }
    }
}

impl std::error::Error for GitError {}

impl From<IdentError> for GitError {
    fn from(error: IdentError) -> Self {
        Self::MalformedOutput(error.to_string())
    }
}

impl GitError {
    /// The diagnostic this error renders as.
    #[must_use]
    pub fn to_diagnostic(&self) -> Diagnostic {
        let (code, rule) = match self {
            Self::NotARepository(_) => (codes::G001, V101),
            Self::ShallowHistory => (codes::G003, V101),
            Self::UnknownRevision(_) => (codes::G013, V101),
            Self::InvalidRewriteMap { .. } => (codes::G014, V101),
            Self::CommandFailed { .. } | Self::MalformedOutput(_) => (codes::G002, V101),
        };
        Diagnostic::error(code, rule, Subject::Ledger, self.to_string())
    }
}

// -------------------------------------------------------------------------------------
// Repository
// -------------------------------------------------------------------------------------

/// One path touched by one commit.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Touch {
    /// The commit that touched it.
    pub commit: Commit,
    /// The repo-root-relative path, with forward slashes.
    pub path: String,
}

/// A handle on a git repository.
///
/// Cheap to construct and cheap to clone: it holds a working directory and a memo of the
/// answers already fetched. Nothing is cached across instances, so a test that mutates a
/// repository makes a new handle and sees the new history.
#[derive(Debug)]
pub struct Repository {
    root: PathBuf,
    memo: Arc<Mutex<Memo>>,
    /// Pre-rewrite commit -> reviewed reachable replacement.
    rewrites: Arc<BTreeMap<String, Commit>>,
    /// Where answers that outlive this process are kept, when the caller has a workspace.
    facts: Option<crate::cache::FactCache>,
}

/// Read the repository-owned history-rewrite declarations. Each non-comment
/// line is `<old-commit> <replacement-commit>`. The map is deliberately
/// explicit: AKR never guesses equivalence from a matching subject or patch.
fn load_rewrites(root: &Path) -> Result<BTreeMap<String, Commit>, GitError> {
    let path = root.join(".akr-commit-map");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => {
            return Err(GitError::InvalidRewriteMap {
                line: 0,
                message: error.to_string(),
            });
        }
    };
    let mut out = BTreeMap::new();
    for (offset, raw) in text.lines().enumerate() {
        let line = raw.split_once('#').map_or(raw, |(before, _)| before).trim();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() != 2 {
            return Err(GitError::InvalidRewriteMap {
                line: offset + 1,
                message: "expected `<old-commit> <replacement-commit>`".to_owned(),
            });
        }
        let old = Commit::new(fields[0]).map_err(|error| GitError::InvalidRewriteMap {
            line: offset + 1,
            message: format!("invalid old commit: {error}"),
        })?;
        let replacement = Commit::new(fields[1]).map_err(|error| GitError::InvalidRewriteMap {
            line: offset + 1,
            message: format!("invalid replacement commit: {error}"),
        })?;
        if old == replacement {
            return Err(GitError::InvalidRewriteMap {
                line: offset + 1,
                message: "old and replacement commits are identical".to_owned(),
            });
        }
        if let Some(previous) = out.insert(old.as_str().to_owned(), replacement.clone())
            && previous != replacement
        {
            return Err(GitError::InvalidRewriteMap {
                line: offset + 1,
                message: format!("{} already maps to {previous}", old.as_str()),
            });
        }
    }
    if let Some((old, replacement)) = out
        .iter()
        .find(|(_, replacement)| out.contains_key(replacement.as_str()))
    {
        return Err(GitError::InvalidRewriteMap {
            line: 0,
            message: format!(
                "rewrite chains are not allowed: {old} maps to {replacement}, which is also replaced"
            ),
        });
    }
    Ok(out)
}

/// The memo behind [`Repository`].
///
/// Only questions whose answer cannot change while a build runs are memoised: whether an
/// object name exists, whether one commit descends from another, and whether a path is
/// ignored. Git's object graph only grows and the ignore rules are files on disk, so a
/// second identical question inside one build has the same answer as the first. Nothing
/// about the working tree or the index is memoised, because those do change.
///
/// This matters more than it looks: freshness asks the same ancestry questions once per
/// record per watched path, and on Windows every answer that is not memoised costs a
/// process creation — hundreds of them, which is seconds of wall clock.
#[derive(Debug, Default, Clone)]
struct Memo {
    /// Object name -> does it resolve.
    exists: BTreeMap<String, bool>,
    /// (descendant, ancestor) -> is the first reachable from the second.
    ancestry: BTreeMap<(String, String), bool>,
    /// Commit -> everything reachable from it, once the walk has been worth doing.
    reachable: BTreeMap<String, BTreeSet<String>>,
    /// Commit -> how many ancestry questions have been asked about it.
    probes: BTreeMap<String, u32>,
    /// The parent graph of one commit range, once a caller has said it will ask ancestry
    /// questions inside it. See [`Repository::prime_range`].
    range: Option<RangeGraph>,
    /// Path -> its touching commits, newest first.
    touching: BTreeMap<String, Vec<Commit>>,
    /// Path -> its touching commit DAG `(commit, rewritten_parents)`, newest first.
    touching_dag: BTreeMap<String, Vec<(Commit, Vec<Commit>)>>,
    /// Commit -> its direct parents (lazy, for merge-commit checks).
    commit_parents: BTreeMap<String, Vec<Commit>>,
    /// (merge_commit, parent_commit) -> paths where merge differs from that parent.
    merge_parent_diffs: BTreeMap<(String, String), BTreeSet<String>>,
    /// The fact cache's `merge-diffs` entry, once read. See
    /// [`Repository::persisted_merge_diffs`].
    merge_diff_facts: Option<MergeDiffs>,
    /// Whether merge diffs may be persisted here. See
    /// [`Repository::merge_diffs_persistable`].
    merge_diffs_persistable: Option<bool>,
    /// (commit, path) -> the file's content there, or `None` when it did not exist.
    blobs: BTreeMap<(String, String), Option<String>>,
    /// (from, to) -> the paths every commit in that range touched.
    touches: BTreeMap<(String, String), Vec<Touch>>,
    /// Commit -> every path tracked at it.
    trees: BTreeMap<String, BTreeSet<String>>,
    /// Commit -> every submodule (gitlink) path tracked at it.
    submodules: BTreeMap<String, BTreeSet<String>>,
    /// A commit set -> that set in topological order.
    topological: BTreeMap<String, Vec<Commit>>,
    /// (head, commit set) -> which of them that head does not reach.
    unreachable: BTreeMap<String, BTreeSet<Commit>>,
    /// (from, to) -> how many commits `from..to` holds. See
    /// [`Repository::prime_commit_counts`].
    range_counts: BTreeMap<(String, String), usize>,
    /// `rev-list --parents` tips -> its output. See [`Repository::parents_listing`].
    parent_listings: BTreeMap<String, String>,
    /// Canonical commit set -> their octopus merge-base. See
    /// [`Repository::merge_base_all`].
    merge_bases: BTreeMap<String, Option<Commit>>,
    /// The working tree's changed paths, for the one snapshot this memo describes.
    worktree: Option<BTreeSet<String>>,
    /// Path -> is it ignored.
    ignored: BTreeMap<String, bool>,
    /// Revision argument -> the commit it names. `HEAD` is asked for once per session.
    revisions: BTreeMap<String, Commit>,
    /// `HEAD` and the newest commit naming project work, for the handoff briefing.
    session: Option<(CommitBrief, Option<CommitBrief>)>,
}

impl Memo {
    /// Drops only working-tree and movable-ref entries, keeping immutable commit-graph
    /// and object-store facts anchored to the same `HEAD`.
    fn clear_worktree(&mut self) {
        self.worktree = None;
        self.ignored.clear();
        self.revisions.retain(|k, _| k == "HEAD");
    }
}

/// The commits of one range `(from, to]` and their parents, from a single `rev-list`.
#[derive(Debug, Default, Clone)]
struct RangeGraph {
    /// The range it describes, as the `rev-list` argument.
    range: String,
    /// The excluded lower bound, when there is one.
    from: Option<String>,
    /// The range's top, the commit the walk started from.
    to: String,
    /// Commit in the range -> its parents (in or out of the range).
    parents: BTreeMap<String, Vec<String>>,
    /// Commit -> its ancestors among the known commits, computed on first ask.
    ancestors: BTreeMap<String, BTreeSet<String>>,
    /// Commits outside the range, with their parents: what some off-range tips reach that
    /// neither `from` nor the range's top does. See [`Repository::prime_off_range`].
    ///
    /// Kept apart from `parents` on purpose: `parents`' keys are the range's commit set,
    /// which [`Repository::cached_touches`] reads as the commits whose paths to list, so
    /// adding these there would add touches from outside the range. Only
    /// [`Self::reaches`] reads this map.
    outside: BTreeMap<String, Vec<String>>,
    /// Every tip [`Repository::prime_off_range`] has already listed or tried, so a tip
    /// it could not place is not walked again.
    outside_tips: BTreeSet<String>,
}

impl RangeGraph {
    /// Whether this graph lists `commit`, in the range or outside it.
    fn knows(&self, commit: &str) -> bool {
        self.parents.contains_key(commit) || self.outside.contains_key(commit)
    }

    /// Whether `ancestor` is reachable from `descendant`, when both are listed.
    ///
    /// Exact without leaving the listed commits: every commit on a path from
    /// `descendant` down to `ancestor` descends from `ancestor`, so none of them is
    /// reachable from `from` — that would make `ancestor` reachable from it too. Each of
    /// them is reachable from `descendant`, so it is reachable either from the range's top
    /// (and lies in the range) or from an off-range tip and not from the top (and lies in
    /// `outside`). `from` itself answers too: nothing listed is reachable from it. `None`
    /// for any commit neither part lists, which this graph cannot answer.
    fn reaches(&mut self, descendant: &str, ancestor: &str) -> Option<bool> {
        if !self.knows(ancestor) {
            return None;
        }
        if self.from.as_deref() == Some(descendant) {
            return Some(false);
        }
        if !self.knows(descendant) {
            return None;
        }
        if !self.ancestors.contains_key(descendant) {
            let mut seen = BTreeSet::new();
            let mut stack = vec![descendant.to_owned()];
            while let Some(commit) = stack.pop() {
                let parents = self.parents.get(&commit).or(self.outside.get(&commit));
                for parent in parents.into_iter().flatten() {
                    if self.knows(parent) && seen.insert(parent.clone()) {
                        stack.push(parent.clone());
                    }
                }
            }
            self.ancestors.insert(descendant.to_owned(), seen);
        }
        Some(self.ancestors[descendant].contains(ancestor))
    }
}

/// How many `merge-base` calls about one commit are worth paying before walking its
/// history once instead.
///
/// Each `merge-base --is-ancestor` is a process; one `rev-list` is also a process but
/// answers every future question about that commit. Freshness asks one question per
/// empirical record, so any ledger past a handful of records comes out ahead. Below the
/// threshold the pairwise form stays cheaper, which is what a small ledger wants.
const REACHABILITY_PROBE_LIMIT: u32 = 3;

/// How many commits one `merge-base --octopus` is given besides the running base.
///
/// Keeps the command line well inside Windows' 32 767-character limit (41 bytes a hash).
const OCTOPUS_CHUNK: usize = 500;

/// Pathspecs V-105 must not search. Ledger self-quotes, generated views, agent
/// scratch, and data dumps that quote commands from when a since-deleted test still
/// existed. Counting those as source hides a true phantom, and `git grep -o` over
/// them is what made `akr check` hang for tens of minutes on SaveYourSkin.
const SOURCE_HIT_EXCLUDES: &[&str] = &[
    ":(exclude).akr",
    ":(exclude)docs/generated",
    ":(exclude).agent",
    ":(exclude,glob)**/*.jsonl",
    ":(exclude,glob)**/*.log",
    ":(exclude,glob)**/*.csv",
    ":(exclude,glob)**/*.txt",
    ":(exclude,glob)**/*.json",
];

/// Pathspecs V-105 excludes in its own search on top of [`SOURCE_HIT_EXCLUDES`].
///
/// Captured run output and bulk data are not source either, and they are where a
/// since-deleted test's name survives: a status file or a log from the day it still
/// existed. They are also where the bytes are — a tracked 70 MB JSONL made the search run
/// for half an hour.
const SOURCE_DUMP_EXCLUDES: &[&str] = &[
    ":(exclude)*.log",
    ":(exclude)*.jsonl",
    ":(exclude)*.csv",
    ":(exclude)*.txt",
    ":(exclude)*.json",
];

impl Clone for Repository {
    /// Clones the handle, not the memo: a new handle sees the repository as it is now.
    fn clone(&self) -> Self {
        Self {
            root: self.root.clone(),
            memo: Arc::default(),
            rewrites: self.rewrites.clone(),
            facts: self.facts.clone(),
        }
    }
}

/// Memos that outlive one handle, for hosts that answer many questions in one process.
///
/// Keyed by repository root, and held only while the repository is demonstrably unchanged:
/// each [`Repository::shared`] recomputes `HEAD` and the porcelain status, and any
/// difference throws the whole memo away. That is deliberately blunt. A finer key could
/// keep more of the memo across a commit, but the thing being cached is the evidence a
/// knowledge ledger reports as fact, and "recompute it" is a cheaper mistake than "report
/// yesterday's answer".
static SHARED: Mutex<BTreeMap<PathBuf, SharedMemo>> = Mutex::new(BTreeMap::new());

#[derive(Debug)]
struct SharedMemo {
    /// `HEAD` plus the working-tree state that the memo was built against.
    key: String,
    /// `HEAD` commit hash when known, used to share immutable commit-graph memos across
    /// working-tree edits and cloned fixtures at the same commit.
    head: Option<String>,
    /// Reviewed rewrite pairs active for this memo.
    rewrites: Arc<BTreeMap<String, Commit>>,
    memo: Arc<Mutex<Memo>>,
}

impl Repository {
    fn memo<T>(&self, read: impl FnOnce(&mut Memo) -> T) -> T {
        // A poisoned memo is not a reason to fail a build: the worst case is a
        // recomputed answer, and the answers are pure.
        let mut memo = self.memo.lock().unwrap_or_else(|error| error.into_inner());
        read(&mut memo)
    }

    /// Opens a repository whose memo is shared with earlier handles on the same root.
    ///
    /// For a one-shot command this is [`Repository::open`] plus two cheap queries. For a
    /// long-lived host — the MCP server answering call after call about one workspace —
    /// it is the difference between re-asking git everything per call and asking only
    /// what changed. The memo survives only while `HEAD` and the working tree are
    /// identical; any edit, stage, or commit discards it.
    ///
    /// # Errors
    /// As [`Repository::open`].
    pub fn shared(path: &Path) -> Result<Self, GitError> {
        let (probe, head) = Self::open_with_head(path)?;
        let (key, status) = probe.worktree_key(head.clone());
        let mut registry = SHARED.lock().unwrap_or_else(|error| error.into_inner());
        let memo = if let Some(entry) = registry.get_mut(&probe.root) {
            if entry.key != key {
                entry.key = key;
                if entry.head == head && head.is_some() && entry.rewrites == probe.rewrites {
                    entry
                        .memo
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .clear_worktree();
                } else {
                    entry.head = head;
                    entry.rewrites = probe.rewrites.clone();
                    entry.memo = Arc::default();
                }
            }
            entry.memo.clone()
        } else {
            let seeded = if head.is_some() {
                registry
                    .values()
                    .find(|existing| existing.head == head && existing.rewrites == probe.rewrites)
                    .map(|existing| {
                        let mut cloned = existing
                            .memo
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .clone();
                        cloned.clear_worktree();
                        Arc::new(Mutex::new(cloned))
                    })
            } else {
                None
            };
            let memo = seeded.unwrap_or_default();
            registry.insert(
                probe.root.clone(),
                SharedMemo {
                    key,
                    head,
                    rewrites: probe.rewrites.clone(),
                    memo: memo.clone(),
                },
            );
            memo
        };
        let repository = Self {
            root: probe.root,
            memo,
            rewrites: probe.rewrites,
            facts: None,
        };
        drop(registry);
        // Whether merge diffs may be persisted depends on replace refs, which move without
        // touching `HEAD` or the working tree, so the shared key cannot see them — and the
        // loaded entry belongs to one root's cache, while a memo may be seeded from another
        // root at the same `HEAD`. Neither is carried from one handle to the next: each
        // handle asks git once and reads its own cache. Kept across handles, a diff
        // computed under a replace ref was written to the cache and outlived the ref.
        repository.memo(|memo| {
            memo.merge_diffs_persistable = None;
            memo.merge_diff_facts = None;
        });
        // The fingerprint was read from the very status this memo describes, so seeding it
        // is not a guess: it is the answer, already paid for.
        if let Some(text) = status {
            repository.memo(|memo| {
                memo.worktree
                    .get_or_insert_with(|| Self::parse_status(&text));
            });
        }
        Ok(repository)
    }

    /// A fingerprint of everything a memoised answer could depend on: the commit being
    /// resolved against, and every difference between it and the files on disk.
    ///
    /// An unreadable answer fingerprints as unknown, which never compares equal to a
    /// previous one, so a repository git cannot describe is never served from a memo.
    ///
    /// `head` is passed in rather than asked for: [`Self::open_with_head`] already read it
    /// in the same `rev-parse` that located the root, and on a slow filesystem a redundant
    /// spawn costs more than everything this fingerprint protects.
    fn worktree_key(&self, head: Option<String>) -> (String, Option<String>) {
        let head = head.unwrap_or_else(|| "?".to_owned());
        // The NUL-separated form, because this is the same question
        // [`Self::working_tree_changes`] asks. Running it in one format to fingerprint the
        // memo and again in another to read the paths meant walking the tree twice, and on
        // this repository one `git status` costs 300ms against 19ms for everything else a
        // session opens with. The raw text is handed back so the memo it validates can be
        // seeded from it.
        match self.run(&["status", "--porcelain", "-z", "--untracked-files=all"]) {
            Ok(text) => {
                let digest = crate::hash::content_hash(&text).to_string();
                (format!("{head} {digest}"), Some(text))
            }
            Err(_) => (format!("{head} ?"), None),
        }
    }

    /// Parses `git status --porcelain -z` into the changed-path set.
    fn parse_status(text: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for entry in text.split('\0').filter(|e| e.len() > 3) {
            // `XY <path>`; rename entries carry the origin in the following NUL field,
            // which this loop sees as a short entry and skips.
            out.insert(entry[3..].trim().to_owned());
        }
        out
    }
}

/// One entry of the git index: what is staged, at which mode, as which blob.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct IndexEntry {
    /// The repository-relative path, `/`-separated on every platform.
    pub path: String,
    /// The file mode git recorded, e.g. `100644`.
    pub mode: String,
    /// The blob object id of the staged content.
    pub blob: String,
}

/// One commit as the session-head briefing needs to present it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitBrief {
    /// The commit object.
    pub commit: Commit,
    /// Its one-line subject.
    pub subject: String,
    /// `AKR-Work` trailer values, in authored order.
    pub work: Vec<String>,
}

impl Repository {
    /// Opens the repository containing `path`.
    ///
    /// # Errors
    /// [`GitError::NotARepository`] when there is no repository, and
    /// [`GitError::ShallowHistory`] when the clone is `--depth`-limited: a truncated
    /// history cannot answer the descendant question that D-016 and D-024 depend on.
    pub fn open(path: &Path) -> Result<Self, GitError> {
        Self::open_with_head(path).map(|(repository, _)| repository)
    }

    /// [`Self::open`], also returning `HEAD` when the repository has one.
    ///
    /// `git rev-parse` answers several questions per invocation, one line each. Asking the
    /// three that every session needs — the root, whether the clone is shallow, and the
    /// commit being resolved against — in one spawn rather than three is worth doing
    /// because a session pays this on every open, and the MCP server opens a session per
    /// tool call. `HEAD` is optional: a repository with no commits yet answers the first
    /// two questions and fails the third, which is not an error here.
    ///
    /// # Errors
    /// As [`Self::open`].
    fn open_with_head(path: &Path) -> Result<(Self, Option<String>), GitError> {
        let text = run_in(
            path,
            &[
                "rev-parse",
                "--show-toplevel",
                "--is-shallow-repository",
                "HEAD",
            ],
        )
        .or_else(|_| {
            run_in(
                path,
                &["rev-parse", "--show-toplevel", "--is-shallow-repository"],
            )
        })
        .map_err(|error| match error {
            // A git that cannot be started is not a missing repository. Saying it was
            // sent a fresh Windows install looking for a `.git` that was there all along
            // (`saveyourskin.papercut.claude-desktop-code-session-on-a-fresh-windows`).
            GitError::CommandFailed { ref stderr, .. } if stderr.starts_with(GIT_NOT_FOUND) => {
                error
            }
            _ => GitError::NotARepository(path.to_path_buf()),
        })?;

        let mut lines = text.lines();
        let root = lines
            .next()
            .ok_or_else(|| GitError::NotARepository(path.to_path_buf()))?;
        let shallow = lines.next().unwrap_or("false").trim() == "true";
        let head = lines
            .next()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        if shallow {
            return Err(GitError::ShallowHistory);
        }
        Ok((
            Self {
                root: PathBuf::from(root.trim()),
                memo: Arc::default(),
                rewrites: Arc::new(load_rewrites(Path::new(root.trim()))?),
                facts: None,
            },
            head,
        ))
    }

    /// The reviewed post-rewrite identity of `commit`, or the commit itself.
    fn canonical_commit(&self, commit: &Commit) -> Commit {
        self.rewrites
            .get(commit.as_str())
            .cloned()
            .unwrap_or_else(|| commit.clone())
    }

    /// This handle, keeping answers that outlive the process in `cache`.
    ///
    /// Only answers that are pure functions of immutable git objects go there: the paths
    /// each commit touched, and the commits that touched a path as of one `HEAD`. Every
    /// other question is asked of git as before.
    #[must_use]
    pub fn with_fact_cache(mut self, cache: crate::cache::FactCache) -> Self {
        self.facts = Some(cache);
        self
    }

    /// The repository root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves a revision to a commit.
    ///
    /// # Errors
    /// [`GitError::UnknownRevision`] when the revision does not name a commit.
    pub fn rev_parse(&self, revision: &str) -> Result<Commit, GitError> {
        // A revision name resolves to one commit for as long as this memo lives: the
        // shared memo is thrown away the moment `HEAD` or the working tree moves, so a
        // second answer here could not differ from the first. `HEAD` is the one every
        // session asks for, and a session per MCP tool call made that a spawn per call.
        if let Some(known) = self.memo(|memo| memo.revisions.get(revision).cloned()) {
            return Ok(known);
        }
        let text = self
            .run(&["rev-parse", "--verify", &format!("{revision}^{{commit}}")])
            .map_err(|_| GitError::UnknownRevision(revision.to_owned()))?;
        let commit = Commit::new(text.trim()).map_err(GitError::from)?;
        self.memo(|memo| memo.revisions.insert(revision.to_owned(), commit.clone()));
        Ok(commit)
    }

    /// The current `HEAD` commit.
    ///
    /// # Errors
    /// [`GitError::UnknownRevision`] in a repository with no commits.
    pub fn head(&self) -> Result<Commit, GitError> {
        self.rev_parse("HEAD")
    }

    /// HEAD and the newest reachable commit carrying an `AKR-Work` trailer.
    ///
    /// These are deliberately separate answers: a maintenance commit remains the newest
    /// Git fact while the handoff focus stays on the last commit that named project work.
    /// Only history reachable from HEAD is considered; another branch must not become the
    /// current session merely because it was authored later.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when Git cannot read the history.
    pub fn session_head(&self) -> Result<(CommitBrief, Option<CommitBrief>), GitError> {
        // Two spawns, both pure functions of `HEAD` — which is half of what this memo is
        // keyed on. `knowledge.start` opens every handoff with this question, and it was
        // the slowest tool on the surface.
        if let Some(known) = self.memo(|memo| memo.session.clone()) {
            return Ok(known);
        }
        let latest = self.commit_brief(&["show", "-s", "--format=%H%x1f%s%x1f%B", "HEAD"])?;
        let linked_text = self.run(&[
            "log",
            "HEAD",
            "-1",
            "--extended-regexp",
            "--grep=^AKR-Work:",
            "--format=%H%x1f%s%x1f%B",
        ])?;
        let linked = if linked_text.trim().is_empty() {
            None
        } else {
            Some(self.parse_commit_brief(&linked_text)?)
        };
        self.memo(|memo| memo.session = Some((latest.clone(), linked.clone())));
        Ok((latest, linked))
    }

    fn commit_brief(&self, args: &[&str]) -> Result<CommitBrief, GitError> {
        let text = self.run(args)?;
        self.parse_commit_brief(&text)
    }

    fn parse_commit_brief(&self, text: &str) -> Result<CommitBrief, GitError> {
        let mut fields = text.splitn(3, '\u{1f}');
        let oid = fields.next().unwrap_or_default().trim();
        let subject = fields.next().unwrap_or_default().trim().to_owned();
        let body = fields.next().unwrap_or_default();
        let commit = Commit::new(oid).map_err(GitError::from)?;
        let work = body
            .lines()
            .filter_map(|line| line.trim().strip_prefix("AKR-Work:"))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        Ok(CommitBrief {
            commit,
            subject,
            work,
        })
    }

    /// Whether a commit exists in this repository.
    ///
    /// Memoised: an object name that resolves once resolves for the rest of the build.
    #[must_use]
    pub fn contains(&self, commit: &Commit) -> bool {
        if let Some(known) = self.memo(|memo| memo.exists.get(commit.as_str()).copied()) {
            return known;
        }
        let canonical = self.canonical_commit(commit);
        let exists = self.rev_parse(canonical.as_str()).is_ok();
        self.memo(|memo| memo.exists.insert(commit.as_str().to_owned(), exists));
        exists
    }

    /// Whether `descendant` is `ancestor`, or is reachable from it.
    ///
    /// This is the D-016 condition — "evidence observed at a commit that descends from the
    /// last content change" — and the D-024 reachability test, asked of git rather than
    /// reconstructed, so merges and octopus merges are handled by the tool that
    /// understands them.
    ///
    /// # Errors
    /// [`GitError::UnknownRevision`] when either commit is absent.
    pub fn is_descendant(&self, descendant: &Commit, ancestor: &Commit) -> Result<bool, GitError> {
        let canonical_descendant = self.canonical_commit(descendant);
        let canonical_ancestor = self.canonical_commit(ancestor);
        if canonical_descendant == canonical_ancestor {
            return Ok(true);
        }
        let key = (descendant.as_str().to_owned(), ancestor.as_str().to_owned());
        if let Some(known) = self.memo(|memo| memo.ancestry.get(&key).copied()) {
            return Ok(known);
        }
        if let Some(verdict) = self.memo(|memo| {
            memo.range.as_mut().and_then(|graph| {
                graph.reaches(canonical_descendant.as_str(), canonical_ancestor.as_str())
            })
        }) {
            self.memo(|memo| memo.ancestry.insert(key, verdict));
            return Ok(verdict);
        }
        // Once the same commit has been asked about often enough, walk its history once
        // and answer this and every later question about it from the walk.
        let probes = self.memo(|memo| {
            let probes = memo
                .probes
                .entry(descendant.as_str().to_owned())
                .or_insert(0);
            *probes += 1;
            *probes
        });
        if probes > REACHABILITY_PROBE_LIMIT {
            self.walk_reachable(&canonical_descendant);
        }
        if let Some(reachable) =
            self.memo(|memo| memo.reachable.get(canonical_descendant.as_str()).cloned())
        {
            // Reachable is definitive for yes. For no, the commit may be absent rather
            // than merely unreachable, and those are different answers.
            let verdict = reachable.contains(canonical_ancestor.as_str());
            if !verdict && !self.contains(ancestor) {
                return Err(GitError::UnknownRevision(ancestor.as_str().to_owned()));
            }
            self.memo(|memo| memo.ancestry.insert(key, verdict));
            return Ok(verdict);
        }
        for commit in [&canonical_descendant, &canonical_ancestor] {
            if !self.contains(commit) {
                return Err(GitError::UnknownRevision(commit.as_str().to_owned()));
            }
        }
        // `merge-base --is-ancestor A B` exits 0 when A is an ancestor of B.
        let verdict = match self.status(&[
            "merge-base",
            "--is-ancestor",
            canonical_ancestor.as_str(),
            canonical_descendant.as_str(),
        ]) {
            Ok(0) => true,
            Ok(_) => false,
            Err(error) => return Err(error),
        };
        self.memo(|memo| memo.ancestry.insert(key, verdict));
        Ok(verdict)
    }

    /// The merge-base of two commits, or `None` for unrelated histories.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when git cannot run `merge-base`.
    pub fn merge_base(&self, a: &Commit, b: &Commit) -> Result<Option<Commit>, GitError> {
        let a = self.canonical_commit(a);
        let b = self.canonical_commit(b);
        if a == b {
            return Ok(Some(a));
        }
        match self.run(&["merge-base", a.as_str(), b.as_str()]) {
            Ok(text) => {
                let first = text.lines().next().map(str::trim).unwrap_or_default();
                if first.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(Commit::new(first).map_err(GitError::from)?))
                }
            }
            // Exit 1 means unrelated histories (no common ancestor).
            Err(GitError::CommandFailed { .. }) => Ok(None),
            Err(other) => Err(other),
        }
    }

    /// A common ancestor of every commit in `commits`, or `None` when two of them share
    /// no history.
    ///
    /// The same answer as folding [`Self::merge_base`] over the list, in one
    /// `merge-base --octopus` per [`OCTOPUS_CHUNK`] commits rather than one or two
    /// ancestry processes per commit. Freshness folded pairwise to find the lower bound of
    /// its range walk, and on SYS that was 403 `merge-base --is-ancestor` spawns — 18 s of
    /// a 36 s search after one ledger write. Any common ancestor is a correct bound there:
    /// a commit below it is an ancestor of every observation, so no record needs it.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when git cannot run `merge-base`.
    pub fn merge_base_all(&self, commits: &[Commit]) -> Result<Option<Commit>, GitError> {
        let mut distinct: Vec<Commit> = Vec::new();
        let mut seen = BTreeSet::new();
        for commit in commits {
            let canonical = self.canonical_commit(commit);
            if seen.insert(canonical.as_str().to_owned()) {
                distinct.push(canonical);
            }
        }
        let key = distinct
            .iter()
            .map(Commit::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(known) = self.memo(|memo| memo.merge_bases.get(&key).cloned()) {
            return Ok(known);
        }
        let base = self.octopus_merge_base(&distinct)?;
        self.memo(|memo| memo.merge_bases.insert(key, base.clone()));
        Ok(base)
    }

    /// [`Self::merge_base_all`] over distinct canonical commits, asked of git.
    fn octopus_merge_base(&self, distinct: &[Commit]) -> Result<Option<Commit>, GitError> {
        let Some((first, rest)) = distinct.split_first() else {
            return Ok(None);
        };
        let mut base = first.clone();
        for chunk in rest.chunks(OCTOPUS_CHUNK) {
            let mut args = vec!["merge-base", "--octopus", base.as_str()];
            args.extend(chunk.iter().map(Commit::as_str));
            let text = match self.run(&args) {
                Ok(text) => text,
                // Exit 1 means some pair shares no history (no common ancestor).
                Err(GitError::CommandFailed { .. }) => return Ok(None),
                Err(other) => return Err(other),
            };
            let line = text.lines().next().map(str::trim).unwrap_or_default();
            if line.is_empty() {
                return Ok(None);
            }
            base = Commit::new(line).map_err(GitError::from)?;
        }
        Ok(Some(base))
    }

    /// Direct parents of `commit`, memoised.
    fn parents_of(&self, commit: &Commit) -> Result<Vec<Commit>, GitError> {
        let canonical = self.canonical_commit(commit);
        if let Some(known) = self.memo(|memo| memo.commit_parents.get(canonical.as_str()).cloned())
        {
            return Ok(known);
        }
        if let Some(from_range) = self.memo(|memo| {
            memo.range
                .as_ref()
                .and_then(|graph| graph.parents.get(canonical.as_str()))
                .cloned()
        }) {
            let parsed: Vec<Commit> = from_range
                .iter()
                .filter_map(|p| Commit::new(p).ok())
                .collect();
            self.memo(|memo| {
                memo.commit_parents
                    .insert(canonical.as_str().to_owned(), parsed.clone())
            });
            return Ok(parsed);
        }
        let text = self.run(&["rev-list", "-1", "--parents", canonical.as_str()])?;
        let parsed: Vec<Commit> = text
            .split_whitespace()
            .skip(1)
            .filter_map(|p| Commit::new(p).ok())
            .collect();
        self.memo(|memo| {
            memo.commit_parents
                .insert(canonical.as_str().to_owned(), parsed.clone())
        });
        Ok(parsed)
    }

    /// Whether `commit` genuinely changed `path` relative to an observation at `observed`.
    ///
    /// For ordinary single-parent commits this is always `true`. For a merge commit `M`,
    /// `git log -m` reports paths differing from *any* parent — so a `--no-ff` merge of a
    /// branch into an older `main` flags files that did not change relative to the branch
    /// `observed` came from. If at least one parent `P` of `M` descends from `observed`
    /// and `M` did not change `path` relative to `P`, then `M` preserved `observed`'s
    /// branch's version of `path` and does not invalidate `observed`.
    ///
    /// # Errors
    /// Propagates any git failure.
    pub fn merge_changed_since(
        &self,
        commit: &Commit,
        observed: &Commit,
        path: &str,
    ) -> Result<bool, GitError> {
        let parents = self.parents_of(commit)?;
        if parents.len() <= 1 {
            return Ok(true);
        }
        let canonical_commit = self.canonical_commit(commit);
        for parent in &parents {
            if !self.is_descendant(parent, observed)? {
                continue;
            }
            let canonical_parent = self.canonical_commit(parent);
            let changed_paths = self.merge_parent_diff(&canonical_commit, &canonical_parent)?;
            if !changed_paths.contains(path) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The paths where `merge` differs from its parent `parent`, both canonical: what
    /// `diff-tree -M <parent> <merge>` names, renames contributing both paths.
    ///
    /// Memoised on the handle, and persisted in the fact cache's `merge-diffs` entry:
    /// the answer is a function of two immutable commit ids, so on SYS it was three
    /// `diff-tree` processes (a quarter second) of every warm `review-queue` asked again
    /// for nothing. The persisted memo's key is `(merge oid, parent oid)`; it misses when
    /// the pair has not been diffed in this workspace, or the entry is absent or from
    /// another format. It is neither read nor written in a repository where the same ids
    /// can diff differently — one with replace refs or a shallow history (see
    /// [`Self::merge_diffs_persistable`]) — so there every answer comes from git.
    fn merge_parent_diff(
        &self,
        merge: &Commit,
        parent: &Commit,
    ) -> Result<BTreeSet<String>, GitError> {
        let key = (merge.as_str().to_owned(), parent.as_str().to_owned());
        if let Some(known) = self.memo(|memo| memo.merge_parent_diffs.get(&key).cloned()) {
            return Ok(known);
        }
        let persisted = self.persisted_merge_diffs();
        if let Some(known) = persisted
            .as_ref()
            .and_then(|diffs| diffs.get(&key).cloned())
        {
            self.memo(|memo| memo.merge_parent_diffs.insert(key, known.clone()));
            return Ok(known);
        }
        let text = self.run(&[
            "diff-tree",
            "--no-commit-id",
            "--name-status",
            "-r",
            "-M",
            parent.as_str(),
            merge.as_str(),
        ])?;
        let mut paths = BTreeSet::new();
        for line in text.lines() {
            let mut fields = line.split('\t');
            let Some(status) = fields.next() else {
                continue;
            };
            if status.trim().is_empty() {
                continue;
            }
            for p in fields.filter(|p| !p.trim().is_empty()) {
                paths.insert(p.trim().to_owned());
            }
        }
        // Added to the entry as the memo holds it now, not as it was read above, so a
        // diff another thread recorded meanwhile is kept.
        // Asked of git again before anything is written: a long-lived handle may have
        // decided before a replace ref appeared, and a diff computed under one must never
        // reach the cache, where it would outlive the ref.
        let still_persistable = persisted.is_some() && self.merge_diffs_persistable_now();
        let body = self.memo(|memo| {
            memo.merge_parent_diffs.insert(key.clone(), paths.clone());
            if !still_persistable {
                memo.merge_diffs_persistable = Some(false);
                memo.merge_diff_facts = None;
                return None;
            }
            let diffs = memo.merge_diff_facts.as_mut()?;
            diffs.insert(key, paths.clone());
            Some(render_merge_diffs(diffs))
        });
        if let (Some(body), Some(cache)) = (body, &self.facts) {
            cache.write(MERGE_DIFFS_ENTRY, crate::cache::Schema::Git, &body);
        }
        Ok(paths)
    }

    /// The fact cache's merge diffs, read once per handle; `None` when this handle has no
    /// cache or the repository is one whose diffs must not be persisted.
    fn persisted_merge_diffs(&self) -> Option<MergeDiffs> {
        let cache = self.facts.as_ref()?;
        if let Some(known) = self.memo(|memo| memo.merge_diff_facts.clone()) {
            return Some(known);
        }
        if !self.merge_diffs_persistable() {
            return None;
        }
        let diffs = cache
            .read(MERGE_DIFFS_ENTRY, crate::cache::Schema::Git)
            .map(|body| parse_merge_diffs(&body))
            .unwrap_or_default();
        self.memo(|memo| memo.merge_diff_facts = Some(diffs.clone()));
        Some(diffs)
    }

    /// Whether `diff-tree` between two commit ids is a pure function of those ids here.
    ///
    /// Not when a replace ref exists: `git replace` substitutes another object for an id,
    /// trees and blobs included, so the same pair can diff differently once one is added
    /// or removed — and `GIT_REPLACE_REF_BASE` moves where those refs live, so any value
    /// of it counts too. Not in a shallow repository either, where a diff answered from
    /// the cache could outlive the objects it was computed from. [`Self::open`] already
    /// refuses a shallow clone; asking again costs nothing, because both questions go to
    /// the same `rev-parse`. Asked once per handle, and again before each write; any doubt, a
    /// failure included, is a no.
    fn merge_diffs_persistable(&self) -> bool {
        if let Some(known) = self.memo(|memo| memo.merge_diffs_persistable) {
            return known;
        }
        let verdict = self.merge_diffs_persistable_now();
        self.memo(|memo| memo.merge_diffs_persistable = Some(verdict));
        verdict
    }

    /// [`Self::merge_diffs_persistable`], asked of git now rather than of the memo.
    fn merge_diffs_persistable_now(&self) -> bool {
        std::env::var_os("GIT_REPLACE_REF_BASE").is_none()
            && self
                .run(&[
                    "rev-parse",
                    "--is-shallow-repository",
                    "--glob=refs/replace/*",
                ])
                .is_ok_and(|text| text.trim() == "false")
    }

    /// Reads the parent graph of `(from, to]` in one `rev-list`, so that every ancestry
    /// question between two commits of that range is answered without a process.
    ///
    /// Freshness asks whether each record's `observed_at` already contains each commit
    /// that touched a watched path — all of them in the range it is about to walk. Asked
    /// one `merge-base` at a time that was 155 processes on SYS. Best effort, like
    /// [`Self::prime_reachable`]: if the walk fails, the pairwise form keeps answering.
    pub fn prime_range(&self, from: Option<&Commit>, to: &Commit) {
        let to = self.canonical_commit(to);
        let from = from.map(|commit| self.canonical_commit(commit).as_str().to_owned());
        let range = match &from {
            Some(from) => format!("{from}..{}", to.as_str()),
            None => to.as_str().to_owned(),
        };
        if self.memo(|memo| {
            memo.range
                .as_ref()
                .is_some_and(|graph| graph.range == range)
        }) {
            return;
        }
        let Ok(text) = self.run(&["rev-list", "--parents", &range]) else {
            return;
        };
        let mut parents = BTreeMap::new();
        for line in text.lines() {
            let mut hashes = line.split_whitespace().map(ToOwned::to_owned);
            if let Some(commit) = hashes.next() {
                parents.insert(commit, hashes.collect());
            }
        }
        self.memo(|memo| {
            memo.range = Some(RangeGraph {
                range,
                from,
                to: to.as_str().to_owned(),
                parents,
                ..RangeGraph::default()
            });
        });
    }

    /// Extends the primed range's ancestry answers to `tips` that lie outside it.
    ///
    /// Freshness asks whether each record's `observed_at` already contains each commit
    /// that touched a watched path. An `observed_at` on a branch `HEAD` never merged is in
    /// no range walk, so each such question cost a `merge-base --is-ancestor`, and after
    /// three of them a full `rev-list` of that commit's history: 235 ms on SYS for one
    /// stray observation. One `rev-list --parents <tips> ^from ^to` lists everything those
    /// tips reach that the range does not hold and `from` does not reach, which is exactly
    /// what [`RangeGraph::reaches`] needs to answer about them.
    ///
    /// Memo: the listing lives in the [`RangeGraph`] of the primed range, so its key is
    /// that range plus the tips asked about; priming another range discards it with the
    /// graph, and a tip not yet asked about is listed on the next call. The answers are
    /// exact, so they do not depend on which caller asked first. Best effort: when the walk
    /// fails nothing is recorded and the pairwise form keeps answering.
    pub fn prime_off_range(&self, tips: &[Commit]) {
        let canonical: BTreeSet<String> = tips
            .iter()
            .map(|tip| self.canonical_commit(tip).as_str().to_owned())
            .collect();
        let Some((from, to, wanted)) = self.memo(|memo| {
            let graph = memo.range.as_mut()?;
            let wanted: Vec<String> = canonical
                .iter()
                .filter(|tip| !graph.knows(tip) && graph.from.as_ref() != Some(*tip))
                .filter(|tip| !graph.outside_tips.contains(*tip))
                .cloned()
                .collect();
            graph.outside_tips.extend(wanted.iter().cloned());
            Some((graph.from.clone(), graph.to.clone(), wanted))
        }) else {
            return;
        };
        if wanted.is_empty() {
            return;
        }
        let exclusions: Vec<String> = from
            .iter()
            .chain(std::iter::once(&to))
            .map(|commit| format!("^{commit}"))
            .collect();
        let revisions = wanted.iter().chain(&exclusions).map(String::as_str);
        let Ok(text) = self.run_revisions(&["rev-list", "--parents"], revisions) else {
            return;
        };
        let mut outside = BTreeMap::new();
        for line in text.lines() {
            let mut hashes = line.split_whitespace().map(ToOwned::to_owned);
            if let Some(commit) = hashes.next() {
                outside.insert(commit, hashes.collect::<Vec<_>>());
            }
        }
        self.memo(|memo| {
            let Some(graph) = memo.range.as_mut() else {
                return;
            };
            // Another thread may have primed a different range meanwhile; this listing
            // excluded the old bounds and must not be read against new ones.
            if graph.from != from || graph.to != to {
                return;
            }
            graph.outside.extend(outside);
        });
    }

    /// Walks `commit`'s history once, up front, so ancestry questions about it are free.
    ///
    /// The adaptive path below does this on its own after enough questions, but a caller
    /// that already knows it is about to ask one question per record — freshness, about
    /// `HEAD` — can skip the pairwise calls entirely by saying so.
    pub fn prime_reachable(&self, commit: &Commit) {
        self.walk_reachable(&self.canonical_commit(commit));
    }

    /// Records everything reachable from `commit`, in one `rev-list`.
    ///
    /// Best effort, and silent on failure: an absent walk only means the pairwise form
    /// keeps answering. A commit that does not resolve is left unwalked so that the
    /// caller still reports it as unknown.
    fn walk_reachable(&self, commit: &Commit) {
        if self.memo(|memo| memo.reachable.contains_key(commit.as_str())) {
            return;
        }
        let Ok(text) = self.run(&["rev-list", commit.as_str()]) else {
            return;
        };
        let reachable: BTreeSet<String> = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        self.memo(|memo| {
            // Everything the walk listed demonstrably exists.
            for oid in &reachable {
                memo.exists.insert(oid.clone(), true);
            }
            memo.reachable.insert(commit.as_str().to_owned(), reachable);
        });
    }

    /// How many commits `(from, to]` holds: [`Self::commits_in`]'s length.
    ///
    /// Answered from [`Self::prime_commit_counts`] when that has seen the pair, and by
    /// asking git otherwise.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] if git cannot walk the range.
    pub fn commit_count_in(&self, from: &Commit, to: &Commit) -> Result<usize, GitError> {
        let key = (from.as_str().to_owned(), to.as_str().to_owned());
        if let Some(count) = self.memo(|memo| memo.range_counts.get(&key).copied()) {
            return Ok(count);
        }
        Ok(self.commits_in(Some(from), to)?.len())
    }

    /// The output of `rev-list --parents <tips>`: every commit they reach, with its
    /// parents.
    ///
    /// Memoised, because the history below a set of commits cannot change: a long-lived
    /// host asks the same walk on every call while `HEAD` and the tree stand still.
    ///
    /// The tips go over stdin rather than argv. Git reads them in the same order either
    /// way, so the listing is the same bytes, but on Windows four hundred tips on the
    /// command line cost 250 ms against 60 ms on stdin — and past about 790 of them the
    /// command line would exceed the 32 767-character limit outright.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when the walk fails.
    pub fn parents_listing(&self, tips: &[&str]) -> Result<String, GitError> {
        let key = tips.join(" ");
        if let Some(known) = self.memo(|memo| memo.parent_listings.get(&key).cloned()) {
            return Ok(known);
        }
        let text = self.run_revisions(&["rev-list", "--parents"], tips.iter().copied())?;
        self.memo(|memo| memo.parent_listings.insert(key, text.clone()));
        Ok(text)
    }

    /// Counts `from..to` for many pairs from one `rev-list --parents` walk.
    ///
    /// A reader that reports how far each of many observations sits behind its match
    /// asked one `rev-list` per observation; on SYS that was some three hundred processes.
    /// The graph below every endpoint is walked once instead, and each count is the
    /// commits `to` reaches that `from` does not, which is what `rev-list from..to`
    /// lists. Best effort: if the walk fails — an endpoint git does not know, say —
    /// nothing is recorded and [`Self::commit_count_in`] asks git pair by pair.
    pub fn prime_commit_counts(&self, pairs: &[(Commit, Commit)]) {
        let wanted: Vec<&(Commit, Commit)> = pairs
            .iter()
            .filter(|(from, to)| {
                let key = (from.as_str().to_owned(), to.as_str().to_owned());
                self.memo(|memo| !memo.range_counts.contains_key(&key))
            })
            .collect();
        if wanted.len() < 2 {
            return;
        }
        let mut tips: BTreeSet<String> = BTreeSet::new();
        for (from, to) in &wanted {
            tips.insert(self.canonical_commit(from).as_str().to_owned());
            tips.insert(self.canonical_commit(to).as_str().to_owned());
        }
        let tips: Vec<&str> = tips.iter().map(String::as_str).collect();
        let Ok(text) = self.parents_listing(&tips) else {
            return;
        };
        let graph = ParentGraph::parse(&text);
        let mut reach: BTreeMap<String, Vec<bool>> = BTreeMap::new();
        let mut counts = Vec::with_capacity(wanted.len());
        for (from, to) in &wanted {
            let from_canonical = self.canonical_commit(from).as_str().to_owned();
            let to_canonical = self.canonical_commit(to).as_str().to_owned();
            for tip in [&from_canonical, &to_canonical] {
                if !reach.contains_key(tip) {
                    reach.insert(tip.clone(), graph.reachable(tip));
                }
            }
            let (Some(below_from), Some(below_to)) =
                (reach.get(&from_canonical), reach.get(&to_canonical))
            else {
                continue;
            };
            let count = below_to
                .iter()
                .zip(below_from)
                .filter(|(in_to, in_from)| **in_to && !**in_from)
                .count();
            counts.push(((from.as_str().to_owned(), to.as_str().to_owned()), count));
        }
        self.memo(|memo| memo.range_counts.extend(counts));
    }

    /// The commits in `(from, to]`, newest first.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] if git cannot walk the range.
    pub fn commits_in(&self, from: Option<&Commit>, to: &Commit) -> Result<Vec<Commit>, GitError> {
        let from = from.map(|commit| self.canonical_commit(commit));
        let to = self.canonical_commit(to);
        let range = match &from {
            Some(from) => format!("{}..{}", from.as_str(), to.as_str()),
            None => to.as_str().to_owned(),
        };
        let text = self.run(&["rev-list", &range])?;
        text.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| Commit::new(l.trim()).map_err(GitError::from))
            .collect()
    }

    /// Every `(commit, path)` touched in `(from, to]`, sorted.
    ///
    /// A rename contributes **both** of its paths: an observation watching the old
    /// location and one watching the new location have each had their subject moved out
    /// from under them, which is exactly the change staleness exists to notice.
    ///
    /// This is the single bulk query of `docs/10-freshness-and-git.md` §3 step 3. It is
    /// issued once for a whole build rather than once per record, which is what turns
    /// O(records × history) into O(history + records × globs).
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] if git cannot walk the range.
    pub fn touches_in(&self, from: Option<&Commit>, to: &Commit) -> Result<Vec<Touch>, GitError> {
        let canonical_from = from.map(|commit| self.canonical_commit(commit));
        let canonical_to = self.canonical_commit(to);
        let range = match &canonical_from {
            Some(from) => format!("{}..{}", from.as_str(), canonical_to.as_str()),
            None => canonical_to.as_str().to_owned(),
        };
        let key = (
            from.map(|c| c.as_str().to_owned()).unwrap_or_default(),
            to.as_str().to_owned(),
        );
        if let Some(known) = self.memo(|memo| memo.touches.get(&key).cloned()) {
            return Ok(known);
        }
        if let Some(touches) = self.cached_touches(from, to)? {
            self.memo(|memo| memo.touches.insert(key, touches.clone()));
            return Ok(touches);
        }
        // `-m` so a merge reports the paths it changed rather than nothing at all.
        let text = self.run(&[
            "log",
            "--name-status",
            "-M",
            "-m",
            "--format=commit %H",
            &range,
        ])?;

        let mut out = BTreeSet::new();
        let mut current: Option<Commit> = None;
        for line in text.lines() {
            if let Some(hash) = line.strip_prefix("commit ") {
                current = Commit::new(hash.trim()).ok();
                continue;
            }
            let Some(commit) = &current else { continue };
            let mut fields = line.split('\t');
            let Some(status) = fields.next() else {
                continue;
            };
            if status.trim().is_empty() {
                continue;
            }
            for path in fields.filter(|p| !p.trim().is_empty()) {
                out.insert(Touch {
                    commit: commit.clone(),
                    path: path.trim().to_owned(),
                });
            }
        }
        let touches: Vec<Touch> = out.into_iter().collect();
        self.memo(|memo| memo.touches.insert(key, touches.clone()));
        Ok(touches)
    }

    /// [`Self::touches_in`] from the fact cache, when this handle has one.
    ///
    /// What a commit touched is fixed by the commit, so the cache keeps it per commit and
    /// asks git only about commits it has not seen: the range's commits come from the same
    /// single `rev-list` the ancestry graph is read from, and the unseen ones go to one
    /// `log --no-walk --stdin` with the flags [`Self::touches_in`] uses, which prints each
    /// commit exactly as the range walk would. On SYS the range walk was a second of every
    /// command; the cached form is a file read. `None` without a cache, or when the range
    /// cannot be listed, so the caller walks it as before.
    fn cached_touches(
        &self,
        from: Option<&Commit>,
        to: &Commit,
    ) -> Result<Option<Vec<Touch>>, GitError> {
        const ENTRY: &str = "touches";
        let Some(cache) = &self.facts else {
            return Ok(None);
        };
        self.prime_range(from, to);
        let to = self.canonical_commit(to);
        let from = from.map(|commit| self.canonical_commit(commit).as_str().to_owned());
        let range = match &from {
            Some(from) => format!("{from}..{}", to.as_str()),
            None => to.as_str().to_owned(),
        };
        let Some(commits) = self.memo(|memo| {
            memo.range
                .as_ref()
                .filter(|graph| graph.range == range)
                .map(|graph| graph.parents.keys().cloned().collect::<Vec<_>>())
        }) else {
            return Ok(None);
        };
        let mut known = cache
            .read(ENTRY, crate::cache::Schema::Git)
            .map(|text| Self::parse_touches(&text))
            .unwrap_or_default();
        let unseen: Vec<&String> = commits.iter().filter(|c| !known.contains_key(*c)).collect();
        if !unseen.is_empty() {
            // What one commit touched does not depend on which other commits share its
            // process, so a long list — every commit of a cold cache, 800 on SYS and two
            // seconds in one process — is split across a few side by side.
            let per_process = unseen.len().div_ceil(FETCH_WORKERS).max(TOUCHES_CHUNK_MIN);
            let chunks: Vec<&[&String]> = unseen.chunks(per_process).collect();
            let texts = parallel_map(&chunks, FETCH_WORKERS, |chunk| {
                let input: String = chunk.iter().map(|commit| format!("{commit}\n")).collect();
                self.run_with_stdin(
                    &[
                        "log",
                        "--no-walk=unsorted",
                        "--stdin",
                        "--name-status",
                        "-M",
                        "-m",
                        "--format=commit %H",
                    ],
                    &input,
                )
            });
            let mut fetched = BTreeMap::new();
            for text in texts {
                fetched.extend(Self::parse_touches(&text?));
            }
            // A commit that touched nothing still prints its header; one that somehow did
            // not is recorded as touching nothing rather than asked about forever.
            for commit in unseen {
                fetched.entry(commit.clone()).or_default();
            }
            known.extend(fetched);
            let mut body = String::new();
            for (commit, paths) in &known {
                body.push_str(&format!("commit {commit}\n"));
                for path in paths {
                    body.push_str(&format!("\t{path}\n"));
                }
            }
            cache.write(ENTRY, crate::cache::Schema::Git, &body);
        }
        let mut out = BTreeSet::new();
        for commit in &commits {
            let Ok(parsed) = Commit::new(commit) else {
                continue;
            };
            for path in known.get(commit).into_iter().flatten() {
                out.insert(Touch {
                    commit: parsed.clone(),
                    path: path.clone(),
                });
            }
        }
        Ok(Some(out.into_iter().collect()))
    }

    /// Commit -> touched paths, from `log --name-status --format=commit %H` output or from
    /// the cache entry (whose path lines are a tab and the path).
    fn parse_touches(text: &str) -> BTreeMap<String, BTreeSet<String>> {
        let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut current: Option<String> = None;
        for line in text.lines() {
            if let Some(hash) = line.strip_prefix("commit ") {
                let hash = hash.trim().to_owned();
                out.entry(hash.clone()).or_default();
                current = Some(hash);
                continue;
            }
            let Some(commit) = &current else { continue };
            let mut fields = line.split('\t');
            let Some(status) = fields.next() else {
                continue;
            };
            // Cache lines start with a tab, so their status field is empty; git's never is
            // on a path line, and a blank line has no paths at all.
            let paths: Vec<&str> = fields.filter(|p| !p.trim().is_empty()).collect();
            if status.trim().is_empty() && !line.starts_with('\t') {
                continue;
            }
            let entry = out.entry(commit.clone()).or_default();
            for path in paths {
                entry.insert(path.trim().to_owned());
            }
        }
        out
    }

    /// Paths with uncommitted changes in the working tree or the index.
    ///
    /// Freshness is computed from committed history only, so these are invisible to it.
    /// `AKR-G004` reports them so that nobody is misled by a clean queue on a dirty tree
    /// (`docs/10-freshness-and-git.md` §8).
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] if git cannot read the status.
    pub fn working_tree_changes(&self) -> Result<BTreeSet<String>, GitError> {
        // The working tree is volatile, but the shared memo it lands in is discarded the
        // moment `git status` differs, so within one snapshot this is a stable answer.
        if let Some(known) = self.memo(|memo| memo.worktree.clone()) {
            return Ok(known);
        }
        let text = self.run(&["status", "--porcelain", "-z", "--untracked-files=all"])?;
        let out = Self::parse_status(&text);
        self.memo(|memo| memo.worktree = Some(out.clone()));
        Ok(out)
    }

    /// The commits that touched one path, with parent links rewritten to that file's DAG,
    /// newest first.
    ///
    /// Unlike `git log --follow`, `--parents --full-history` preserves merge-parent links
    /// rewritten to the commits that touched `path`, so walking a record's history follows
    /// the branch that introduced it instead of stopping at an interleaved commit from the
    /// other side of a merge.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] if git cannot walk the history.
    pub fn commits_touching_dag(&self, path: &str) -> Result<Vec<(Commit, Vec<Commit>)>, GitError> {
        if let Some(known) = self.memo(|memo| memo.touching_dag.get(path).cloned()) {
            return Ok(known);
        }
        let text = self.run(&[
            "log",
            "--format=%H %P",
            "--parents",
            "--full-history",
            "--",
            path,
        ])?;
        let mut out = Vec::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let mut parts = line.split_whitespace();
            let Some(oid) = parts.next() else { continue };
            let commit = Commit::new(oid).map_err(GitError::from)?;
            let parents: Vec<Commit> = parts
                .map(|p| Commit::new(p).map_err(GitError::from))
                .collect::<Result<_, _>>()?;
            out.push((commit, parents));
        }
        self.memo(|memo| memo.touching_dag.insert(path.to_owned(), out.clone()));
        Ok(out)
    }

    /// Primes [`Self::commits_touching_dag`] for many paths in parallel, backed by the fact
    /// cache keyed on `HEAD`.
    pub fn prime_commits_touching_dag<'a>(&self, paths: impl IntoIterator<Item = &'a str>) {
        const ENTRY: &str = "touching-dag";
        let requested: Vec<&str> = paths.into_iter().collect();
        let head = self
            .facts
            .as_ref()
            .and_then(|_| self.head().ok())
            .map(|head| format!("head {}", head.as_str()));
        if let (Some(cache), Some(head)) = (&self.facts, &head)
            && let Some(body) = cache.read(ENTRY, crate::cache::Schema::Git)
            && let Some((first, rest)) = body.split_once('\n')
            && first == head
        {
            type CommitDag = Vec<(Commit, Vec<Commit>)>;
            let mut current: Option<(String, CommitDag)> = None;
            let mut cached: Vec<(String, CommitDag)> = Vec::new();
            for line in rest.lines() {
                if let Some(path) = line.strip_prefix("path ") {
                    cached.extend(current.take());
                    current = Some((path.to_owned(), Vec::new()));
                } else if let Some((_, entries)) = &mut current {
                    let mut parts = line.split_whitespace();
                    if let Some(oid) = parts.next()
                        && let Ok(commit) = Commit::new(oid)
                    {
                        let parents = parts.filter_map(|p| Commit::new(p).ok()).collect();
                        entries.push((commit, parents));
                    }
                }
            }
            cached.extend(current);
            self.memo(|memo| {
                for (path, entries) in cached {
                    memo.touching_dag.entry(path).or_insert(entries);
                }
            });
        }
        let wanted: Vec<&str> = requested
            .iter()
            .copied()
            .filter(|path| self.memo(|memo| !memo.touching_dag.contains_key(*path)))
            .collect();
        let workers = std::thread::available_parallelism()
            .map_or(1, std::num::NonZeroUsize::get)
            .min(8)
            .min(wanted.len());
        if workers >= 2 {
            let next = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|scope| {
                for _ in 0..workers {
                    scope.spawn(|| {
                        while let Some(path) =
                            wanted.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                        {
                            let _ = self.commits_touching_dag(path);
                        }
                    });
                }
            });
        }
        if let (Some(cache), Some(head)) = (&self.facts, &head)
            && !wanted.is_empty()
        {
            let mut body = format!("{head}\n");
            self.memo(|memo| {
                for (path, entries) in &memo.touching_dag {
                    body.push_str(&format!("path {path}\n"));
                    for (commit, parents) in entries {
                        body.push_str(commit.as_str());
                        for parent in parents {
                            body.push(' ');
                            body.push_str(parent.as_str());
                        }
                        body.push('\n');
                    }
                }
            });
            cache.write(ENTRY, crate::cache::Schema::Git, &body);
        }
    }

    /// The commits that touched one path, newest first.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] if git cannot walk the history.
    pub fn commits_touching(&self, path: &str) -> Result<Vec<Commit>, GitError> {
        if let Some(known) = self.memo(|memo| memo.touching.get(path).cloned()) {
            return Ok(known);
        }
        let text = self.run(&["log", "--format=%H", "--follow", "--", path])?;
        let commits: Vec<Commit> = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| Commit::new(l.trim()).map_err(GitError::from))
            .collect::<Result<_, _>>()?;
        self.memo(|memo| memo.touching.insert(path.to_owned(), commits.clone()));
        Ok(commits)
    }

    /// Answers [`Self::commits_touching`] for many paths at once, on parallel processes.
    ///
    /// Each answer is one `git log --follow`, which walks the whole history and cannot be
    /// batched into one invocation; the questions are independent, so they run side by
    /// side and fill the memo. Best effort: a path whose query fails is simply asked again,
    /// and reports its error, when [`Self::commits_touching`] is called for it.
    ///
    /// With a fact cache the answers are also kept against `HEAD`: `git log --follow --
    /// <path>` walks from `HEAD`, so at the same `HEAD` it says the same thing, and a
    /// repeated command asks git nothing at all.
    pub fn prime_commits_touching<'a>(&self, paths: impl IntoIterator<Item = &'a str>) {
        const ENTRY: &str = "touching";
        let requested: Vec<&str> = paths.into_iter().collect();
        let head = self
            .facts
            .as_ref()
            .and_then(|_| self.head().ok())
            .map(|head| format!("head {}", head.as_str()));
        if let (Some(cache), Some(head)) = (&self.facts, &head)
            && let Some(body) = cache.read(ENTRY, crate::cache::Schema::Git)
            && let Some((first, rest)) = body.split_once('\n')
            && first == head
        {
            let mut current: Option<(String, Vec<Commit>)> = None;
            let mut cached: Vec<(String, Vec<Commit>)> = Vec::new();
            for line in rest.lines() {
                if let Some(path) = line.strip_prefix("path ") {
                    cached.extend(current.take());
                    current = Some((path.to_owned(), Vec::new()));
                } else if let (Some((_, commits)), Ok(commit)) = (&mut current, Commit::new(line)) {
                    commits.push(commit);
                }
            }
            cached.extend(current);
            self.memo(|memo| {
                for (path, commits) in cached {
                    memo.touching.entry(path).or_insert(commits);
                }
            });
        }
        let wanted: Vec<&str> = requested
            .iter()
            .copied()
            .filter(|path| self.memo(|memo| !memo.touching.contains_key(*path)))
            .collect();
        let workers = std::thread::available_parallelism()
            .map_or(1, std::num::NonZeroUsize::get)
            .min(8)
            .min(wanted.len());
        if workers >= 2 {
            let next = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|scope| {
                for _ in 0..workers {
                    scope.spawn(|| {
                        while let Some(path) =
                            wanted.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                        {
                            let _ = self.commits_touching(path);
                        }
                    });
                }
            });
        }
        if let (Some(cache), Some(head)) = (&self.facts, &head)
            && !wanted.is_empty()
        {
            let mut body = format!("{head}\n");
            self.memo(|memo| {
                for (path, commits) in &memo.touching {
                    body.push_str(&format!("path {path}\n"));
                    for commit in commits {
                        body.push_str(commit.as_str());
                        body.push('\n');
                    }
                }
            });
            cache.write(ENTRY, crate::cache::Schema::Git, &body);
        }
    }

    /// The contents of a path at a commit, or `None` when it did not exist there.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] only for a failure that is not "no such path".
    pub fn file_at(&self, commit: &Commit, path: &str) -> Result<Option<String>, GitError> {
        let key = (commit.as_str().to_owned(), path.to_owned());
        if let Some(known) = self.memo(|memo| memo.blobs.get(&key).cloned()) {
            return Ok(known);
        }
        // Through the same `cat-file --batch` reader as a primed batch, so a path has one
        // answer whoever asks first. `git show` alone refuses names cat-file reads fine: a
        // Windows path past MAX_PATH ("Filename too long") and a file named with `^-`,
        // both of which it reported as absent. It stays the fallback for anything the
        // batch does not record, such as a tree.
        self.prime_files_at(commit, [path]);
        if let Some(known) = self.memo(|memo| memo.blobs.get(&key).cloned()) {
            return Ok(known);
        }
        let canonical = self.canonical_commit(commit);
        let content = match self.run(&["show", &format!("{}:{path}", canonical.as_str())]) {
            Ok(text) => Some(text),
            Err(GitError::CommandFailed { .. }) => None,
            Err(other) => return Err(other),
        };
        self.memo(|memo| memo.blobs.insert(key, content.clone()));
        Ok(content)
    }

    /// Reads many paths at one commit through a single `cat-file --batch` process, into
    /// the memo [`Self::file_at`] answers from.
    ///
    /// Best effort, like [`Self::prime_commits_touching`]: only a blob or a missing path
    /// is recorded, and a failed batch records nothing, so whatever this leaves out
    /// `file_at` asks `git show` about. On Windows that is one process instead of one per
    /// path.
    pub fn prime_files_at<'a>(&self, commit: &Commit, paths: impl IntoIterator<Item = &'a str>) {
        let wanted: Vec<&str> = paths
            .into_iter()
            .filter(|path| !path.contains('\n'))
            .filter(|path| {
                let key = (commit.as_str().to_owned(), (*path).to_owned());
                self.memo(|memo| !memo.blobs.contains_key(&key))
            })
            .collect();
        if wanted.is_empty() {
            return;
        }
        let canonical = self.canonical_commit(commit);
        let input: String = wanted
            .iter()
            .map(|path| format!("{}:{path}\n", canonical.as_str()))
            .collect();
        let Ok(bytes) = self.run_bytes_with_stdin(&["cat-file", "--batch"], &input) else {
            return;
        };
        let answers = parse_cat_file_batch(&bytes, wanted.len());
        self.memo(|memo| {
            for (path, answer) in wanted.iter().zip(answers) {
                let Some(content) = answer else { continue };
                memo.blobs
                    .insert((commit.as_str().to_owned(), (*path).to_owned()), content);
            }
        });
    }

    /// Reads one path at many commits through a single `cat-file --batch` process.
    fn file_versions(
        &self,
        commits: &[Commit],
        path: &str,
    ) -> Result<BTreeMap<Commit, Option<String>>, GitError> {
        // A path at a commit is immutable, so the batch only has to ask for the versions
        // the memo has not already seen — often none at all on a second call.
        let mut out = BTreeMap::new();
        let mut wanted = Vec::new();
        for commit in commits {
            let key = (commit.as_str().to_owned(), path.to_owned());
            match self.memo(|memo| memo.blobs.get(&key).cloned()) {
                Some(known) => {
                    out.insert(commit.clone(), known);
                }
                None => wanted.push(commit.clone()),
            }
        }
        if wanted.is_empty() {
            return Ok(out);
        }
        let commits: &[Commit] = &wanted;
        let input = commits
            .iter()
            .map(|commit| format!("{}:{path}\n", commit.as_str()))
            .collect::<String>();
        let bytes = self.run_bytes_with_stdin(&["cat-file", "--batch"], &input)?;
        let mut cursor = 0usize;
        // `out` already holds every version the memo answered; the fetched ones are added
        // to it. Rebinding it here instead dropped the memo hits, so a partially warm call
        // returned fewer versions than it was asked for — and the caller reads a missing
        // version as "the file did not exist at that commit".
        let mut fetched = BTreeMap::new();
        for commit in commits {
            let Some(relative_end) = bytes[cursor..].iter().position(|byte| *byte == b'\n') else {
                return Err(GitError::MalformedOutput(
                    "cat-file --batch response ended before its header".to_owned(),
                ));
            };
            let header_end = cursor + relative_end;
            let header = String::from_utf8_lossy(&bytes[cursor..header_end]);
            cursor = header_end + 1;
            if header.ends_with(" missing") {
                fetched.insert(commit.clone(), None);
                continue;
            }
            let size = header
                .split_whitespace()
                .nth(2)
                .and_then(|value| value.parse::<usize>().ok())
                .ok_or_else(|| GitError::MalformedOutput(header.into_owned()))?;
            let content_end = cursor.saturating_add(size);
            if content_end > bytes.len() {
                return Err(GitError::MalformedOutput(
                    "cat-file --batch response ended inside an object".to_owned(),
                ));
            }
            let text = String::from_utf8_lossy(&bytes[cursor..content_end]).into_owned();
            cursor = content_end;
            if bytes.get(cursor) == Some(&b'\n') {
                cursor += 1;
            }
            fetched.insert(commit.clone(), Some(text));
        }
        self.memo(|memo| {
            for (commit, content) in &fetched {
                memo.blobs.insert(
                    (commit.as_str().to_owned(), path.to_owned()),
                    content.clone(),
                );
            }
        });
        out.extend(fetched);
        Ok(out)
    }

    /// Every tracked path at a commit, sorted.
    ///
    /// Used by V-102's "matches nothing" check, which needs the tree rather than the
    /// history.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] if git cannot read the tree.
    pub fn run_ls_tree(&self, commit: &Commit) -> Result<BTreeSet<String>, GitError> {
        if let Some(known) = self.memo(|memo| memo.trees.get(commit.as_str()).cloned()) {
            return Ok(known);
        }
        let canonical = self.canonical_commit(commit);
        let text = self.run(&["ls-tree", "-r", "--name-only", canonical.as_str()])?;
        let listing: BTreeSet<String> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        self.memo(|memo| {
            memo.trees
                .insert(commit.as_str().to_owned(), listing.clone())
        });
        Ok(listing)
    }

    /// Every submodule path at a commit, sorted.
    ///
    /// A submodule is a gitlink: `ls-tree` reports it with mode `160000` and never
    /// recurses into it, so a glob like `libbpg/**` matches nothing even though `libbpg`
    /// itself is perfectly well tracked. That is a third way a scope becomes impossible
    /// to verify, and unlike a deleted path or an ignored one it looks entirely healthy
    /// to a reader. V-102 needs to tell it apart from a genuine miss.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] if git cannot read the tree.
    pub fn run_ls_tree_submodules(&self, commit: &Commit) -> Result<BTreeSet<String>, GitError> {
        if let Some(known) = self.memo(|memo| memo.submodules.get(commit.as_str()).cloned()) {
            return Ok(known);
        }
        let canonical = self.canonical_commit(commit);
        let text = self.run(&["ls-tree", "-r", "-t", canonical.as_str()])?;
        let listing: BTreeSet<String> = text
            .lines()
            .filter_map(|line| {
                let rest = line.strip_prefix("160000 commit ")?;
                let (_, path) = rest.split_once('\t')?;
                Some(path.trim().to_owned())
            })
            .filter(|p| !p.is_empty())
            .collect();
        self.memo(|memo| {
            memo.submodules
                .insert(commit.as_str().to_owned(), listing.clone())
        });
        Ok(listing)
    }

    /// Which of `needles` appear anywhere in tracked source at `commit`.
    ///
    /// One `git grep` process in total, for the same reason [`Repository::prime_ignored`]
    /// batches: the per-needle form costs a process each and the caller asks once per
    /// token in the ledger.
    ///
    /// The needles are not handed to git. `git grep -o -F -e a -e b …` tests every
    /// pattern separately against every line and restarts after each match, so its cost
    /// grows with needles × matches. On SYS, 613 needles over 2711 records took one
    /// `akr validate` from under three minutes to eleven, where 160 of them took 48 s and
    /// 40 took 4 s. Instead git lists every identifier word once — a single pattern, one
    /// linear pass, about a second on the same tree — and the needles are looked up in
    /// that vocabulary here. A needle made only of identifier characters can only occur
    /// inside one identifier word, so "is a substring of some word" is exactly "occurs in
    /// the text". It is also more correct than `-o` was: `-o` reports one match per
    /// position, so a needle that only ever appeared inside a longer needle's match was
    /// reported absent. A needle containing anything else cannot be answered this way and
    /// is reported absent, which no caller produces.
    ///
    /// `.akr/`, `docs/generated/` and `.agent/` are excluded. The first two are the ledger
    /// quoting itself — a name found only in a record is exactly the case being looked for.
    /// `.agent/` is the same category and worse: handoff packets and captured `just check`
    /// logs contain the output of runs from back when a since-deleted test still existed,
    /// so counting them as source would silently suppress a true positive. It also churns
    /// while agents work.
    ///
    /// Data dumps (`*.jsonl`, `*.log`, `*.csv`, `*.txt`, `*.json`) are excluded for the
    /// same reason, and for cost: `git grep -o` emits every occurrence, and a JSONL
    /// handoff trace quoting a command is not the test that command names. On SaveYourSkin
    /// those files were 70 MB of the 180 MB tree the gate walked. Binary files are skipped
    /// (`-I`); their matches were always discarded, and reading them was pure cost.
    ///
    /// Needles with no ASCII letter are dropped before the lookup. The caller should not
    /// produce them; this is the backstop that keeps a lone `_` from matching every
    /// underscore in the tree.
    ///
    /// With a `cache`, each needle's answer is kept under a fingerprint of the trees the
    /// search reads (see [`Self::source_fingerprint`]), so the tree is searched again only
    /// when that source changes or a needle is new. A commit that changes only the ledger
    /// leaves the fingerprint alone.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] if git cannot search the tree.
    pub fn tracked_source_hits<'a>(
        &self,
        commit: &Commit,
        needles: impl IntoIterator<Item = &'a str>,
        cache: Option<&crate::cache::FactCache>,
    ) -> Result<BTreeSet<String>, GitError> {
        let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let needles: BTreeSet<&str> = needles
            .into_iter()
            .filter(|needle| needle.chars().any(|c| c.is_ascii_alphabetic()))
            .filter(|needle| needle.chars().all(is_word))
            .collect();
        if needles.is_empty() {
            return Ok(BTreeSet::new());
        }
        let canonical = self.canonical_commit(commit);
        const ENTRY: &str = "source-hits";
        let keyed = cache.and_then(|cache| {
            self.source_fingerprint(&canonical)
                .ok()
                .map(|fingerprint| (cache, format!("tree {fingerprint}")))
        });
        // needle -> present, for every needle answered against this fingerprint.
        let mut known: BTreeMap<String, bool> = BTreeMap::new();
        if let Some((cache, tree)) = &keyed
            && let Some(body) = cache.read(ENTRY, crate::cache::Schema::Definition)
            && let Some((first, rest)) = body.split_once('\n')
            && first == tree
        {
            for line in rest.lines() {
                if let Some(needle) = line.strip_prefix("hit ") {
                    known.insert(needle.to_owned(), true);
                } else if let Some(needle) = line.strip_prefix("miss ") {
                    known.insert(needle.to_owned(), false);
                }
            }
        }
        let unknown: BTreeSet<&str> = needles
            .iter()
            .copied()
            .filter(|needle| !known.contains_key(*needle))
            .collect();
        if !unknown.is_empty() {
            let hits = self.vocabulary_hits(&canonical, &unknown)?;
            for needle in unknown {
                known.insert(needle.to_owned(), hits.contains(needle));
            }
            if let Some((cache, tree)) = &keyed {
                let mut body = format!("{tree}\n");
                for (needle, present) in &known {
                    body.push_str(if *present { "hit " } else { "miss " });
                    body.push_str(needle);
                    body.push('\n');
                }
                cache.write(ENTRY, crate::cache::Schema::Definition, &body);
            }
        }
        Ok(needles
            .into_iter()
            .filter(|needle| known.get(*needle) == Some(&true))
            .map(ToOwned::to_owned)
            .collect())
    }

    /// Which identifier-shaped `needles` occur in tracked source at `canonical`, by one
    /// pass over its vocabulary (see [`Self::tracked_source_hits`]).
    fn vocabulary_hits(
        &self,
        canonical: &Commit,
        needles: &BTreeSet<&str>,
    ) -> Result<BTreeSet<String>, GitError> {
        let mut args: Vec<String> = vec![
            "grep".into(),
            "--no-color".into(),
            "-I".into(),
            "-h".into(),
            "-o".into(),
            "-E".into(),
            "-e".into(),
            "[A-Za-z0-9_]+".into(),
        ];
        args.push(canonical.as_str().to_owned());
        args.push("--".into());
        for exclude in SOURCE_HIT_EXCLUDES.iter().chain(SOURCE_DUMP_EXCLUDES) {
            args.push((*exclude).into());
        }
        // Streamed rather than buffered: the occurrences run to millions of lines (7.6 M on
        // SYS), the distinct words to a few hundred thousand.
        let mut vocabulary: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
        self.for_each_line_allowing_no_match(&args, |line| {
            if !vocabulary.contains(line) {
                vocabulary.insert(line.to_vec());
            }
        })?;
        // Most needles are whole identifiers and hit exactly; only the rest pay for a scan.
        let mut hits = BTreeSet::new();
        let mut missing = Vec::new();
        for &needle in needles {
            if vocabulary.contains(needle.as_bytes()) {
                hits.insert(needle.to_owned());
            } else {
                missing.push(needle);
            }
        }
        if !missing.is_empty() {
            for word in &vocabulary {
                missing.retain(|needle| {
                    let found = word
                        .windows(needle.len())
                        .any(|window| window == needle.as_bytes());
                    if found {
                        hits.insert((*needle).to_owned());
                    }
                    !found
                });
                if missing.is_empty() {
                    break;
                }
            }
        }
        Ok(hits)
    }

    /// A fingerprint of everything [`Self::tracked_source_hits`] searches at `canonical`.
    ///
    /// The object ids of the tree's top-level entries, except that an excluded path is
    /// left out and a directory holding one is listed entry by entry instead — so
    /// `docs/generated` and `.akr`, which change on every ledger commit, never move it.
    /// Coarse in the safe direction: a change anywhere else under a listed tree changes
    /// the fingerprint, whether or not the search would have read the changed file.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] if git cannot list the tree.
    fn source_fingerprint(&self, canonical: &Commit) -> Result<String, GitError> {
        let excluded: BTreeSet<&str> = SOURCE_HIT_EXCLUDES
            .iter()
            .filter_map(|spec| spec.strip_prefix(":(exclude)"))
            .filter(|path| !path.contains(['*', '?', '[']))
            .collect();
        let expand: BTreeSet<String> = excluded
            .iter()
            .flat_map(|path| {
                let parts: Vec<&str> = path.split('/').collect();
                (1..parts.len()).map(move |depth| parts[..depth].join("/"))
            })
            .collect();
        // The search's own rules are part of what it answers.
        let mut lines: Vec<String> = SOURCE_HIT_EXCLUDES
            .iter()
            .chain(SOURCE_DUMP_EXCLUDES)
            .map(|spec| format!("exclude {spec}"))
            .collect();
        let mut pending = vec![String::new()];
        while let Some(directory) = pending.pop() {
            let listing = if directory.is_empty() {
                self.run(&["ls-tree", canonical.as_str()])?
            } else {
                self.run(&[
                    "ls-tree",
                    canonical.as_str(),
                    "--",
                    &format!("{directory}/"),
                ])?
            };
            for line in listing.lines() {
                let Some((_, path)) = line.split_once('\t') else {
                    continue;
                };
                if excluded.contains(path) {
                    continue;
                }
                if expand.contains(path) {
                    pending.push(path.to_owned());
                    continue;
                }
                lines.push(line.to_owned());
            }
        }
        lines.sort();
        Ok(crate::hash::sha256_hex(lines.join("\n").as_bytes()))
    }

    /// Answers [`Repository::is_ignored`] for many paths in one invocation.
    ///
    /// The per-path form costs a process each, and freshness asks it once per scope glob in
    /// the ledger. This asks once for all of them and fills the memo, so the individual
    /// calls that follow are free. Best effort: if the batch fails for any reason the memo
    /// is simply left unprimed and the per-path form runs as before.
    pub fn prime_ignored<'a>(&self, paths: impl IntoIterator<Item = &'a str>) {
        let wanted: Vec<String> = paths
            .into_iter()
            .filter(|path| self.memo(|memo| !memo.ignored.contains_key(*path)))
            .map(ToOwned::to_owned)
            .collect();
        if wanted.is_empty() {
            return;
        }
        // `-z` makes both the input and the output NUL-separated, so a path is never split
        // on a character it is allowed to contain. check-ignore exits 1 when nothing
        // matched, which is an answer and not a failure.
        let Ok(output) = self.run_bytes_allowing_no_match(
            &["check-ignore", "--no-index", "-z", "--stdin"],
            &wanted.join("\0"),
        ) else {
            return;
        };
        let text = String::from_utf8_lossy(&output);
        let ignored: BTreeSet<&str> = text.split('\0').filter(|path| !path.is_empty()).collect();
        self.memo(|memo| {
            for path in wanted {
                let verdict = ignored.contains(path.as_str());
                memo.ignored.insert(path, verdict);
            }
        });
    }

    /// Whether a repository-relative path or glob is intentionally ignored.
    ///
    /// `--no-index` also answers for paths that do not currently exist, which is needed
    /// when a scope deliberately governs a disposable cache or generated target.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when git cannot execute the query.
    pub fn is_ignored(&self, path: &str) -> Result<bool, GitError> {
        if let Some(known) = self.memo(|memo| memo.ignored.get(path).copied()) {
            return Ok(known);
        }
        let ignored = match self.status(&["check-ignore", "--quiet", "--no-index", "--", path])? {
            0 => true,
            1 => false,
            code => {
                return Err(GitError::CommandFailed {
                    subcommand: "check-ignore --quiet --no-index".to_owned(),
                    stderr: format!("exited with status {code}"),
                });
            }
        };
        self.memo(|memo| memo.ignored.insert(path.to_owned(), ignored));
        Ok(ignored)
    }

    /// Every entry of the git index, in path order.
    ///
    /// The *index*, deliberately, and not the working tree. `docs/16-change-protocol.md`
    /// §3: the staged tree is the synchronisation boundary, because a working tree with
    /// eighteen modified files does not say which of them belong to the change being made.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when git cannot read the index.
    pub fn staged_entries(&self) -> Result<Vec<IndexEntry>, GitError> {
        let text = self.run(&["ls-files", "--stage"])?;
        let mut out = Vec::new();
        for line in text.lines() {
            // `<mode> <object> <stage>\t<path>`
            let Some((meta, path)) = line.split_once('\t') else {
                continue;
            };
            let fields: Vec<&str> = meta.split_whitespace().collect();
            if fields.len() < 3 {
                continue;
            }
            out.push(IndexEntry {
                mode: fields[0].to_owned(),
                blob: fields[1].to_owned(),
                path: path.replace('\\', "/"),
            });
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    /// The contents of a blob.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when the object is missing or unreadable.
    pub fn blob(&self, oid: &str) -> Result<String, GitError> {
        self.run(&["cat-file", "blob", oid])
    }

    /// Writes the current index out as a tree and returns its object id.
    ///
    /// Cheap, and it changes neither `HEAD` nor the index — `write-tree` only
    /// materialises what is already staged. It is how a prepared transaction notices that
    /// the staged tree moved underneath it.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when the index cannot be written as a tree.
    pub fn write_tree(&self) -> Result<String, GitError> {
        Ok(self.run(&["write-tree"])?.trim().to_owned())
    }

    /// A path inside the git directory of *this worktree*, resolved by git.
    ///
    /// `--git-path` rather than `.git/`: in a linked worktree those are different
    /// directories, and a change transaction is per worktree by construction.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when git cannot resolve the path.
    pub fn git_path(&self, relative: &str) -> Result<PathBuf, GitError> {
        let text = self.run(&["rev-parse", "--git-path", relative])?;
        let raw = PathBuf::from(text.trim());
        Ok(if raw.is_absolute() {
            raw
        } else {
            self.root.join(raw)
        })
    }

    /// Whether the index differs from `HEAD` at all.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when git cannot compare them.
    pub fn has_staged_changes(&self) -> Result<bool, GitError> {
        Ok(self.status(&["diff", "--cached", "--quiet"])? != 0)
    }

    /// The paths this index changes against `HEAD`.
    ///
    /// A different question from [`Self::staged_entries`], which lists the whole index.
    /// "What is tracked" and "what is this commit changing" differ by the entire
    /// repository, and reading the first as the second made a ledger-only commit report
    /// 388 implementation files and then refuse itself for touching them
    /// (`akr.papercut.akr-change-prepare-staged-reports-code-n-files`). An unborn `HEAD`
    /// has no tree to diff against, so there every tracked path is a change.
    ///
    /// `-z` because git quotes a path with a space or a non-ASCII byte otherwise, and a
    /// quoted path matches nothing.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when the diff fails.
    pub fn staged_changes(&self) -> Result<Vec<String>, GitError> {
        if self.head().is_err() {
            return Ok(self
                .staged_entries()?
                .into_iter()
                .map(|entry| entry.path)
                .collect());
        }
        let text = self.run(&["diff", "--cached", "--name-only", "-z"])?;
        let mut out: Vec<String> = text
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(|path| path.replace('\\', "/"))
            .collect();
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// Commits the index with `message`, returning the new commit.
    ///
    /// Git is asked to make the commit rather than reimplemented, which is the whole
    /// shape of the bridge (`docs/16-change-protocol.md` §1): AKR leads the intent, git
    /// seals the snapshot.
    ///
    /// The commit moves `HEAD` and empties the index, so the entries this handle
    /// memoized for the old snapshot are dropped before `HEAD` is re-read. Without
    /// that the shared memo — which is only discarded when the *next* handle opens —
    /// answered with the previous commit, and `akr git commit` printed the old hash
    /// beside the new subject. Entries keyed by commit id stay valid: history only
    /// grows.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when the commit is refused — an empty index, a failing
    /// hook, or an unconfigured identity.
    pub fn commit(&self, message: &str) -> Result<Commit, GitError> {
        // Pass the message over stdin (`-F -`) rather than `-m` on the command line: a
        // change with many `AKR-Why` trailers can exceed Windows' 32 KB command-line
        // limit (`os error 206`).
        self.run_bytes_with_stdin(&["commit", "-F", "-"], message)?;
        self.memo(|memo| {
            memo.revisions.remove("HEAD");
            memo.session = None;
            memo.worktree = None;
        });
        self.head()
    }

    /// Sets a local git configuration key in this repository.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when `git config --local` fails.
    pub fn set_config(&self, key: &str, value: &str) -> Result<(), GitError> {
        self.run(&["config", "--local", key, value])?;
        Ok(())
    }

    /// Whether a git merge is currently in progress in this worktree (`MERGE_HEAD` exists).
    #[must_use]
    pub fn is_merging(&self) -> bool {
        self.git_path("MERGE_HEAD").is_ok_and(|path| path.is_file())
    }

    /// Stages the given repo-relative paths (`git add -- <paths...>`).
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when `git add` fails.
    pub fn stage_paths(&self, paths: &[&str]) -> Result<(), GitError> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut args = vec!["add", "--"];
        args.extend(paths.iter().copied());
        self.run(&args)?;
        Ok(())
    }

    /// Runs `git merge --no-commit [--no-ff] <branch>`, returning the raw process output
    /// so callers can distinguish a clean merge from conflicts.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when `git` itself cannot be spawned.
    pub fn merge_no_commit(
        &self,
        branch: &str,
        no_ff: bool,
    ) -> Result<std::process::Output, GitError> {
        // Through `command()`, like every other spawn: no console window on Windows.
        let mut cmd = command();
        cmd.arg("-C")
            .arg(&self.root)
            .arg("merge")
            .arg("--no-commit");
        if no_ff {
            cmd.arg("--no-ff");
        }
        cmd.arg(branch);
        let output = cmd.output().map_err(|e| GitError::CommandFailed {
            subcommand: format!("merge --no-commit {branch}"),
            stderr: e.to_string(),
        })?;
        self.memo(|memo| {
            memo.revisions.remove("HEAD");
            memo.session = None;
            memo.worktree = None;
        });
        Ok(output)
    }

    /// Completes an in-progress merge commit (`git commit --no-edit` or `-F -`).
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when git refuses the commit.
    pub fn commit_merge(&self, message: Option<&str>) -> Result<Commit, GitError> {
        match message {
            Some(msg) => {
                self.run_bytes_with_stdin(&["commit", "-F", "-"], msg)?;
            }
            None => {
                self.run(&["commit", "--no-edit"])?;
            }
        }
        self.memo(|memo| {
            memo.revisions.remove("HEAD");
            memo.session = None;
            memo.worktree = None;
        });
        self.head()
    }

    /// Commits reachable from `range` whose message carries `trailer`.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when the range does not resolve.
    pub fn log_grep(&self, range: &str, trailer: &str) -> Result<Vec<(Commit, String)>, GitError> {
        let text = self.run(&[
            "log",
            range,
            &format!("--grep={trailer}"),
            "--format=%H\t%s",
        ])?;
        let mut out = Vec::new();
        for line in text.lines() {
            let Some((oid, subject)) = line.split_once('\t') else {
                continue;
            };
            if let Ok(commit) = Commit::new(oid.trim()) {
                out.push((commit, subject.to_owned()));
            }
        }
        Ok(out)
    }

    /// Which of `commits` the repository actually has, in one call.
    ///
    /// One `cat-file --batch-check` instead of one `rev-parse` per commit. On a ledger
    /// with a few hundred evidence citations the difference is a few hundred process
    /// spawns, which is most of what made `akr check` take two minutes on a real
    /// repository (`saveyourskin.papercut.akr-check-akr-build-akr-lock-update-each-took`).
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when git cannot be started. A commit git does not
    /// recognise is absent from the result, not an error: that is the question being asked.
    pub fn contains_all(&self, commits: &[Commit]) -> Result<BTreeSet<Commit>, GitError> {
        if commits.is_empty() {
            return Ok(BTreeSet::new());
        }
        // Whether an object name resolves is exactly what `memo.exists` records, and git's
        // object graph only grows, so a commit known to be present stays present. Asking
        // only about the names this memo has not seen turns a repeated call — one per
        // session, and a session per MCP tool call — into no spawn at all.
        let mut out = BTreeSet::new();
        let mut wanted = Vec::new();
        for commit in commits {
            match self.memo(|memo| memo.exists.get(commit.as_str()).copied()) {
                Some(true) => {
                    out.insert(commit.clone());
                }
                Some(false) => {}
                None => wanted.push(commit.clone()),
            }
        }
        if wanted.is_empty() {
            return Ok(out);
        }
        let canonical: Vec<Commit> = wanted
            .iter()
            .map(|commit| self.canonical_commit(commit))
            .collect();
        let mut input = String::new();
        for commit in &canonical {
            input.push_str(commit.as_str());
            input.push('\n');
        }
        let text = self.run_with_stdin(
            &["cat-file", "--batch-check=%(objectname) %(objecttype)"],
            &input,
        )?;
        let mut present = BTreeSet::new();
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            let (Some(oid), Some(kind)) = (fields.next(), fields.next()) else {
                continue;
            };
            if kind == "commit"
                && let Ok(commit) = Commit::new(oid)
            {
                present.insert(commit);
            }
        }
        self.memo(|memo| {
            for (commit, canonical) in wanted.iter().zip(&canonical) {
                let exists = present.contains(canonical);
                memo.exists.insert(commit.as_str().to_owned(), exists);
                if exists {
                    out.insert(commit.clone());
                }
            }
        });
        Ok(out)
    }

    /// `commits` in topological order, newest first, from one history walk.
    ///
    /// This replaces a comparison sort whose comparator spawned `git merge-base
    /// --is-ancestor`: O(n log n) processes to answer a question git will answer once.
    /// `--topo-order` guarantees that no commit is listed before one that descends from
    /// it, which is exactly the order the ancestry table needs.
    ///
    /// Commits git does not place are omitted; the caller falls back to a deterministic
    /// tiebreak for those rather than inventing an ancestry.
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when the walk fails.
    pub fn topological_order(&self, commits: &[Commit]) -> Result<Vec<Commit>, GitError> {
        if commits.is_empty() {
            return Ok(Vec::new());
        }
        let key = commits
            .iter()
            .map(Commit::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(known) = self.memo(|memo| memo.topological.get(&key).cloned()) {
            return Ok(known);
        }
        let mut originals_by_canonical: BTreeMap<String, Vec<Commit>> = BTreeMap::new();
        for commit in commits {
            originals_by_canonical
                .entry(self.canonical_commit(commit).as_str().to_owned())
                .or_default()
                .push(commit.clone());
        }
        for originals in originals_by_canonical.values_mut() {
            originals.sort();
            originals.dedup();
        }
        // On stdin, like [`Self::parents_listing`]: same walk, no command-line limit.
        let text = self.run_revisions(
            &["rev-list", "--topo-order"],
            originals_by_canonical.keys().map(String::as_str),
        )?;
        let mut ordered = Vec::with_capacity(commits.len());
        for line in text.lines().map(str::trim) {
            if let Some(originals) = originals_by_canonical.get(line) {
                ordered.extend(originals.iter().cloned());
            }
        }
        self.memo(|memo| memo.topological.insert(key, ordered.clone()));
        Ok(ordered)
    }

    /// Which of `commits` are **not** reachable from `head`.
    ///
    /// One walk with `--not <head>`, filtered back to the commits asked about, and free in
    /// the ordinary case: when every commit is an ancestor, git prints nothing.
    ///
    /// A rewritten history — a rebase, a squashed re-upload — leaves records pointing at
    /// commits that still exist and sit on no branch this one contains. That is a
    /// different fault from evidence being old, with a different repair, and V-020 says
    /// which of the two it is looking at (`AKR-G012`).
    ///
    /// # Errors
    /// [`GitError::CommandFailed`] when the walk fails.
    pub fn unreachable_from(
        &self,
        head: &Commit,
        commits: &[Commit],
    ) -> Result<BTreeSet<Commit>, GitError> {
        if commits.is_empty() {
            return Ok(BTreeSet::new());
        }
        let key = format!(
            "{}|{}",
            head.as_str(),
            commits
                .iter()
                .map(Commit::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        );
        if let Some(known) = self.memo(|memo| memo.unreachable.get(&key).cloned()) {
            return Ok(known);
        }
        let canonical_head = self.canonical_commit(head);
        let canonical: Vec<Commit> = commits
            .iter()
            .map(|commit| self.canonical_commit(commit))
            .collect();
        // On stdin, like [`Self::parents_listing`]. `^<head>` is the stdin spelling of
        // `--not <head>`: the same exclusion, read the same way.
        let exclude = format!("^{}", canonical_head.as_str());
        let text = self.run_revisions(
            &["rev-list"],
            canonical
                .iter()
                .map(Commit::as_str)
                .chain(std::iter::once(exclude.as_str())),
        )?;
        let unreachable: BTreeSet<&str> = text.lines().map(str::trim).collect();
        let out: BTreeSet<Commit> = commits
            .iter()
            .zip(&canonical)
            .filter(|(_, canonical)| unreachable.contains(canonical.as_str()))
            .map(|(original, _)| original.clone())
            .collect();
        self.memo(|memo| memo.unreachable.insert(key, out.clone()));
        Ok(out)
    }

    // -- process plumbing -------------------------------------------------------------

    fn run<S: AsRef<OsStr>>(&self, args: &[S]) -> Result<String, GitError> {
        run_in(&self.root, args)
    }

    /// Runs git with `input` on stdin and returns its whole output, plus whether every
    /// byte of `input` was written.
    ///
    /// Stdin is written on its own thread while [`std::process::Child::wait_with_output`]
    /// drains stdout and stderr. Writing all of it first and reading afterwards deadlocks
    /// as soon as both pipes fill: `cat-file --batch` answers as it reads, so once the
    /// request outgrows the pipe (about 70 KB of paths, a ledger near a thousand files)
    /// git blocks writing an answer nobody reads while we block writing a question it
    /// will not take.
    fn output_with_input<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        input: &str,
    ) -> Result<(std::process::Output, std::io::Result<()>), GitError> {
        use std::io::Write as _;
        use std::process::Stdio;
        let failed = |e: std::io::Error| GitError::CommandFailed {
            subcommand: describe(args),
            stderr: e.to_string(),
        };
        let mut child = command()
            .args(args)
            .current_dir(&self.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(failed)?;
        let writer = child.stdin.take().map(|mut stdin| {
            let bytes = input.as_bytes().to_vec();
            // Dropping `stdin` at the end of the closure closes the pipe, which is git's
            // end of input.
            std::thread::spawn(move || stdin.write_all(&bytes))
        });
        let output = child.wait_with_output().map_err(failed)?;
        let written = match writer {
            Some(handle) => handle
                .join()
                .unwrap_or_else(|_| Err(std::io::Error::other("stdin writer panicked"))),
            None => Ok(()),
        };
        Ok((output, written))
    }

    /// Runs a revision-walking command (`rev-list`, `log`) with `revisions` on stdin, one
    /// per line, and fails as [`Self::run`] does when git does.
    ///
    /// `--stdin` reads the revisions in order exactly as if they followed the other
    /// arguments, so the output is what the command-line form prints. It exists because
    /// the command-line form does not scale on Windows: every spawn copies the whole
    /// argument string, and the limit is 32 767 characters, about 790 commit ids.
    fn run_revisions<'a>(
        &self,
        args: &[&str],
        revisions: impl IntoIterator<Item = &'a str>,
    ) -> Result<String, GitError> {
        let mut input = String::new();
        for revision in revisions {
            input.push_str(revision);
            input.push('\n');
        }
        let mut full: Vec<&str> = args.to_vec();
        full.push("--stdin");
        let bytes = self.run_bytes_with_stdin(&full, &input)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn run_with_stdin<S: AsRef<OsStr>>(&self, args: &[S], input: &str) -> Result<String, GitError> {
        let (output, _written) = self.output_with_input(args, input)?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn run_bytes_with_stdin<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        input: &str,
    ) -> Result<Vec<u8>, GitError> {
        let (output, written) = self.output_with_input(args, input)?;
        if !output.status.success() {
            return Err(GitError::CommandFailed {
                subcommand: describe(args),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            });
        }
        // A process that succeeded without taking all of its input answered a question
        // that was never fully asked.
        written.map_err(|e| GitError::CommandFailed {
            subcommand: describe(args),
            stderr: e.to_string(),
        })?;
        Ok(output.stdout)
    }

    /// Like [`Self::run_bytes_with_stdin`], but treats exit 1 as an empty answer.
    ///
    /// `check-ignore` uses exit 1 for "nothing matched", which is a verdict rather than a
    /// failure. Anything above 1 is still an error.
    fn run_bytes_allowing_no_match<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        input: &str,
    ) -> Result<Vec<u8>, GitError> {
        let (output, _written) = self.output_with_input(args, input)?;
        match output.status.code() {
            Some(0 | 1) => Ok(output.stdout),
            _ => Err(GitError::CommandFailed {
                subcommand: describe(args),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            }),
        }
    }

    /// Like [`Self::run_bytes_allowing_no_match`], but hands stdout to `each` one line at a
    /// time instead of holding all of it, for output far larger than what is kept of it.
    ///
    /// Lines are passed without their terminator. Stderr is drained on its own thread so a
    /// chatty failure cannot fill its pipe and stall the stdout reader.
    fn for_each_line_allowing_no_match<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        mut each: impl FnMut(&[u8]),
    ) -> Result<(), GitError> {
        use std::io::{BufRead as _, Read as _};
        use std::process::Stdio;
        let failed = |e: std::io::Error| GitError::CommandFailed {
            subcommand: describe(args),
            stderr: e.to_string(),
        };
        let mut child = command()
            .args(args)
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(failed)?;
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let drain = std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = stderr.read_to_end(&mut text);
            text
        });
        let mut stdout = std::io::BufReader::new(child.stdout.take().expect("stdout is piped"));
        let mut line = Vec::new();
        loop {
            line.clear();
            if stdout.read_until(b'\n', &mut line).map_err(failed)? == 0 {
                break;
            }
            let content = line.strip_suffix(b"\n").unwrap_or(&line);
            each(content.strip_suffix(b"\r").unwrap_or(content));
        }
        let status = child.wait().map_err(failed)?;
        let stderr = drain.join().unwrap_or_default();
        match status.code() {
            Some(0 | 1) => Ok(()),
            _ => Err(GitError::CommandFailed {
                subcommand: describe(args),
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
            }),
        }
    }

    fn status<S: AsRef<OsStr>>(&self, args: &[S]) -> Result<i32, GitError> {
        let output = command()
            .args(args)
            .current_dir(&self.root)
            .output()
            .map_err(|e| GitError::CommandFailed {
                subcommand: describe(args),
                stderr: e.to_string(),
            })?;
        Ok(output.status.code().unwrap_or(-1))
    }
}

/// The `git` executable, resolved through `PATH` exactly once per process.
///
/// [`Command::new`] with a bare program name re-walks every `PATH` entry on every spawn,
/// and a build asks git tens of times. On a long `PATH` — 38 entries is ordinary — that
/// is tens of failed `execve` per spawn, each one a filesystem lookup; over a network or
/// FUSE mount it measured as more than half the cost of a trivial `git rev-parse HEAD`.
/// The answer cannot change while the process runs, so it is found once and kept.
///
/// Falls back to the bare name when `PATH` holds no `git`, so that a missing git still
/// fails where it did before, with the same error.
fn program() -> &'static OsStr {
    static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    PROGRAM
        .get_or_init(|| {
            let Some(path) = std::env::var_os("PATH") else {
                return PathBuf::from("git");
            };
            let name = if cfg!(windows) { "git.exe" } else { "git" };
            std::env::split_paths(&path)
                .map(|dir| dir.join(name))
                .find(|candidate| candidate.is_file())
                .unwrap_or_else(|| PathBuf::from("git"))
        })
        .as_os_str()
}

/// A `git` command, configured so it never steals the foreground.
///
/// Every git invocation in the workspace goes through here. On Windows a child
/// console application spawned from a process without a console — the desktop
/// review shell is a `windows_subsystem = "windows"` binary — allocates one of
/// its own, which flashes a console window on screen and takes focus away from
/// whatever the user was typing into. `CREATE_NO_WINDOW` suppresses that; it
/// changes nothing about the command's output, which is captured through pipes
/// either way. On other platforms this is a plain [`Command`] over [`program`].
pub fn command() -> Command {
    let command = Command::new(program());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        /// `CREATE_NO_WINDOW` from the Win32 process-creation flags.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut command = command;
        command.creation_flags(CREATE_NO_WINDOW);
        command
    }
    #[cfg(not(windows))]
    command
}

fn describe<S: AsRef<OsStr>>(args: &[S]) -> String {
    args.iter()
        .map(|a| a.as_ref().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

/// How [`run_in`] begins the error for a git it could not start at all.
const GIT_NOT_FOUND: &str = "git is not installed or not on PATH";

/// A commit graph read from `rev-list --parents`, indexed for repeated reachability walks.
struct ParentGraph {
    /// Commit -> its index.
    index: BTreeMap<String, usize>,
    /// Index -> the indices of its parents that the walk listed.
    parents: Vec<Vec<usize>>,
}

impl ParentGraph {
    fn parse(text: &str) -> Self {
        let lines: Vec<Vec<&str>> = text
            .lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>())
            .filter(|hashes| !hashes.is_empty())
            .collect();
        let index: BTreeMap<String, usize> = lines
            .iter()
            .enumerate()
            .map(|(position, hashes)| (hashes[0].to_owned(), position))
            .collect();
        let parents = lines
            .iter()
            .map(|hashes| {
                hashes[1..]
                    .iter()
                    .filter_map(|parent| index.get(*parent).copied())
                    .collect()
            })
            .collect();
        Self { index, parents }
    }

    /// Which commits `tip` reaches, itself included, as a mask over the graph's indices;
    /// all false for a commit the walk did not list.
    fn reachable(&self, tip: &str) -> Vec<bool> {
        let mut seen = vec![false; self.parents.len()];
        let mut stack: Vec<usize> = self.index.get(tip).copied().into_iter().collect();
        while let Some(at) = stack.pop() {
            if std::mem::replace(&mut seen[at], true) {
                continue;
            }
            stack.extend(self.parents[at].iter().copied());
        }
        seen
    }
}

/// `(merge, parent)` -> the paths `diff-tree` says differ between them.
type MergeDiffs = BTreeMap<(String, String), BTreeSet<String>>;

/// The fact-cache entry holding [`MergeDiffs`].
const MERGE_DIFFS_ENTRY: &str = "merge-diffs";

/// The `merge-diffs` entry's body: `merge <merge> <parent>`, then one tab-led line per
/// path, and `end` last. A path is stored exactly as the `diff-tree` parse produced it:
/// git quotes any path holding a tab or a newline, so neither occurs in one.
fn render_merge_diffs(diffs: &MergeDiffs) -> String {
    let mut out = String::new();
    for ((merge, parent), paths) in diffs {
        out.push_str(&format!("merge {merge} {parent}\n"));
        for path in paths {
            out.push('\t');
            out.push_str(path);
            out.push('\n');
        }
    }
    out.push_str("end\n");
    out
}

/// Reads [`render_merge_diffs`] back. A body without its `end` line was cut short, and
/// its last path list may be incomplete, so it reads as empty. Anything malformed ends
/// the parse with the complete pairs before it. Damage is only ever a miss.
fn parse_merge_diffs(body: &str) -> MergeDiffs {
    let mut out = MergeDiffs::new();
    let Some(body) = body.strip_suffix("end\n") else {
        return out;
    };
    let mut current: Option<((String, String), BTreeSet<String>)> = None;
    for line in body.lines() {
        if let Some(path) = line.strip_prefix('\t') {
            let Some((_, paths)) = &mut current else {
                return out;
            };
            paths.insert(path.to_owned());
            continue;
        }
        let mut fields = line.strip_prefix("merge ").unwrap_or_default().split(' ');
        let (Some(merge), Some(parent), None) = (fields.next(), fields.next(), fields.next())
        else {
            return out;
        };
        if Commit::new(merge).is_err() || Commit::new(parent).is_err() {
            return out;
        }
        out.extend(current.take());
        current = Some(((merge.to_owned(), parent.to_owned()), BTreeSet::new()));
    }
    out.extend(current);
    out
}

/// The answers of a `cat-file --batch` run over `count` requests, in request order.
///
/// `Some(Some(text))` for a blob, read as `git show` would print it; `Some(None)` for a
/// missing object; `None` for anything else (a tree, an ambiguous name, a truncated
/// response), which the caller leaves to be asked again. A malformed response stops the
/// parse, and every later answer is `None`.
fn parse_cat_file_batch(bytes: &[u8], count: usize) -> Vec<Option<Option<String>>> {
    let mut answers = Vec::with_capacity(count);
    let mut cursor = 0usize;
    while answers.len() < count {
        let Some(relative_end) = bytes[cursor..].iter().position(|byte| *byte == b'\n') else {
            break;
        };
        let header = String::from_utf8_lossy(&bytes[cursor..cursor + relative_end]).into_owned();
        cursor += relative_end + 1;
        if header.ends_with(" missing") {
            answers.push(Some(None));
            continue;
        }
        let mut fields = header.split_whitespace();
        let kind = fields.nth(1);
        let Some(size) = fields.next().and_then(|value| value.parse::<usize>().ok()) else {
            break;
        };
        let content_end = cursor.saturating_add(size);
        if content_end > bytes.len() {
            break;
        }
        let blob = (kind == Some("blob"))
            .then(|| String::from_utf8_lossy(&bytes[cursor..content_end]).into_owned());
        answers.push(blob.map(Some));
        cursor = content_end;
        if bytes.get(cursor) == Some(&b'\n') {
            cursor += 1;
        }
    }
    answers.resize(count, None);
    answers
}

/// [`Repository::file_at`] for one caller that reads versions one at a time, each choice
/// depending on the last — a binary search — so they cannot be batched up front.
///
/// Every read the memo cannot answer goes to one long-lived `cat-file --batch` child,
/// started on first need, instead of a process per read. The answer is recorded in the
/// same memo, read as [`Repository::prime_files_at`] reads it, so it is the answer
/// `file_at` gives whoever asks first. Anything the child cannot answer as a blob or a
/// missing path — a tree, an ambiguous name, a child that would not start or stopped
/// making sense — goes to `file_at` itself; after a failure the child is dropped and every
/// later read goes there too.
struct VersionReader<'a> {
    repository: &'a Repository,
    child: Option<CatFileChild>,
    /// The child failed once; do not start another.
    broken: bool,
}

impl<'a> VersionReader<'a> {
    fn new(repository: &'a Repository) -> Self {
        Self {
            repository,
            child: None,
            broken: false,
        }
    }

    /// The contents of `path` at `commit`, or `None` when it did not exist there.
    fn file_at(&mut self, commit: &Commit, path: &str) -> Result<Option<String>, GitError> {
        let key = (commit.as_str().to_owned(), path.to_owned());
        if let Some(known) = self.repository.memo(|memo| memo.blobs.get(&key).cloned()) {
            return Ok(known);
        }
        let Some(answer) = self.ask(commit, path) else {
            return self.repository.file_at(commit, path);
        };
        self.repository
            .memo(|memo| memo.blobs.insert(key, answer.clone()));
        Ok(answer)
    }

    /// The child's answer, or `None` for anything [`Self::file_at`] must ask elsewhere.
    fn ask(&mut self, commit: &Commit, path: &str) -> Option<Option<String>> {
        if self.broken || path.contains('\n') {
            return None;
        }
        if self.child.is_none() {
            self.child = CatFileChild::spawn(&self.repository.root).ok();
            self.broken = self.child.is_none();
        }
        let canonical = self.repository.canonical_commit(commit);
        let request = format!("{}:{path}", canonical.as_str());
        match self.child.as_mut()?.blob(&request) {
            Ok(answer) => answer,
            Err(_) => {
                // Dropping the child kills and reaps it.
                self.child = None;
                self.broken = true;
                None
            }
        }
    }
}

/// One `git cat-file --batch` process, asked one object at a time.
///
/// Strictly one request in flight: [`Self::blob`] writes a line, flushes, and reads the
/// whole answer — header, the stated number of bytes, the trailing newline — before it
/// returns, so neither pipe ever holds more than one answer and neither side can block
/// the other. (Writing every request first and reading afterwards is the deadlock
/// [`Repository::output_with_input`] describes.) Stderr goes nowhere, so a chatty failure
/// cannot fill a pipe nobody reads. The process is killed and reaped when this is
/// dropped, on every path out of its owner, an unwinding panic included.
struct CatFileChild {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

impl CatFileChild {
    fn spawn(root: &Path) -> std::io::Result<Self> {
        use std::process::Stdio;
        let mut child = command()
            .args(["cat-file", "--batch"])
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::other("cat-file pipes missing"));
        };
        Ok(Self {
            child,
            stdin,
            stdout: std::io::BufReader::new(stdout),
        })
    }

    /// One object: `Some(Some(text))` for a blob, `Some(None)` for a missing one, `None`
    /// for an object that is not a blob or a name that is ambiguous. An error leaves the
    /// conversation out of step, and the caller must drop the child.
    fn blob(&mut self, request: &str) -> std::io::Result<Option<Option<String>>> {
        use std::io::{BufRead as _, Read as _, Write as _};
        self.stdin.write_all(request.as_bytes())?;
        self.stdin.write_all(b"\n")?;
        self.stdin.flush()?;
        let mut line = Vec::new();
        if self.stdout.read_until(b'\n', &mut line)? == 0 {
            return Err(std::io::Error::other("cat-file closed its output"));
        }
        let header = String::from_utf8_lossy(&line);
        let header = header.trim_end_matches('\n');
        if header.ends_with(" missing") {
            return Ok(Some(None));
        }
        if header.ends_with(" ambiguous") {
            return Ok(None);
        }
        let mut fields = header.split_whitespace();
        let kind = fields.nth(1);
        let Some(size) = fields.next().and_then(|value| value.parse::<usize>().ok()) else {
            return Err(std::io::Error::other(format!("cat-file said {header:?}")));
        };
        // The object and the newline git ends every answer with.
        let mut content = vec![0; size + 1];
        self.stdout.read_exact(&mut content)?;
        if content.pop() != Some(b'\n') {
            return Err(std::io::Error::other(
                "cat-file answer did not end its object",
            ));
        }
        if kind != Some("blob") {
            return Ok(None);
        }
        Ok(Some(Some(String::from_utf8_lossy(&content).into_owned())))
    }
}

impl Drop for CatFileChild {
    fn drop(&mut self) {
        // The process may have exited already, in which case both calls fail harmlessly;
        // `wait` is what reaps it either way.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn run_in<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Result<String, GitError> {
    let output = command()
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| GitError::CommandFailed {
            subcommand: describe(args),
            stderr: if e.kind() == std::io::ErrorKind::NotFound {
                format!("{GIT_NOT_FOUND} ({e})")
            } else {
                e.to_string()
            },
        })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(GitError::CommandFailed {
            subcommand: describe(args),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

// -------------------------------------------------------------------------------------
// Ancestry for LedgerFacts
// -------------------------------------------------------------------------------------

/// Builds the [`Ancestry`](crate::model::Ancestry) DAG that V-020 reads, over the commits
/// a ledger actually references.
///
/// Uses a single `git rev-list --parents` walk over the present commits so merge commits
/// retain all of their parents and sibling branches are never collapsed into a fake linear
/// chain.
///
/// # Errors
/// Propagates any git failure.
pub fn ancestry_over(
    repository: &Repository,
    commits: impl IntoIterator<Item = Commit>,
) -> Result<crate::model::Ancestry, GitError> {
    let distinct: Vec<Commit> = commits
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    // One `cat-file --batch-check` rather than one `rev-parse` each.
    let present = repository.contains_all(&distinct)?;
    let known: Vec<Commit> = distinct
        .into_iter()
        .filter(|commit| present.contains(commit))
        .collect();
    if known.is_empty() {
        return Ok(crate::model::Ancestry::default());
    }

    let mut canonical_set = BTreeSet::new();
    let mut rewrite_aliases: Vec<(Commit, Commit)> = Vec::new();
    for commit in &known {
        let canonical = repository.canonical_commit(commit);
        if canonical != *commit {
            rewrite_aliases.push((commit.clone(), canonical.clone()));
        }
        canonical_set.insert(canonical);
    }

    let tips: Vec<&str> = canonical_set.iter().map(Commit::as_str).collect();
    let text = repository.parents_listing(&tips)?;

    let mut dag: BTreeMap<Commit, Vec<Commit>> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let mut parts = line.split_whitespace();
        let Some(oid) = parts.next() else { continue };
        let Ok(commit) = Commit::new(oid) else {
            continue;
        };
        let parents: Vec<Commit> = parts.filter_map(|p| Commit::new(p).ok()).collect();
        dag.entry(commit).or_default().extend(parents);
    }
    // Ensure every present commit is recorded even if git returned no parents for it, and
    // connect any `.akr-commit-map` pre-rewrite commit bidirectionally with its canonical
    // replacement so ancestry checks treat them as equivalent.
    for commit in &canonical_set {
        dag.entry(commit.clone()).or_default();
    }
    for (original, canonical) in rewrite_aliases {
        dag.entry(original.clone())
            .or_default()
            .push(canonical.clone());
        dag.entry(canonical).or_default().push(original);
    }
    Ok(crate::model::Ancestry::from_dag(dag))
}

/// The commit that introduced each entry of a work record's trace (D-047).
///
/// `entries` is the trace as the working tree holds it. The answer for entry *i* is the
/// oldest commit touching `path` at which some revision of `key` already carried the
/// first *i + 1* entries, or `None` when no commit does — an entry written and not yet
/// committed.
///
/// This is how a reason refers to a commit without the ledger storing a commit id, which
/// D-032 rules out: a hash cannot be written into a record contained in that same commit,
/// and a rebase would invalidate it anyway. Derived, it survives both.
///
/// A trace is append-only, so along a path's history the number of entries already
/// present never falls. That makes each boundary a binary search: about `log2(commits)`
/// reads of the file per entry, every one of them memoised on the [`Repository`]. No
/// persistent cache is involved, so there is nothing here that could serve a stale
/// answer. The reads go through one [`VersionReader`] — one `cat-file --batch` process
/// for the whole search rather than one per probe, which on SYS was ten processes and
/// half a second of every `akr get` on a work record.
///
/// # Errors
/// [`GitError`] when git cannot walk the path's history or read a version of the file.
pub fn trace_introductions(
    repository: &Repository,
    path: &str,
    key: &crate::model::LogicalKey,
    entries: &[String],
) -> Result<Vec<Option<Commit>>, GitError> {
    let mut out = vec![None; entries.len()];
    if entries.is_empty() {
        return Ok(out);
    }
    // Oldest first.
    let mut history = repository.commits_touching(path)?;
    history.reverse();

    // How many leading entries the key's revisions hold at one commit.
    let mut reader = VersionReader::new(repository);
    let mut held: BTreeMap<usize, usize> = BTreeMap::new();
    let mut held_at = |index: usize| -> Result<usize, GitError> {
        if let Some(known) = held.get(&index) {
            return Ok(*known);
        }
        let mut present: BTreeSet<String> = BTreeSet::new();
        if let Some(text) = reader.file_at(&history[index], path)?
            && let Some(file) = crate::syntax::parse(&text, crate::diagnostics::FileId(0)).file
        {
            let (ledger, _) = crate::syntax::lower_all(&[(path.to_owned(), file)]);
            for record in ledger.revisions_of(key) {
                if let Some(crate::model::ContentValue::Strings(found)) =
                    record.get(crate::model::ContentSlot::Trace)
                {
                    present.extend(found.iter().cloned());
                }
            }
        }
        let count = entries
            .iter()
            .take_while(|entry| present.contains(*entry))
            .count();
        held.insert(index, count);
        Ok(count)
    };

    let mut from = 0;
    for wanted in 1..=entries.len() {
        let (mut low, mut high) = (from, history.len());
        while low < high {
            let middle = low + (high - low) / 2;
            if held_at(middle)? >= wanted {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        if low == history.len() {
            break; // this entry, and every later one, is not committed yet
        }
        out[wanted - 1] = Some(history[low].clone());
        from = low;
    }
    Ok(out)
}

/// The last commit at which a record's canonical text reached its current value.
///
/// This is the `last_change` of D-016 — the commit an acceptance check's evidence must
/// descend from. It is computed over the record, not over its file: adding an unrelated
/// record to the same file must not invalidate every check in it.
///
/// Walks the commits that touched the record's file, newest first, hashing the record at
/// each; the answer is the oldest commit whose hash still equals the current one. A
/// commit where the record did not yet exist ends the walk, so a record's introduction is
/// its own last change.
///
/// Returns `None` when the record is not in the file at `HEAD`, or when the file is not
/// tracked — an uncommitted record has no last change, and inventing one would make an
/// acceptance verdict out of nothing.
///
/// # Errors
/// Propagates any git failure.
/// Turns a `(commit, parent_commits)` DAG into parallel `commits` and parent-index lists.
fn index_dag(dag: Vec<(Commit, Vec<Commit>)>) -> (Vec<Commit>, Vec<Vec<usize>>) {
    let mut positions: BTreeMap<String, usize> = BTreeMap::new();
    let commits: Vec<Commit> = dag
        .iter()
        .enumerate()
        .map(|(idx, (commit, _))| {
            positions.insert(commit.as_str().to_owned(), idx);
            commit.clone()
        })
        .collect();
    let parents: Vec<Vec<usize>> = dag
        .into_iter()
        .map(|(_, ps)| {
            ps.into_iter()
                .filter_map(|p| positions.get(p.as_str()).copied())
                .collect()
        })
        .collect();
    (commits, parents)
}

/// Walks a file's commit DAG backwards from index 0 (newest commit) along parents that
/// still satisfy `matches`, returning the oldest introducing commit (a matching commit
/// with no matching parent).
///
/// On a linear history this reduces to stepping `0 -> 1 -> ... -> k` until `k+1` stops
/// matching. On a merge commit combining two branches, the walk follows whichever parent
/// branch held the record's definition instead of stopping at an unrelated commit from the
/// other branch.
fn walk_dag_introduction(
    parents: &[Vec<usize>],
    mut matches: impl FnMut(usize) -> bool,
) -> Option<usize> {
    if parents.is_empty() || !matches(0) {
        return None;
    }
    let mut visited = BTreeSet::new();
    let mut stack = vec![0usize];
    visited.insert(0usize);
    let mut introducing: Vec<usize> = Vec::new();
    while let Some(current) = stack.pop() {
        let mut any_matching_parent = false;
        for &parent in &parents[current] {
            if matches(parent) {
                any_matching_parent = true;
                if visited.insert(parent) {
                    stack.push(parent);
                }
            }
        }
        if !any_matching_parent {
            introducing.push(current);
        }
    }
    // Largest index in newest-first topological order is the oldest introduction.
    introducing.into_iter().max()
}

/// The earliest commit in the file's DAG that introduced the current definitional hash of
/// `(key, revision)` at `path`.
///
/// # Errors
/// Propagates any git error while reading history or blobs.
pub fn last_change_of(
    repository: &Repository,
    path: &str,
    key: &crate::model::LogicalKey,
    revision: u32,
) -> Result<Option<Commit>, GitError> {
    let (commits, parents) = index_dag(repository.commits_touching_dag(path)?);
    let Some(newest) = commits.first() else {
        return Ok(None);
    };
    let Some(current) = hash_at(repository, newest, path, key, revision)? else {
        return Ok(None);
    };

    let mut checked: BTreeMap<usize, bool> = BTreeMap::new();
    checked.insert(0, true);
    let mut git_err: Option<GitError> = None;
    let found = walk_dag_introduction(&parents, |idx| {
        if let Some(&known) = checked.get(&idx) {
            return known;
        }
        if git_err.is_some() {
            return false;
        }
        match definition_at_or_below_in(repository, &commits[idx], path, key, revision) {
            Ok(Some(hash)) => {
                let matched = hash == current;
                checked.insert(idx, matched);
                matched
            }
            Ok(None) => {
                checked.insert(idx, false);
                false
            }
            Err(error) => {
                git_err = Some(error);
                false
            }
        }
    });
    if let Some(error) = git_err {
        return Err(error);
    }
    Ok(found.map(|idx| commits[idx].clone()))
}

/// The definitional hash of the newest revision of `key` at or below `revision`, at one
/// commit.
fn definition_at_or_below_in(
    repository: &Repository,
    commit: &Commit,
    path: &str,
    key: &crate::model::LogicalKey,
    revision: u32,
) -> Result<Option<crate::model::ContentHash>, GitError> {
    for candidate in (1..=revision).rev() {
        if let Some(hash) = hash_at(repository, commit, path, key, candidate)? {
            return Ok(Some(hash));
        }
    }
    Ok(None)
}

/// The *definitional* content hash of one record as it stood at one commit (D-029, D-038):
/// the canonical text with lifecycle and completion bookkeeping (`state`, `note`, a check's
/// `verified_by`) removed, along with the revision number and the `supersedes` edge to the
/// revision it replaced, so `last_change_of` reports the last redefinition rather than the
/// last lifecycle transition or the last time somebody revised the record.
fn hash_at(
    repository: &Repository,
    commit: &Commit,
    path: &str,
    key: &crate::model::LogicalKey,
    revision: u32,
) -> Result<Option<crate::model::ContentHash>, GitError> {
    let Some(text) = repository.file_at(commit, path)? else {
        return Ok(None);
    };
    let parsed = crate::syntax::parse(&text, crate::diagnostics::FileId(0));
    let Some(file) = parsed.file else {
        return Ok(None);
    };
    for (at, item) in file.items.iter().enumerate() {
        let crate::syntax::cst::Item::Record(record) = item else {
            continue;
        };
        if record.revision != revision || record.key != key.to_string() {
            continue;
        }
        // D-029: `last_change` tracks the last *definitional* change, so a completion or
        // abandonment (state, a check's `verified_by`, or a `note`) does not count as the
        // record's newest content change and strand the evidence that closes it. D-038
        // extends that across the revision boundary by dropping the revision number and
        // the `supersedes` edge back to the revision this one replaced, which are how a
        // revision is made rather than what it says. The D-015 seal still hashes the whole
        // record via `canonical_record_text`.
        if let Some(definitional) =
            crate::resolve::revision_independent_definitional_text(&file, at)
        {
            return Ok(Some(crate::hash::content_hash(&definitional)));
        }
    }
    Ok(None)
}

/// Fills `last_change` for every revision of a ledger whose file is tracked.
///
/// # Errors
/// Propagates any git failure.
pub fn last_changes(
    repository: &Repository,
    ledger: &crate::model::Ledger,
) -> Result<BTreeMap<crate::model::RevisionId, Commit>, GitError> {
    // Records are conventionally grouped into a handful of ledger files. Walking the
    // same file history once per record made session startup O(records × file history)
    // and spawned hundreds of git processes in medium-sized projects. Read and parse
    // each historical file version once, then walk the file's commit DAG per record.
    let mut by_file: BTreeMap<String, BTreeSet<crate::model::RevisionId>> = BTreeMap::new();
    for record in crate::graph::sorted_records(ledger) {
        let Some(path) = &record.file else { continue };
        by_file
            .entry(path.clone())
            .or_default()
            .insert(record.id.clone());
    }

    let mut out = BTreeMap::new();
    for (path, wanted) in by_file {
        let (commits, parents) = index_dag(repository.commits_touching_dag(&path)?);
        let Some(newest) = commits.first() else {
            continue;
        };
        let versions = repository.file_versions(&commits, &path)?;
        let current = versions
            .get(newest)
            .and_then(Option::as_deref)
            .map_or_else(BTreeMap::new, |text| definitional_hashes(text, &wanted));
        let all_hashes: Vec<BTreeMap<crate::model::RevisionId, crate::model::ContentHash>> =
            commits
                .iter()
                .map(|commit| {
                    versions
                        .get(commit)
                        .and_then(Option::as_deref)
                        .map_or_else(BTreeMap::new, |text| definitional_hashes(text, &wanted))
                })
                .collect();
        for (id, hash) in &current {
            if let Some(idx) = walk_dag_introduction(&parents, |at| {
                definition_at_or_below(&all_hashes[at], id).as_ref() == Some(hash)
            }) {
                out.insert(id.clone(), commits[idx].clone());
            }
        }
    }
    Ok(out)
}

/// [`last_changes`], answered from a per-file timeline memoised in the fact cache.
///
/// The walk in [`last_changes`] reads and parses every historical version of every
/// ledger file on every invocation — 315 MB on SYS, seven seconds of each command, and
/// growing with file size times history. Its answer is a function of the commits that
/// touched the file and the bytes the file held at each, both immutable, so this keeps
/// what the walk needs from them: per logical key, the indices in the file's history at
/// which that key's revision -> definitional-hash map changes, alongside the file's
/// commit-parent DAG.
///
/// A file whose history is unchanged is answered without fetching or parsing anything.
/// One that gained commits on top of the cached history fetches and parses only those.
/// Any other change — a rebase, a rewritten history — rebuilds that file's timeline in
/// full. The answers are identical to [`last_changes`] in every case; the cache changes
/// the cost, never the output.
///
/// # Errors
/// Propagates any git failure that makes the question unanswerable.
pub fn last_changes_cached(
    repository: &Repository,
    ledger: &crate::model::Ledger,
    cache: &crate::cache::FactCache,
) -> Result<BTreeMap<crate::model::RevisionId, Commit>, GitError> {
    let by_file = keys_by_file(ledger);
    // One `log --parents --full-history` per file is unavoidable — it is what says
    // whether the cached history still holds — but the files are independent, so ask
    // about them together.
    repository.prime_commits_touching_dag(by_file.keys().map(String::as_str));

    let paths: Vec<&str> = by_file.keys().map(String::as_str).collect();
    let mut timelines = timelines_of(repository, &paths, cache);
    let mut out = BTreeMap::new();
    for (path, keys) in by_file {
        let timeline = timelines.remove(&path).unwrap_or(Ok(None))?;
        if let Some(timeline) = timeline {
            out.extend(timeline.answers(&keys));
        }
    }
    Ok(out)
}

/// Each ledger file's [`Timeline`], from the fact cache when its history still holds; `None`
/// for a file no commit has touched. Answers by path, each the one building that file's
/// timeline on its own gives.
///
/// A cold build reads every historical version of every ledger file — 540 MB on SYS — and
/// parsing, formatting and hashing those one after another was most of a 28 s first
/// command. Versions are independent of each other and files of each other, so the work
/// runs in two rounds on [`parallel_map`]'s one bounded pool, never a pool inside a pool:
/// first each file's missing versions are fetched, one `cat-file --batch` per file, then
/// every fetched version is parsed. Each timeline is then built from its versions' maps in
/// history order, exactly as the sequential build did, so the entries are the same bytes.
///
/// A failure for one file is that file's answer, so a caller that walks the files in
/// order meets the same first error it did when each file was done in turn.
fn timelines_of(
    repository: &Repository,
    paths: &[&str],
    cache: &crate::cache::FactCache,
) -> BTreeMap<String, Result<Option<Timeline>, GitError>> {
    timelines_with(repository, paths, cache, Pool::machine())
}

/// How many threads each round of [`timelines_of`] may use.
#[derive(Debug, Clone, Copy)]
struct Pool {
    /// `cat-file --batch` processes at once.
    fetch: usize,
    /// Versions parsed at once.
    parse: usize,
}

impl Pool {
    /// What this machine runs well.
    fn machine() -> Self {
        Self {
            fetch: FETCH_WORKERS,
            parse: parse_workers(),
        }
    }
}

/// [`timelines_of`] on a given [`Pool`]; with one thread each, the sequential build.
fn timelines_with(
    repository: &Repository,
    paths: &[&str],
    cache: &crate::cache::FactCache,
    pool: Pool,
) -> BTreeMap<String, Result<Option<Timeline>, GitError>> {
    let mut out = BTreeMap::new();
    let mut plans: Vec<TimelinePlan> = Vec::new();
    for path in paths {
        match plan_timeline(repository, path, cache) {
            Ok(PlannedTimeline::Done(timeline)) => {
                out.insert((*path).to_owned(), Ok(timeline));
            }
            Ok(PlannedTimeline::Build(plan)) => plans.push(plan),
            Err(error) => {
                out.insert((*path).to_owned(), Err(error));
            }
        }
    }
    if plans.is_empty() {
        return out;
    }
    let fetched = parallel_map(&plans, pool.fetch, |plan| {
        repository.file_versions(&plan.wanted, &plan.path)
    });
    // Every version to parse, largest first so that no thread is left with the biggest
    // file at the end; the maps go back to their file and position afterwards.
    let mut jobs: Vec<(usize, usize, Option<&Option<String>>)> = Vec::new();
    for (at, (plan, versions)) in plans.iter().zip(&fetched).enumerate() {
        let Ok(versions) = versions else { continue };
        for (position, commit) in plan.wanted.iter().enumerate() {
            jobs.push((at, position, versions.get(commit)));
        }
    }
    let size =
        |text: &Option<&Option<String>>| text.and_then(Option::as_ref).map_or(0, String::len);
    jobs.sort_by_key(|(at, position, text)| (std::cmp::Reverse(size(text)), *at, *position));
    let parsed = parallel_map(&jobs, pool.parse, |(_, _, text)| version_maps(*text));
    let mut maps: Vec<Vec<BTreeMap<String, KeyMap>>> = plans
        .iter()
        .map(|plan| vec![BTreeMap::new(); plan.wanted.len()])
        .collect();
    for ((at, position, _), map) in jobs.iter().zip(parsed) {
        maps[*at][*position] = map;
    }
    for ((plan, versions), maps) in plans.into_iter().zip(fetched).zip(maps) {
        let path = plan.path.clone();
        let built = versions.map(|_| Some(plan.finish(&maps, cache)));
        out.insert(path, built);
    }
    out
}

/// How many git processes a cold build runs at once: `cat-file --batch` per file, or
/// `log --no-walk` over a share of the commits.
const FETCH_WORKERS: usize = 8;

/// The fewest commits worth a `log --no-walk` process of their own; below this a warm
/// cache's handful of new commits stays one process.
const TOUCHES_CHUNK_MIN: usize = 64;

/// How many threads parse historical versions at once: the machine's parallelism, capped
/// so that a very wide machine does not hold more versions in flight than it gains from.
fn parse_workers() -> usize {
    std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(16)
}

/// `f` over every item on at most `workers` scoped threads, results in item order.
///
/// The one pool the cold build uses. Threads claim items through a shared index, so a slow
/// item holds up only its own thread; each keeps its results with their positions, and
/// they are put back in order at the end, so the result is what `items.iter().map(f)`
/// gives. With one worker or one item it is exactly that, on the calling thread.
fn parallel_map<T: Sync, R: Send>(
    items: &[T],
    workers: usize,
    f: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let workers = workers.min(items.len());
    if workers <= 1 {
        return items.iter().map(&f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut placed: Vec<(usize, R)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| scope.spawn(|| claim_until_done(items, &next, &f)))
            .collect();
        handles
            .into_iter()
            // A worker that panicked takes its results with it; carry the panic on rather
            // than return an answer with holes in it.
            .flat_map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    placed.sort_by_key(|(at, _)| *at);
    placed.into_iter().map(|(_, result)| result).collect()
}

/// One [`parallel_map`] worker: claims the next unclaimed item until none is left, and
/// keeps each result with the item's position.
fn claim_until_done<T, R>(
    items: &[T],
    next: &std::sync::atomic::AtomicUsize,
    f: impl Fn(&T) -> R,
) -> Vec<(usize, R)> {
    let mut done = Vec::new();
    loop {
        let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let Some(item) = items.get(at) else {
            return done;
        };
        done.push((at, f(item)));
    }
}

/// What [`plan_timeline`] found for one file.
enum PlannedTimeline {
    /// Answered without reading any version: no history, or a cache entry that still holds.
    Done(Option<Timeline>),
    /// Versions to read and parse first.
    Build(TimelinePlan),
}

/// A timeline still to be built: the file's history, and which of its versions to parse.
struct TimelinePlan {
    path: String,
    /// The fact-cache entry it is kept in.
    name: String,
    commits: Vec<Commit>,
    parents: Vec<Vec<usize>>,
    /// The cached timeline the new versions extend, or `None` for a full build.
    base: Option<Timeline>,
    /// The versions to parse, newest first: those `base` lacks, or the whole history.
    wanted: Vec<Commit>,
}

impl TimelinePlan {
    /// The timeline, from the maps of `wanted` in order, written back to the cache.
    fn finish(
        self,
        maps: &[BTreeMap<String, KeyMap>],
        cache: &crate::cache::FactCache,
    ) -> Timeline {
        let timeline = match self.base {
            Some(base) => base.extended(&self.path, self.commits, self.parents, maps),
            None => Timeline::build(&self.path, self.commits, self.parents, maps),
        };
        cache.write(
            &self.name,
            crate::cache::Schema::Definition,
            &timeline.render(),
        );
        timeline
    }
}

/// Whether one file's timeline is answered by the fact cache, extends a cached one, or
/// must be built from its whole history.
///
/// The memo is the `history-dag-<path hash>` entry; its key is the file's touching-commit
/// DAG as `log --parents --full-history` reports it at this `HEAD`. It hits when that DAG
/// is the cached one, extends when the cached one is its older end with the same links,
/// and misses on anything else — a rewritten history, another format, a damaged entry.
fn plan_timeline(
    repository: &Repository,
    path: &str,
    cache: &crate::cache::FactCache,
) -> Result<PlannedTimeline, GitError> {
    let (commits, parents) = index_dag(repository.commits_touching_dag(path)?);
    if commits.is_empty() {
        return Ok(PlannedTimeline::Done(None));
    }
    let name = format!(
        "history-dag-{}",
        &crate::hash::sha256_hex(path.as_bytes())[..16]
    );
    let cached = cache
        .read(&name, crate::cache::Schema::Definition)
        .and_then(|text| Timeline::parse(&text, path));
    let (base, wanted) = match cached {
        Some(timeline) if timeline.commits == commits && timeline.parents == parents => {
            return Ok(PlannedTimeline::Done(Some(timeline)));
        }
        Some(timeline) if timeline.is_suffix_of(&commits, &parents) => {
            let added = commits[..commits.len() - timeline.commits.len()].to_vec();
            (Some(timeline), added)
        }
        _ => (None, commits.clone()),
    };
    Ok(PlannedTimeline::Build(TimelinePlan {
        path: path.to_owned(),
        name,
        commits,
        parents,
        base,
        wanted,
    }))
}

/// `last_change` as the working tree defines each record, rather than as `HEAD` does
/// (D-016, D-029, D-038).
///
/// [`last_changes`] answers for the revisions committed at `HEAD`, hashed as `HEAD` holds
/// them. A write lands in the working tree first, and the descendant gate is consulted
/// before anything is committed — by the next `akr get`, the context bundle, the roadmap
/// and `akr check`. A revision `HEAD` does not hold yet had no answer at all, and an
/// absent `last_change` is how the gate spells "no git facts, take the evidence at its
/// word"; so `knowledge.revise` re-citing evidence that predates the record's last
/// redefinition read as satisfied until the revision was committed, and as too old after.
/// An in-place edit was the mirror image: answered with the definition `HEAD` holds, not
/// the one the working tree does.
///
/// Here each working-tree revision is compared with the definitions the file's history
/// holds, exactly as the committed walk compares them, starting at `HEAD`:
///
/// - When `HEAD` holds the same definition at or below the revision, the walk continues
///   into history and the answer is the commit where that definition was introduced — so
///   a revision that only re-cites evidence or moves state keeps its predecessor's
///   `last_change`, which is D-038's promise, before the commit as well as after it.
/// - Otherwise the record's last definitional change is the working tree itself: it is in
///   [`DefinitionFacts::uncommitted`], and no evidence observed at an existing commit can
///   descend from it. That is the verdict the same ledger receives once it is committed.
///
/// `working` maps each ledger file's repo-relative path to the text the working tree
/// holds. A record whose file is absent from it is answered as `HEAD` defines it.
///
/// # Errors
/// Propagates any git failure that makes the question unanswerable.
pub fn definition_facts_cached(
    repository: &Repository,
    ledger: &crate::model::Ledger,
    working: &BTreeMap<String, String>,
    cache: &crate::cache::FactCache,
) -> Result<DefinitionFacts, GitError> {
    let by_file = keys_by_file(ledger);
    repository.prime_commits_touching_dag(by_file.keys().map(String::as_str));
    let paths: Vec<&str> = by_file.keys().map(String::as_str).collect();
    let mut timelines = timelines_of(repository, &paths, cache);
    let mut out = DefinitionFacts::default();
    for (path, keys) in by_file {
        let timeline = timelines.remove(&path).unwrap_or(Ok(None))?;
        let Some(text) = working.get(&path) else {
            if let Some(timeline) = &timeline {
                out.last_change.extend(timeline.answers(&keys));
            }
            continue;
        };
        let mut at_head = None;
        for (key, map) in working_maps(text, &keys) {
            for (revision, hash) in map {
                let id = crate::model::RevisionId::new(key.clone(), revision);
                match timeline
                    .as_ref()
                    .and_then(|timeline| timeline.introduced(&key, revision, &hash))
                {
                    Some(commit) => {
                        out.last_change.insert(id, commit);
                    }
                    None => {
                        if timeline.is_some() && at_head.is_none() {
                            at_head = Some(head_maps(repository, &path, &keys)?);
                        }
                        let held = at_head
                            .as_ref()
                            .is_some_and(|maps| held_at(maps, &key, revision, &hash));
                        if !held {
                            out.uncommitted.insert(id);
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

/// The working-tree definitions `HEAD` already holds, for the case the file timeline
/// cannot place.
///
/// The timeline is built from `log --follow`, which omits merge commits, so a definition
/// a merge introduced — a conflict resolved in the merge itself — is held at `HEAD` by no
/// commit the timeline knows. That is committed history the walk cannot date, and it
/// keeps the old answer, no `last_change`. Only a definition `HEAD` does not hold is the
/// working tree's own. Read lazily: the common case never asks.
fn head_maps(
    repository: &Repository,
    path: &str,
    keys: &BTreeSet<&crate::model::LogicalKey>,
) -> Result<BTreeMap<crate::model::LogicalKey, KeyMap>, GitError> {
    let Ok(head) = repository.head() else {
        return Ok(BTreeMap::new());
    };
    Ok(repository
        .file_at(&head, path)?
        .map(|text| working_maps(&text, keys))
        .unwrap_or_default())
}

/// Whether `maps` holds `hash` as the definition at or below `revision` of `key`.
fn held_at(
    maps: &BTreeMap<crate::model::LogicalKey, KeyMap>,
    key: &crate::model::LogicalKey,
    revision: u32,
    hash: &crate::model::ContentHash,
) -> bool {
    maps.get(key)
        .and_then(|map| map.range(..=revision).next_back())
        .is_some_and(|(_, held)| held == hash)
}

/// [`definition_facts_cached`] by the uncached walk, the reference it is held to.
///
/// # Errors
/// Propagates any git failure that makes the question unanswerable.
pub fn definition_facts(
    repository: &Repository,
    ledger: &crate::model::Ledger,
    working: &BTreeMap<String, String>,
) -> Result<DefinitionFacts, GitError> {
    let mut out = DefinitionFacts::default();
    for (path, keys) in keys_by_file(ledger) {
        let Some(text) = working.get(&path) else {
            let committed = last_changes(repository, ledger)?;
            out.last_change.extend(
                committed
                    .into_iter()
                    .filter(|(id, _)| keys.contains(&id.key)),
            );
            continue;
        };
        let (commits, parents) = index_dag(repository.commits_touching_dag(&path)?);
        let versions = repository.file_versions(&commits, &path)?;
        let wanted: BTreeSet<crate::model::RevisionId> = working_maps(text, &keys)
            .into_iter()
            .flat_map(|(key, map)| {
                map.into_keys()
                    .map(move |revision| crate::model::RevisionId::new(key.clone(), revision))
            })
            .collect();
        let current = definitional_hashes(text, &wanted);
        let older: Vec<BTreeMap<crate::model::RevisionId, crate::model::ContentHash>> = commits
            .iter()
            .map(|commit| {
                versions
                    .get(commit)
                    .and_then(Option::as_deref)
                    .map_or_else(BTreeMap::new, |text| definitional_hashes(text, &wanted))
            })
            .collect();
        let at_head = match repository.head() {
            Ok(head) => repository
                .file_at(&head, &path)?
                .map(|text| definitional_hashes(&text, &wanted))
                .unwrap_or_default(),
            Err(_) => BTreeMap::new(),
        };
        for id in wanted {
            let hash = current.get(&id);
            let answer = hash.and_then(|hash| {
                walk_dag_introduction(&parents, |at| {
                    definition_at_or_below(&older[at], &id).as_ref() == Some(hash)
                })
                .map(|idx| commits[idx].clone())
            });
            match answer {
                Some(commit) => {
                    out.last_change.insert(id, commit);
                }
                None if hash.is_some()
                    && definition_at_or_below(&at_head, &id).as_ref() == hash => {}
                None => {
                    out.uncommitted.insert(id);
                }
            }
        }
    }
    Ok(out)
}

/// What [`definition_facts`] and [`definition_facts_cached`] say about each working-tree
/// revision: the commit its definition was introduced at, or that it has none yet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DefinitionFacts {
    /// The last definitional change of every revision whose definition some commit holds.
    pub last_change: BTreeMap<crate::model::RevisionId, Commit>,
    /// The revisions whose definition no commit holds: their last definitional change is
    /// the working tree itself.
    pub uncommitted: BTreeSet<crate::model::RevisionId>,
}

/// The ledger's logical keys, grouped by the file that holds them.
fn keys_by_file(
    ledger: &crate::model::Ledger,
) -> BTreeMap<String, BTreeSet<&crate::model::LogicalKey>> {
    let mut by_file: BTreeMap<String, BTreeSet<&crate::model::LogicalKey>> = BTreeMap::new();
    for record in crate::graph::sorted_records(ledger) {
        let Some(path) = &record.file else { continue };
        by_file
            .entry(path.clone())
            .or_default()
            .insert(&record.id.key);
    }
    by_file
}

/// The working tree's revision -> definitional-hash map for each wanted key.
///
/// The maps are a pure function of `text`, so they are kept with the file the workspace
/// load memoised for exactly these bytes (`resolve::memo`): a long-lived host re-parses
/// and re-formats only the files that changed. Without such an entry they are computed
/// here, as before.
fn working_maps(
    text: &str,
    keys: &BTreeSet<&crate::model::LogicalKey>,
) -> BTreeMap<crate::model::LogicalKey, KeyMap> {
    let maps = crate::resolve::memo::definitional_maps(text, || {
        version_maps(Some(&Some(text.to_owned())))
    });
    maps.iter()
        .filter_map(|(key, map)| {
            let key = crate::model::LogicalKey::parse(key).ok()?;
            keys.contains(&key).then(|| (key, map.clone()))
        })
        .collect()
}

/// One logical key's revision -> definitional-hash map in one file version.
type KeyMap = BTreeMap<u32, crate::model::ContentHash>;

/// Every key's map in one file version; a version that is absent or unreadable is empty.
fn version_maps(text: Option<&Option<String>>) -> BTreeMap<String, KeyMap> {
    let Some(Some(text)) = text else {
        return BTreeMap::new();
    };
    let parsed = crate::syntax::parse(text, crate::diagnostics::FileId(0));
    let Some(file) = parsed.file else {
        return BTreeMap::new();
    };
    let mut out: BTreeMap<String, KeyMap> = BTreeMap::new();
    for (at, item) in file.items.iter().enumerate() {
        let crate::syntax::cst::Item::Record(record) = item else {
            continue;
        };
        let Ok(key) = crate::model::LogicalKey::parse(&record.key) else {
            continue;
        };
        if let Some(definitional) =
            crate::resolve::revision_independent_definitional_text(&file, at)
        {
            out.entry(key.to_string())
                .or_default()
                .insert(record.revision, crate::hash::content_hash(&definitional));
        }
    }
    out
}

/// A file's history as [`last_changes_cached`] keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Timeline {
    /// The file's path, so an entry can never answer for another file.
    path: String,
    /// The commits that touched the file, newest first: index 0 is the newest version.
    commits: Vec<Commit>,
    /// Rewritten parent indices within `commits`, parallel to `commits`.
    parents: Vec<Vec<usize>>,
    /// Logical key -> `(first index, map)` runs in index order. The first run starts at
    /// 0, and each holds until the next run starts; a key absent from a version has an
    /// empty map there. A key absent from every version has no entry.
    keys: BTreeMap<String, Vec<(usize, KeyMap)>>,
}

impl Timeline {
    /// The timeline of `commits`, from each version's maps in the same order.
    fn build(
        path: &str,
        commits: Vec<Commit>,
        parents: Vec<Vec<usize>>,
        maps: &[BTreeMap<String, KeyMap>],
    ) -> Self {
        let mut keys: BTreeMap<String, Vec<(usize, KeyMap)>> = BTreeMap::new();
        let present: BTreeSet<&String> = maps.iter().flat_map(BTreeMap::keys).collect();
        for key in present {
            let runs = keys.entry(key.clone()).or_default();
            for (index, version) in maps.iter().enumerate() {
                push_run(runs, index, version.get(key).cloned().unwrap_or_default());
            }
        }
        Self {
            path: path.to_owned(),
            commits,
            parents,
            keys,
        }
    }

    /// Whether this timeline's history is the older end of `commits` with identical
    /// parent links (shifted by the newly prepended commits).
    fn is_suffix_of(&self, commits: &[Commit], parents: &[Vec<usize>]) -> bool {
        if commits.len() <= self.commits.len() || parents.len() != commits.len() {
            return false;
        }
        let shift = commits.len() - self.commits.len();
        if commits[shift..] != self.commits[..] {
            return false;
        }
        self.parents
            .iter()
            .zip(&parents[shift..])
            .all(|(old, new)| {
                old.len() == new.len()
                    && old
                        .iter()
                        .zip(new)
                        .all(|(old_p, new_p)| old_p + shift == *new_p)
            })
    }

    /// This timeline with newer versions in front: `commits` is the full new history and
    /// `maps` the versions it adds, newest first. Equal to [`Self::build`] over the whole
    /// history, because the old runs are re-laid with the same merging rule.
    fn extended(
        self,
        path: &str,
        commits: Vec<Commit>,
        parents: Vec<Vec<usize>>,
        maps: &[BTreeMap<String, KeyMap>],
    ) -> Self {
        let shift = maps.len();
        let present: BTreeSet<String> = self
            .keys
            .keys()
            .cloned()
            .chain(maps.iter().flat_map(|version| version.keys().cloned()))
            .collect();
        let mut keys = BTreeMap::new();
        for key in present {
            let mut runs = Vec::new();
            for (index, version) in maps.iter().enumerate() {
                push_run(
                    &mut runs,
                    index,
                    version.get(&key).cloned().unwrap_or_default(),
                );
            }
            match self.keys.get(&key) {
                Some(old) => {
                    for (start, map) in old {
                        push_run(&mut runs, start + shift, map.clone());
                    }
                }
                None => push_run(&mut runs, shift, KeyMap::new()),
            }
            keys.insert(key, runs);
        }
        Self {
            path: path.to_owned(),
            commits,
            parents,
            keys,
        }
    }

    /// The last definitional change of every revision present in the newest version
    /// under `keys` — exactly the set, and the answers, [`last_changes`] produces.
    fn answers(
        &self,
        keys: &BTreeSet<&crate::model::LogicalKey>,
    ) -> BTreeMap<crate::model::RevisionId, Commit> {
        let mut out = BTreeMap::new();
        for key in keys {
            let Some(runs) = self.keys.get(&key.to_string()) else {
                continue;
            };
            let Some((0, newest)) = runs.first() else {
                continue;
            };
            for (revision, hash) in newest {
                let id = crate::model::RevisionId::new((*key).clone(), *revision);
                // The newest version holds its own definition, so the walk always
                // reaches at least index 0.
                let last = self.walk(runs, *revision, hash).unwrap_or(0);
                out.insert(id, self.commits[last].clone());
            }
        }
        out
    }

    /// The oldest commit from which `key` has held `hash` at or below `revision` without
    /// a break along a DAG parent path, walking back from the newest version; `None` when
    /// the newest version does not hold it at all.
    fn introduced(
        &self,
        key: &crate::model::LogicalKey,
        revision: u32,
        hash: &crate::model::ContentHash,
    ) -> Option<Commit> {
        let runs = self.keys.get(&key.to_string())?;
        if runs.first().is_none_or(|(start, _)| *start != 0) {
            return None;
        }
        self.walk(runs, revision, hash)
            .map(|last| self.commits[last].clone())
    }

    /// The key's map at commit index `at`, looked up in the run-length encoded `runs`.
    fn map_at(runs: &[(usize, KeyMap)], at: usize) -> Option<&KeyMap> {
        let pos = runs.partition_point(|(start, _)| *start <= at);
        pos.checked_sub(1).map(|idx| &runs[idx].1)
    }

    /// The index of the oldest introducing commit along the file's commit DAG that holds
    /// `hash` at or below `revision`.
    fn walk(
        &self,
        runs: &[(usize, KeyMap)],
        revision: u32,
        hash: &crate::model::ContentHash,
    ) -> Option<usize> {
        walk_dag_introduction(&self.parents, |at| {
            Self::map_at(runs, at).and_then(|map| run_definition_at_or_below(map, revision))
                == Some(hash)
        })
    }

    /// The cache entry's body.
    fn render(&self) -> String {
        let mut out = format!("path {}\n", self.path);
        for (commit, parents) in self.commits.iter().zip(&self.parents) {
            out.push_str(&format!("commit {}", commit.as_str()));
            for parent in parents {
                out.push_str(&format!(" {parent}"));
            }
            out.push('\n');
        }
        for (key, runs) in &self.keys {
            out.push_str(&format!("key {key}\n"));
            for (start, map) in runs {
                out.push_str(&format!("run {start}"));
                for (revision, hash) in map {
                    out.push_str(&format!(" {revision} {}", hash.0));
                }
                out.push('\n');
            }
        }
        out
    }

    /// Reads an entry back, or `None` for anything malformed or for another path.
    fn parse(text: &str, path: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()?.strip_prefix("path ")? != path {
            return None;
        }
        let mut commits = Vec::new();
        let mut parents = Vec::new();
        let mut keys: BTreeMap<String, Vec<(usize, KeyMap)>> = BTreeMap::new();
        let mut current: Option<String> = None;
        for line in lines {
            if let Some(rest) = line.strip_prefix("commit ") {
                if current.is_some() {
                    return None;
                }
                let mut fields = rest.split_whitespace();
                let hash = fields.next()?;
                commits.push(Commit::new(hash).ok()?);
                let mut ps = Vec::new();
                for idx in fields {
                    ps.push(idx.parse::<usize>().ok()?);
                }
                parents.push(ps);
            } else if let Some(key) = line.strip_prefix("key ") {
                keys.entry(key.to_owned()).or_default();
                current = Some(key.to_owned());
            } else {
                let mut fields = line.strip_prefix("run ")?.split(' ');
                let start: usize = fields.next()?.parse().ok()?;
                let mut map = KeyMap::new();
                while let Some(revision) = fields.next() {
                    let hash = fields.next()?;
                    map.insert(
                        revision.parse().ok()?,
                        crate::model::ContentHash(hash.to_owned()),
                    );
                }
                let runs = keys.get_mut(current.as_ref()?)?;
                if runs
                    .last()
                    .map_or(start != 0, |(previous, _)| *previous >= start)
                    || start >= commits.len()
                {
                    return None;
                }
                runs.push((start, map));
            }
        }
        if commits.is_empty()
            || parents.len() != commits.len()
            || parents
                .iter()
                .any(|ps| ps.iter().any(|&p| p >= commits.len()))
            || keys.values().any(Vec::is_empty)
        {
            return None;
        }
        Some(Self {
            path: path.to_owned(),
            commits,
            parents,
            keys,
        })
    }
}

/// Appends a run unless it repeats the one before it.
fn push_run(runs: &mut Vec<(usize, KeyMap)>, start: usize, map: KeyMap) {
    if runs.last().is_none_or(|(_, previous)| *previous != map) {
        runs.push((start, map));
    }
}

/// [`definition_at_or_below`] over one key's map.
fn run_definition_at_or_below(map: &KeyMap, revision: u32) -> Option<&crate::model::ContentHash> {
    map.range(1..=revision).next_back().map(|(_, hash)| hash)
}

/// Definitional hashes for every revision of the wanted keys in one historical file
/// version, with the revision's own identity removed (D-038).
///
/// Every revision rather than only the wanted ones, because the walk continues past the
/// commit that introduced revision `n+1` into revision `n`'s history, and it can only do
/// that if `n`'s hash is here to compare against.
fn definitional_hashes(
    text: &str,
    wanted: &BTreeSet<crate::model::RevisionId>,
) -> BTreeMap<crate::model::RevisionId, crate::model::ContentHash> {
    let keys: BTreeSet<&crate::model::LogicalKey> = wanted.iter().map(|id| &id.key).collect();
    let parsed = crate::syntax::parse(text, crate::diagnostics::FileId(0));
    let Some(file) = parsed.file else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (at, item) in file.items.iter().enumerate() {
        let crate::syntax::cst::Item::Record(record) = item else {
            continue;
        };
        let Ok(key) = crate::model::LogicalKey::parse(&record.key) else {
            continue;
        };
        if !keys.contains(&key) {
            continue;
        }
        let id = crate::model::RevisionId::new(key, record.revision);
        if let Some(definitional) =
            crate::resolve::revision_independent_definitional_text(&file, at)
        {
            out.insert(id, crate::hash::content_hash(&definitional));
        }
    }
    out
}

/// The newest revision of `id`'s key at or below `id`, and its hash, in one file version.
///
/// The walk asks "was this record's definition already here?", and once it steps past the
/// commit that created revision `n+1` the answer lives under revision `n`. Searching
/// downwards rather than only at `n-1` covers a file version that predates several
/// revisions at once, which a squashed or rebased history produces.
fn definition_at_or_below(
    hashes: &BTreeMap<crate::model::RevisionId, crate::model::ContentHash>,
    id: &crate::model::RevisionId,
) -> Option<crate::model::ContentHash> {
    (1..=id.revision).rev().find_map(|revision| {
        hashes
            .get(&crate::model::RevisionId::new(id.key.clone(), revision))
            .cloned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch repository with a deterministic identity, driven through [`command`].
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("akr-git-unit-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).expect("scratch dir");
            let scratch = Self(root);
            scratch.git(&["init", "--quiet", "--initial-branch=main"]);
            scratch
        }

        fn git(&self, args: &[&str]) {
            let output = command()
                .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
                .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
                .args(args)
                .current_dir(&self.0)
                .env("GIT_AUTHOR_DATE", "2026-01-01T12:00:00+00:00")
                .env("GIT_COMMITTER_DATE", "2026-01-01T12:00:00+00:00")
                .output()
                .expect("git runs");
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        fn write(&self, path: &str, text: &str) {
            let full = self.0.join(path);
            std::fs::create_dir_all(full.parent().expect("parent")).expect("dirs");
            std::fs::write(full, text).expect("write");
        }

        fn commit(&self, message: &str) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "--quiet", "--allow-empty", "-m", message]);
        }
    }

    /// A ledger file holding records `0..count`, record `changed` redefined at `step`.
    fn ledger_text(count: usize, changed: usize, step: usize) -> String {
        let mut out = String::from("akr 0.1\nproject fixtures\n");
        for at in 0..count {
            let intent = if at == changed {
                format!("Redefined at {step}.")
            } else {
                format!("Intent {at}.")
            };
            out.push_str(&format!(
                "\nrecord fx.work.r{at}/1 : work {{\n    title \"r{at}\"\n    state proposed\n    intent \"\"\"\n        {intent}\n        \"\"\"\n}}\n"
            ));
        }
        out
    }

    /// Every entry under a cache directory, by name.
    fn entries(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(dir.join("cache").join("facts"))
            .expect("entries")
            .filter_map(Result::ok)
            .map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                (name, std::fs::read(entry.path()).expect("entry"))
            })
            .collect()
    }

    /// The parallel cold build writes the bytes the sequential build writes, and answers
    /// the same, for a full build and for one that extends cached timelines.
    #[test]
    fn a_parallel_timeline_build_writes_the_sequential_bytes() {
        let scratch = Scratch::new("parallel-timelines");
        let paths = [
            ".akr/records/a.akr",
            ".akr/records/b.akr",
            ".akr/records/c.akr",
        ];
        let mut step = 0;
        let mut advance = |scratch: &Scratch, commits: usize| {
            for _ in 0..commits {
                step += 1;
                for (index, path) in paths.iter().enumerate() {
                    if (step + index) % 3 == 0 {
                        continue;
                    }
                    let text = if step == 7 && index == 1 {
                        "akr 0.1\nproject fixtures\n\nrecord {{{\n".to_owned()
                    } else {
                        ledger_text(2 + step / 3 + index, step % 5, step)
                    };
                    scratch.write(path, &text);
                }
                scratch.commit(&format!("step {step}"));
            }
        };
        advance(&scratch, 18);
        let serial_dir = scratch.0.join("serial-cache");
        let parallel_dir = scratch.0.join("parallel-cache");
        let one = Pool { fetch: 1, parse: 1 };
        let many = Pool { fetch: 4, parse: 6 };
        for round in 0..2 {
            let build = |dir: &Path, pool: Pool| {
                let repository = Repository::open(&scratch.0).expect("opens");
                repository.prime_commits_touching_dag(paths);
                let cache = crate::cache::FactCache::new(dir);
                timelines_with(&repository, &paths, &cache, pool)
            };
            let serial = build(&serial_dir, one);
            let parallel = build(&parallel_dir, many);
            assert_eq!(parallel, serial, "round {round}");
            assert!(serial.values().all(|t| matches!(t, Ok(Some(_)))));
            assert_eq!(
                entries(&parallel_dir),
                entries(&serial_dir),
                "round {round}"
            );
            // The second round extends what the first one cached.
            advance(&scratch, 5);
        }
        let _ = std::fs::remove_dir_all(&scratch.0);
    }

    /// `parallel_map` returns what the sequential map returns, in item order.
    #[test]
    fn parallel_map_keeps_item_order() {
        let items: Vec<usize> = (0..1000).rev().collect();
        let square = |n: &usize| n * n;
        let expected: Vec<usize> = items.iter().map(square).collect();
        for workers in [0, 1, 2, 7, 64] {
            assert_eq!(parallel_map(&items, workers, square), expected, "{workers}");
        }
    }

    /// Every `DEFINITION_SCHEMA` there has been, oldest first, with the digest of the
    /// definitional output under it (see [`definitional_digest`]). Append, never edit: a
    /// line is how a later reader knows which output each schema number stood for.
    const DEFINITION_GOLDEN: &[(u32, &str)] = &[(
        1,
        "e49e1875e4319e0e5aff6a29e6a498d87359876996022f79ed5f8ea4ec570c7a",
    )];

    /// Every `.akr` file under `dir`, recursively, by path relative to `base`.
    fn akr_files(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        let mut listing: Vec<PathBuf> = std::fs::read_dir(dir)
            .expect("readable fixture directory")
            .map(|entry| entry.expect("entry").path())
            .collect();
        listing.sort();
        for path in listing {
            if path.is_dir() {
                akr_files(base, &path, out);
                continue;
            }
            if path.extension().is_none_or(|ext| ext != "akr") {
                continue;
            }
            let relative = path.strip_prefix(base).expect("under base");
            let name = relative.to_string_lossy().replace('\\', "/");
            out.insert(name, std::fs::read_to_string(&path).expect("utf-8 fixture"));
        }
    }

    /// Everything a [`crate::cache::Schema::Definition`] entry holds, computed by the code
    /// as it stands, over inputs that do not change with it:
    ///
    /// - each fixture's and the exemplar's per-key revision -> definitional-hash maps,
    ///   which run the parser, the canonical formatter, bookkeeping removal, the content
    ///   hash and logical-key parsing — exactly what a `history-dag` entry keeps;
    /// - those maps laid end to end as one file's history and rendered as a `history-dag`
    ///   entry, which covers the run encoding and the entry format;
    /// - the V-105 source hits of a fixed set of needles over a fixed tree, which is what
    ///   a `source-hits` entry keeps.
    fn definitional_output() -> String {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files = BTreeMap::new();
        akr_files(&root, &root.join("fixtures"), &mut files);
        akr_files(&root, &root.join("spec"), &mut files);
        assert!(files.len() > 50, "the fixture corpus is where it was");
        assert!(files.contains_key("spec/exemplar.akr"));

        let mut out = String::new();
        let mut maps = Vec::new();
        for (name, text) in &files {
            let map = version_maps(Some(&Some(text.clone())));
            out.push_str(&format!("file {name}\n"));
            for (key, revisions) in &map {
                for (revision, hash) in revisions {
                    out.push_str(&format!("{key} {revision} {}\n", hash.0));
                }
            }
            maps.push(map);
        }
        let commits: Vec<Commit> = (0..maps.len())
            .map(|at| Commit::new(&format!("{at:040x}")).expect("hex id"))
            .collect();
        let parents: Vec<Vec<usize>> = (0..maps.len())
            .map(|at| {
                if at + 1 < maps.len() {
                    vec![at + 1]
                } else {
                    Vec::new()
                }
            })
            .collect();
        out.push_str(&Timeline::build("golden.akr", commits, parents, &maps).render());

        let scratch = Scratch::new("definition-golden");
        scratch.write("src/lib.rs", "fn alpha_test() {}\nfn beta_case_two() {}\n");
        scratch.write("tests/it.rs", "#[test]\nfn gamma() { alpha_test(); }\n");
        scratch.write("data/dump.json", "{\"delta_only_in_json\": 1}\n");
        scratch.write(".akr/records/a.akr", "epsilon_only_in_ledger\n");
        scratch.write("docs/generated/V.md", "zeta_only_in_views\n");
        scratch.write("notes.txt", "eta_only_in_text\n");
        scratch.commit("tree");
        let repository = Repository::open(&scratch.0).expect("opens");
        let head = repository.head().expect("head");
        let needles = [
            "alpha_test",
            "beta_case",
            "case_two",
            "gamma",
            "delta_only_in_json",
            "epsilon_only_in_ledger",
            "zeta_only_in_views",
            "eta_only_in_text",
            "missing",
            "_",
            "123",
            "has space",
            "lpha",
        ];
        let hits = repository
            .tracked_source_hits(&head, needles, None)
            .expect("hits");
        for needle in hits {
            out.push_str(&format!("hit {needle}\n"));
        }
        let _ = std::fs::remove_dir_all(&scratch.0);
        out
    }

    /// The digest a [`DEFINITION_GOLDEN`] line records: the output and the schema number
    /// it is pinned under, together, so a line cannot be refreshed without choosing one.
    fn definitional_digest(schema: u32, output: &str) -> String {
        crate::hash::sha256_hex(format!("definition schema {schema}\n{output}").as_bytes())
    }

    /// `DEFINITION_SCHEMA` moves whenever what a definitional cache entry holds does.
    ///
    /// Those entries are kept across releases, and an entry is trusted when its ids and
    /// its schema match. So if the parser, the formatter, the definitional hash or the
    /// source-hit rules change what an entry would say and the schema stays put, every
    /// workspace with a warm cache silently serves the old answer: a wrong `last_change`,
    /// a wrong V-105 verdict. This test recomputes that output and fails until the schema
    /// is bumped. The digest it asks for is pinned to the next schema number, so the only
    /// way to make it pass again is to bump the constant.
    #[test]
    fn definition_schema_matches_the_definitional_output() {
        let schema = crate::cache::DEFINITION_SCHEMA;
        let numbers: Vec<u32> = DEFINITION_GOLDEN.iter().map(|(n, _)| *n).collect();
        assert!(
            numbers.windows(2).all(|pair| pair[0] < pair[1]),
            "DEFINITION_GOLDEN must list schema numbers in increasing order: {numbers:?}"
        );
        let output = definitional_output();
        let next = schema + 1;
        let instruction = format!(
            "bump DEFINITION_SCHEMA in crates/akr-core/src/cache.rs to {next} and append \
             ({next}, \"{}\") to DEFINITION_GOLDEN in crates/akr-core/src/git/mod.rs",
            definitional_digest(next, &output)
        );
        let Some((newest, recorded)) = DEFINITION_GOLDEN.last() else {
            panic!("DEFINITION_GOLDEN is empty: {instruction}");
        };
        assert_eq!(
            *newest, schema,
            "DEFINITION_SCHEMA is {schema} but the newest DEFINITION_GOLDEN line is for \
             {newest}: every schema needs its line, appended after the others"
        );
        assert!(
            *recorded == definitional_digest(schema, &output),
            "The definitional output moved: the parser, formatter, definitional hash, key \
             parsing, timeline encoding or source-hit rules now give different answers \
             over fixtures/ and spec/. Cached history-dag and source-hits entries written \
             under schema {schema} would be served as wrong answers. To make every \
             workspace recompute them, {instruction}. (A fixture added or edited moves \
             this output too; the bump is then harmless and still required.)"
        );
    }

    /// One long-lived `cat-file --batch` answers every read exactly as `file_at` does:
    /// blobs far larger than a pipe, CRLF and non-ASCII text, an empty file, a deleted
    /// path, a directory, a path that never existed and a commit git does not have, asked
    /// in an interleaved order and twice over. On a thread with a deadline, so a protocol
    /// slip that deadlocks fails the test instead of hanging it.
    #[test]
    fn a_version_reader_reads_as_file_at_does() {
        let scratch = Scratch::new("version-reader");
        let big: String = (0..120_000).map(|n| format!("line {n}\n")).collect();
        scratch.write("big.txt", &big);
        scratch.write("dir/crlf.txt", "one\r\ntwo\r\n");
        scratch.write("dir/utf8.txt", "caf\u{e9} \u{2014}\n");
        scratch.write("empty.txt", "");
        scratch.commit("one");
        scratch.write("big.txt", &format!("{big}tail\n"));
        std::fs::remove_file(scratch.0.join("empty.txt")).expect("remove");
        scratch.commit("two");
        let root = scratch.0.clone();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let repository = Repository::open(&root).expect("opens");
            let mut commits = repository.commits_touching("big.txt").expect("history");
            commits.push(Commit::new("0123456789abcdef0123456789abcdef01234567").expect("id"));
            let paths = [
                "big.txt",
                "dir/crlf.txt",
                "dir/utf8.txt",
                "empty.txt",
                "dir",
                "never/there.txt",
            ];
            let mut reader = VersionReader::new(&repository);
            for _ in 0..2 {
                for path in paths {
                    for commit in &commits {
                        let read = reader.file_at(commit, path).expect("reader");
                        let fresh = Repository::open(&root).expect("opens");
                        let reference = fresh.file_at(commit, path).expect("file_at");
                        assert_eq!(read, reference, "{path} at {commit}");
                    }
                }
            }
            assert!(
                reader.child.is_some() && !reader.broken,
                "the child answered"
            );
            let _ = done.send(());
        });
        finished
            .recv_timeout(std::time::Duration::from_secs(120))
            .expect("the reader finished: no deadlock");
        let _ = std::fs::remove_dir_all(&scratch.0);
    }
}
