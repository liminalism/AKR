//! The per-process load memo changes what loading costs, never what it returns.
//!
//! Each state of a workspace is loaded twice: through a memo that has seen every earlier
//! state (warm), and through an empty one (what a fresh process does). The two must agree
//! on everything the load produces, through every kind of change a file can undergo
//! between loads, including the ones a stamp of modification time and length would miss.

use akr_core::resolve::{SourceMemo, Workspace, load_workspace, load_workspace_with};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A scratch copy of the worked example's `.akr` directory.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root =
            std::env::temp_dir().join(format!("akr-memo-{name}-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/save-your-skin/.akr");
        copy_dir(&source, &root.join(".akr"));
        Self { root }
    }

    fn akr_dir(&self) -> PathBuf {
        self.root.join(".akr")
    }

    fn file(&self, relative: &str) -> PathBuf {
        self.akr_dir().join(relative)
    }

    fn read(&self, relative: &str) -> Vec<u8> {
        std::fs::read(self.file(relative)).expect("readable")
    }

    fn write(&self, relative: &str, bytes: &[u8]) {
        std::fs::write(self.file(relative), bytes).expect("writable");
    }

    fn load(&self, memo: &SourceMemo) -> Workspace {
        load_workspace_with(&self.root, &self.akr_dir(), memo).expect("the workspace loads")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create");
    for entry in std::fs::read_dir(from).expect("read_dir") {
        let path = entry.expect("entry").path();
        let target = to.join(path.file_name().expect("name"));
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name == "cache") {
                continue;
            }
            copy_dir(&path, &target);
        } else {
            std::fs::copy(&path, &target).expect("copy");
        }
    }
}

/// Everything a load produces, including every canonical text it can re-derive.
fn rendering(workspace: &Workspace) -> String {
    format!(
        "{workspace:#?}\n{:#?}",
        workspace.canonical.texts(&workspace.sources, |_| true)
    )
}

/// The warm load agrees with a fresh one; returns the files the warm memo served.
fn assert_agrees(scratch: &Scratch, warm: &SourceMemo, state: &str) -> u64 {
    let (hits_before, _) = warm.counts();
    let fresh = rendering(&scratch.load(&SourceMemo::new()));
    let memoised = rendering(&scratch.load(warm));
    assert!(
        fresh == memoised,
        "{state}: a memo-warm load differs from a fresh one"
    );
    // The process-wide memo is never enabled in this test binary: this is the one-shot
    // command's path, whose entries are moved out rather than shared.
    let unshared = load_workspace(&scratch.root, &scratch.akr_dir()).expect("loads");
    assert!(
        rendering(&unshared) == fresh,
        "{state}: a load without a memo differs from a fresh one"
    );
    warm.counts().0 - hits_before
}

/// Replaces the first occurrence of `from` with `to` in one file.
fn replace(scratch: &Scratch, relative: &str, from: &str, to: &str) {
    let text = String::from_utf8(scratch.read(relative)).expect("utf-8");
    assert!(text.contains(from), "{relative} has no {from:?}");
    scratch.write(relative, text.replacen(from, to, 1).as_bytes());
}

const MILESTONES: &str = "records/sys/milestones.akr";
const WORK: &str = "records/sys/work.akr";

#[test]
fn a_warm_load_equals_a_fresh_load_through_every_kind_of_change() {
    let scratch = Scratch::new("changes");
    let memo = SourceMemo::new();
    let originals: Vec<(&str, Vec<u8>)> = [MILESTONES, WORK]
        .into_iter()
        .map(|relative| (relative, scratch.read(relative)))
        .collect();
    let files = scratch.load(&memo).sources.iter().count() as u64;

    // Unchanged: every file is served from the memo.
    assert_eq!(assert_agrees(&scratch, &memo, "unchanged"), files);

    // An edit that changes the length of one file.
    replace(&scratch, MILESTONES, "title \"", "title \"Edited: ");
    assert_eq!(assert_agrees(&scratch, &memo, "edited"), files - 1);

    // A same-length edit: the bytes differ, the length does not.
    let before = String::from_utf8(scratch.read(WORK)).expect("utf-8");
    let swapped = before.replacen(" a ", " b ", 1);
    assert_eq!(swapped.len(), before.len());
    assert_ne!(swapped, before);
    scratch.write(WORK, swapped.as_bytes());
    assert_eq!(
        assert_agrees(&scratch, &memo, "same-length edit"),
        files - 1
    );

    // An added file that sorts first, shifting the id of every file after it.
    std::fs::create_dir_all(scratch.file("records/aaa")).expect("create");
    scratch.write(
        "records/aaa/added.akr",
        b"akr 0.1\nproject sys\n\nrecord sys.question.memo-probe/1 : question {\n    title \"Probe\"\n    state open\n}\n",
    );
    let served = assert_agrees(&scratch, &memo, "added");
    assert!(
        served < files,
        "an added file shifts later ids, so they must miss (served {served} of {files})"
    );

    // The same file removed again.
    std::fs::remove_dir_all(scratch.file("records/aaa")).expect("remove");
    assert_agrees(&scratch, &memo, "removed");

    // Truncated mid-record: unparseable.
    let work = scratch.read(WORK);
    scratch.write(WORK, &work[..work.len() / 2]);
    assert_agrees(&scratch, &memo, "truncated");

    // Bytes that are not UTF-8: the text the parser sees is not the bytes.
    let mut invalid = scratch.read(MILESTONES);
    invalid.extend_from_slice(b"\n# \xff\xfe\n");
    scratch.write(MILESTONES, &invalid);
    assert_agrees(&scratch, &memo, "invalid utf-8");
    invalid.pop();
    invalid.pop();
    invalid.extend_from_slice(b"\xfd\n");
    scratch.write(MILESTONES, &invalid);
    assert_agrees(&scratch, &memo, "invalid utf-8, same length");

    // Restored to the original bytes.
    for (relative, bytes) in &originals {
        scratch.write(relative, bytes);
    }
    assert_agrees(&scratch, &memo, "restored");
    assert_eq!(assert_agrees(&scratch, &memo, "restored, again"), files);
}

