//! Loading a workspace from disk: files in, ledger and build inputs out.
//!
//! This is the front half of `akr build` steps 4–7 (`docs/06-compiler-pipeline.md` §13):
//! discover the sources by a sorted walk, hash their raw bytes, parse, lower, and produce
//! the [`BuildInputs`] the resolver needs.
//!
//! # Canonical text and the content hash
//!
//! `spec/schema/akr-lock.md` §3.3 defines the revision content hash over "the canonically
//! formatted text of that record alone". [`canonical_record_text`] produces exactly that
//! by handing one record at a time to the phase P2 formatter and taking what it emits,
//! which keeps this module out of the business of knowing how a record is written.

use super::memo::{FileEntry, LoweredFile, RecordHash, SourceMemo};
use super::{BuildInputs, SourceFile};
use crate::diagnostics::{Diagnostic, FileId, SlotRef, SourceMap, Span, Subject};
use crate::hash::{content_hash, source_file_hash};
use crate::model::{
    ContentSlot, Ledger, LogicalKey, Project, Record, Relation, RevisionId, Segment,
};
use crate::syntax::cst::{BodyItem, File, Item, Value};
use crate::syntax::{format, lower::lower_file, parse};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::{fs, io};

/// Maps a diagnostic [`Subject`] to the span of the thing it names.
///
/// This is the P2/P3 join: the validation rules produce subject-bearing diagnostics with
/// no spans, because a rule reasons about records rather than about bytes, and the CST
/// knows where each record sits. Filling [`Label::span`](crate::diagnostics::Label) needs
/// exactly this table and nothing else, and building it during loading costs one pass
/// over the CST the parser already produced.
///
/// Held per file, in load order, and shared with the load memo rather than merged into
/// one map per load: the first file that knows a subject answers for it, which is what
/// inserting every file's spans into one map, first writer winning, used to give.
#[derive(Debug, Clone, Default)]
pub struct SpanIndex {
    files: Vec<Arc<FileSpans>>,
}

/// One file's spans, grouped by revision.
///
/// One key per record rather than one per slot: the memo keeps these for every file, and
/// a revision identifier repeated for each of a record's slots was most of their size.
pub(crate) type FileSpans = BTreeMap<RevisionId, RecordSpans>;

/// The spans of one revision: its header, then each slot and block in written order.
#[derive(Debug)]
pub(crate) struct RecordSpans {
    header: Span,
    /// Possibly repeated; the first occurrence of a slot answers for it.
    slots: Vec<(SlotRef, Span)>,
}

impl SpanIndex {
    /// The span of a subject, if the index has one.
    #[must_use]
    pub fn get(&self, subject: &Subject) -> Option<Span> {
        self.exact(subject).or_else(|| match subject {
            // A slot the index does not know falls back to its record, which is always
            // better than no location at all.
            Subject::Slot(id, _) => self.exact(&Subject::Revision(id.clone())),
            _ => None,
        })
    }

    fn exact(&self, subject: &Subject) -> Option<Span> {
        let (id, slot) = match subject {
            Subject::Revision(id) => (id, None),
            Subject::Slot(id, slot) => (id, Some(slot)),
            _ => return None,
        };
        self.files.iter().find_map(|spans| {
            let record = spans.get(id)?;
            let Some(slot) = slot else {
                return Some(record.header);
            };
            record
                .slots
                .iter()
                .find(|(written, _)| written == slot)
                .map(|(_, span)| *span)
        })
    }

    /// Attaches spans to a diagnostic and its notes, in place.
    pub fn attach(&self, diagnostic: &mut Diagnostic) {
        if diagnostic.primary.span.is_none() {
            diagnostic.primary.span = self.get(&diagnostic.primary.subject);
        }
        for note in &mut diagnostic.notes {
            if note.span.is_none() {
                note.span = self.get(&note.subject);
            }
        }
    }

