//! The five write operations of `docs/07` §6, exercised over copies of both worked
//! examples in temporary directories.
//!
//! Every test works on a copy: the operations write to disk, and a test that mutated the
//! committed examples would be a test that broke the repository.

mod ops_support;

#[path = "ops_atomicity.rs"]
mod ops_atomicity;
#[path = "ops_concurrency.rs"]
mod ops_concurrency;
#[path = "secrets.rs"]
mod secrets;
#[path = "store_index.rs"]
mod store_index;
#[path = "store_schema.rs"]
mod store_schema;

use akr_core::model::{
    Class, Commit, ContentSlot, ContentValue, Kind, Outcome as DispositionOutcome, Record,
    RecordBuilder, Reference, Relation, RevisionId, Segment, State, key,
};
use akr_core::ops::{self, DispositionRequest, Edits, ReviseMode, WriteContext, conventional_file};
use ops_support::Sandbox;
use std::collections::BTreeSet;

fn term(key_text: &str, title: &str) -> Record {
    let mut record = RecordBuilder::new(key_text, 1, Kind::Policy)
        .title(title)
        .all_scope()
        .build();
    record.content.insert(
        ContentSlot::Rule,
        ContentValue::prose("A definition supplied by the caller, as `--from` would."),
    );
    record
}

// -------------------------------------------------------------------------------------
// propose
// -------------------------------------------------------------------------------------

#[test]
fn propose_creates_revision_one_in_the_conventional_file() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir()).with_author("tester");
    let target = key("sys.term.audit-lane");

    let applied = ops::propose(
        &context,
        &target,
        Kind::Policy,
        "Audit lane",
        Some(term("sys.term.audit-lane", "Audit lane")),
    )
    .expect("a well-formed proposal is accepted");

    assert_eq!(applied.operation, ops::Operation::Propose);
    assert_eq!(applied.changes.len(), 1);
    assert_eq!(applied.changes[0].kind, ops::ChangeKind::Created);
    assert_eq!(
        applied.files,
        vec![conventional_file(&target, Kind::Policy)]
    );
    assert!(applied.lock_stale, "a new revision needs a new seal");

    // The record is on disk, in the state its class starts in, and the tree still parses.
    let reloaded = sandbox.ledger();
    let head = reloaded.head(&target).expect("the new head");
    assert_eq!(head.id.revision, 1);
    assert_eq!(
        head.state,
        State::Proposed,
        "a new record starts unaccepted (docs/07 §6)"
    );
    assert_eq!(head.author.as_deref(), Some("tester"));
    sandbox.assert_canonical();
}

#[test]
fn propose_refuses_invalid_or_duplicate_proposals_without_writing() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let before = sandbox.snapshot();

    let refused = ops::propose(
        &context,
        &key("sys.term.playable-day"),
        Kind::Policy,
        "again",
        None,
    )
    .expect_err("the key already exists");
    assert_eq!(refused.code.as_str(), "AKR-L041");
    assert!(refused.help.is_some_and(|h| h.contains("akr revise")));

    // No `rule`, which V-008 requires of a policy. A bare proposal is refused rather
    // than written with a placeholder body.
    let refused = ops::propose(
        &context,
        &key("sys.policy.bare"),
        Kind::Policy,
        "Bare",
        None,
    )
    .expect_err("a policy with no rule does not validate");
    assert_eq!(refused.code.as_str(), "AKR-C031");
    assert!(
        refused
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "AKR-T001")
    );

    let refused = ops::propose(
        &context,
        &key("nope.policy.stranger"),
        Kind::Policy,
        "Stranger",
        Some(term("nope.policy.stranger", "Stranger")),
    )
    .expect_err("the namespace is not declared");
    assert!(
        refused
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "AKR-L004")
    );

    assert_eq!(before, sandbox.snapshot(), "refusals write nothing");
}

#[test]
fn propose_many_writes_every_record_in_one_atomic_pass() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir()).with_author("tester");
    let records = vec![
        term("sys.term.batch-alpha", "Batch alpha"),
        term("sys.term.batch-beta", "Batch beta"),
    ];

    let applied = ops::propose_many(&context, &records).expect("the batch is valid");
    assert_eq!(applied.changes.len(), 2);
    assert_eq!(
        applied.files.len(),
        1,
        "both terms share one canonical file"
    );
    let ledger = sandbox.ledger();
    for key_text in ["sys.term.batch-alpha", "sys.term.batch-beta"] {
        assert!(
            ledger.head(&key(key_text)).is_ok(),
            "{key_text} was written"
        );
    }
    sandbox.assert_canonical();
}

#[test]
fn propose_many_rejects_a_duplicate_without_writing_anything() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let before = sandbox.snapshot();
    let records = vec![
        term("sys.term.batch-duplicate", "First"),
        term("sys.term.batch-duplicate", "Second"),
    ];

    let refused = ops::propose_many(&context, &records).expect_err("duplicate batch key");
    assert_eq!(refused.code.as_str(), "AKR-L041");
    assert_eq!(before, sandbox.snapshot(), "a refused batch writes nothing");
}

// -------------------------------------------------------------------------------------
// revise
// -------------------------------------------------------------------------------------

#[test]
fn revise_edits_a_proposed_head_in_place() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    // `sim.decision.timestep-4ms` is the example's one `proposed` normative head.
    let target = key("sim.decision.timestep-4ms");
    let before = sandbox.ledger().head(&target).expect("the head").id.clone();

    let applied = ops::revise(
        &context,
        &target,
        ReviseMode::Auto,
        &Edits {
            title: Some("Fix the simulator timestep at 4 ms (revised)".to_owned()),
            ..Edits::default()
        },
    )
    .expect("a proposed head is editable");

    assert_eq!(applied.changes[0].kind, ops::ChangeKind::Edited);
    let after = sandbox.ledger();
    let head = after.head(&target).expect("the head");
    assert_eq!(head.id, before, "a proposed head is edited, not duplicated");
    assert!(head.title.ends_with("(revised)"));
    assert_eq!(after.revisions_of(&target).len(), 1);
}

#[test]
fn revise_creates_a_new_revision_from_a_sealed_head() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let target = key("sys.term.playable-day");

    let applied = ops::revise(
        &context,
        &target,
        ReviseMode::Auto,
        &Edits {
            title: Some("Playable day, restated".to_owned()),
            ..Edits::default()
        },
    )
    .expect("a sealed head produces a new revision");

    assert_eq!(
        applied.changes.len(),
        2,
        "the new revision and the retired one"
    );
    let after = sandbox.ledger();
    assert_eq!(after.revisions_of(&target).len(), 2);
    let head = after.head(&target).expect("the head");
    assert_eq!(head.id.revision, 2);
    assert_eq!(
        head.state,
        State::Active,
        "a revision keeps the state it inherits from the sealed head (D-043)"
    );
    assert!(
        head.targets(akr_core::model::Relation::Supersedes)
            .iter()
            .any(|t| t.revision == Some(1)),
        "the new revision must declare what it supersedes"
    );
    // Revision 1 is retired in the same write. Leaving it live would be two live heads,
    // and `docs/07` §4 refuses to write a ledger that does not validate.
    let first = after
        .get(&akr_core::model::RevisionId::new(target, 1))
        .expect("revision 1");
    assert_eq!(first.state, State::Superseded);
    sandbox.assert_canonical();
}

#[test]
fn revise_applies_an_explicit_state_to_the_new_revision_of_a_sealed_head() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let target = key("sys.work.m3-audio-pass");

    ops::revise(
        &context,
        &target,
        ReviseMode::Auto,
        &Edits {
            state: Some(State::Active),
            ..Edits::default()
        },
    )
    .expect("the requested lifecycle state lands on the successor");

    let after = sandbox.ledger();
    let head = after.head(&target).expect("the successor head");
    assert_eq!(head.id.revision, 2);
    assert_eq!(head.state, State::Active);
    let first = after
        .get(&akr_core::model::RevisionId::new(target, 1))
        .expect("the retired ready revision");
    assert_eq!(first.state, State::Superseded);
}

