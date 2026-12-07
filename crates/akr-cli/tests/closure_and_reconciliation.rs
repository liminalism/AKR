//! End-to-end tests for closure discipline, acceptance hygiene, manual signoff,
//! papercut reopen/local-only/collate --close-source, milestone traces, search
//! truncation visibility, and degraded build view refresh.

use crate::support::Example;

#[test]
fn work_acceptance_gate_enforces_checks_on_new_work_with_opt_out_and_keeps_legacy_valid() {
    let example = Example::materialise("closure-acceptance-gate");

    // 1. Proposing a new live work record without acceptance checks is refused (AKR-T006).
    example.write_file("bare-work.akr", "intent \"Bare work without checks.\"\n");
    let refused = example.run(&[
        "propose",
        "sys.work.no-checks",
        "--kind",
        "work",
        "--from",
        "bare-work.akr",
    ]);
    assert_eq!(refused.code, 1, "{}", refused.output());
    assert!(
        refused.output().contains("AKR-T006"),
        "expected AKR-T006: {}",
        refused.output()
    );

    // 2. Explicit `--no-acceptance` opt-out succeeds and persists in `note`.
    let opted = example.run(&[
        "propose",
        "sys.work.spike",
        "--kind",
        "work",
        "--from",
        "bare-work.akr",
        "--no-acceptance",
        "exploratory latency spike",
    ]);
    assert_eq!(opted.code, 0, "{}", opted.output());
    let get = example.run(&["get", "sys.work.spike", "--detail", "canonical"]);
    assert!(
        get.stdout.contains("no_acceptance: exploratory latency spike"),
        "{}",
        get.stdout
    );

    // 3. Legacy pre-existing work without acceptance checks remains revisable (non-retroactive).
    let legacy = example.run(&[
        "revise",
        "sys.work.m3-plan",
        "--title",
        "M3 plan of record (updated)",
    ]);
    assert_eq!(legacy.code, 0, "{}", legacy.output());
}

#[test]
fn partial_completion_closure_queue_and_manual_signoff_work_end_to_end() {
    let example = Example::materialise("closure-signoff-flow");

    // Help text documents both --partial and --signoff.
    let help = example.run(&["complete", "--help"]);
    assert_eq!(help.code, 0, "{}", help.output());
    assert!(help.stdout.contains("--partial"), "{}", help.stdout);
    assert!(help.stdout.contains("--signoff"), "{}", help.stdout);

    // Propose an active work record with one command check and one manual check.
    example.write_file(
        "mixed-work.akr",
        "state active\n\
         intent \"Ship new renderer pass.\"\n\
         acceptance {\n\
             check unit {\n\
                 statement \"Unit tests pass\"\n\
                 method command\n\
                 command \"cargo test\"\n\
             }\n\
             check visual {\n\
                 statement \"Visual frame looks clean\"\n\
                 method manual\n\
             }\n\
         }\n",
    );
    let proposed = example.run(&[
        "propose",
        "sys.work.mixed-pass",
        "--kind",
        "work",
        "--title",
        "Mixed verification pass",
        "--from",
        "mixed-work.akr",
    ]);
    assert_eq!(proposed.code, 0, "{}", proposed.output());

    // Stamp the command check partially without completing yet.
    let partial = example.run(&[
        "complete",
        "sys.work.mixed-pass",
        "--partial",
        "--pass",
        "unit",
    ]);
    assert_eq!(partial.code, 0, "{}", partial.output());

    // Closure review queue and views now surface it as awaiting_human_signoff.
    let queue = example.run(&["review-queue", "--closure-only"]);
    assert_eq!(queue.code, 0, "{}", queue.output());
    assert!(
        queue.stdout.contains("sys.work.mixed-pass/1"),
        "{}",
        queue.stdout
    );
    assert!(
        queue.stdout.contains("awaiting_human_signoff"),
        "{}",
        queue.stdout
    );

    let backlog = example.run(&["view", "outstanding-work"]);
    assert_eq!(backlog.code, 0, "{}", backlog.output());
    assert!(
        backlog.stdout.contains("## Ready for closure or signoff"),
        "{}",
        backlog.stdout
    );
    assert!(
        backlog.stdout.contains("sys.work.mixed-pass/1"),
        "{}",
        backlog.stdout
    );

    let review_view = example.run(&["view", "review-required"]);
    assert_eq!(review_view.code, 0, "{}", review_view.output());
    assert!(
        review_view.stdout.contains("## Closure candidates"),
        "{}",
        review_view.stdout
    );

    // Complete with ergonomic --signoff + --note (creates manual pass evidence automatically).
    let signed = example.run(&[
        "complete",
        "sys.work.mixed-pass",
        "--signoff",
        "visual",
        "--note",
        "Inspected rendered frame at 150% DPI",
    ]);
    assert_eq!(signed.code, 0, "{}", signed.output());

    let done = example.run(&["get", "sys.work.mixed-pass"]);
    assert!(done.stdout.contains("state completed"), "{}", done.stdout);
}