    /// Attaches spans to every diagnostic in a slice.
    pub fn attach_all(&self, diagnostics: &mut [Diagnostic]) {
        for diagnostic in diagnostics {
            self.attach(diagnostic);
        }
    }
}

/// Where each revision's canonical text can be produced from: its file and item index.
///
/// The text itself is not held. The resolver and the lock need only its hash, which
/// loading computes, and the callers that show the text — `akr get --detail canonical`,
/// the review snapshot — re-derive it from the loaded source on demand. Holding every
/// record's canonical text per load cost as much memory again as the sources.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CanonicalIndex {
    at: BTreeMap<RevisionId, (FileId, usize)>,
}

impl CanonicalIndex {
    /// The canonical text of one revision, from the source it was loaded from.
    ///
    /// Where a revision identifier occurs more than once, the last occurrence in load
    /// order answers, as it did when every text was kept in a map.
    #[must_use]
    pub fn text(&self, id: &RevisionId, sources: &SourceMap) -> Option<String> {
        let (file, item) = self.at.get(id)?;
        let parsed = parse(&sources.get(*file)?.text, *file).file?;
        canonical_record_text(&parsed, *item)
    }

    /// The canonical text of every revision `wanted` accepts, parsing each source file
    /// that holds one once.
    #[must_use]
    pub fn texts(
        &self,
        sources: &SourceMap,
        wanted: impl Fn(&RevisionId) -> bool,
    ) -> BTreeMap<RevisionId, String> {
        let mut by_file: BTreeMap<FileId, Vec<(&RevisionId, usize)>> = BTreeMap::new();
        for (id, (file, item)) in self.at.iter().filter(|(id, _)| wanted(id)) {
            by_file.entry(*file).or_default().push((id, *item));
        }
        let mut out = BTreeMap::new();
        for (file, wanted) in by_file {
            let Some(source) = sources.get(file) else {
                continue;
            };
            let Some(parsed) = parse(&source.text, file).file else {
                continue;
            };
            for (id, item) in wanted {
                if let Some(text) = canonical_record_text(&parsed, item) {
                    out.insert(id.clone(), text);
                }
            }
        }
        out
    }
}

/// A workspace read from disk.
#[derive(Debug)]
pub struct Workspace {
    /// The ledger, with every record tagged with the file it came from (V-003).
    pub ledger: Ledger,
    /// Build inputs: sources, their raw-byte hashes, and a content hash per revision.
    ///
    /// [`BuildInputs::canonical_text`] is left empty; [`Self::canonical`] produces a text
    /// on demand.
    pub inputs: BuildInputs,
    /// Diagnostics from stages A and B.
    pub diagnostics: Vec<Diagnostic>,
    /// The `akr.lock` text, if the workspace has one.
    pub lock_text: Option<String>,
    /// Every file, for rendering diagnostics.
    pub sources: SourceMap,
    /// Subject-to-span, for attaching locations to rule diagnostics.
    pub spans: SpanIndex,
    /// Where each revision's canonical text comes from.
    pub canonical: CanonicalIndex,
}

/// Reads every `.akr` source under an `.akr/` directory.
///
/// Discovery is a recursive walk whose entries are sorted by full path with a plain byte
/// comparison, so file order is the same on every filesystem
/// (`docs/06-compiler-pipeline.md` §3). `akr.lock` is read but is not a source: it is not
/// hashed into the source graph and it contributes no records.
///
/// `root` is the repository root; `akr_dir` is the `.akr` directory beneath it. Paths in
/// the returned [`SourceFile`]s are relative to `root` with forward slashes, which is the
/// form the lock records.
///
/// Consults [`SourceMemo::global`], which does nothing until a long-lived host enables it.
///
/// # Errors
/// Returns any I/O error from walking or reading.
pub fn load_workspace(root: &Path, akr_dir: &Path) -> io::Result<Workspace> {
    load_workspace_with(root, akr_dir, SourceMemo::global())
}