fn policy_pinning_evidence(key_text: &str, evidence: &str, revision: u32) -> Record {
    let mut record = RecordBuilder::new(key_text, 1, Kind::Policy)
        .title("Pins a sealed evidence record")
        .all_scope()
        .build();
    record.state = State::Active;
    record.content.insert(
        ContentSlot::Rule,
        ContentValue::prose("The demo is what this policy stands on."),
    );
    record.relations.insert(
        Relation::SupportedBy,
        vec![Reference::pinned(key(evidence), revision)],
    );
    record.relations.insert(
        Relation::DerivedFrom,
        vec![Reference::pinned(key(evidence), revision)],
    );
    record
}

#[test]
fn revise_repoints_non_historical_pins_and_leaves_historical_ones() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir()).with_author("tester");
    let evidence = key("sys.evidence.playable-day-demo");
    let pin = key("sys.policy.evidence-pin");

    ops::propose(
        &context,
        &pin,
        Kind::Policy,
        "Pins a sealed evidence record",
        Some(policy_pinning_evidence(
            "sys.policy.evidence-pin",
            "sys.evidence.playable-day-demo",
            1,
        )),
    )
    .expect("a well-formed pinning policy is accepted");

    let applied = ops::revise(
        &context,
        &evidence,
        ReviseMode::Auto,
        &Edits {
            title: Some("Recorded full-day session, restated".to_owned()),
            state: Some(State::Verified),
            ..Edits::default()
        },
    )
    .expect("the pin must follow in the same write rather than refuse with AKR-L021");

    assert!(
        applied
            .notes
            .iter()
            .any(|note| note.contains("repointed")
                && note.contains("sys.evidence.playable-day-demo/1")),
        "the write names the follow: {:?}",
        applied.notes
    );

    let after = sandbox.ledger();
    let referrer = after.head(&pin).expect("the pinning policy");
    assert_eq!(
        referrer.id.revision, 1,
        "the referrer is not itself revised"
    );
    assert_eq!(
        referrer.targets(Relation::SupportedBy),
        &[Reference::pinned(evidence.clone(), 2)],
        "the live non-historical pin follows onto the successor"
    );
    assert_eq!(
        referrer.targets(Relation::DerivedFrom),
        &[Reference::pinned(evidence, 1)],
        "the historical pin stays on the retired revision"
    );
}

#[test]
fn revise_refuses_sealed_in_place_and_unknown_key() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let before = sandbox.snapshot();

    let refused = ops::revise(
        &context,
        &key("sys.term.playable-day"),
        ReviseMode::InPlace,
        &Edits {
            title: Some("nope".to_owned()),
            ..Edits::default()
        },
    )
    .expect_err("sealed bodies are immutable");
    assert_eq!(refused.code.as_str(), "AKR-C032");

    let refused = ops::revise(
        &context,
        &key("sys.term.absent"),
        ReviseMode::Auto,
        &Edits::default(),
    )
    .expect_err("there is nothing to revise");
    assert_eq!(refused.code.as_str(), "AKR-L001");
    assert_eq!(before, sandbox.snapshot(), "refusals write nothing");
}

// -------------------------------------------------------------------------------------
// supersede
// -------------------------------------------------------------------------------------

/// Proposes a plan and a child that **pins** revision 1 of it.
///
/// Neither committed example has a head with children pinned to it — in both, the
/// children pin the superseded revision, which is what the disposition already accounts
/// for. So the scenario that makes V-017 fire has to be built.
fn plan_with_a_child(context: &WriteContext) {
    let mut plan = RecordBuilder::new("sys.work.demo-plan", 1, Kind::Work)
        .title("Demo plan")
        .build();
    plan.content.insert(
        ContentSlot::Intent,
        ContentValue::prose("A plan with one child."),
    );
    plan.content.insert(
        ContentSlot::Note,
        ContentValue::prose("no_acceptance: test fixture"),
    );
    ops::propose(
        context,
        &key("sys.work.demo-plan"),
        Kind::Work,
        "Demo plan",
        Some(plan),
    )
    .expect("the plan proposes");

    let mut child = RecordBuilder::new("sys.work.demo-child", 1, Kind::Work)
        .title("Demo child")
        .state(State::Ready)
        .rel(akr_core::model::Relation::PartOf, "@sys.work.demo-plan/1")
        .build();
    child.content.insert(
        ContentSlot::Intent,
        ContentValue::prose("A child pinned to revision 1."),
    );
    child.content.insert(
        ContentSlot::Note,
        ContentValue::prose("no_acceptance: test fixture"),
    );
    ops::propose(
        context,
        &key("sys.work.demo-child"),
        Kind::Work,
        "Demo child",
        Some(child),
    )
    .expect("the child proposes");
}

#[test]
fn supersede_lists_the_children_it_needs_a_disposition_for() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    plan_with_a_child(&context);
    let before = sandbox.snapshot();

    let refused = ops::supersede(&context, &key("sys.work.demo-plan"), &[])
        .expect_err("a replan may not drop a child silently");

    assert_eq!(refused.code.as_str(), "AKR-R014");
    assert_eq!(refused.unfinished_children.len(), 1);
    assert_eq!(
        refused.unfinished_children[0].key,
        key("sys.work.demo-child")
    );
    assert_eq!(refused.unfinished_children[0].state, State::Ready);
    assert!(refused.help.is_some_and(|h| h.contains("--disposition")));
    assert_eq!(before, sandbox.snapshot(), "a refusal writes nothing");
}

#[test]
fn supersede_writes_once_every_child_is_dispositioned() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    plan_with_a_child(&context);

    let applied = ops::supersede(
        &context,
        &key("sys.work.demo-plan"),
        &[DispositionRequest {
            child: key("sys.work.demo-child"),
            outcome: DispositionOutcome::CarriedForward,
            into: Some(key("sys.track.lighting")),
            note: Some("Standing work, not this plan's.".to_owned()),
        }],
    )
    .expect("a replan that accounts for its child is accepted");

    assert_eq!(
        applied.changes.len(),
        2,
        "the old head and the new revision"
    );
    assert!(applied.lock_stale);

    let after = sandbox.ledger();
    let target = key("sys.work.demo-plan");
    assert_eq!(after.revisions_of(&target).len(), 2);
    let head = after.head(&target).expect("the head");
    assert_eq!(head.id.revision, 2);
    assert_eq!(head.dispositions.len(), 1);
    assert_eq!(
        head.dispositions[0].outcome,
        DispositionOutcome::CarriedForward
    );
    let old = after
        .get(&akr_core::model::RevisionId::new(target, 1))
        .expect("the old head");
    assert_eq!(old.state, State::Superseded);
    sandbox.assert_canonical();
}

/// Superseding a plan whose children pin an *earlier* revision needs no disposition: the
/// replan that retired that revision already accounted for them.
#[test]
fn supersede_demands_nothing_when_no_child_pins_the_head() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());

    let applied = ops::supersede(&context, &key("sys.work.m3-plan"), &[])
        .expect("no child pins revision 2, so nothing is unaccounted for");
    assert_eq!(applied.changes.len(), 2);
    assert_eq!(
        sandbox
            .ledger()
            .head(&key("sys.work.m3-plan"))
            .expect("the head")
            .id
            .revision,
        3
    );
}

