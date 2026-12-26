//! `akr why <path>` end to end through the binary: which records govern a file, in which
//! order, and what the default listing leaves out.
//!
//! The worked example has a few records that scope real paths, but none that exercises
//! every branch of the match ordering at once. Each test therefore lays one small fixture
//! file into the materialised workspace, with a path (`garden/why/needle.rs`) no example
//! record touches, so the counts and the order are the fixture's alone.

mod support;

use support::Example;

const NEEDLE: &str = "garden/why/needle.rs";

/// The materialised example plus the fixture records described in [`write_fixture`].
fn with_fixture(name: &str) -> Example {
    let example = Example::materialise(name);
    write_fixture(&example);
    example
}

/// Seven records governing [`NEEDLE`], one per interesting case:
///
/// * an exact scope on a `decision` and on a `work` record (kind ordering);
/// * an exact `watches` term under a broader scope (class ordering);
/// * two glob scopes, one wider than the other (prefix ordering);
/// * a head in a dead state (hidden unless `--all`);
/// * an evidence record (hidden unless `--all`).
fn write_fixture(example: &Example) {
    let commit = example.commit(1);
    let text = format!(
        r#"akr 0.1
project save-your-skin

record sim.decision.why-exact/1 : decision {{
    title "Exact scope decision"
    state active
    scope [ path "{NEEDLE}" ]
    topic why-fixture
    decision """
        The exact scope is the strongest match.
        """
    author "test"
    created_at 2026-01-01
}}

record sim.work.why-exact/1 : work {{
    title "Exact scope work"
    state active
    scope [ path "{NEEDLE}" ]
    intent """
        A work record at the same scope as the decision.
        """
    author "test"
    created_at 2026-01-01
}}

record sim.obs.why-watch/1 : observation {{
    title "Exact watch"
    state verified
    scope [ path "garden/**" ]
    statement """
        A watch that names the path exactly, under a broader scope.
        """
    observed_at git:{commit}
    method command
    watches [ "{NEEDLE}" ]
    author "test"
    created_at 2026-01-01
}}

record sim.obs.why-glob-wide/1 : observation {{
    title "Wide glob"
    state verified
    scope [ path "garden/**" ]
    statement """
        The wide glob.
        """
    observed_at git:{commit}
    method command
    author "test"
    created_at 2026-01-01
}}

record sim.obs.why-glob-narrow/1 : observation {{
    title "Narrow glob"
    state verified
    scope [ path "garden/why/**" ]
    statement """
        The narrow glob.
        """
    observed_at git:{commit}
    method command
    author "test"
    created_at 2026-01-01
}}

record sim.work.why-dead/1 : work {{
    title "Dead work"
    state superseded
    scope [ path "{NEEDLE}" ]
    intent """
        A head in a dead state.
        """
    author "test"
    created_at 2026-01-01
}}

record sim.evidence.why-exact/1 : evidence {{
    title "Evidence at the needle"
    state verified
    scope [ path "{NEEDLE}" ]
    result pass
    method command
    observed_at git:{commit}
    command "true"
    author "test"
    created_at 2026-01-01
}}
"#
    );
    example.write_file(".akr/records/sim/why_fixture.akr", &text);
}

fn position(haystack: &str, needle: &str) -> usize {
    haystack
        .find(needle)
        .unwrap_or_else(|| panic!("{needle} is not in:\n{haystack}"))
}

#[test]
fn exact_scope_beats_exact_watch_beats_glob_and_a_decision_beats_work() {
    let example = with_fixture("why-match-order");
    let run = example.run(&["why", NEEDLE]);
    assert_eq!(run.code, 0, "{}", run.output());
    let out = &run.stdout;

    let decision = position(out, "@sim.decision.why-exact/1");
    let work = position(out, "@sim.work.why-exact/1");
    let watch = position(out, "@sim.obs.why-watch/1");
    let narrow = position(out, "@sim.obs.why-glob-narrow/1");
    let wide = position(out, "@sim.obs.why-glob-wide/1");

    assert!(decision < work, "a decision sorts before work:\n{out}");
    assert!(
        work < watch,
        "an exact scope sorts before an exact watch:\n{out}"
    );
    assert!(watch < narrow, "an exact watch sorts before a glob:\n{out}");
    assert!(narrow < wide, "the narrower glob sorts first:\n{out}");

    // The line says which scope matched, not merely that something did.
    assert!(out.contains(&format!("(scope {NEEDLE:?})")), "{out}");
}