/// [`load_workspace`] against a given memo.
///
/// Every file is read from disk on every call; the memo spares only the parsing,
/// lowering, formatting and hashing of a file whose bytes and id it has already seen (the
/// key is described in [`super::memo`]). The result is the same with or without it.
///
/// # Errors
/// Returns any I/O error from walking or reading.
pub fn load_workspace_with(
    root: &Path,
    akr_dir: &Path,
    memo: &SourceMemo,
) -> io::Result<Workspace> {
    let mut paths = Vec::new();
    collect_akr_files(akr_dir, akr_dir, &mut paths)?;
    paths.sort();

    let known = memo.files(root, akr_dir);
    let mut current = BTreeMap::new();
    let mut assembly = Assembly::default();
    for path in &paths {
        let bytes = fs::read(path)?;
        let relative = relative_slash(root, path);
        if path.file_name().is_some_and(|n| n == "akr.lock") {
            assembly.lock_text = Some(String::from_utf8_lossy(&bytes).into_owned());
            continue;
        }

        let file_id = assembly
            .source_map
            .add(&relative, &String::from_utf8_lossy(&bytes));
        let previous = known.get(&relative);
        let hit = previous.is_some_and(|entry| entry.answers_for(file_id, &bytes));
        if memo.enabled() {
            memo.record(hit);
        }
        let entry = match previous {
            Some(entry) if hit => Arc::clone(entry),
            _ => Arc::new(load_file(&relative, file_id, bytes, previous)),
        };
        if memo.enabled() {
            current.insert(relative.clone(), Arc::clone(&entry));
        }
        assembly.add(relative, entry);
    }
    memo.replace(root, akr_dir, current);
    Ok(assembly.finish(root))
}

/// Parses, lowers, formats and hashes one file: everything the memo keeps for it.
///
/// `previous` is the memo's last entry for the same path. Only its definitional maps are
/// carried over, and only when the bytes are identical, since they depend on nothing
/// else: a file added earlier in sorted order shifts this one's id without changing it.
fn load_file(
    relative: &str,
    file_id: FileId,
    bytes: Vec<u8>,
    previous: Option<&Arc<FileEntry>>,
) -> FileEntry {
    let text = String::from_utf8_lossy(&bytes);
    let lossless = matches!(text, std::borrow::Cow::Borrowed(_));
    let parsed = parse(&text, file_id);
    drop(text);

    let mut spans = BTreeMap::new();
    let mut hashes = Vec::new();
    let mut records = 0u32;
    if let Some(file) = &parsed.file {
        for (at, item) in file.items.iter().enumerate() {
            let Item::Record(record) = item else {
                continue;
            };
            records += 1;
            index_record_spans(&mut spans, record);
            let Ok(key) = LogicalKey::parse(&record.key) else {
                continue;
            };
            if let Some(canonical) = canonical_record_text(file, at) {
                hashes.push(RecordHash {
                    id: RevisionId::new(key, record.revision),
                    hash: content_hash(&canonical),
                    item: at,
                });
            }
        }
    }
    let lowered = parsed.file.as_ref().map(|file| {
        let lowered = lower_file(file, relative);
        LoweredFile {
            records: lowered.records,
            project: lowered.project,
            diagnostics: lowered.diagnostics,
        }
    });

    let definitional = OnceLock::new();
    if let Some(maps) = previous
        .filter(|entry| entry.bytes == bytes)
        .and_then(|entry| entry.definitional.get())
    {
        let _ = definitional.set(Arc::clone(maps));
    }
    FileEntry {
        file_id,
        source_hash: source_file_hash(&bytes),
        bytes,
        lossless,
        parse_diagnostics: parsed.diagnostics,
        lowered,
        spans: Arc::new(spans),
        hashes,
        records,
        definitional,
    }
}