#[test]
fn supersede_with_links_an_already_proposed_replacement_key_atomically() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir()).with_author("tester");
    let old_key = key("sys.term.legacy-session");
    let new_key = key("sys.term.playable-session");
    ops::propose(
        &context,
        &old_key,
        Kind::Policy,
        "Legacy session",
        Some(term("sys.term.legacy-session", "Legacy session")),
    )
    .expect("the old term can be introduced without existing dependants");
    ops::revise(
        &context,
        &old_key,
        ReviseMode::InPlace,
        &Edits {
            state: Some(State::Active),
            ..Edits::default()
        },
    )
    .expect("the old term is accepted before replacement");
    ops::propose(
        &context,
        &new_key,
        Kind::Policy,
        "Playable session",
        Some(term("sys.term.playable-session", "Playable session")),
    )
    .expect("the replacement is reviewed as a proposal first");

    let applied = ops::supersede_with(&context, &old_key, &new_key, &[])
        .expect("the graph transition is atomic");
    assert_eq!(applied.changes.len(), 2);

    let ledger = sandbox.ledger();
    assert_eq!(
        ledger.head(&old_key).expect("old head").state,
        State::Superseded
    );
    let replacement = ledger.head(&new_key).expect("replacement head");
    assert_eq!(replacement.state, State::Proposed);
    assert_eq!(
        replacement.targets(akr_core::model::Relation::Supersedes),
        &[Reference::pinned(old_key, 1)]
    );
}

/// The replacement for the live `lege.decision.renderer-boundary/2`, on its topic.
fn snapshot_decision() -> Record {
    RecordBuilder::new("lege.decision.snapshot-interface", 1, Kind::Decision)
        .title("The viewer reads a snapshot interface")
        .path_scope("lege/**")
        .topic("renderer-boundary")
        .prose(
            ContentSlot::Decision,
            "The viewer reads a frame snapshot through a narrow read-only interface.",
        )
        .rel(Relation::Resolves, "@lege.question.text-rendering-owner")
        .build()
}

#[test]
fn supersede_into_creates_a_same_topic_decision_in_one_write() {
    // The papercut: proposing the replacement first is AKR-R002 while both decisions are
    // live, so the replacement had to be proposed without its topic, dependants repointed
    // by hand, the old one superseded, and the topic added back with a revise.
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir()).with_author("tester");
    let old_key = key("lege.decision.renderer-boundary");
    let new_key = key("lege.decision.snapshot-interface");

    let detour = ops::propose(
        &context,
        &new_key,
        Kind::Decision,
        "",
        Some(snapshot_decision()),
    )
    .expect_err("two live decisions on one topic");
    assert!(
        detour
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "AKR-R002"),
        "{:?}",
        detour.diagnostics
    );

    let before = sandbox.snapshot();
    let applied = ops::supersede_into(
        &context,
        &old_key,
        &new_key,
        Some(ops::NewSuccessor {
            title: String::new(),
            template: Some(snapshot_decision()),
        }),
        &[],
    )
    .expect("one write creates the successor and retires the old head");
    assert_ne!(before, sandbox.snapshot());

    let ledger = sandbox.ledger();
    let old = ledger.head(&old_key).expect("old head");
    assert_eq!(old.id.revision, 2);
    assert_eq!(old.state, State::Superseded);
    let successor = ledger.head(&new_key).expect("successor");
    assert_eq!(successor.id.revision, 1);
    assert_eq!(successor.state, State::Proposed);
    assert_eq!(successor.title, "The viewer reads a snapshot interface");
    assert_eq!(
        successor.topic.as_ref().map(Segment::as_str),
        Some("renderer-boundary")
    );
    assert_eq!(successor.author.as_deref(), Some("tester"));
    assert_eq!(
        successor.targets(Relation::Supersedes),
        &[Reference::pinned(old_key.clone(), 2)]
    );

    // The live work item that depended on the old decision follows it: it could not
    // have been repointed first, because the successor did not exist.
    let work = ledger
        .head(&key("lege.work.extract-render-graph"))
        .expect("dependant");
    assert_eq!(
        work.targets(Relation::DependsOn),
        &[Reference::head(new_key.clone())]
    );
    assert!(
        applied.notes.iter().any(|n| n.contains("repointed")),
        "{:?}",
        applied.notes
    );
    sandbox.assert_canonical();
}

/// A corrected observation for `lege.obs.frame-budget-headroom/1`.
fn corrected_observation() -> Record {
    RecordBuilder::new(
        "lege.obs.frame-budget-headroom-corrected",
        1,
        Kind::Observation,
    )
    .title("Day-loop frames exceed the budget on the barn transition")
    .path_scope("lege/src/render/**")
    .prose(
        ContentSlot::Statement,
        "Re-measured: the barn interior transition reaches 17.2 ms, over the 16 ms budget.",
    )
    .enum_value(ContentSlot::Method, "instrumented")
    .filled()
    .build()
}

#[test]
fn supersede_into_replaces_a_verified_observation_with_a_new_verified_one() {
    // The papercut: an observation is `verified` from the moment it exists, so a
    // proposed-first replacement was already sealed and `supersede --with` refused it
    // (AKR-C032), recommending a sealed revise the project's workflow forbids.
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let old_key = key("lege.obs.frame-budget-headroom");
    let new_key = key("lege.obs.frame-budget-headroom-corrected");

    ops::supersede_into(
        &context,
        &old_key,
        &new_key,
        Some(ops::NewSuccessor {
            title: String::new(),
            template: Some(corrected_observation()),
        }),
        &[],
    )
    .expect("the correction lands in one write");

    let ledger = sandbox.ledger();
    assert_eq!(ledger.head(&old_key).expect("old").state, State::Superseded);
    let successor = ledger.head(&new_key).expect("successor");
    assert_eq!(
        successor.state,
        State::Verified,
        "an empirical record starts verified"
    );
    assert_eq!(
        successor.targets(Relation::Supersedes),
        &[Reference::pinned(old_key, 1)]
    );
    sandbox.assert_canonical();
}

#[test]
fn supersede_into_replaces_verified_evidence_and_its_citations_follow() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let old_key = key("lege.evidence.boundary-lint-pass");
    let new_key = key("lege.evidence.boundary-lint-rerun");
    let template = RecordBuilder::new("lege.evidence.boundary-lint-rerun", 1, Kind::Evidence)
        .title("Boundary lint rerun reports no engine imports")
        .prose(
            ContentSlot::Summary,
            "Zero engine types in public viewer signatures, re-run against the corrected lint.",
        )
        .filled()
        .build();

    let applied = ops::supersede_into(
        &context,
        &old_key,
        &new_key,
        Some(ops::NewSuccessor {
            title: String::new(),
            template: Some(template),
        }),
        &[],
    )
    .expect("the corrected evidence lands in one write");

    let ledger = sandbox.ledger();
    assert_eq!(ledger.head(&old_key).expect("old").state, State::Superseded);
    assert_eq!(
        ledger.head(&new_key).expect("successor").state,
        State::Verified
    );
    // Live citations follow; `verified_by` on the live requirement is one.
    let requirement = ledger
        .head(&key("lege.req.no-engine-types-in-viewer"))
        .expect("requirement");
    assert_eq!(
        requirement.targets(Relation::VerifiedBy),
        &[Reference::head(new_key.clone())]
    );
    assert!(
        applied.changes.iter().all(|c| c.id.key != old_key
            || c.kind
                == ops::ChangeKind::StateChanged {
                    from: State::Verified,
                    to: State::Superseded
                }),
        "the old record's body is untouched: {:?}",
        applied.changes
    );
    sandbox.assert_canonical();
}

