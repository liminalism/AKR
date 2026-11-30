//! The git layer: commits, ancestry, changed paths, and the working tree.
//!
//! Every test builds a real repository in a temp directory. Ancestry and rename detection
//! are exactly the questions where a hand-rolled model would drift from git, so the tests
//! ask git.

mod support;

#[path = "example_sys_tandem.rs"]
mod example_sys_tandem;
#[path = "freshness.rs"]
mod freshness;
#[path = "synthetic_history.rs"]
mod synthetic_history;

use akr_core::git::{GitError, Repository, ancestry_over, last_change_of, last_changes};
use akr_core::model::{Commit, Ledger, Project, RevisionId, key};
use akr_core::syntax::{lower::lower_all, parse};
use std::path::Path;
use support::TempRepo;

fn commit(hash: &str) -> Commit {
    Commit::new(hash).expect("a full hash")
}

// -------------------------------------------------------------------------------------
// Opening, ancestry, and merges
// -------------------------------------------------------------------------------------

#[test]
fn opening_a_non_repository_says_so() {
    let dir = std::env::temp_dir().join(format!("akr-p5-not-a-repo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let error = Repository::open(&dir).expect_err("not a repository");
    assert!(matches!(error, GitError::NotARepository(_)));
    assert!(error.to_diagnostic().code == akr_core::git::codes::G001);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn repo_opening_ancestry_merges_and_rewrite_errors() {
    let mut repo = TempRepo::new("git-ancestry");
    let c1 = commit(&repo.commit_file("a.txt", "1\n", "c1"));
    repo.branch("side");
    let side = commit(&repo.commit_file("side.txt", "side\n", "on the side branch"));
    repo.checkout("main");
    let c2 = commit(&repo.commit_file("a.txt", "2\n", "c2"));
    let c3 = commit(&repo.commit_file("main.txt", "main\n", "c3"));
    let merged = commit(&repo.merge("side"));

    let git = Repository::open(repo.root()).expect("opens");
    assert_eq!(git.head().expect("head"), merged);
    let err = git.rev_parse("deadbeef").expect_err("no such revision");
    assert!(matches!(err, GitError::UnknownRevision(_)));
    assert_eq!(err.to_diagnostic().code, akr_core::git::codes::G013);

    // Reflexive, directional, and across a merge.
    assert!(git.is_descendant(&c1, &c1).expect("reflexive"));
    assert!(git.is_descendant(&c2, &c1).expect("later descends"));
    assert!(!git.is_descendant(&c1, &c2).expect("earlier does not"));
    assert!(git.is_descendant(&merged, &c1).expect("q"));
    assert!(
        git.is_descendant(&merged, &side).expect("q"),
        "a merge descends from its second parent"
    );
    assert!(git.is_descendant(&merged, &c3).expect("q"));
    assert!(!git.is_descendant(&side, &c3).expect("q"), "siblings");
    assert!(!git.is_descendant(&c3, &side).expect("q"), "siblings");

    let absent = commit("0123456789abcdef0123456789abcdef01234567");
    assert!(matches!(
        git.is_descendant(&c1, &absent),
        Err(GitError::UnknownRevision(_))
    ));

    // `ancestry_over` reproduces git answers and leaves absent commits unknown.
    let ancestry =
        ancestry_over(&git, [c1.clone(), c2.clone(), c3.clone(), absent.clone()]).expect("builds");
    for (descendant, ancestor) in [(&c3, &c1), (&c3, &c2), (&c2, &c1), (&c1, &c1)] {
        assert_eq!(ancestry.is_descendant(descendant, ancestor), Some(true));
    }
    assert_eq!(ancestry.is_descendant(&c1, &c3), Some(false));
    assert_eq!(ancestry.is_descendant(&c2, &c3), Some(false));
    assert_eq!(ancestry.is_descendant(&c1, &absent), None);

    // Malformed `.akr-commit-map` is reported instead of ignored.
    repo.write(".akr-commit-map", "not-a-commit also-not-a-commit\n");
    let map_err = Repository::open(repo.root()).expect_err("the map is invalid");
    assert!(matches!(
        map_err,
        GitError::InvalidRewriteMap { line: 1, .. }
    ));
    assert_eq!(map_err.to_diagnostic().code, akr_core::git::codes::G014);
}

#[test]
fn merge_base_all_agrees_with_the_pairwise_fold() {
    let mut repo = TempRepo::new("git-merge-base-all");
    let root = commit(&repo.commit_file("a.txt", "0\n", "root"));
    let c1 = commit(&repo.commit_file("a.txt", "1\n", "c1"));
    repo.branch("side");
    let side = commit(&repo.commit_file("side.txt", "side\n", "side"));
    repo.checkout("main");
    let c2 = commit(&repo.commit_file("a.txt", "2\n", "c2"));
    let merged = commit(&repo.merge("side"));
    let c3 = commit(&repo.commit_file("a.txt", "3\n", "c3"));
    let git = Repository::open(repo.root()).expect("opens");

    let fold = |commits: &[Commit]| {
        let mut base: Option<Commit> = None;
        for next in commits {
            base = match base {
                None => Some(next.clone()),
                Some(current) => match git.merge_base(&current, next).expect("merge-base") {
                    Some(found) => Some(found),
                    None => return None,
                },
            };
        }
        base
    };
    let cases: [&[Commit]; 6] = [
        &[],
        std::slice::from_ref(&c2),
        // A chain, in either order, bounds at its oldest member.
        &[c3.clone(), c1.clone(), merged.clone()],
        &[c1.clone(), c3.clone(), c2.clone()],
        // Siblings bound at their fork, whatever else is listed.
        &[side.clone(), c2.clone()],
        &[
            c3.clone(),
            side.clone(),
            c2.clone(),
            side.clone(),
            root.clone(),
        ],
    ];
    for commits in cases {
        assert_eq!(
            git.merge_base_all(commits).expect("octopus"),
            fold(commits),
            "{commits:?}"
        );
    }
    assert_eq!(
        git.merge_base_all(&[side.clone(), c2.clone()]).expect("q"),
        Some(c1.clone())
    );

    // A commit from an unrelated history leaves no common ancestor: unbounded.
    repo.orphan("elsewhere");
    let stranger = commit(&repo.commit_file("b.txt", "b\n", "unrelated root"));
    let git = Repository::open(repo.root()).expect("reopens");
    assert_eq!(
        git.merge_base_all(&[c3, stranger]).expect("unrelated"),
        None
    );
}

#[test]
fn reviewed_rewrite_pairs_resolve_git_queries_to_the_replacement() {
    let mut repo = TempRepo::new("rewrite-map");
    repo.commit_file("base.txt", "base\n", "base");
    repo.branch("pre-rewrite");
    let old = commit(&repo.commit_file("old.txt", "old branch\n", "old identity"));
    repo.checkout("main");
    let replacement = commit(&repo.commit_file(
        "replacement.txt",
        "replacement tree\n",
        "replacement identity",
    ));
    let head = commit(&repo.commit_file("after.txt", "after\n", "after replacement"));
    repo.write(
        ".akr-commit-map",
        &format!("{} {} # reviewed during the rewrite\n", old, replacement),
    );

    let git = Repository::open(repo.root()).expect("opens");
    assert!(git.contains(&old));
    assert!(git.is_descendant(&head, &old).expect("mapped ancestry"));
    assert_eq!(
        git.file_at(&old, "replacement.txt").expect("mapped tree"),
        Some("replacement tree\n".to_owned())
    );
    assert!(
        git.run_ls_tree(&old)
            .expect("mapped listing")
            .contains("replacement.txt")
    );
    assert_eq!(
        git.touches_in(Some(&old), &head).expect("mapped range"),
        vec![akr_core::git::Touch {
            commit: head.clone(),
            path: "after.txt".to_owned(),
        }]
    );
    assert!(
        git.unreachable_from(&head, std::slice::from_ref(&old))
            .expect("mapped reachability")
            .is_empty()
    );
    assert_eq!(
        git.topological_order(&[old.clone(), head.clone()])
            .expect("mapped order"),
        vec![head, old]
    );
}

// -------------------------------------------------------------------------------------
// Changed paths, ranges, working tree, and ignores
// -------------------------------------------------------------------------------------

#[test]
fn touches_ranges_renames_deletions_working_tree_and_ignores() {
    let mut repo = TempRepo::new("git-touches");
    repo.write(".gitignore", "target/\n*.tmp\n");
    repo.write("early.rs", "1\n");
    repo.write("gone.rs", "1\n");
    repo.write(
        "engine/bridge.rs",
        "// a reasonably long file so rename detection is unambiguous\nfn main() {}\n",
    );
    let c1 = commit(&repo.commit("early"));

    let c2_base = commit(&repo.commit_file("mid.rs", "1\n", "mid"));
    repo.write("src/b.rs", "2\n");
    repo.write("docs/x.md", "x\n");
    let c3 = commit(&repo.commit("two files"));

    repo.rename("engine/bridge.rs", "engine/seam.rs");
    let c4_renamed = commit(&repo.commit("rename the bridge"));

    repo.remove("gone.rs");
    let c5_deleted = commit(&repo.commit("delete it"));

    repo.write("z.rs", "z\n");
    repo.write("mid.rs", "2\n");
    repo.write("m.rs", "m\n");
    let c6_head = commit(&repo.commit("several"));

    let git = Repository::open(repo.root()).expect("opens");

    // 1. Touches report every path and exclude commits before the range.
    let touches = git.touches_in(Some(&c2_base), &c3).expect("touches");
    let paths: Vec<&str> = touches.iter().map(|t| t.path.as_str()).collect();
    assert_eq!(paths, ["docs/x.md", "src/b.rs"]);
    assert!(touches.iter().all(|t| t.commit == c3));

    // 2. Rename reports both old and new paths; deletion is a touch.
    let rename_paths: Vec<String> = git
        .touches_in(Some(&c3), &c4_renamed)
        .expect("touches")
        .into_iter()
        .map(|t| t.path)
        .collect();
    assert!(
        rename_paths.contains(&"engine/bridge.rs".to_owned()),
        "{rename_paths:?}"
    );
    assert!(
        rename_paths.contains(&"engine/seam.rs".to_owned()),
        "{rename_paths:?}"
    );

    let del_paths: Vec<String> = git
        .touches_in(Some(&c4_renamed), &c5_deleted)
        .expect("touches")
        .into_iter()
        .map(|t| t.path)
        .collect();
    assert_eq!(del_paths, ["gone.rs"]);

    // 3. Touches are deterministic and sorted; commits_in counts the range.
    let once = git
        .touches_in(Some(&c5_deleted), &c6_head)
        .expect("touches");
    let twice = git
        .touches_in(Some(&c5_deleted), &c6_head)
        .expect("touches");
    assert_eq!(once, twice);
    assert_eq!(
        once.iter().map(|t| t.path.as_str()).collect::<Vec<_>>(),
        ["m.rs", "mid.rs", "z.rs"]
    );
    assert_eq!(
        git.commits_in(Some(&c1), &c4_renamed).expect("range").len(),
        3
    );

    // 4. Batched and per-path ignore checks agree.
    let ignore_paths = ["target/debug/**", "src/**", "scratch.tmp", "docs/*.md"];
    let one_at_a_time: Vec<bool> = ignore_paths
        .iter()
        .map(|p| git.is_ignored(p).expect("query"))
        .collect();
    assert_eq!(one_at_a_time, [true, false, true, false]);
    let batched = git.clone();
    batched.prime_ignored(ignore_paths);
    let after: Vec<bool> = ignore_paths
        .iter()
        .map(|p| batched.is_ignored(p).expect("query"))
        .collect();
    assert_eq!(after, one_at_a_time);
    batched.prime_ignored(ignore_paths);
    batched.prime_ignored(std::iter::empty());
    let again: Vec<bool> = ignore_paths
        .iter()
        .map(|p| batched.is_ignored(p).expect("query"))
        .collect();
    assert_eq!(again, one_at_a_time);

    // 5. Clean tree reports nothing; dirty/untracked files report changes on a fresh handle.
    assert!(git.working_tree_changes().expect("status").is_empty());
    repo.write("mid.rs", "edited but not committed\n");
    repo.write("new.rs", "untracked\n");
    let dirty = Repository::open(repo.root())
        .expect("opens")
        .working_tree_changes()
        .expect("status");
    assert!(dirty.contains("mid.rs"), "{dirty:?}");
    assert!(dirty.contains("new.rs"), "{dirty:?}");
}

// -------------------------------------------------------------------------------------
// last_change: the D-016 anchor
// -------------------------------------------------------------------------------------

const RECORD_V1: &str = "\
akr 0.1
project fixtures

record fx.milestone.m1/1 : milestone {
    title \"M1\"
    state active
    intent \"\"\"
        The first milestone.
        \"\"\"
    acceptance {
        check done {
            statement \"\"\"
                It is done.
                \"\"\"
            method manual
        }
    }
}
";

#[test]
fn last_change_tracks_definitional_edits_and_ignores_metadata() {
    let mut repo = TempRepo::new("last-change-all");
    let introduced = repo.commit_file(".akr/records/m.akr", RECORD_V1, "introduce");

    // 1. Untracked path is None; initial commit fills `last_changes`.
    let git0 = Repository::open(repo.root()).expect("opens");
    assert_eq!(
        last_change_of(&git0, ".akr/records/absent.akr", &key("fx.milestone.m1"), 1)
            .expect("query"),
        None
    );
    let ledger0 = load(repo.root(), ".akr/records/m.akr");
    let facts = last_changes(&git0, &ledger0).expect("query");
    assert_eq!(
        facts.get(&RevisionId::new(key("fx.milestone.m1"), 1)),
        Some(&commit(&introduced))
    );

    // 2. Unrelated file, comment, note, completion, and sibling do not move last_change.
    repo.commit_file("unrelated.txt", "a\n", "unrelated");
    let with_comment = RECORD_V1.replace(
        "    state active\n",
        "    # still the plan of record\n    state active\n",
    );
    repo.commit_file(".akr/records/m.akr", &with_comment, "add a comment");
    let with_note = with_comment.replace(
        "    intent \"\"\"\n        The first milestone.\n        \"\"\"\n",
        "    intent \"\"\"\n        The first milestone.\n        \"\"\"\n    note \"\"\"\n        A later aside.\n        \"\"\"\n",
    );
    repo.commit_file(".akr/records/m.akr", &with_note, "annotate");
    let completed = with_note
        .replace("    state active\n", "    state completed\n")
        .replace(
            "            method manual\n",
            "            method manual\n            verified_by [ @fx.evidence.done/1 ]\n",
        );
    repo.commit_file(".akr/records/m.akr", &completed, "complete");
    let with_sibling = format!(
        "{completed}\nrecord fx.milestone.m2/1 : milestone {{\n    title \"M2\"\n    state proposed\n    intent \"\"\"\n        The second milestone.\n        \"\"\"\n    acceptance {{\n        check done {{\n            statement \"\"\"\n                It is done.\n                \"\"\"\n            method manual\n        }}\n    }}\n}}\n"
    );
    repo.commit_file(".akr/records/m.akr", &with_sibling, "add a sibling");

    let git1 = Repository::open(repo.root()).expect("opens");
    assert_eq!(
        last_change_of(&git1, ".akr/records/m.akr", &key("fx.milestone.m1"), 1)
            .expect("query")
            .expect("exists")
            .as_str(),
        introduced
    );

    // 3. Changing body or check statement moves last_change.
    let edited_body =
        with_sibling.replace("The first milestone.", "The first milestone, restated.");
    let body_commit = repo.commit_file(".akr/records/m.akr", &edited_body, "restate");
    let git2 = Repository::open(repo.root()).expect("opens");
    assert_eq!(
        last_change_of(&git2, ".akr/records/m.akr", &key("fx.milestone.m1"), 1)
            .expect("query")
            .expect("exists")
            .as_str(),
        body_commit
    );

    let edited_check = edited_body.replace(
        "The second milestone.\n        \"\"\"\n    acceptance {\n        check done {\n            statement \"\"\"\n                It is done.",
        "The second milestone.\n        \"\"\"\n    acceptance {\n        check done {\n            statement \"\"\"\n                It is done, and measured.",
    );
    let check_commit = repo.commit_file(".akr/records/m.akr", &edited_check, "restate m2 check");
    let git3 = Repository::open(repo.root()).expect("opens");
    assert_eq!(
        last_change_of(&git3, ".akr/records/m.akr", &key("fx.milestone.m2"), 1)
            .expect("query")
            .expect("exists")
            .as_str(),
        check_commit
    );

    // 4. Revising without redefining preserves last_change (D-038); redefining a check moves it.
    let m3_intro = repo.commit_file(
        ".akr/records/m3.akr",
        &RECORD_V1.replace("fx.milestone.m1", "fx.milestone.m3"),
        "m3 intro",
    );
    let m3_rev2_same = format!(
        "{}\n{}",
        RECORD_V1
            .replace("fx.milestone.m1", "fx.milestone.m3")
            .trim_end()
            .replace("    state active\n", "    state superseded\n"),
        "\
record fx.milestone.m3/2 : milestone {
    title \"M1\"
    state active
    intent \"\"\"
        The first milestone.
        \"\"\"
    acceptance {
        check done {
            statement \"\"\"
                It is done.
                \"\"\"
            method manual
            verified_by [ @fx.evidence.done/1 ]
        }
    }
    supersedes [ @fx.milestone.m3/1 ]
}
"
    );
    repo.commit_file(".akr/records/m3.akr", &m3_rev2_same, "m3 revise same");
    let git4 = Repository::open(repo.root()).expect("opens");
    assert_eq!(
        last_change_of(&git4, ".akr/records/m3.akr", &key("fx.milestone.m3"), 2)
            .expect("query")
            .expect("exists")
            .as_str(),
        m3_intro,
        "revising a record is not redefining it (D-038)"
    );

    let m3_rev3_redefined = m3_rev2_same.replace(
        "record fx.milestone.m3/2 : milestone {\n    title \"M1\"\n    state active",
        "record fx.milestone.m3/2 : milestone {\n    title \"M1\"\n    state superseded",
    ) + "\n\
record fx.milestone.m3/3 : milestone {
    title \"M1\"
    state active
    intent \"\"\"
        The first milestone.
        \"\"\"
    acceptance {
        check done {
            statement \"\"\"
                It is done on every supported platform, which is a new requirement.
                \"\"\"
            method manual
        }
    }
    supersedes [ @fx.milestone.m3/2 ]
}
";
    let m3_redef = repo.commit_file(".akr/records/m3.akr", &m3_rev3_redefined, "m3 redefine");
    let git5 = Repository::open(repo.root()).expect("opens");
    assert_eq!(
        last_change_of(&git5, ".akr/records/m3.akr", &key("fx.milestone.m3"), 3)
            .expect("query")
            .expect("exists")
            .as_str(),
        m3_redef,
        "a changed check statement is a redefinition (D-029, D-038)"
    );
}

/// Parses one file into a ledger, tagging records with the path V-003 needs.
fn load(root: &Path, path: &str) -> Ledger {
    let text = std::fs::read_to_string(root.join(path)).expect("readable");
    let parsed = parse(&text, akr_core::diagnostics::FileId(0));
    let file = parsed.file.expect("parses");
    let (mut ledger, _) = lower_all(&[(path.to_owned(), file)]);
    ledger.project = Project::new("fixtures", &["fx"]);
    ledger
}

// -------------------------------------------------------------------------------------
// The memo and shared memo
// -------------------------------------------------------------------------------------

#[test]
fn memo_reachability_and_shared_memo_invalidations() {
    let mut repo = TempRepo::new("git-memo");
    let a = commit(&repo.commit_file("a.txt", "1\n", "a"));
    repo.branch("side");
    let side = commit(&repo.commit_file("side.txt", "s\n", "side"));
    repo.checkout("main");
    let b = commit(&repo.commit_file("a.txt", "2\n", "b"));
    let c = commit(&repo.commit_file("a.txt", "3\n", "c"));
    let d = commit(&repo.commit_file("a.txt", "4\n", "d"));

    // Shared memo drops when HEAD moves.
    let before = Repository::shared(repo.root())
        .expect("opens")
        .commits_touching("a.txt")
        .expect("history");
    assert_eq!(before.len(), 4);

    let head = commit(&repo.commit_file("a.txt", "5\n", "head"));
    let shared_after = Repository::shared(repo.root()).expect("opens");
    let after = shared_after.commits_touching("a.txt").expect("history");
    assert_eq!(after.len(), 5, "the new commit must be visible");
    assert_eq!(after.first(), Some(&head));
    assert!(
        shared_after
            .run_ls_tree(&head)
            .expect("tree")
            .contains("a.txt")
    );

    // Private memo: repeated questions, walk threshold, unmerged branch, absent commit.
    let git = Repository::open(repo.root()).expect("opens");
    for _ in 0..3 {
        assert!(git.contains(&a));
        assert!(git.is_descendant(&head, &a).expect("ancestry"));
        assert!(!git.is_descendant(&a, &head).expect("ancestry"));
    }
    let clone = git.clone();
    assert!(clone.contains(&head));
    assert!(clone.is_descendant(&head, &a).expect("ancestry"));
    for ancestor in [&a, &b, &c, &d] {
        assert!(git.is_descendant(&head, ancestor).expect("ancestry"));
    }
    assert!(!git.is_descendant(&head, &side).expect("ancestry"));
    assert!(git.contains(&side));
    let absent = commit("0123456789012345678901234567890123456789");
    assert!(!git.contains(&absent));
    assert!(git.is_descendant(&head, &absent).is_err());

    // Pairwise handle that never crosses the walk threshold agrees.
    let pairwise = Repository::open(repo.root()).expect("opens");
    assert!(pairwise.is_descendant(&head, &a).expect("ancestry"));
    assert!(!pairwise.is_descendant(&head, &side).expect("ancestry"));
    assert!(pairwise.is_descendant(&head, &head).expect("ancestry"));

    // Shared memo drops when working tree moves, and agrees with private handle.
    assert!(
        shared_after
            .working_tree_changes()
            .expect("status")
            .is_empty()
    );
    assert!(
        shared_after
            .working_tree_changes()
            .expect("status")
            .is_empty()
    );
    repo.write("dirty.txt", "x\n");
    let private = Repository::open(repo.root()).expect("opens");
    let shared_dirty = Repository::shared(repo.root()).expect("opens");
    assert!(
        shared_dirty
            .working_tree_changes()
            .expect("status")
            .contains("dirty.txt")
    );
    assert_eq!(
        private.working_tree_changes().expect("status"),
        shared_dirty.working_tree_changes().expect("status")
    );
    assert_eq!(
        private.commits_touching("a.txt").expect("history"),
        shared_dirty.commits_touching("a.txt").expect("history")
    );
    assert_eq!(
        private.is_descendant(&head, &a).expect("ancestry"),
        shared_dirty.is_descendant(&head, &a).expect("ancestry")
    );
    assert_eq!(
        private.file_at(&a, "a.txt").expect("blob"),
        shared_dirty.file_at(&a, "a.txt").expect("blob")
    );
    assert_eq!(
        private.touches_in(Some(&a), &head).expect("touches"),
        shared_dirty.touches_in(Some(&a), &head).expect("touches")
    );
}

// -------------------------------------------------------------------------------------
// V-105 source hits
// -------------------------------------------------------------------------------------

#[test]
fn tracked_source_hits_handles_source_dumps_overlaps_and_scale() {
    let mut repo = TempRepo::new("source-hits");
    repo.write("trace.jsonl", "a_name_only_in_jsonl\n");
    let mut text = String::from(
        "fn a_real_leaf_test() {}\nfn something_else() {}\nfn continuous_dinner_departure() {}\nmod keybindings;\n",
    );
    for i in 0..400 {
        text.push_str(&format!("fn test_case_{i}() {{ a_b(); c_d(); e_f(); }}\n"));
    }
    repo.write("src/lib.rs", &text);
    let head = commit(&repo.commit("source plus dump"));
    let git = Repository::open(repo.root()).expect("opens");

    let hits = git
        .tracked_source_hits(
            &head,
            [
                "a_real_leaf_test",
                "a_missing_name",
                "a_name_only_in_jsonl",
                "_",
                "something_else",
                "continuous_dinner_departure",
                "dinner",
                "bindings",
            ],
            None,
        )
        .expect("grep");
    assert!(hits.contains("a_real_leaf_test"));
    assert!(!hits.contains("a_missing_name"));
    assert!(!hits.contains("a_name_only_in_jsonl"));
    assert!(!hits.contains("_"));
    assert!(hits.contains("something_else"));
    assert!(hits.contains("continuous_dinner_departure"));
    assert!(hits.contains("dinner"));
    assert!(hits.contains("bindings"));

    let needles: Vec<String> = (0..200).map(|i| format!("test_case_{}", i * 2)).collect();
    let scaled = git
        .tracked_source_hits(&head, needles.iter().map(String::as_str), None)
        .expect("grep");
    assert_eq!(scaled.len(), needles.len());
}

#[test]
#[ignore = "2000-needle performance check: run manually"]
fn tracked_source_hits_cost_does_not_grow_with_needles() {
    let mut repo = TempRepo::new("source-hits-many");
    let mut text = String::new();
    for i in 0..4000 {
        text.push_str(&format!("fn test_case_{i}() {{ a_b(); c_d(); e_f(); }}\n"));
    }
    let head = commit(&repo.commit_file("src/lib.rs", &text, "source"));
    let git = Repository::open(repo.root()).expect("opens");
    let needles: Vec<String> = (0..2000).map(|i| format!("test_case_{}", i * 3)).collect();
    let started = std::time::Instant::now();
    let hits = git
        .tracked_source_hits(&head, needles.iter().map(String::as_str), None)
        .expect("grep");
    let elapsed = started.elapsed();
    assert_eq!(
        hits.len(),
        needles.iter().filter(|n| text.contains(n.as_str())).count()
    );
    assert!(
        elapsed < std::time::Duration::from_secs(20),
        "2000 needles took {elapsed:?}"
    );
}

#[test]
fn dag_ancestry_over_preserves_both_branch_parents_across_a_merge() {
    let mut repo = TempRepo::new("dag-ancestry-merge");
    let base = commit(&repo.commit_file("shared.txt", "base\n", "base"));

    repo.branch("right");
    let r1 = commit(&repo.commit_file("right.txt", "r1\n", "r1"));
    let r2 = commit(&repo.commit_file("right.txt", "r2\n", "r2"));

    repo.checkout("main");
    let l1 = commit(&repo.commit_file("left.txt", "l1\n", "l1"));
    let l2 = commit(&repo.commit_file("left.txt", "l2\n", "l2"));

    let head = commit(&repo.merge("right"));

    let git = Repository::open(repo.root()).expect("opens");
    let ancestry = ancestry_over(
        &git,
        [
            base.clone(),
            l1.clone(),
            l2.clone(),
            r1.clone(),
            r2.clone(),
            head.clone(),
        ],
    )
    .expect("ancestry_over");

    // Both branch chains and the merge commit descend from their respective ancestors.
    assert_eq!(ancestry.is_descendant(&l2, &l1), Some(true));
    assert_eq!(ancestry.is_descendant(&r2, &r1), Some(true));
    assert_eq!(ancestry.is_descendant(&head, &l2), Some(true));
    assert_eq!(ancestry.is_descendant(&head, &r2), Some(true));
    assert_eq!(ancestry.is_descendant(&head, &l1), Some(true));
    assert_eq!(ancestry.is_descendant(&head, &r1), Some(true));
    assert_eq!(ancestry.is_descendant(&head, &base), Some(true));

    // Sibling branch commits do NOT descend from each other (unlike a linearised topo list).
    assert_eq!(ancestry.is_descendant(&l2, &r1), Some(false));
    assert_eq!(ancestry.is_descendant(&r2, &l1), Some(false));
}

#[test]
fn no_ff_merge_into_older_main_does_not_falsely_stale_branch_observation() {
    use akr_core::model::{ContentSlot, ContentValue, Date, Glob, Kind, Ledger, RecordBuilder};

    let mut repo = TempRepo::new("no-ff-merge-freshness");
    let _base = commit(&repo.commit_file("src/engine.rs", "v1\n", "base"));

    repo.branch("feature");
    let f1 = commit(&repo.commit_file("src/engine.rs", "v2\n", "update engine on feature"));

    repo.checkout("main");
    let _m1 = commit(&repo.commit_file("README.md", "docs\n", "unrelated main commit"));
    let merge_head = commit(&repo.merge("feature"));

    let mut ledger = Ledger::new(Project::new("sys", &["sys"]));
    let obs = RecordBuilder::new("sys.obs.engine", 1, Kind::Observation)
        .title("Engine state")
        .content(ContentSlot::Statement, ContentValue::prose("Observed v2."))
        .content(ContentSlot::ObservedAt, ContentValue::Commit(f1.clone()))
        .content(
            ContentSlot::Watches,
            ContentValue::Globs(vec![Glob::new("src/engine.rs")]),
        )
        .build();
    ledger.insert(obs);

    let git = Repository::open(repo.root()).expect("opens");
    let today = Date::parse("2026-11-22").unwrap();
    let queue = akr_core::freshness::derive(&ledger, &git, &merge_head, today).expect("derive");
    assert!(
        queue.stale.is_empty(),
        "merge commit preserved feature's src/engine.rs, so observation at f1 must stay fresh: {:?}",
        queue.stale
    );

    // A genuine post-merge modification to src/engine.rs DOES mark the observation stale.
    let after = commit(&repo.commit_file("src/engine.rs", "v3\n", "post-merge edit"));
    let git2 = Repository::open(repo.root()).expect("opens");
    let queue2 = akr_core::freshness::derive(&ledger, &git2, &after, today).expect("derive");
    assert_eq!(queue2.stale.len(), 1);
}

// -------------------------------------------------------------------------------------
// Batched answers: each must equal the one-process-per-question answer it stands in for
// -------------------------------------------------------------------------------------

#[test]
fn primed_file_reads_answer_exactly_as_git_show_does() {
    let mut repo = TempRepo::new("git-prime-files");
    repo.write("dir/a.akr", "first\n");
    repo.write("b.akr", "no trailing newline");
    repo.write("dir/empty.akr", "");
    repo.write("dir/crlf.akr", "one\r\ntwo\r\n");
    repo.write("dir/utf8.akr", "caf\u{e9} \u{2014} na\u{ef}ve\n");
    let c1 = commit(&repo.commit("c1"));
    repo.write("dir/a.akr", "second\n");
    repo.remove("b.akr");
    let c2 = commit(&repo.commit("c2"));

    let paths = [
        "dir/a.akr",
        "b.akr",
        "dir/empty.akr",
        "dir/crlf.akr",
        "dir/utf8.akr",
        "dir",
        "never/there.akr",
        "a path with spaces.akr",
    ];
    for at in [&c1, &c2] {
        let plain = Repository::open(repo.root()).expect("opens");
        let primed = Repository::open(repo.root()).expect("opens");
        primed.prime_files_at(at, paths);
        for path in paths {
            assert_eq!(
                primed.file_at(at, path).expect("primed"),
                plain.file_at(at, path).expect("git show"),
                "{path} at {at}"
            );
        }
    }

    // A commit git does not have leaves the batch empty-handed, not wrong.
    let absent = commit("0123456789abcdef0123456789abcdef01234567");
    let primed = Repository::open(repo.root()).expect("opens");
    primed.prime_files_at(&absent, paths);
    let plain = Repository::open(repo.root()).expect("opens");
    for path in paths {
        assert_eq!(
            primed.file_at(&absent, path).expect("primed"),
            plain.file_at(&absent, path).expect("git show"),
        );
    }
}

#[test]
fn primed_commit_counts_equal_the_rev_list_ranges() {
    let mut repo = TempRepo::new("git-prime-counts");
    let root = commit(&repo.commit_file("a.txt", "0\n", "root"));
    let c1 = commit(&repo.commit_file("a.txt", "1\n", "c1"));
    repo.branch("side");
    let s1 = commit(&repo.commit_file("side.txt", "1\n", "s1"));
    let s2 = commit(&repo.commit_file("side.txt", "2\n", "s2"));
    repo.checkout("main");
    let c2 = commit(&repo.commit_file("a.txt", "2\n", "c2"));
    let merged = commit(&repo.merge("side"));
    let c3 = commit(&repo.commit_file("a.txt", "3\n", "c3"));
    let all = [&root, &c1, &s1, &s2, &c2, &merged, &c3];

    // Every ordered pair: forward, backward, across the merge, and from a sibling.
    let pairs: Vec<(Commit, Commit)> = all
        .iter()
        .flat_map(|from| all.iter().map(|to| ((*from).clone(), (*to).clone())))
        .collect();
    let plain = Repository::open(repo.root()).expect("opens");
    let primed = Repository::open(repo.root()).expect("opens");
    primed.prime_commit_counts(&pairs);
    for (from, to) in &pairs {
        assert_eq!(
            primed.commit_count_in(from, to).expect("primed"),
            plain.commits_in(Some(from), to).expect("rev-list").len(),
            "{from}..{to}"
        );
    }

    // An endpoint git does not know fails the walk; every answer then comes from git,
    // the error included.
    let absent = commit("0123456789abcdef0123456789abcdef01234567");
    let primed = Repository::open(repo.root()).expect("opens");
    primed.prime_commit_counts(&[(absent.clone(), c3.clone()), (c1.clone(), c3.clone())]);
    assert!(primed.commit_count_in(&absent, &c3).is_err());
    assert_eq!(
        primed.commit_count_in(&c1, &c3).expect("falls back"),
        plain.commits_in(Some(&c1), &c3).expect("rev-list").len()
    );
}

/// Ancestry answered from a primed range plus its off-range listing equals git's.
///
/// `prime_off_range` lists what observations on unmerged branches reach, so that
/// freshness can ask about them without a `merge-base` each. Every ordered pair over a
/// history with a merged branch, an unmerged branch, an unmerged octopus merge and the
/// commits below the range's lower bound is held to `rev-list <descendant>`, with and
/// without a lower bound, and with a tip git does not know spoiling the listing. The
/// listing must also leave the range's own commit set alone: touches over the range are
/// unchanged by it.
#[test]
fn off_range_ancestry_equals_the_rev_list_answer() {
    let mut repo = TempRepo::new("git-off-range");
    let root = commit(&repo.commit_file(
        "a.txt", "0
", "root",
    ));
    let m1 = commit(&repo.commit_file(
        "a.txt", "1
", "m1",
    ));
    repo.branch("side");
    let s1 = commit(&repo.commit_file(
        "side.txt", "1
", "s1",
    ));
    repo.branch("loose");
    let o1 = commit(&repo.commit_file(
        "loose.txt",
        "1
",
        "o1",
    ));
    let o2 = commit(&repo.commit_file(
        "a.txt", "loose
", "o2",
    ));
    repo.checkout("side");
    let s2 = commit(&repo.commit_file(
        "side.txt", "2
", "s2",
    ));
    repo.checkout("main");
    let m2 = commit(&repo.commit_file(
        "a.txt", "2
", "m2",
    ));
    repo.branch("x");
    let x1 = commit(&repo.commit_file(
        "x.txt", "1
", "x1",
    ));
    repo.checkout("main");
    repo.branch("y");
    let y1 = commit(&repo.commit_file(
        "y.txt", "1
", "y1",
    ));
    repo.checkout("main");
    repo.branch("oct");
    repo.git_output(&["merge", "--quiet", "--no-ff", "-m", "octopus", "x", "y"]);
    let oct = commit(&repo.rev_parse("HEAD"));
    repo.checkout("main");
    let merged = commit(&repo.merge("side"));
    let head = commit(&repo.commit_file(
        "a.txt", "3
", "head",
    ));

    let all = [
        &root, &m1, &s1, &s2, &o1, &o2, &m2, &x1, &y1, &oct, &merged, &head,
    ];
    let reach: Vec<std::collections::BTreeSet<String>> = all
        .iter()
        .map(|c| {
            repo.git_output(&["rev-list", c.as_str()])
                .lines()
                .map(ToOwned::to_owned)
                .collect()
        })
        .collect();
    let absent = commit("0123456789abcdef0123456789abcdef01234567");
    let tip_sets: [Vec<Commit>; 3] = [
        vec![
            o2.clone(),
            oct.clone(),
            s1.clone(),
            root.clone(),
            head.clone(),
        ],
        vec![o1.clone(), x1.clone()],
        vec![o2.clone(), absent],
    ];
    for from in [Some(&m1), Some(&m2), None] {
        for tips in &tip_sets {
            let primed = Repository::open(repo.root()).expect("opens");
            primed.prime_range(from, &head);
            let range_touches = primed.touches_in(from, &head).expect("touches");
            primed.prime_off_range(tips);
            primed.prime_off_range(tips);
            for (d, descendant) in all.iter().enumerate() {
                for ancestor in &all {
                    assert_eq!(
                        primed.is_descendant(descendant, ancestor).expect("primed"),
                        reach[d].contains(ancestor.as_str()),
                        "{descendant} reaches {ancestor}? from {from:?}, tips {tips:?}"
                    );
                }
            }
            let plain = Repository::open(repo.root()).expect("opens");
            assert_eq!(
                primed.touches_in(from, &head).expect("touches"),
                range_touches
            );
            assert_eq!(
                range_touches,
                plain.touches_in(from, &head).expect("touches")
            );
        }
    }
}

/// The walks that read their commits from stdin print what the command-line form does.
///
/// `parents_listing`, `topological_order` and `unreachable_from` pass their commits with
/// `--stdin`, because hundreds of ids on a Windows command line cost a quarter second and
/// past about 790 exceed its length limit. Each is held here to the argv form it replaced,
/// over a history with a merge and an unmerged branch, tips in several orders.
#[test]
fn stdin_revision_walks_print_what_the_command_line_form_prints() {
    let mut repo = TempRepo::new("git-stdin-walks");
    let root = commit(&repo.commit_file("a.txt", "0\n", "root"));
    repo.branch("side");
    let s1 = commit(&repo.commit_file("side.txt", "1\n", "s1"));
    let s2 = commit(&repo.commit_file("side.txt", "2\n", "s2"));
    repo.checkout("main");
    let m1 = commit(&repo.commit_file("a.txt", "1\n", "m1"));
    let merged = commit(&repo.merge("side"));
    repo.branch("loose");
    let loose = commit(&repo.commit_file("loose.txt", "1\n", "loose"));
    repo.checkout("main");
    let head = commit(&repo.commit_file("a.txt", "2\n", "head"));

    let orders: [Vec<&Commit>; 3] = [
        vec![&head, &loose, &s1],
        vec![&s1, &loose, &head, &merged],
        vec![&root, &s2, &m1, &loose],
    ];
    for tips in &orders {
        let git = Repository::open(repo.root()).expect("opens");
        let names: Vec<&str> = tips.iter().map(|c| c.as_str()).collect();
        let mut argv = vec!["rev-list", "--parents"];
        argv.extend(&names);
        assert_eq!(
            git.parents_listing(&names).expect("stdin walk"),
            repo.git_output(&argv),
            "rev-list --parents {names:?}"
        );

        let owned: Vec<Commit> = tips.iter().map(|c| (*c).clone()).collect();
        let mut argv = vec!["rev-list", "--topo-order"];
        let mut sorted = names.clone();
        sorted.sort_unstable();
        argv.extend(&sorted);
        let expected: Vec<Commit> = repo
            .git_output(&argv)
            .lines()
            .map(commit)
            .filter(|c| owned.contains(c))
            .collect();
        assert_eq!(
            git.topological_order(&owned).expect("stdin topo"),
            expected,
            "topo {names:?}"
        );

        let mut argv = vec!["rev-list"];
        argv.extend(&names);
        argv.extend(["--not", head.as_str()]);
        let listed = repo.git_output(&argv);
        let expected: std::collections::BTreeSet<Commit> = owned
            .iter()
            .filter(|c| listed.lines().any(|line| line == c.as_str()))
            .cloned()
            .collect();
        assert_eq!(
            git.unreachable_from(&head, &owned)
                .expect("stdin exclusion"),
            expected,
            "unreachable {names:?}"
        );
    }

    // An unknown commit fails the stdin walk as it failed the argv one.
    let absent = commit("0123456789abcdef0123456789abcdef01234567");
    let git = Repository::open(repo.root()).expect("opens");
    assert!(git.parents_listing(&[absent.as_str()]).is_err());
    assert!(
        git.topological_order(&[absent.clone(), head.clone()])
            .is_err()
    );
    assert!(git.unreachable_from(&head, &[absent]).is_err());
}

#[test]
fn memoised_walks_repeat_their_first_answer() {
    let mut repo = TempRepo::new("git-memo-walks");
    let c1 = commit(&repo.commit_file("a.txt", "1\n", "c1"));
    repo.branch("side");
    let side = commit(&repo.commit_file("side.txt", "s\n", "side"));
    repo.checkout("main");
    let c2 = commit(&repo.commit_file("a.txt", "2\n", "c2"));
    let git = Repository::open(repo.root()).expect("opens");

    let first = git
        .merge_base_all(&[side.clone(), c2.clone()])
        .expect("octopus");
    assert_eq!(first, Some(c1.clone()));
    assert_eq!(
        git.merge_base_all(&[side.clone(), c2.clone()])
            .expect("memo"),
        first
    );

    let tips = [c2.as_str(), side.as_str()];
    let listing = git.parents_listing(&tips).expect("walk");
    assert_eq!(listing.lines().count(), 3, "{listing}");
    assert_eq!(git.parents_listing(&tips).expect("memo"), listing);
    let a = ancestry_over(&git, [c1.clone(), c2.clone(), side.clone()]).expect("builds");
    let b = ancestry_over(&git, [c1.clone(), c2.clone(), side.clone()]).expect("memo");
    for (descendant, ancestor) in [(&c2, &c1), (&side, &c1), (&c2, &side)] {
        assert_eq!(
            a.is_descendant(descendant, ancestor),
            b.is_descendant(descendant, ancestor)
        );
    }
}

/// A batch larger than a pipe in both directions must not deadlock.
///
/// `cat-file --batch` answers while it reads, so a request written whole before any answer
/// is read stalls once both pipes fill: about 70 KB of paths, a ledger near a thousand
/// files. A review caught `akr get` hanging on a 1,201-file ledger. This asks for 2,000
/// files at once, each answer larger than its question, on a thread with a deadline so a
/// regression fails rather than hangs the suite.
#[test]
fn priming_thousands_of_files_in_one_batch_does_not_deadlock() {
    let mut repo = TempRepo::new("git-batch-no-deadlock");
    let body = "x".repeat(200);
    let paths: Vec<String> = (0..2_000)
        .map(|n| format!(".akr/records/demo/a-reasonably-long-record-file-name-{n:05}.akr"))
        .collect();
    for path in &paths {
        repo.write(path, &format!("{path}\n{body}\n"));
    }
    let head = commit(&repo.commit("two thousand files"));
    let root = repo.root().to_path_buf();
    let (done, finished) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let git = Repository::open(&root).expect("opens");
        git.prime_files_at(&head, paths.iter().map(String::as_str));
        let all_read = paths.iter().all(|path| {
            git.file_at(&head, path)
                .expect("reads")
                .is_some_and(|text| text.starts_with(path.as_str()))
        });
        let _ = done.send(all_read);
    });
    let all_read = finished
        .recv_timeout(std::time::Duration::from_secs(120))
        .expect("the batch read finished instead of deadlocking");
    worker.join().expect("worker");
    assert!(
        all_read,
        "every primed file reads back with its own contents"
    );
}