/// A workspace being put together from its files' entries, in load order.
#[derive(Default)]
struct Assembly {
    sources: Vec<SourceFile>,
    project: Option<Project>,
    records: Vec<Record>,
    parse_diagnostics: Vec<Diagnostic>,
    lower_diagnostics: Vec<Diagnostic>,
    content_hashes: BTreeMap<RevisionId, crate::model::ContentHash>,
    canonical: CanonicalIndex,
    lock_text: Option<String>,
    source_map: SourceMap,
    spans: SpanIndex,
}

impl Assembly {
    /// Adds one file. Every collection keeps the order the single-pass loader gave it:
    /// parse diagnostics as files are read and lowering diagnostics after all of them, a
    /// later file overwriting a revision's hash, the first file's span winning.
    ///
    /// An entry the memo does not share — always, for a one-shot command — gives up its
    /// records and diagnostics rather than having them copied.
    fn add(&mut self, path: String, entry: Arc<FileEntry>) {
        self.spans.files.push(Arc::clone(&entry.spans));
        for record in &entry.hashes {
            self.content_hashes
                .insert(record.id.clone(), record.hash.clone());
            self.canonical
                .at
                .insert(record.id.clone(), (entry.file_id, record.item));
        }
        self.sources.push(SourceFile {
            path,
            hash: entry.source_hash.clone(),
            records: entry.records,
            byte_len: entry.bytes.len() as u64,
        });
        match Arc::try_unwrap(entry) {
            Ok(owned) => self.take(owned),
            Err(shared) => self.copy(&shared),
        }
    }

    fn take(&mut self, entry: FileEntry) {
        self.parse_diagnostics.extend(entry.parse_diagnostics);
        let Some(lowered) = entry.lowered else {
            return;
        };
        self.records.extend(lowered.records);
        if lowered.project.is_some() {
            self.project = lowered.project;
        }
        self.lower_diagnostics.extend(lowered.diagnostics);
    }

    fn copy(&mut self, entry: &FileEntry) {
        self.parse_diagnostics
            .extend(entry.parse_diagnostics.iter().cloned());
        let Some(lowered) = &entry.lowered else {
            return;
        };
        self.records.extend(lowered.records.iter().cloned());
        if let Some(project) = &lowered.project {
            self.project = Some(project.clone());
        }
        self.lower_diagnostics
            .extend(lowered.diagnostics.iter().cloned());
    }

    fn finish(self, root: &Path) -> Workspace {
        let mut ledger = Ledger::new(self.project.unwrap_or_default());
        ledger.extend(self.records);
        ledger.facts.scratch_kept = crate::scratch::kept_entries(root);
        let mut diagnostics = self.parse_diagnostics;
        diagnostics.extend(self.lower_diagnostics);
        Workspace {
            ledger,
            inputs: BuildInputs {
                sources: self.sources,
                content_hashes: self.content_hashes,
                ..BuildInputs::default()
            },
            diagnostics,
            lock_text: self.lock_text,
            sources: self.source_map,
            spans: self.spans,
            canonical: self.canonical,
        }
    }
}

/// A one-record file carrying `file`'s header, without cloning the records beside it.
///
/// The three projections below all render one record through the real formatter, and each
/// used to start from `file.clone()` and then throw every other record away. That made
/// loading a workspace quadratic in the records per file: the 78-record papercut ledger
/// deep-cloned 78 records seventy-eight times. Only the header fields are needed, and they
/// are four small values.
fn header_of(file: &File) -> File {
    File {
        leading: Vec::new(),
        keyword: file.keyword.clone(),
        version: file.version.clone(),
        blank_before_header: false,
        project: file.project.clone(),
        items: Vec::new(),
        trailing: Vec::new(),
        span: file.span,
    }
}