#[test]
fn supersede_with_a_sealed_replacement_gives_it_a_revision_carrying_the_edge() {
    // akr.work.supersede-onto-sealed-successor: the replacement already exists and is
    // sealed. It used to be AKR-C032 with a two-command workaround; now revision 2 of the
    // replacement carries the sealed body unchanged plus the edge, in one write.
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let old_key = key("lege.obs.frame-budget-headroom");
    let new_key = key("lege.obs.frame-budget-headroom-corrected");
    ops::propose(
        &context,
        &new_key,
        Kind::Observation,
        "",
        Some(corrected_observation()),
    )
    .expect("the corrected observation is proposed, and is verified at once");
    let sealed = sandbox.ledger().head(&new_key).expect("sealed").clone();
    assert!(sealed.is_sealed());

    let applied = ops::supersede_with(&context, &old_key, &new_key, &[])
        .expect("supersession onto a sealed successor");
    assert!(
        applied.notes.iter().any(|n| n.contains("is sealed")),
        "{:?}",
        applied.notes
    );

    let ledger = sandbox.ledger();
    assert_eq!(ledger.head(&old_key).expect("old").state, State::Superseded);
    let successor = ledger.head(&new_key).expect("successor");
    assert_eq!(successor.id.revision, 2);
    assert_eq!(successor.state, State::Verified);
    assert_eq!(
        successor.content, sealed.content,
        "the sealed prose is not edited"
    );
    assert_eq!(
        successor.targets(Relation::Supersedes),
        &[
            Reference::pinned(old_key, 1),
            Reference::pinned(new_key.clone(), 1)
        ]
    );
    let first = ledger
        .get(&akr_core::model::RevisionId::new(new_key, 1))
        .expect("revision 1");
    assert_eq!(first.state, State::Superseded);
    assert_eq!(first.content, sealed.content);
    sandbox.assert_canonical();
}

#[test]
fn supersede_into_refuses_what_it_cannot_create_and_writes_nothing() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let before = sandbox.snapshot();
    let old_key = key("lege.obs.frame-budget-headroom");
    let successor = || {
        Some(ops::NewSuccessor {
            title: "Corrected".to_owned(),
            template: None,
        })
    };

    // A successor under a key that exists: creating it would be a second revision 1.
    let refused = ops::supersede_into(
        &context,
        &old_key,
        &key("lege.obs.viewer-imports-engine"),
        successor(),
        &[],
    )
    .expect_err("existing key");
    assert_eq!(refused.code.as_str(), "AKR-L041");
    // An absent replacement with nothing to create it from names the flags that would.
    let refused =
        ops::supersede_with(&context, &old_key, &key("lege.obs.absent"), &[]).expect_err("absent");
    assert_eq!(refused.code.as_str(), "AKR-L001");
    assert!(refused.help.is_some_and(|h| h.contains("--from")));
    // Like with like.
    let refused = ops::supersede_into(
        &context,
        &old_key,
        &key("lege.decision.snapshot-interface"),
        Some(ops::NewSuccessor {
            title: String::new(),
            template: Some(snapshot_decision()),
        }),
        &[],
    )
    .expect_err("kind mismatch");
    assert_eq!(refused.code.as_str(), "AKR-L031");

    assert_eq!(before, sandbox.snapshot());

    // Same-key supersede with a successor title/body creates revision n+1 superseding n.
    let applied =
        ops::supersede_into(&context, &old_key, &old_key, successor(), &[]).expect("same key n+1");
    assert!(
        applied
            .changes
            .iter()
            .any(|c| c.id.key == old_key && c.id.revision == 2)
    );
}

// -------------------------------------------------------------------------------------
// complete
// -------------------------------------------------------------------------------------

#[test]
fn complete_refuses_the_check_no_evidence_satisfies() {
    // The sys-tandem M5 case: everything landed, and a designer still has to sign off.
    let sandbox = Sandbox::sys_tandem();
    let context = WriteContext::new(sandbox.akr_dir());

    let refused = ops::complete(&context, &key("tandem.milestone.m5-one-playable-day"), &[])
        .expect_err("code cannot self-certify a designer's judgement");

    assert_eq!(refused.code.as_str(), "AKR-R022");
    assert_eq!(refused.unsatisfied_checks.len(), 1);
    assert_eq!(
        refused.unsatisfied_checks[0].id,
        "three-seed-designer-signoff"
    );
}

#[test]
fn complete_refuses_a_kind_that_does_not_complete() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let refused = ops::complete(&context, &key("sys.policy.tandem-work"), &[])
        .expect_err("policies do not complete");
    assert_eq!(refused.code.as_str(), "AKR-T011");
}

#[test]
fn complete_accepts_a_work_record_with_nothing_left_to_prove() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let target = key("lege.work.extract-render-graph");

    let applied =
        ops::complete(&context, &target, &[]).expect("no acceptance block, nothing unmet");
    assert!(matches!(
        applied.changes[0].kind,
        ops::ChangeKind::StateChanged {
            to: State::Completed,
            ..
        }
    ));
    assert_eq!(
        sandbox.ledger().head(&target).expect("the head").state,
        State::Completed
    );
    sandbox.assert_canonical();
}

/// Attaching evidence satisfies the check — and then a *different* rule refuses.
///
/// Completing M3 makes it terminal, and `sys.work.m3-plan/2` still floats
/// `plan_of_record` at it, so V-019 fires. That is correct: a milestone cannot be done
/// while the plan that drives it is live. `docs/07` §6 does not mention the interaction;
/// see the P6 report.
#[test]
fn complete_attaches_evidence_and_then_meets_the_plan_of_record_rule() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let before = sandbox.snapshot();

    let refused = ops::complete(
        &context,
        &key("sys.milestone.m3-playable-day"),
        &[(
            "no-placeholder-assets".to_owned(),
            Reference::head(key("sys.evidence.playable-day-demo")),
        )],
    )
    .expect_err("the live plan of record blocks completion");

    assert_eq!(refused.code.as_str(), "AKR-C031");
    assert!(
        refused
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "AKR-R021"),
        "the plan of record is the obstacle"
    );
    assert!(
        !refused
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "AKR-R022"),
        "the attached evidence did satisfy the acceptance check"
    );
    assert_eq!(before, sandbox.snapshot(), "a refusal writes nothing");
}

// -------------------------------------------------------------------------------------
// abandon
// -------------------------------------------------------------------------------------

#[test]
fn abandon_requires_a_reason() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let refused = ops::abandon(&context, &key("lege.work.extract-render-graph"), "  ", &[])
        .expect_err("a silent abandonment is the failure D-017 exists to prevent");
    assert_eq!(refused.code.as_str(), "AKR-C031");
}

#[test]
fn abandon_demands_a_disposition_for_every_unfinished_child() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    plan_with_a_child(&context);

    let refused = ops::abandon(
        &context,
        &key("sys.work.demo-plan"),
        "no longer the plan",
        &[],
    )
    .expect_err("abandoning a plan with a live child is refused");
    assert_eq!(refused.code.as_str(), "AKR-R014");
    assert_eq!(refused.unfinished_children.len(), 1);
    assert_eq!(
        refused.unfinished_children[0].key,
        key("sys.work.demo-child")
    );
}

#[test]
fn abandon_records_the_reason_in_the_note_slot() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let target = key("lege.work.extract-render-graph");

    let applied = ops::abandon(
        &context,
        &target,
        "superseded by the snapshot boundary",
        &[],
    )
    .expect("a childless work item abandons cleanly");
    assert!(matches!(
        applied.changes[0].kind,
        ops::ChangeKind::StateChanged {
            to: State::Abandoned,
            ..
        }
    ));

    let after = sandbox.ledger();
    let head = after.head(&target).expect("the head");
    assert_eq!(head.state, State::Abandoned);
    // D-026: the reason is a rendered slot, not a comment. A comment is excluded from the
    // seal hash and invisible to views; an abandonment reason is durable knowledge.
    assert_eq!(
        head.get(ContentSlot::Note),
        Some(&ContentValue::prose("superseded by the snapshot boundary")),
        "the reason must land in `note`"
    );
    let text = sandbox.read(&applied.files[0]);
    assert!(
        text.contains("note \"\"\""),
        "the note must be a prose slot:\n{text}"
    );
    sandbox.assert_canonical();
}

/// `note` is a planning-kind slot. Setting it on anything else is V-008's business.
#[test]
fn the_note_slot_belongs_to_planning_kinds_only() {
    for kind in Kind::ALL {
        let has_note = kind
            .content_slots()
            .iter()
            .any(|s| s.slot == ContentSlot::Note);
        assert_eq!(
            has_note,
            kind.class() == Class::Planning,
            "{kind}: note is planning-only (D-026)"
        );
    }
}

