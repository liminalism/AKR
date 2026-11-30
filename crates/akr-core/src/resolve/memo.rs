//! A per-process memo of what loading one `.akr` file produces.
//!
//! A long-lived host — the MCP server — loads the whole workspace on every call, and every
//! load used to read, parse, lower, format and hash every file again: on a large ledger
//! that was most of a warm call, repeated over files nothing had touched. This memo keeps
//! each file's results and hands them back while the file is unchanged.
//!
//! # Invalidation key
//!
//! An entry answers for a file only when all three of these match the load in progress:
//!
//! - the file's **path**, relative to its workspace root, inside a memo group keyed by the
//!   workspace's root and `.akr` directory;
//! - the **[`FileId`]** this load assigns it, because the parse embeds the id in every span
//!   and diagnostic it produces;
//! - the file's **raw bytes**, compared in full against what was just read from disk.
//!
//! It misses on any byte change, whatever its length; on a file added or removed earlier
//! in sorted order, which shifts the ids of every file after it; on a workspace it has not
//! seen or has evicted; and always when the memo is disabled. It is never keyed on a
//! modification time or a length: a same-length edit within one timestamp tick defeated
//! such a stamp. Every load reads every file, so another process's write is seen by the
//! next load, and the memo can change what a load costs but never what it returns.
//!
//! # Bounds
//!
//! A load replaces its group's entries with exactly the files it read, so a file removed
//! from the workspace is dropped by the next load. At most [`MAX_WORKSPACES`] groups are
//! kept, the least recently loaded evicted first.
//!
//! # Locking
//!
//! The mutex is held only to clone or replace `Arc`s. Reading, parsing, formatting,
//! hashing and comparing bytes all happen outside it.

use super::source::FileSpans;
use crate::diagnostics::{Diagnostic, FileId};
use crate::model::{ContentHash, Project, Record, RevisionId};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// How many workspaces the memo keeps at once.
pub const MAX_WORKSPACES: usize = 8;

/// Every key's revision -> definitional-hash map in one file version, as
/// [`crate::git`] computes it for D-029.
pub(crate) type DefinitionalMaps = BTreeMap<String, BTreeMap<u32, ContentHash>>;

/// What stage B produced for one file that parsed.
#[derive(Debug)]
pub(crate) struct LoweredFile {
    pub(crate) records: Vec<Record>,
    pub(crate) project: Option<Project>,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

/// One record's content hash, and where its canonical text can be produced from again.
#[derive(Debug)]
pub(crate) struct RecordHash {
    pub(crate) id: RevisionId,
    pub(crate) hash: ContentHash,
    /// The record's index among the parsed file's items.
    pub(crate) item: usize,
}

/// Everything loading one file produces, and the key it was produced under.
///
/// The canonical texts themselves are not kept: their hashes are what the resolver and
/// the lock need, and the few callers that want a text re-derive it from the source
/// ([`super::CanonicalIndex`]). Keeping them cost as much memory again as the sources.
#[derive(Debug)]
pub(crate) struct FileEntry {
    pub(crate) file_id: FileId,
    /// The bytes read from disk: the comparison half of the key.
    pub(crate) bytes: Vec<u8>,
    /// Whether `bytes` is valid UTF-8, so the text the parser saw is `bytes` itself.
    pub(crate) lossless: bool,
    pub(crate) parse_diagnostics: Vec<Diagnostic>,
    /// `None` when the file did not parse, as `lower_all` never sees such a file.
    pub(crate) lowered: Option<LoweredFile>,
    pub(crate) spans: Arc<FileSpans>,
    pub(crate) hashes: Vec<RecordHash>,
    pub(crate) source_hash: ContentHash,
    /// Records in the parse, lowered or not, which is what [`super::SourceFile`] counts.
    pub(crate) records: u32,
    /// Computed on first use by [`definitional_maps`]: a pure function of the text.
    pub(crate) definitional: OnceLock<Arc<DefinitionalMaps>>,
}

impl FileEntry {
    /// Whether this entry is what loading `bytes` as `file_id` would produce.
    pub(crate) fn answers_for(&self, file_id: FileId, bytes: &[u8]) -> bool {
        self.file_id == file_id && self.bytes == bytes
    }

    /// Whether `text` is exactly the text this entry was parsed from.
    fn holds_text(&self, text: &str) -> bool {
        self.lossless && self.bytes == text.as_bytes()
    }
}

/// One workspace's entries.
#[derive(Debug)]
struct Group {
    root: PathBuf,
    akr_dir: PathBuf,
    files: BTreeMap<String, Arc<FileEntry>>,
    used: u64,
}

#[derive(Debug, Default)]
struct State {
    groups: Vec<Group>,
    clock: u64,
}

/// Per-file load results, shared between the loads of one process.
///
/// [`SourceMemo::global`] is the one [`super::load_workspace`] uses, and it is disabled
/// until [`enable_process_memo`] is called: a one-shot command would only pay to fill it.
#[derive(Debug)]
pub struct SourceMemo {
    enabled: AtomicBool,
    state: Mutex<State>,
    hits: AtomicU64,
    misses: AtomicU64,
}

static GLOBAL: SourceMemo = SourceMemo::with_enabled(false);

/// Turns on the process-wide memo [`super::load_workspace`] consults.
///
/// For a host that loads the same workspaces repeatedly, the MCP server. Idempotent.
pub fn enable_process_memo() {
    GLOBAL.enabled.store(true, Ordering::Relaxed);
}

impl Default for SourceMemo {
    fn default() -> Self {
        Self::new()
    }
}

impl SourceMemo {
    /// An empty, enabled memo, for a caller that wants its own.
    #[must_use]
    pub const fn new() -> Self {
        Self::with_enabled(true)
    }