/// The canonical text of one record: from the `record` keyword through its closing brace,
/// with LF endings, no leading indentation, and a single trailing newline.
///
/// Produced by formatting a file that contains only that record and dropping the two
/// header lines. Using the real formatter rather than slicing the input is what makes the
/// hash stable across a reformat: text that was already canonical formats to itself, and
/// text that was not formats to the same canonical bytes as its reformatted twin.
///
/// Returns `None` if the index does not name a record.
#[must_use]
pub fn canonical_record_text(file: &File, index: usize) -> Option<String> {
    if !matches!(file.items.get(index), Some(Item::Record(_))) {
        return None;
    }
    let mut single = header_of(file);
    single.items = vec![file.items[index].clone()];

    let rendered = format(&single);
    let start = rendered.find("\nrecord ")? + 1;
    Some(rendered[start..].to_owned())
}

/// The canonical text of one record with lifecycle and completion bookkeeping removed,
/// for the D-029 "last *definitional* change" computation.
///
/// Drops the `state` and `note` slots and every `verified_by` slot, wherever they occur.
/// `akr complete` writes exactly these — `state` becomes `completed` and each satisfied
/// check gains a `verified_by` — and D-026's `note` is commentary. None of them redefine
/// what the record *requires*, so a change confined to them must not move the record's
/// last content change and strand the very evidence that closes it (D-016 / V-020). Only
/// [`last_change_of`](crate::git::last_change_of) hashes this projection; the D-015 seal
/// still hashes the whole [`canonical_record_text`].
///
/// Returns `None` if the index does not name a record.
#[must_use]
pub fn definitional_record_text(file: &File, index: usize) -> Option<String> {
    if !matches!(file.items.get(index), Some(Item::Record(_))) {
        return None;
    }
    let mut single = header_of(file);
    let mut item = file.items[index].clone();
    if let Item::Record(record) = &mut item {
        strip_bookkeeping(&mut record.body);
    }
    single.items = vec![item];

    let rendered = format(&single);
    let start = rendered.find("\nrecord ")? + 1;
    Some(rendered[start..].to_owned())
}

/// The same projection with the revision's own identity removed as well, for comparing a
/// record's definition *across* a revision boundary (D-038).
///
/// D-029 established that a change confined to lifecycle bookkeeping must not move a
/// record's last definitional change. It compares one revision with its earlier selves,
/// which is enough while a record is edited in place — and a sealed record cannot be
/// edited in place. Revising it is the only way to change it, and revision `n+1` did not
/// exist before the commit that wrote it, so its last definitional change is that commit
/// by construction and every citation it carries is instantly too old. Retargeting a
/// check at evidence that had already landed therefore un-satisfied it, with no way to
/// re-land a measurement that was still perfectly valid
/// (`jpegxl-rs.papercut.a-work-revision-that-cites-already-committed`).
///
/// Two things separate `n+1` from `n` whatever else changed: the revision number in the
/// header, and the `supersedes` edge back to `n` that `akr revise` writes. Both are the
/// mechanics of revising, not a redefinition, so both are removed here. A `supersedes`
/// pointing at some *other* key is a real editorial statement and stays. Everything D-029
/// keeps, this keeps: a changed `intent`, a changed check `statement` or `method`, a
/// changed `target` still moves the gate.
///
/// Returns `None` if the index does not name a record.
#[must_use]
pub fn revision_independent_definitional_text(file: &File, index: usize) -> Option<String> {
    let Some(Item::Record(subject)) = file.items.get(index) else {
        return None;
    };
    let self_reference = format!("{}/", subject.key);
    let mut single = header_of(file);
    let mut item = file.items[index].clone();
    if let Item::Record(record) = &mut item {
        strip_bookkeeping(&mut record.body);
        strip_self_supersession(&mut record.body, &self_reference);
        record.revision = 0;
    }
    single.items = vec![item];

    let rendered = format(&single);
    let start = rendered.find("\nrecord ")? + 1;
    Some(rendered[start..].to_owned())
}