// -------------------------------------------------------------------------------------
// invariants across operations
// -------------------------------------------------------------------------------------

#[test]
fn every_successful_write_leaves_the_tree_canonical_and_valid() {
    let sandbox = Sandbox::sys_tandem();
    let context = WriteContext::new(sandbox.akr_dir());

    ops::propose(
        &context,
        &key("tandem.term.rota"),
        Kind::Policy,
        "Rota",
        Some(term("tandem.term.rota", "Rota")),
    )
    .expect("proposal");
    ops::revise(
        &context,
        &key("tandem.term.rota"),
        ReviseMode::Auto,
        &Edits {
            title: Some("Rota, restated".to_owned()),
            ..Edits::default()
        },
    )
    .expect("revision");

    sandbox.assert_canonical();
    assert!(
        akr_core::validate::validate_all(&sandbox.ledger()).is_empty(),
        "the ledger must still validate after a sequence of writes"
    );
}

#[test]
fn a_repeated_state_change_is_idempotent() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let target = key("lege.work.extract-render-graph");

    ops::complete(&context, &target, &[]).expect("first completion");
    let after_first = sandbox.snapshot();
    // Completing an already-completed record is a no-op on disk: the state slot is
    // already `completed`, so the canonical text does not change.
    let second = ops::complete(&context, &target, &[]);
    assert!(second.is_ok(), "completing twice is not an error");
    assert_eq!(
        after_first,
        sandbox.snapshot(),
        "the second write changed nothing"
    );
}

#[test]
fn the_conventional_file_follows_namespace_and_kind() {
    for (kind, expected) in [
        (Kind::Term, "records/sys/terms.akr"),
        (Kind::Policy, "records/sys/policies.akr"),
        (Kind::Evidence, "records/sys/evidence.akr"),
        (Kind::Work, "records/sys/work.akr"),
        (Kind::Question, "records/sys/questions.akr"),
    ] {
        assert_eq!(
            conventional_file(&key("sys.a.b"), kind).to_string_lossy(),
            expected
        );
    }
    // Every kind has a home, and planning kinds share none of it by accident.
    for kind in Kind::ALL {
        let path = conventional_file(&key("sys.a.b"), *kind);
        assert!(
            path.starts_with("records/sys"),
            "{kind}: {}",
            path.display()
        );
        if kind.class() == Class::Planning {
            assert!(path.to_string_lossy().ends_with(".akr"));
        }
    }
}

// -------------------------------------------------------------------------------------
// inherited diagnostics (D-039)
// -------------------------------------------------------------------------------------

/// An evidence record whose artefact is in disposable scratch, written straight to the
/// file the way a ledger authored before V-025 existed looks once `akr scratch prune` has
/// taken the entry: `AKR-T023`, and no way to make the cited path exist again.
fn stranded(slug: &str) -> String {
    format!(
        "\nrecord sys.evidence.{slug}/1 : evidence {{\n    \
         title \"A capture that scratch no longer holds\"\n    \
         state verified\n    \
         result pass\n    \
         method command\n    \
         observed_at git:e806b3f54a2d7091c5e13b8a26f490dc7b135e64\n    \
         command \"cargo test\"\n    \
         artifact \".agent/scratch/{slug}/log.txt\"\n}}\n"
    )
}

fn strand(sandbox: &Sandbox, slugs: &[&str]) {
    let path = sandbox.akr_dir().join("records/sys/evidence.akr");
    let mut text = std::fs::read_to_string(&path).expect("the evidence file is readable");
    for slug in slugs {
        text.push_str(&stranded(slug));
    }
    std::fs::write(&path, text).expect("the evidence file is writable");
}

#[test]
fn a_write_is_not_blocked_by_a_diagnostic_it_inherited() {
    let sandbox = Sandbox::save_your_skin();
    strand(&sandbox, &["pruned-capture"]);
    let context = WriteContext::new(sandbox.akr_dir()).with_author("tester");
    let target = key("sys.term.audit-lane");

    let applied = ops::propose(
        &context,
        &target,
        Kind::Policy,
        "Audit lane",
        Some(term("sys.term.audit-lane", "Audit lane")),
    )
    .expect("an unrelated fault is not this write's to answer for");

    assert!(
        sandbox.ledger().head(&target).is_ok(),
        "the proposal reached disk"
    );
    let note = applied
        .notes
        .iter()
        .find(|note| note.contains("did not introduce"))
        .expect("the write says what it is leaving behind");
    assert!(note.contains("AKR-T023"), "and names the code: {note}");
    assert!(note.contains("1 diagnostic"), "and how many: {note}");
    assert!(
        applied.diagnostics.is_empty(),
        "the inherited errors are counted in the note, not re-rendered one by one"
    );
}

#[test]
fn a_write_is_refused_for_the_diagnostic_it_introduces() {
    let sandbox = Sandbox::save_your_skin();
    strand(&sandbox, &["pruned-capture"]);
    let before = sandbox.snapshot();
    let context = WriteContext::new(sandbox.akr_dir()).with_author("tester");

    let mut fresh = RecordBuilder::new("sys.evidence.fresh-capture", 1, Kind::Evidence)
        .title("A capture written into scratch today")
        .build();
    fresh.state = State::Verified;
    fresh.content.insert(
        ContentSlot::Result,
        ContentValue::Enum(Segment::new("pass").expect("a legal result")),
    );
    fresh.content.insert(
        ContentSlot::Method,
        ContentValue::Enum(Segment::new("command").expect("a legal method")),
    );
    fresh.content.insert(
        ContentSlot::ObservedAt,
        ContentValue::Commit(
            Commit::new("git:e806b3f54a2d7091c5e13b8a26f490dc7b135e64").expect("a legal commit"),
        ),
    );
    fresh.content.insert(
        ContentSlot::Artifact,
        ContentValue::Text(".agent/scratch/fresh-capture/log.txt".to_owned()),
    );

    let refusal = ops::propose(
        &context,
        &key("sys.evidence.fresh-capture"),
        Kind::Evidence,
        "A capture written into scratch today",
        Some(fresh),
    )
    .expect_err("citing scratch now is still refused, however broken the ledger already is");

    assert_eq!(
        refusal.diagnostics.len(),
        1,
        "only the new fault is charged to this write: {:?}",
        refusal
            .diagnostics
            .iter()
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
    );
    assert!(refusal.diagnostics[0].message.contains("fresh-capture"));
    assert!(
        refusal.message.contains("would introduce"),
        "the refusal says whose fault it is: {}",
        refusal.message
    );
    assert_eq!(before, sandbox.snapshot(), "a refused write writes nothing");
}

#[test]
fn one_of_two_inherited_faults_can_be_repaired_at_a_time() {
    let sandbox = Sandbox::save_your_skin();
    strand(&sandbox, &["pruned-one", "pruned-two"]);
    let context = WriteContext::new(sandbox.akr_dir()).with_author("tester");
    let target = key("sys.evidence.pruned-one");

    let mut repaired = RecordBuilder::new("sys.evidence.pruned-one", 2, Kind::Evidence)
        .title("A capture that scratch no longer holds")
        .build();
    repaired.content.insert(
        ContentSlot::Result,
        ContentValue::Enum(Segment::new("pass").expect("a legal result")),
    );
    repaired.content.insert(
        ContentSlot::Method,
        ContentValue::Enum(Segment::new("command").expect("a legal method")),
    );
    repaired.content.insert(
        ContentSlot::ObservedAt,
        ContentValue::Commit(
            Commit::new("git:e806b3f54a2d7091c5e13b8a26f490dc7b135e64").expect("a legal commit"),
        ),
    );

    let applied = ops::revise(
        &context,
        &target,
        ReviseMode::Auto,
        &Edits {
            title: Some("A capture that scratch no longer holds".to_owned()),
            state: Some(State::Verified),
            replace_with: Some(Box::new(repaired)),
        },
    )
    .expect("dropping the dangling artefact is the repair, and it must be reachable");

    let note = applied
        .notes
        .iter()
        .find(|note| note.contains("did not introduce"))
        .expect("the other fault is still standing and still said aloud");
    assert!(
        note.contains("1 diagnostic"),
        "and the count has come down by one: {note}"
    );
    sandbox.assert_canonical();
}