/// A file `git show <rev>:<path>` cannot name still reads back through `file_at`.
///
/// `git show` parses `^-` as a revision suffix and fails, which `file_at` used to report
/// as "absent", so the answer depended on whether a batch had primed the path first. Both
/// now read through `cat-file --batch` and agree.
#[test]
fn file_at_reads_a_path_git_show_cannot_name() {
    let mut repo = TempRepo::new("git-file-at-odd-name");
    let path = ".akr/records/demo/obs^-old.akr";
    let head = commit(&repo.commit_file(path, "kept\n", "odd name"));
    let git = Repository::open(repo.root()).expect("opens");
    assert_eq!(
        git.file_at(&head, path).expect("reads"),
        Some("kept\n".to_owned())
    );
    assert_eq!(
        git.file_at(&head, ".akr/records/demo/absent.akr")
            .expect("reads"),
        None
    );
}

/// Trace dating, now read through one `cat-file --batch` for the whole search, names the
/// commits the same search names when every version is read by `file_at`.
///
/// The trace grows by an entry on some commits and not others, other records come and go
/// beside it, one version of the file does not parse, a revision 2 carries the trace on,
/// and the newest entries are not committed at all.
#[test]
fn trace_dating_reads_history_as_file_at_does() {
    let mut repo = TempRepo::new("git-trace-dating");
    let path = ".akr/records/work.akr";
    let render = |entries: &[String], revision: u32, others: usize| {
        let mut text = String::from("akr 0.1\nproject fixtures\n");
        for other in 0..others {
            text.push_str(&format!(
                "\nrecord fx.work.other{other}/1 : work {{\n    title \"Other {other}\"\n    state proposed\n    intent \"\"\"\n        Other.\n    \"\"\"\n}}\n"
            ));
        }
        for at in 1..=revision {
            text.push_str(&format!(
                "\nrecord fx.work.dated/{at} : work {{\n    title \"Dated\"\n    state proposed\n    intent \"\"\"\n        Dated at {at}.\n    \"\"\"\n    trace [\n"
            ));
            for entry in entries {
                text.push_str(&format!("        \"{entry}\",\n"));
            }
            text.push_str("    ]\n}\n");
        }
        text
    };
    let mut entries: Vec<String> = Vec::new();
    let mut revision = 1;
    for step in 0..26 {
        if step % 3 != 1 {
            entries.push(format!("reason number {step} for the work"));
        }
        if step == 15 {
            revision = 2;
        }
        let text = if step == 9 {
            "akr 0.1\nproject fixtures\n\nrecord {{{\n".to_owned()
        } else {
            render(&entries, revision, step % 4)
        };
        repo.commit_file(path, &text, &format!("step {step}"));
        repo.commit_file("other.txt", &format!("{step}\n"), "unrelated");
    }
    let mut working = entries.clone();
    working.push("written and not yet committed".to_owned());
    working.push("nor this one".to_owned());

    let git = Repository::open(repo.root()).expect("opens");
    let key = akr_core::model::LogicalKey::parse("fx.work.dated").expect("key");
    let dated = akr_core::git::trace_introductions(&git, path, &key, &working).expect("dates");

    // The reference: every version of the file, oldest first, read one `file_at` at a time.
    let plain = Repository::open(repo.root()).expect("opens");
    let mut history = plain.commits_touching(path).expect("history");
    history.reverse();
    let held: Vec<usize> = history
        .iter()
        .map(|commit| {
            let Some(text) = plain.file_at(commit, path).expect("version") else {
                return 0;
            };
            let Some(file) = parse(&text, akr_core::diagnostics::FileId(0)).file else {
                return 0;
            };
            let (ledger, _) = lower_all(&[(path.to_owned(), file)]);
            let mut present = std::collections::BTreeSet::new();
            for record in ledger.revisions_of(&key) {
                if let Some(akr_core::model::ContentValue::Strings(found)) =
                    record.get(akr_core::model::ContentSlot::Trace)
                {
                    present.extend(found.iter().cloned());
                }
            }
            working
                .iter()
                .take_while(|entry| present.contains(*entry))
                .count()
        })
        .collect();
    // The search the old one-process-per-probe code ran, over those versions.
    let mut expected: Vec<Option<Commit>> = vec![None; working.len()];
    let mut from = 0;
    for wanted in 1..=working.len() {
        let (mut low, mut high) = (from, history.len());
        while low < high {
            let middle = low + (high - low) / 2;
            if held[middle] >= wanted {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        if low == history.len() {
            break;
        }
        expected[wanted - 1] = Some(history[low].clone());
        from = low;
    }
    assert_eq!(dated, expected);
    assert!(dated[0].is_some() && dated[working.len() - 1].is_none());
}