#[test]
fn milestone_trace_and_papercut_reopen_work() {
    let example = Example::materialise("closure-milestone-trace-reopen");

    // Trace on a milestone now succeeds.
    let traced = example.run(&[
        "trace",
        "sys.milestone.m3-playable-day",
        "deferred asset audit until projection rewrite lands",
    ]);
    assert_eq!(traced.code, 0, "{}", traced.output());
    let get = example.run(&["get", "sys.milestone.m3-playable-day", "--detail", "canonical"]);
    assert!(
        get.stdout
            .contains("deferred asset audit until projection rewrite lands"),
        "{}",
        get.stdout
    );

    // Log, close, and reopen a papercut.
    let logged = example.run(&[
        "papercut",
        "-m",
        "tester",
        "transient harness glitch during test run",
    ]);
    assert_eq!(logged.code, 0, "{}", logged.output());
    let key = "sys.papercut.transient-harness-glitch-during-test-run";

    let closed = example.run(&["papercut", "close", key]);
    assert_eq!(closed.code, 0, "{}", closed.output());
    let closed_view = example.run(&["view", "papercuts"]);
    assert!(closed_view.stdout.contains("[closed"), "{}", closed_view.stdout);

    let reopened = example.run(&["papercut", "reopen", key]);
    assert_eq!(reopened.code, 0, "{}", reopened.output());
    let open_view = example.run(&["view", "papercuts"]);
    assert!(
        open_view.stdout.contains("Local: 1 open, 0 closed"),
        "{}",
        open_view.stdout
    );
}

#[test]
fn search_reports_truncation_and_all_returns_every_match() {
    let example = Example::materialise("closure-search-truncation");
    assert_eq!(example.run(&["build"]).code, 0);

    let limited = example.run(&["search", "--kind", "work", "--limit", "2"]);
    assert_eq!(limited.code, 0, "{}", limited.output());
    assert!(
        limited.stdout.contains("truncated; pass --all or --limit"),
        "{}",
        limited.stdout
    );

    let limited_json = example.run(&["--format", "json", "search", "--kind", "work", "--limit", "2"]);
    assert_eq!(limited_json.code, 0, "{}", limited_json.output());
    assert!(
        limited_json.stdout.contains("\"truncated\": true"),
        "{}",
        limited_json.stdout
    );

    let all = example.run(&["--format", "json", "search", "--kind", "work", "--all"]);
    assert_eq!(all.code, 0, "{}", all.output());
    assert!(
        all.stdout.contains("\"truncated\": false"),
        "{}",
        all.stdout
    );
}

#[test]
fn papercut_local_only_view_and_collate_close_source_work() {
    let sister = Example::materialise("closure-collate-sister");
    let owner = Example::materialise("closure-collate-owner");
    let scan_dir = std::env::temp_dir().join(format!(
        "akr-collate-close-source-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&scan_dir);
    std::fs::create_dir_all(&scan_dir).expect("create scan dir");

    // Log one local and one external papercut in sister.
    assert_eq!(
        sister
            .run(&["papercut", "-m", "agent", "local sister friction"])
            .code,
        0
    );
    assert_eq!(
        sister
            .run(&[
                "papercut",
                "-m",
                "agent",
                "--about",
                "sys",
                "external owner tool friction",
            ])
            .code,
        0
    );

    // Local-only view hides the external entry.
    let local_view = sister.run(&["view", "papercuts", "--local-only"]);
    assert_eq!(local_view.code, 0, "{}", local_view.output());
    assert!(
        local_view.stdout.contains("local sister friction"),
        "{}",
        local_view.stdout
    );
    assert!(
        !local_view.stdout.contains("external owner tool friction"),
        "{}",
        local_view.stdout
    );

    // Put a copy of sister under scan_dir so collate scans only our isolated fixture.
    let sister_copy = scan_dir.join("sister");
    copy_dir_all(sister.root(), &sister_copy);

    // Collate with --close-source absorbs into owner AND closes the source papercut in sister_copy.
    let collated = owner.run(&[
        "papercut",
        "collate",
        "--projects",
        scan_dir.to_str().expect("utf8 path"),
        "--about",
        "sys",
        "--close-source",
    ]);
    assert_eq!(collated.code, 0, "{}", collated.output());
    assert!(
        collated
            .stdout
            .contains("closed 1 absorbed source papercut in sister workspaces"),
        "{}",
        collated.stdout
    );

    let sister_view = owner.run(&[
        "--dir",
        sister_copy.to_str().expect("utf8 path"),
        "view",
        "papercuts",
    ]);
    assert_eq!(sister_view.code, 0, "{}", sister_view.output());
    assert!(
        sister_view
            .stdout
            .contains("external (`--about`): 0 open, 1 closed"),
        "{}",
        sister_view.stdout
    );

    let _ = std::fs::remove_dir_all(&scan_dir);
}

#[test]
fn degraded_build_refreshes_views_on_record_fatal_without_certifying_lock() {
    let example = Example::materialise("closure-degraded-build");
    assert_eq!(example.run(&["build"]).code, 0);

    // Introduce a per-record type error (scratch artifact citation AKR-T023) directly into
    // an evidence record file, simulating a checkout whose scratch directory is absent.
    let head = example.commit(5).to_owned();
    let bad = format!(
        "\nrecord sys.evidence.missing-scratch/1 : evidence {{\n    \
             title \"Missing scratch file\"\n    \
             result pass\n    \
             method command\n    \
             observed_at git:{head}\n    \
             artifact \".agent/scratch/gone/out.txt\"\n\
         }}\n"
    );
    let mut ev = example.read_file(".akr/records/sys/evidence.akr");
    ev.push_str(&bad);
    example.write_file(".akr/records/sys/evidence.akr", &ev);

    let build = example.run(&["build"]);
    assert_eq!(build.code, 1, "{}", build.output());
    assert!(build.output().contains("AKR-T023"), "{}", build.output());
    assert!(
        build.output().contains("degraded build: wrote docs/generated/"),
        "{}",
        build.output()
    );
}

fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) {
    std::fs::create_dir_all(dst).expect("mkdir");
    for entry in std::fs::read_dir(src).expect("read_dir") {
        let entry = entry.expect("entry");
        let ty = entry.file_type().expect("file_type");
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).expect("copy");
        }
    }
}