fn scratch_artifact(slug: &str, artifact: &str) -> String {
    format!(
        "\nrecord sys.evidence.{slug}/1 : evidence {{\n    \
         title \"A capture that scratch no longer holds\"\n    \
         state verified\n    \
         result pass\n    \
         method command\n    \
         observed_at git:e806b3f54a2d7091c5e13b8a26f490dc7b135e64\n    \
         command \"cargo test\"\n    \
         summary \"the run finished\"\n    \
         artifact \"{artifact}\"\n}}\n"
    )
}

fn plant_evidence(sandbox: &Sandbox, body: &str) {
    let path = sandbox.akr_dir().join("records/sys/evidence.akr");
    let mut text = std::fs::read_to_string(&path).expect("the evidence file is readable");
    text.push_str(body);
    std::fs::write(&path, text).expect("the evidence file is writable");
}

fn workspace(sandbox: &Sandbox) -> std::path::PathBuf {
    sandbox
        .akr_dir()
        .parent()
        .expect("the sandbox root")
        .to_path_buf()
}

#[test]
fn detach_scratch_citations_repairs_two_absent_paths_in_one_write() {
    let sandbox = Sandbox::save_your_skin();
    plant_evidence(
        &sandbox,
        &format!(
            "{}{}",
            scratch_artifact("pruned-one", ".agent/scratch/pruned-one/log.txt"),
            scratch_artifact("pruned-two", ".agent/scratch/pruned-two/log.txt"),
        ),
    );
    let context = WriteContext::new(sandbox.akr_dir()).with_author("tester");
    let doomed = BTreeSet::new();

    let applied = ops::detach_scratch_citations(&context, &doomed)
        .expect("two dangling citations retire together");
    assert!(
        applied.notes.iter().any(|note| note.contains("detached 2")),
        "{:?}",
        applied.notes
    );

    let ledger = sandbox.ledger();
    for slug in ["pruned-one", "pruned-two"] {
        let key = key(&format!("sys.evidence.{slug}"));
        let head = ledger.head(&key).expect("head");
        assert_eq!(head.id.revision, 2, "{slug}");
        assert!(head.get(ContentSlot::Artifact).is_none(), "{slug}");
        assert_eq!(head.state, State::Verified);
        let summary = head.get(ContentSlot::Summary).expect("summary");
        let ContentValue::Text(text) = summary else {
            panic!("{slug} summary is not text: {summary:?}");
        };
        assert!(text.contains("the run finished"), "{text}");
        assert_eq!(text.matches("no longer cited").count(), 1, "{text}");
        let retired = ledger
            .get(&RevisionId::new(key, 1))
            .expect("the old revision stays");
        assert_eq!(retired.state, State::Superseded);
        assert!(
            matches!(retired.get(ContentSlot::Artifact), Some(ContentValue::Text(path)) if path.contains(".agent/scratch")),
            "history keeps the path it cited"
        );
    }
    sandbox.assert_canonical();

    let again = ops::detach_scratch_citations(&context, &doomed).expect("a second pass is a no-op");
    assert!(again.changes.is_empty(), "nothing left to detach");
}

#[test]
fn detach_leaves_a_still_present_scratch_file_and_drops_a_doomed_one() {
    let sandbox = Sandbox::save_your_skin();
    let root = workspace(&sandbox);
    std::fs::create_dir_all(root.join(".agent/scratch/fresh")).expect("scratch dir");
    std::fs::write(root.join(".agent/scratch/fresh/log.txt"), "still here").expect("file");
    plant_evidence(
        &sandbox,
        &scratch_artifact("fresh", ".agent/scratch/fresh/log.txt"),
    );
    let context = WriteContext::new(sandbox.akr_dir()).with_author("tester");
    let before = sandbox.snapshot();

    let spared = ops::detach_scratch_citations(&context, &BTreeSet::new())
        .expect("a file this prune is not deleting stays cited");
    assert!(spared.changes.is_empty());
    assert_eq!(before, sandbox.snapshot());
    assert!(root.join(".agent/scratch/fresh/log.txt").exists());

    let mut doomed = BTreeSet::new();
    doomed.insert("fresh".to_owned());
    ops::detach_scratch_citations(&context, &doomed)
        .expect("naming the entry detaches the citation before the file is deleted");
    let ledger = sandbox.ledger();
    let head = ledger.head(&key("sys.evidence.fresh")).expect("head");
    assert!(head.get(ContentSlot::Artifact).is_none());
    assert!(
        root.join(".agent/scratch/fresh/log.txt").exists(),
        "the ledger write does not delete the file"
    );
}

#[test]
fn detach_keeps_a_marked_entry_and_a_durable_path_in_the_same_slot() {
    let sandbox = Sandbox::save_your_skin();
    let root = workspace(&sandbox);
    std::fs::create_dir_all(root.join(".agent/scratch")).expect("scratch dir");
    std::fs::write(
        root.join(".agent/scratch/KEEP"),
        "kept-log the next session still reads it\n",
    )
    .expect("keep index");
    plant_evidence(
        &sandbox,
        &format!(
            "{}{}",
            scratch_artifact("kept-log", ".agent/scratch/kept-log/log.txt"),
            scratch_artifact(
                "mixed",
                ".agent/scratch/gone/log.txt; docs/measurements/mixed.txt",
            ),
        ),
    );
    let context = WriteContext::new(sandbox.akr_dir()).with_author("tester");
    ops::detach_scratch_citations(&context, &BTreeSet::new()).expect("the mixed slot is repaired");

    let ledger = sandbox.ledger();
    let kept = ledger
        .head(&key("sys.evidence.kept-log"))
        .expect("kept head");
    assert_eq!(kept.id.revision, 1, "a kept citation is not detached");
    let mixed = ledger.head(&key("sys.evidence.mixed")).expect("mixed head");
    assert_eq!(mixed.id.revision, 2);
    match mixed.get(ContentSlot::Artifact) {
        Some(ContentValue::Text(path)) => {
            assert_eq!(path, "docs/measurements/mixed.txt");
            assert!(!path.contains(".agent/scratch"));
        }
        other => panic!("durable path should remain: {other:?}"),
    }
    sandbox.assert_canonical();
}

