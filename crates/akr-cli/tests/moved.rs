//! `moved` declarations: mapping, scope and watch coverage, `why`, and configuration
//! edits through the public CLI.
mod support;

use support::Example;

fn ok(example: &Example, args: &[&str]) -> String {
    let run = example.run(args);
    assert_eq!(run.code, 0, "akr {}: {}", args.join(" "), run.output());
    run.output()
}

fn add(example: &Example, from: &str, to: &str) {
    ok(example, &["config", "moved", "add", from, to]);
}

#[test]
fn config_add_and_remove_preserve_the_rest_and_round_trip_through_fmt() {
    let example = Example::materialise("moved-config");
    add(&example, "sim/src/project/**", "sim/projection/**");

    let text = example.read_file(".akr/project.akr");
    assert!(text.contains("moved {"), "{text}");
    assert!(text.contains("from \"sim/src/project/**\""), "{text}");
    assert!(text.contains("to \"sim/projection/**\""), "{text}");
    // Namespaces, defaults and their comments survive the edit.
    assert!(text.contains("namespace sys"), "{text}");
    assert!(text.contains("defaults"), "{text}");

    // `config show` returns the file, so the new declaration is listed.
    let show = ok(&example, &["config", "show"]);
    assert!(show.contains("sim/projection/**"), "{show}");

    // The block is canonical syntax: formatting changes nothing.
    ok(&example, &["fmt", "--check", ".akr/project.akr"]);

    // Add is idempotent for the same pair.
    add(&example, "sim/src/project/**", "sim/projection/**");
    assert_eq!(text, example.read_file(".akr/project.akr"));

    ok(
        &example,
        &["config", "moved", "remove", "sim/src/project/**"],
    );
    let after = example.read_file(".akr/project.akr");
    assert!(!after.contains("moved"), "{after}");
    assert!(!after.contains("sim/projection/**"), "{after}");
    assert!(after.contains("namespace sys"), "{after}");
    assert!(after.contains("defaults"), "{after}");
}

#[test]
fn a_duplicate_from_or_a_move_to_itself_is_refused_without_writing() {
    let example = Example::materialise("moved-duplicate");
    add(&example, "sim/src/project/**", "sim/projection/**");
    let before = example.sources();

    let duplicate = example.run(&[
        "config",
        "moved",
        "add",
        "sim/src/project/**",
        "sim/elsewhere/**",
    ]);
    assert_eq!(duplicate.code, 1, "{}", duplicate.output());
    assert!(
        duplicate.output().contains("already exists"),
        "{}",
        duplicate.output()
    );

    let itself = example.run(&[
        "config",
        "moved",
        "add",
        "sim/src/tick/**",
        "sim/src/tick/**",
    ]);
    assert_eq!(itself.code, 1, "{}", itself.output());
    assert!(itself.output().contains("itself"), "{}", itself.output());

    assert_eq!(before, example.sources(), "a refused edit wrote something");
}

#[test]
fn why_maps_prefixes_exactly_and_prefers_the_longest_from() {
    let example = Example::materialise("moved-why");

    // A prefix pair maps the tree and keeps the remainder.
    add(&example, "sim/src/**", "sim/engine/**");
    let prefixed = ok(&example, &["why", "sim/engine/step.rs"]);
    assert!(prefixed.contains("sim/src/step.rs"), "{prefixed}");
    assert!(prefixed.contains(", moved"), "{prefixed}");

    // An exact `from` maps to any path.
    add(&example, "sim/src/step.rs", "sim/timestep.rs");
    let exact = ok(&example, &["why", "sim/timestep.rs"]);
    assert!(exact.contains("sim/src/step.rs"), "{exact}");
    assert!(exact.contains(", moved"), "{exact}");

    // The longest `from` wins: `sim/src/step.rs` now maps to `sim/timestep.rs`, not to
    // `sim/engine/step.rs` through the broader `sim/src/**` pair.
    let broad = ok(&example, &["why", "sim/engine/step.rs"]);
    assert!(!broad.contains("sim/src/step.rs"), "{broad}");
}

#[test]
fn a_good_move_silences_g023_and_a_move_to_nowhere_does_not() {
    let example = Example::materialise("moved-g023");
    example.write_file(
        "missing-code.akr",
        "intent \"Check missing source is still visible.\"\nscope [ path \"sim/src/missing-code/**\" ]\n",
    );
    let run = example.run(&[
        "propose",
        "sys.work.missing-code",
        "--kind",
        "work",
        "--from",
        "missing-code.akr",
        "--no-acceptance",
        "test fixture",
    ]);
    assert_eq!(run.code, 0, "{}", run.output());

    let dead = ok(&example, &["check", "--lenient"]);
    assert!(dead.contains("AKR-G023"), "{dead}");
    assert!(dead.contains("sim/src/missing-code"), "{dead}");

    // The mapped glob matches tracked source, so the scope is not dead.
    add(&example, "sim/src/missing-code/**", "sim/src/**");
    let silenced = ok(&example, &["check", "--lenient"]);
    assert!(
        !silenced.contains("sim/src/missing-code"),
        "a good move did not silence G023: {silenced}"
    );

    // A move whose target matches nothing leaves the scope just as dead, and says so
    // about the glob the record actually wrote.
    ok(
        &example,
        &["config", "moved", "remove", "sim/src/missing-code/**"],
    );
    add(&example, "sim/src/missing-code/**", "nowhere/**");
    let still_dead = ok(&example, &["check", "--lenient"]);
    assert!(still_dead.contains("AKR-G023"), "{still_dead}");
    assert!(still_dead.contains("sim/src/missing-code"), "{still_dead}");
}

#[test]
fn a_watch_goes_stale_after_a_commit_to_the_moved_path() {
    let example = Example::materialise("moved-watch");
    add(&example, "sim/src/step.rs", "sim/timestep.rs");

    // Before the commit the original path has not changed since the observation.
    let before = ok(&example, &["review-queue"]);
    assert!(
        !before.contains("watches \"sim/src/step.rs\" matched by"),
        "{before}"
    );

    example.write_file("sim/timestep.rs", "// the code, moved\n");
    example.git(&["add", "-A"]);
    example.git(&["commit", "--quiet", "-m", "move the timestep"]);

    // The commit touched only the mapped path; the watch still fires because the
    // record's glob covers it.
    let after = ok(&example, &["review-queue"]);
    assert!(
        after.contains("watches \"sim/src/step.rs\" matched by"),
        "{after}"
    );
}