/// Drops `supersedes` targets naming an earlier revision of this same key, and the slot
/// with them when nothing else is left in it.
fn strip_self_supersession(body: &mut Vec<BodyItem>, self_reference: &str) {
    for item in body.iter_mut() {
        let BodyItem::Slot(slot) = item else { continue };
        if slot.name != "supersedes" {
            continue;
        }
        if let Value::Array(targets, _) = &mut slot.value {
            targets.retain(
                |target| !matches!(target, Value::Ref(text, _) if text.starts_with(self_reference)),
            );
        }
    }
    body.retain(|item| {
        !matches!(item, BodyItem::Slot(slot) if slot.name == "supersedes"
            && matches!(&slot.value, Value::Array(targets, _) if targets.is_empty()))
    });
}

/// Removes `state`, `note` and `verified_by` slots from a body, recursing into blocks so a
/// check's `verified_by` inside an `acceptance` block is reached.
fn strip_bookkeeping(body: &mut Vec<BodyItem>) {
    body.retain(|item| !matches!(item, BodyItem::Slot(slot) if is_bookkeeping(&slot.name)));
    for item in body.iter_mut() {
        if let BodyItem::Block(block) = item {
            strip_bookkeeping(&mut block.body);
        }
    }
}

/// The slot names that are lifecycle or completion bookkeeping, never definition.
fn is_bookkeeping(name: &str) -> bool {
    // D-047 adds `trace` (appended reasoning) and D-048 `passed_at` (a check recording its
    // own pass): both are written while the work is done and neither changes what the
    // record requires.
    matches!(
        name,
        "state" | "note" | "verified_by" | "trace" | "passed_at"
    )
}

/// Indexes the spans of one record: the revision itself, then each slot and block.
///
/// The revision's span is its **header line**, not its whole body: a caret under fifty
/// lines of record is not a location, it is a shrug. Slots and blocks get their own
/// spans, so a diagnostic about `state` points at `state`.
fn index_record_spans(spans: &mut FileSpans, record: &crate::syntax::cst::Record) {
    let Ok(key) = LogicalKey::parse(&record.key) else {
        return;
    };
    let id = RevisionId::new(key, record.revision);

    // From `record` through the opening brace. Canonical form puts exactly `" {"` after
    // the kind (D-012), so the header ends two bytes past the kind word.
    let header = Span {
        file: record.span.file,
        start: record.span.start,
        end: record.kind_span.end.saturating_add(2).min(record.span.end),
    };
    // A revision written twice in one file keeps its first header. Its later slots are
    // appended, and a lookup takes a slot's first occurrence, so the first record still
    // answers wherever both name the same slot.
    let spans = spans.entry(id).or_insert(RecordSpans {
        header,
        slots: Vec::new(),
    });

    for item in &record.body {
        let span = item.span();
        let slot = match item {
            crate::syntax::cst::BodyItem::Slot(slot) => slot_ref(&slot.name),
            crate::syntax::cst::BodyItem::Block(block) => match block.name.as_str() {
                "acceptance" => Some(SlotRef::Acceptance),
                "claim" => Segment::new(&block.head_text()).ok().map(SlotRef::Claim),
                "check" => Segment::new(&block.head_text()).ok().map(SlotRef::Check),
                _ => None,
            },
        };
        if let Some(slot) = slot {
            spans.slots.push((slot, span));
        }
    }
}

/// Maps a slot name to the [`SlotRef`] the rules use.
fn slot_ref(name: &str) -> Option<SlotRef> {
    Some(match name {
        "title" => SlotRef::Title,
        "state" => SlotRef::State,
        "scope" => SlotRef::Scope,
        "topic" => SlotRef::Topic,
        "retired_claims" => SlotRef::RetiredClaims,
        other => {
            if let Some(relation) = Relation::from_name(other) {
                SlotRef::Relation(relation)
            } else {
                SlotRef::Content(ContentSlot::from_name(other)?)
            }
        }
    })
}