#[test]
fn detach_skips_a_slot_that_would_still_cite_scratch_and_follows_supported_by_only() {
    let sandbox = Sandbox::save_your_skin();
    let root = workspace(&sandbox);
    std::fs::create_dir_all(root.join(".agent/scratch/staying")).expect("scratch dir");
    std::fs::write(root.join(".agent/scratch/staying/log.txt"), "move me").expect("file");
    plant_evidence(
        &sandbox,
        &format!(
            "{}{}",
            scratch_artifact("gone", ".agent/scratch/gone/log.txt"),
            scratch_artifact(
                "half",
                ".agent/scratch/gone/other.txt; .agent/scratch/staying/log.txt",
            ),
        ),
    );
    let context = WriteContext::new(sandbox.akr_dir()).with_author("tester");
    let decision = RecordBuilder::new("sys.decision.cites-the-log", 1, Kind::Decision)
        .title("The measurement stands")
        .filled()
        .prose(
            ContentSlot::Decision,
            "The measurement stands without the file.",
        )
        .rel(Relation::SupportedBy, "@sys.evidence.gone/1")
        .build();
    let work = RecordBuilder::new("sys.work.reads-the-log", 1, Kind::Work)
        .title("Read the log")
        .filled()
        .prose(ContentSlot::Intent, "The log was read.")
        .prose(ContentSlot::Note, "no_acceptance: test fixture")
        .rel(Relation::VerifiedBy, "@sys.evidence.gone/1")
        .build();
    ops::propose(
        &context,
        &key("sys.decision.cites-the-log"),
        Kind::Decision,
        "The measurement stands",
        Some(decision),
    )
    .expect("citing the live evidence is legal");
    ops::propose(
        &context,
        &key("sys.work.reads-the-log"),
        Kind::Work,
        "Read the log",
        Some(work),
    )
    .expect("verified_by of the live evidence is legal");

    let half_before = sandbox.read(std::path::Path::new("records/sys/evidence.akr"));
    ops::detach_scratch_citations(&context, &BTreeSet::new()).expect("the clean citation retires");

    let ledger = sandbox.ledger();
    assert_eq!(
        ledger
            .head(&key("sys.evidence.half"))
            .expect("half")
            .id
            .revision,
        1,
        "a successor that would still cite scratch is not written"
    );
    assert!(
        half_before.contains(".agent/scratch/staying/log.txt"),
        "the skipped citation is the one that was planted"
    );
    let decision = ledger
        .head(&key("sys.decision.cites-the-log"))
        .expect("decision");
    assert_eq!(
        decision.targets(Relation::SupportedBy),
        &[Reference::pinned(key("sys.evidence.gone"), 2)]
    );
    let work = ledger.head(&key("sys.work.reads-the-log")).expect("work");
    assert_eq!(
        work.targets(Relation::VerifiedBy),
        &[Reference::pinned(key("sys.evidence.gone"), 1)],
        "verified_by stays on the revision that was observed"
    );
    sandbox.assert_canonical();
}

// -------------------------------------------------------------------------------------
// retired kinds (D-046)
// -------------------------------------------------------------------------------------

#[test]
fn propose_refuses_a_new_key_of_every_retired_kind_and_names_the_fold_target() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let before = sandbox.snapshot();

    for kind in Kind::ALL.iter().copied().filter(|kind| kind.is_retired()) {
        let target = key(&format!("sys.retired.new-{kind}"));
        let refused = ops::propose(&context, &target, kind, "New", None)
            .expect_err("a retired kind takes no new key");
        assert_eq!(refused.code.as_str(), "AKR-T008", "{kind}");
        let into = kind.folds_into().expect("retired kinds fold somewhere");
        assert!(
            refused
                .help
                .as_deref()
                .is_some_and(|help| help.contains(&format!("`{into}`"))),
            "the refusal for {kind} names {into}: {:?}",
            refused.help
        );

        let batch = [RecordBuilder::new(&target.to_string(), 1, kind).build()];
        let refused =
            ops::propose_many(&context, &batch).expect_err("the bulk route is the same route");
        assert_eq!(refused.code.as_str(), "AKR-T008", "{kind} via propose_many");
    }
    assert_eq!(sandbox.snapshot(), before, "a refusal writes nothing");
}

#[test]
fn a_record_that_already_has_a_retired_kind_can_still_be_revised() {
    // Retirement closes the door on new keys. A ledger that holds 98 requirements has
    // to stay maintainable, so the ones that exist keep the whole write surface.
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let target = key("sys.term.playable-day");

    ops::revise(
        &context,
        &target,
        ReviseMode::Auto,
        &Edits {
            title: Some("Playable day (one in-game day)".to_owned()),
            ..Edits::default()
        },
    )
    .expect("an existing term is revised as before");

    let head = sandbox.ledger().head(&target).expect("head").clone();
    assert_eq!(head.kind, Kind::Term, "revising does not change the kind");
    assert_eq!(head.id.revision, 2);
}

fn folded_observation() -> Record {
    RecordBuilder::new("sys.obs.projection-gaps", 1, Kind::Observation)
        .title("Projection gaps put the M3 date at risk")
        .prose(
            ContentSlot::Statement,
            "Two of the five projections M3 needs have no renderer yet; at the measured pace the date slips by a week.",
        )
        .enum_value(ContentSlot::Method, "manual")
        .enum_value(ContentSlot::Confidence, "medium")
        .filled()
        .build()
}

#[test]
fn a_retired_kind_folds_into_its_replacement_by_an_ordinary_supersede() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let old_key = key("sys.assessment.projection-gaps");
    let new_key = key("sys.obs.projection-gaps");

    ops::supersede_into(
        &context,
        &old_key,
        &new_key,
        Some(ops::NewSuccessor {
            title: String::new(),
            template: Some(folded_observation()),
        }),
        &[],
    )
    .expect("an assessment folds into an observation in one write");

    let ledger = sandbox.ledger();
    let old = ledger.head(&old_key).expect("old head");
    assert_eq!(old.kind, Kind::Assessment, "history keeps its kind");
    assert_eq!(old.state, State::Superseded);
    let new = ledger.head(&new_key).expect("successor");
    assert_eq!(new.kind, Kind::Observation);
    assert_eq!(
        new.targets(Relation::Supersedes),
        &[Reference::pinned(old_key, 1)]
    );
    assert!(
        new.get(ContentSlot::Confidence).is_some(),
        "confidence came over with the fold"
    );
    let diagnostics = akr_core::validate::validate_all(&ledger);
    assert!(
        diagnostics.is_empty(),
        "the folded ledger validates: {diagnostics:?}"
    );
}

#[test]
fn supersession_crosses_kinds_only_along_a_fold() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let before = sandbox.snapshot();

    // An assessment does not fold into a policy.
    let mut wrong = term("sys.policy.projection-gaps", "Projection gaps");
    wrong.id = RevisionId::new(key("sys.policy.projection-gaps"), 1);
    let refused = ops::supersede_into(
        &context,
        &key("sys.assessment.projection-gaps"),
        &key("sys.policy.projection-gaps"),
        Some(ops::NewSuccessor {
            title: String::new(),
            template: Some(wrong),
        }),
        &[],
    )
    .expect_err("only the fold target may replace a retired kind");
    assert_eq!(refused.code.as_str(), "AKR-L031");
    assert!(
        refused
            .help
            .as_deref()
            .is_some_and(|help| help.contains("`observation`")),
        "{:?}",
        refused.help
    );

    // And the fold does not run backwards: an observation is not replaced by a new
    // assessment.
    let backwards = RecordBuilder::new("sys.assessment.headroom", 1, Kind::Assessment)
        .title("Headroom")
        .prose(ContentSlot::Statement, "There is headroom.")
        .build();
    let refused = ops::supersede_into(
        &context,
        &key("lege.obs.frame-budget-headroom"),
        &key("sys.assessment.headroom"),
        Some(ops::NewSuccessor {
            title: String::new(),
            template: Some(backwards),
        }),
        &[],
    )
    .expect_err("a written kind is not replaced by a retired one");
    assert_eq!(refused.code.as_str(), "AKR-L031");
    assert_eq!(sandbox.snapshot(), before, "refusals write nothing");
}

// -------------------------------------------------------------------------------------
// trace (D-047)
// -------------------------------------------------------------------------------------

fn trace_entries(record: &Record) -> Vec<String> {
    match record.get(ContentSlot::Trace) {
        Some(ContentValue::Strings(entries)) => entries.clone(),
        _ => Vec::new(),
    }
}