    const fn with_enabled(enabled: bool) -> Self {
        Self {
            enabled: AtomicBool::new(enabled),
            state: Mutex::new(State {
                groups: Vec::new(),
                clock: 0,
            }),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    /// The process-wide memo.
    #[must_use]
    pub fn global() -> &'static Self {
        &GLOBAL
    }

    /// Files served from the memo, and files loaded afresh, since this memo was created.
    #[must_use]
    pub fn counts(&self) -> (u64, u64) {
        (
            self.hits.load(Ordering::Relaxed),
            self.misses.load(Ordering::Relaxed),
        )
    }

    /// How many files the memo holds, over every workspace.
    #[must_use]
    pub fn len(&self) -> usize {
        self.locked().groups.iter().map(|g| g.files.len()).sum()
    }

    /// Whether the memo holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub(crate) fn record(&self, hit: bool) {
        let counter = if hit { &self.hits } else { &self.misses };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    fn locked(&self) -> std::sync::MutexGuard<'_, State> {
        // A panic elsewhere while holding the lock left at worst a stale map of `Arc`s,
        // each of which is still checked against the bytes before use.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The entries last stored for a workspace; empty when disabled or unknown.
    pub(crate) fn files(&self, root: &Path, akr_dir: &Path) -> BTreeMap<String, Arc<FileEntry>> {
        if !self.enabled() {
            return BTreeMap::new();
        }
        let state = self.locked();
        state
            .groups
            .iter()
            .find(|group| group.root == root && group.akr_dir == akr_dir)
            .map(|group| group.files.clone())
            .unwrap_or_default()
    }

    /// Makes `files` the workspace's entries, dropping any file it no longer has.
    pub(crate) fn replace(
        &self,
        root: &Path,
        akr_dir: &Path,
        files: BTreeMap<String, Arc<FileEntry>>,
    ) {
        if !self.enabled() {
            return;
        }
        let mut state = self.locked();
        state.clock += 1;
        let used = state.clock;
        if let Some(group) = state
            .groups
            .iter_mut()
            .find(|group| group.root == root && group.akr_dir == akr_dir)
        {
            group.files = files;
            group.used = used;
            return;
        }
        state.groups.push(Group {
            root: root.to_path_buf(),
            akr_dir: akr_dir.to_path_buf(),
            files,
            used,
        });
        while state.groups.len() > MAX_WORKSPACES {
            let Some(oldest) = (0..state.groups.len()).min_by_key(|at| state.groups[*at].used)
            else {
                break;
            };
            state.groups.remove(oldest);
        }
    }

    /// Entries that may hold `text`: same length, compared in full by the caller.
    fn candidates(&self, text: &str) -> Vec<Arc<FileEntry>> {
        if !self.enabled() {
            return Vec::new();
        }
        let state = self.locked();
        state
            .groups
            .iter()
            .flat_map(|group| group.files.values())
            .filter(|entry| entry.bytes.len() == text.len())
            .cloned()
            .collect()
    }
}

/// The definitional maps of `text`, from the global memo when an entry holds exactly this
/// text, and from `compute` otherwise.
///
/// Keyed on the full text alone, with no path or id: the maps are a pure function of it.
/// A miss computes without storing, so a text no load has seen costs what it always did.
pub(crate) fn definitional_maps(
    text: &str,
    compute: impl FnOnce() -> DefinitionalMaps,
) -> Arc<DefinitionalMaps> {
    let entry = GLOBAL
        .candidates(text)
        .into_iter()
        .find(|entry| entry.holds_text(text));
    let Some(entry) = entry else {
        return Arc::new(compute());
    };
    if let Some(maps) = entry.definitional.get() {
        return Arc::clone(maps);
    }
    let maps = Arc::new(compute());
    // Another thread may have set it meanwhile; both computed the same function of the
    // same text, so either value is the answer.
    let _ = entry.definitional.set(Arc::clone(&maps));
    maps
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn maps(marker: u32) -> DefinitionalMaps {
        let mut map = BTreeMap::new();
        map.insert(marker, ContentHash(format!("sha256:{marker:064}")));
        BTreeMap::from([("k".to_owned(), map)])
    }

    /// The text-keyed lookup `git::working_maps` relies on serves only the exact text.
    #[test]
    fn definitional_maps_are_served_only_for_the_exact_text_loaded() {
        enable_process_memo();
        let root = std::env::temp_dir().join(format!("akr-memo-unit-{}", std::process::id()));
        let akr_dir = root.join(".akr");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&akr_dir).expect("create");
        let text = "akr 0.1\nproject unit\n\n# a memo probe, unique to this test 7f3a\n";
        std::fs::write(akr_dir.join("project.akr"), text).expect("write");
        super::super::load_workspace(&root, &akr_dir).expect("loads");

        let computed = Cell::new(0);
        let compute = |marker| {
            computed.set(computed.get() + 1);
            maps(marker)
        };
        assert_eq!(*definitional_maps(text, || compute(1)), maps(1));
        assert_eq!(*definitional_maps(text, || compute(2)), maps(1), "served");
        assert_eq!(computed.get(), 1);

        // Same length, different bytes: computed, and never stored against the entry.
        let other = text.replace("7f3a", "7f3b");
        assert_eq!(other.len(), text.len());
        assert_eq!(*definitional_maps(&other, || compute(3)), maps(3));
        assert_eq!(*definitional_maps(&other, || compute(4)), maps(4));
        assert_eq!(computed.get(), 3);
        let _ = std::fs::remove_dir_all(&root);
    }
}