/// Recursively collects `.akr` files, including `akr.lock`.
fn collect_akr_files(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .collect::<io::Result<Vec<_>>>()?
        .into_iter()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for entry in entries {
        // Private category is not a source, regardless of the extensions kept inside.
        // Skip before metadata or traversal so an unavailable private store is harmless.
        if dir == base
            && entry
                .file_name()
                .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("secrets"))
        {
            continue;
        }
        if entry.is_dir() {
            // The index cache is generated and never a source (D-019).
            if entry.file_name().is_some_and(|n| n == "cache") {
                continue;
            }
            collect_akr_files(&entry, base, out)?;
        } else if entry.extension().is_some_and(|e| e == "akr" || e == "lock") {
            out.push(entry);
        }
    }
    Ok(())
}

/// A repo-root-relative path with forward slashes, as the lock records them.
fn relative_slash(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The flat map every load used to build: one entry per subject, first writer wins.
    fn flat(files: &[&File]) -> BTreeMap<Subject, Span> {
        let mut out = BTreeMap::new();
        for file in files {
            for item in &file.items {
                let Item::Record(record) = item else { continue };
                let Ok(key) = LogicalKey::parse(&record.key) else {
                    continue;
                };
                let id = RevisionId::new(key, record.revision);
                let mut grouped = FileSpans::new();
                index_record_spans(&mut grouped, record);
                let header = grouped.get(&id).map(|spans| spans.header);
                out.entry(Subject::Revision(id.clone()))
                    .or_insert(header.expect("indexed"));
                for body in &record.body {
                    let slot = match body {
                        BodyItem::Slot(slot) => slot_ref(&slot.name),
                        BodyItem::Block(block) => match block.name.as_str() {
                            "acceptance" => Some(SlotRef::Acceptance),
                            "claim" => Segment::new(&block.head_text()).ok().map(SlotRef::Claim),
                            "check" => Segment::new(&block.head_text()).ok().map(SlotRef::Check),
                            _ => None,
                        },
                    };
                    if let Some(slot) = slot {
                        out.entry(Subject::Slot(id.clone(), slot))
                            .or_insert(body.span());
                    }
                }
            }
        }
        out
    }

    /// Grouping spans by revision answers every subject as the flat map did, including a
    /// revision written twice in one file and again in a later file.
    #[test]
    fn grouped_spans_answer_as_the_flat_first_writer_map_did() {
        let first = concat!(
            "akr 0.1\nproject fx\n\n",
            "record fx.work.a/1 : work {\n    title \"one\"\n    state proposed\n}\n\n",
            "record fx.work.a/1 : work {\n    intent \"x\"\n    title \"two\"\n}\n",
        );
        let second = concat!(
            "akr 0.1\nproject fx\n\n",
            "record fx.work.a/1 : work {\n    note \"n\"\n    title \"three\"\n}\n\n",
            "record fx.work.b/1 : work {\n    title \"b\"\n}\n",
        );
        let files: Vec<File> = [first, second]
            .iter()
            .enumerate()
            .map(|(at, text)| {
                parse(text, FileId(u32::try_from(at).expect("small")))
                    .file
                    .expect("parses")
            })
            .collect();
        let mut index = SpanIndex::default();
        for file in &files {
            let mut spans = FileSpans::new();
            for item in &file.items {
                if let Item::Record(record) = item {
                    index_record_spans(&mut spans, record);
                }
            }
            index.files.push(Arc::new(spans));
        }
        let reference = flat(&files.iter().collect::<Vec<_>>());
        assert!(reference.len() > 6, "{reference:?}");
        for (subject, span) in &reference {
            assert_eq!(index.get(subject), Some(*span), "{subject:?}");
        }
        // A slot nobody wrote falls back to its record's header, as before.
        let id = RevisionId::new(LogicalKey::parse("fx.work.b").expect("key"), 1);
        assert_eq!(
            index.get(&Subject::Slot(id.clone(), SlotRef::State)),
            reference.get(&Subject::Revision(id)).copied()
        );
    }
}