#[test]
fn trace_appends_to_a_sealed_head_in_place_without_a_new_revision() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let target = key("lege.work.extract-render-graph");
    let before_ledger = sandbox.ledger();
    let before = before_ledger.head(&target).expect("head").clone();
    let revisions_before = before_ledger.revisions_of(&target).len();
    assert!(before.is_sealed(), "the point is that the head is sealed");

    let applied = ops::trace_append(
        &context,
        &target,
        &[
            "split the graph out first: the viewer cannot be tested while it owns the passes"
                .to_owned(),
        ],
    )
    .expect("a reason is appended where the record stands");
    assert_eq!(applied.operation, ops::Operation::Trace);
    assert_eq!(applied.changes[0].kind, ops::ChangeKind::Edited);
    assert!(
        applied.lock_stale,
        "the seal moved, so the lock needs a build"
    );

    ops::trace_append(
        &context,
        &target,
        &["dropped the trait object: one implementor, and it hid the borrow".to_owned()],
    )
    .expect("and another");

    let ledger = sandbox.ledger();
    let after = ledger.head(&target).expect("head");
    assert_eq!(after.id, before.id, "no revision was minted");
    assert_eq!(after.state, before.state);
    assert_eq!(trace_entries(after).len(), 2);
    assert_eq!(
        ledger.revisions_of(&target).len(),
        revisions_before,
        "the key has exactly the revisions it had"
    );
    sandbox.assert_canonical();
}

#[test]
fn trace_refuses_what_is_not_a_reason_and_writes_nothing() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let before = sandbox.snapshot();
    let work = key("lege.work.extract-render-graph");

    let long = vec!["word"; 41].join(" ");
    let refused = ops::trace_append(&context, &work, &[long]).expect_err("over the limit");
    assert_eq!(refused.code.as_str(), "AKR-T024");

    let refused = ops::trace_append(&context, &work, &["   ".to_owned()]).expect_err("empty");
    assert_eq!(refused.code.as_str(), "AKR-C031");

    let refused = ops::trace_append(
        &context,
        &key("sys.policy.tandem-work"),
        &["a policy has a rationale, not a trace".to_owned()],
    )
    .expect_err("only work carries a trace");
    assert_eq!(refused.code.as_str(), "AKR-T002");

    assert_eq!(sandbox.snapshot(), before);
}

#[test]
fn trace_notes_a_long_entry_and_ignores_a_repeated_one() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let work = key("lege.work.extract-render-graph");

    let wordy = vec!["word"; 30].join(" ");
    let applied =
        ops::trace_append(&context, &work, std::slice::from_ref(&wordy)).expect("under 40");
    assert!(
        applied.notes.iter().any(|note| note.contains("30 words")),
        "{:?}",
        applied.notes
    );

    let refused =
        ops::trace_append(&context, &work, &[wordy]).expect_err("a retried call adds nothing");
    assert_eq!(refused.code.as_str(), "AKR-C031");
    assert_eq!(
        trace_entries(sandbox.ledger().head(&work).expect("head")).len(),
        1
    );
}

// -------------------------------------------------------------------------------------
// a check's own recorded pass (D-048)
// -------------------------------------------------------------------------------------

fn pass_commit() -> Commit {
    Commit::new("3f0a1c9d5b7e2648a0d4f1b8c36e9752ad014b6f").expect("a commit")
}

/// An active work record with one command check and one manual check.
fn active_work_with_checks(context: &WriteContext, key_text: &str) -> akr_core::model::LogicalKey {
    let target = key(key_text);
    let mut record = RecordBuilder::new(key_text, 1, Kind::Work)
        .title("Cache survives a restart")
        .prose(ContentSlot::Intent, "Keep the cache warm across restarts.")
        .check("suite", akr_core::model::CheckMethod::Command, &[])
        .build();
    record.acceptance.as_mut().expect("check").checks[0].command =
        Some("cargo test -p cache".to_owned());
    ops::propose(context, &target, Kind::Work, "", Some(record)).expect("proposed");
    for state in [State::Ready, State::Active] {
        ops::revise(
            context,
            &target,
            ReviseMode::Auto,
            &Edits {
                state: Some(state),
                ..Edits::default()
            },
        )
        .expect("moves along the lifecycle");
    }
    target
}

#[test]
fn complete_accepts_a_command_check_that_records_its_own_pass() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let target = active_work_with_checks(&context, "sys.work.cache-survives-restart");
    let evidence_before = sandbox
        .ledger()
        .records()
        .iter()
        .filter(|r| r.kind == Kind::Evidence)
        .count();

    let refused = ops::complete(&context, &target, &[]).expect_err("nothing satisfies it yet");
    assert_eq!(refused.code.as_str(), "AKR-R022");

    let applied = ops::complete_with(
        &context,
        &target,
        &[],
        &[("suite".to_owned(), pass_commit())],
    )
    .expect("the check records its own pass");
    assert!(
        applied
            .notes
            .iter()
            .any(|note| note.contains("empty trace")),
        "completion with no trace is noted, never refused: {:?}",
        applied.notes
    );

    let ledger = sandbox.ledger();
    let head = ledger.head(&target).expect("head");
    assert_eq!(head.state, State::Completed);
    assert_eq!(
        head.acceptance.as_ref().expect("checks").checks[0].passed_at,
        Some(pass_commit())
    );
    assert_eq!(
        ledger
            .records()
            .iter()
            .filter(|r| r.kind == Kind::Evidence)
            .count(),
        evidence_before,
        "no evidence record was minted for a routine pass"
    );
    sandbox.assert_canonical();
}

#[test]
fn a_recorded_pass_is_refused_for_an_unknown_or_non_command_check() {
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let target = active_work_with_checks(&context, "sys.work.cache-survives-restart");
    let before = sandbox.snapshot();

    let refused = ops::complete_with(
        &context,
        &target,
        &[],
        &[("no-such-check".to_owned(), pass_commit())],
    )
    .expect_err("the check must exist");
    assert_eq!(refused.code.as_str(), "AKR-L012");

    // The M5 case again: a designer's sign-off is not a command.
    let tandem = Sandbox::sys_tandem();
    let refused = ops::complete_with(
        &WriteContext::new(tandem.akr_dir()),
        &key("tandem.milestone.m5-one-playable-day"),
        &[],
        &[("three-seed-designer-signoff".to_owned(), pass_commit())],
    )
    .expect_err("a manual check does not certify itself");
    assert_eq!(refused.code.as_str(), "AKR-T013");
    assert_eq!(sandbox.snapshot(), before);
}

#[test]
fn redefining_a_record_drops_the_passes_it_had_recorded() {
    // The stamp is only as good as the definition it was run against (D-048). A revision
    // that changes the intent carries the checks forward and must not carry their passes.
    let sandbox = Sandbox::save_your_skin();
    let context = WriteContext::new(sandbox.akr_dir());
    let target = active_work_with_checks(&context, "sys.work.cache-survives-restart");
    ops::complete_with(
        &context,
        &target,
        &[],
        &[("suite".to_owned(), pass_commit())],
    )
    .expect("completed");

    let head = sandbox.ledger().head(&target).expect("head").clone();
    let mut redefined = head.clone();
    redefined.state = State::Active;
    redefined.content.insert(
        ContentSlot::Intent,
        ContentValue::prose("Keep the cache warm across restarts and across upgrades."),
    );
    let refused = ops::revise(
        &context,
        &target,
        ReviseMode::NewRevision,
        &Edits {
            replace_with: Some(Box::new(redefined.clone())),
            state: Some(State::Completed),
            ..Edits::default()
        },
    )
    .expect_err("a redefinition cannot stay completed on a pass run against the old intent");
    assert!(
        refused
            .diagnostics
            .iter()
            .any(|d| d.code.as_str() == "AKR-R022"),
        "{:?}",
        refused.diagnostics
    );

    // A trace entry is not a redefinition: the pass stands.
    ops::trace_append(
        &context,
        &target,
        &["warm cache: cold start cost 4 s".to_owned()],
    )
    .expect("appended");
    let head = sandbox.ledger().head(&target).expect("head").clone();
    assert_eq!(
        head.acceptance.as_ref().expect("checks").checks[0].passed_at,
        Some(pass_commit())
    );
    assert!(
        akr_core::validate::validate_all(&sandbox.ledger())
            .iter()
            .all(|d| d.code.as_str() != "AKR-R022")
    );
}
