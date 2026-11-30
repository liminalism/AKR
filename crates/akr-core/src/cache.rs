//! Build facts memoised on git object ids, in `.akr/cache/facts/`.
//!
//! Some of what a build derives is a pure function of git objects: a record's last
//! definitional change is fixed by the commits that touched its file, and whether a test
//! name occurs in tracked source is fixed by the trees that hold that source. Git objects
//! are immutable and named by their content, so an answer stored under the ids it was
//! computed from is the answer for as long as those ids are asked about. Re-deriving them
//! on every invocation is what made one `akr get` on SYS cost ten seconds: three hundred
//! megabytes of historical ledger text, fetched and parsed again for every command.
//!
//! # What this is not (D-019)
//!
//! Authoritative. Like the index, it is never committed, always rebuildable, and read by
//! nothing outside this crate; deleting it costs one slow build and changes no output.
//! Every entry carries the ids it was computed from and is used only when those match
//! exactly, so a stale entry is a miss, never a wrong answer. Writes are best effort and
//! atomic (a temporary file renamed into place): a read-only checkout or two concurrent
//! builds lose speed, not correctness.
//!
//! # Versioning, per entry
//!
//! An entry is also only as good as the code that computed it, and that code is of two
//! kinds, each stamped in the entry's first line by its [`Schema`]:
//!
//! - [`Schema::Git`]: what git printed, parsed — the paths each commit touched, the
//!   commits touching a path, the paths a merge changed against a parent. These depend on
//!   the git invocation and on how its output is read, so they carry [`GIT_FORMAT`], which
//!   changes with either. A release that changes neither keeps them.
//! - [`Schema::Definition`]: answers that run AKR's own parser, formatter, definitional
//!   hash or source-hit rules over git's objects — the per-file history timelines and the
//!   V-105 source hits. Those rules move between releases, and a timeline computed by one
//!   parser is a wrong answer under another, so they carry [`DEFINITION_SCHEMA`]. It is
//!   bumped by hand, and a golden test over `fixtures/` and `spec/exemplar.akr`
//!   (`git::tests::definition_schema_matches_the_definitional_output`) fails, saying to
//!   bump it, whenever that output moves.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The format of every [`Schema::Git`] entry. Change it when a git invocation whose output
/// an entry keeps, or the way that output is read or written, changes.
pub(crate) const GIT_FORMAT: u32 = 1;

/// The schema of every [`Schema::Definition`] entry. Bump it whenever the parser, the
/// canonical formatter, the definitional hash, logical-key parsing or the V-105 source-hit
/// rules change what an entry would hold; the golden test that guards it says when.
pub(crate) const DEFINITION_SCHEMA: u32 = 1;

/// What an entry's answer depends on besides the git ids it is keyed by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Schema {
    /// Only git's output: survives releases that keep [`GIT_FORMAT`].
    Git,
    /// AKR's own reading of git's objects: survives releases that keep
    /// [`DEFINITION_SCHEMA`].
    Definition,
}

impl Schema {
    /// The entry's first line. Anything else there — another schema, another number, the
    /// tool-version stamp entries carried before — reads as a miss.
    fn header(self) -> String {
        match self {
            Self::Git => format!("akr-facts git {GIT_FORMAT}"),
            Self::Definition => format!("akr-facts definition {DEFINITION_SCHEMA}"),
        }
    }
}

/// Tells apart the temporary files of writes in flight in this process.
static WRITES: AtomicU64 = AtomicU64::new(0);

/// The facts directory of one workspace.
#[derive(Debug, Clone)]
pub struct FactCache {
    dir: PathBuf,
}

impl FactCache {
    /// The cache under a workspace's `.akr` directory.
    #[must_use]
    pub fn new(akr_dir: &Path) -> Self {
        Self {
            dir: akr_dir.join("cache").join("facts"),
        }
    }

    /// An entry's body, when one exists and was written under `schema` as it stands.
    pub(crate) fn read(&self, name: &str, schema: Schema) -> Option<String> {
        let text = std::fs::read_to_string(self.dir.join(name)).ok()?;
        let (header, body) = text.split_once('\n')?;
        (header == schema.header()).then(|| body.to_owned())
    }

    /// Replaces an entry. Silent on failure: the next build recomputes.
    pub(crate) fn write(&self, name: &str, schema: Schema, body: &str) {
        if std::fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        // Process id and a counter: two threads of one build writing at once must not
        // share a temporary file any more than two builds may.
        let temporary = self.dir.join(format!(
            ".{name}.{}.{}.tmp",
            std::process::id(),
            WRITES.fetch_add(1, Ordering::Relaxed)
        ));
        if std::fs::write(&temporary, format!("{}\n{body}", schema.header())).is_err() {
            let _ = std::fs::remove_file(&temporary);
            return;
        }
        if std::fs::rename(&temporary, self.dir.join(name)).is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
    }
}