#[test]
fn dead_heads_and_evidence_are_left_out_but_counted() {
    let example = with_fixture("why-hidden");
    let run = example.run(&["why", NEEDLE]);
    assert_eq!(run.code, 0, "{}", run.output());
    let out = &run.stdout;

    assert!(!out.contains("@sim.work.why-dead/1"), "{out}");
    assert!(!out.contains("@sim.evidence.why-exact/1"), "{out}");
    assert!(out.contains("1 head in a dead state left out"), "{out}");
    assert!(out.contains("1 evidence record left out"), "{out}");
    assert!(out.contains("--all includes them"), "{out}");
    assert!(out.contains("showing 5 of 7"), "{out}");
}

#[test]
fn all_shows_the_dead_head_and_the_evidence() {
    let example = with_fixture("why-all");
    let run = example.run(&["why", NEEDLE, "--all"]);
    assert_eq!(run.code, 0, "{}", run.output());
    let out = &run.stdout;

    assert!(out.contains("@sim.work.why-dead/1"), "{out}");
    assert!(out.contains("@sim.evidence.why-exact/1"), "{out}");
    assert!(!out.contains("left out"), "{out}");
    assert!(out.contains("showing 7 of 7"), "{out}");
}

#[test]
fn limit_cuts_the_listing_and_says_how_many_it_cut() {
    let example = with_fixture("why-limit");
    let run = example.run(&["why", NEEDLE, "--limit", "2"]);
    assert_eq!(run.code, 0, "{}", run.output());
    let out = &run.stdout;

    assert!(out.contains("showing 2 of 7"), "{out}");
    assert!(out.contains("3 cut by the limit of 2"), "{out}");
    assert!(out.contains("@sim.decision.why-exact/1"), "{out}");
    assert!(out.contains("@sim.work.why-exact/1"), "{out}");
    assert!(!out.contains("@sim.obs.why-watch/1"), "{out}");
}

#[test]
fn a_dot_slash_and_a_backslash_spelling_normalise_to_the_same_query() {
    let example = with_fixture("why-normalise");
    let plain = example.run(&["why", NEEDLE]);
    let dotted = example.run(&["why", &format!("./{NEEDLE}")]);
    let slashed = example.run(&["why", r"garden\why\needle.rs"]);
    assert_eq!(plain.code, 0, "{}", plain.output());

    assert_eq!(plain.stdout, dotted.stdout, "{}", dotted.output());
    assert_eq!(plain.stdout, slashed.stdout, "{}", slashed.output());
    assert_eq!(plain.code, dotted.code);
    assert_eq!(plain.code, slashed.code);
}

#[test]
fn no_match_is_an_empty_answer_not_a_failure() {
    let example = with_fixture("why-no-match");
    let run = example.run(&["why", "no/such/file.rs"]);
    assert_eq!(run.code, 0, "{}", run.output());
    assert!(
        run.stdout.contains("no records govern no/such/file.rs"),
        "{}",
        run.output()
    );
}

#[test]
fn the_same_query_twice_is_byte_identical() {
    let example = with_fixture("why-deterministic");
    let first = example.run(&["why", NEEDLE, "--all"]);
    let second = example.run(&["why", NEEDLE, "--all"]);
    assert_eq!(first.code, 0, "{}", first.output());
    assert_eq!(first.stdout, second.stdout);
    assert_eq!(first.stderr, second.stderr);
    assert_eq!(first.code, second.code);
}