#[test]
fn a_file_removed_from_the_workspace_leaves_the_memo() {
    let scratch = Scratch::new("bound");
    let memo = SourceMemo::new();
    std::fs::create_dir_all(scratch.file("records/extra")).expect("create");
    scratch.write("records/extra/one.akr", b"akr 0.1\nproject sys\n");
    let with_extra = scratch.load(&memo).sources.iter().count();
    assert_eq!(memo.len(), with_extra);

    std::fs::remove_dir_all(scratch.file("records/extra")).expect("remove");
    scratch.load(&memo);
    assert_eq!(memo.len(), with_extra - 1);
}

#[test]
fn the_memo_keeps_a_bounded_number_of_workspaces() {
    let memo = SourceMemo::new();
    let scratches: Vec<Scratch> = (0..=akr_core::resolve::MAX_WORKSPACES)
        .map(|_| Scratch::new("many"))
        .collect();
    let per_workspace = scratches[0].load(&memo).sources.iter().count();
    for scratch in &scratches[1..] {
        scratch.load(&memo);
    }
    assert_eq!(
        memo.len(),
        akr_core::resolve::MAX_WORKSPACES * per_workspace
    );
    // The first was the least recently loaded, so it was evicted: loading it misses.
    let (_, misses) = memo.counts();
    scratches[0].load(&memo);
    assert_eq!(memo.counts().1 - misses, per_workspace as u64);
}

#[test]
fn concurrent_loads_through_one_memo_are_each_correct() {
    let first = Scratch::new("threads-a");
    let second = Scratch::new("threads-b");
    // Different shapes, so the two workspaces' ids and texts differ.
    replace(&second, MILESTONES, "title \"", "title \"Second: ");
    std::fs::create_dir_all(second.file("records/aaa")).expect("create");
    second.write("records/aaa/added.akr", b"akr 0.1\nproject sys\n");

    let expected: Vec<String> = [&first, &second]
        .iter()
        .map(|scratch| rendering(&scratch.load(&SourceMemo::new())))
        .collect();
    let memo = SourceMemo::new();
    for round in 0..3 {
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for thread in 0..4 {
                let (scratch, want) = if thread % 2 == 0 {
                    (&first, &expected[0])
                } else {
                    (&second, &expected[1])
                };
                let memo = &memo;
                handles.push(scope.spawn(move || {
                    for _ in 0..3 {
                        assert!(
                            rendering(&scratch.load(memo)) == *want,
                            "round {round}, thread {thread}: a concurrent load differs"
                        );
                    }
                }));
            }
            for handle in handles {
                handle.join().expect("a loading thread panicked");
            }
        });
    }
    assert!(memo.counts().0 > 0, "the threads shared the memo");
}

/// Canonical texts are no longer kept per load; the ones re-derived on demand are exactly
/// the ones the loader hashed, so a seal and a shown text can never disagree.
#[test]
fn re_derived_canonical_texts_are_the_ones_the_loader_hashed() {
    let scratch = Scratch::new("canonical");
    let workspace = scratch.load(&SourceMemo::new());
    let texts = workspace.canonical.texts(&workspace.sources, |_| true);
    assert!(!texts.is_empty());
    assert_eq!(
        texts.keys().collect::<Vec<_>>(),
        workspace.inputs.content_hashes.keys().collect::<Vec<_>>()
    );
    for (id, text) in &texts {
        assert_eq!(
            Some(&akr_core::hash::content_hash(text)),
            workspace.inputs.content_hashes.get(id),
            "{id}"
        );
        assert_eq!(
            workspace.canonical.text(id, &workspace.sources).as_ref(),
            Some(text),
            "{id}"
        );
    }
}
