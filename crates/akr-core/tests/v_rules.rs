//! Exit criterion 2: every rule `V-001`..`V-026` has at least one passing and one
//! failing case, built entirely from model builders with no text format in sight.

#[path = "codes_registry.rs"]
mod codes_registry;
#[path = "emit.rs"]
mod emit;
#[path = "evidence_attachment.rs"]
mod evidence_attachment;
#[path = "fixture_corpus.rs"]
mod fixture_corpus;
#[path = "fixtures_format.rs"]
mod fixtures_format;
#[path = "fixtures_parse.rs"]
mod fixtures_parse;
#[path = "graph_determinism.rs"]
mod graph_determinism;
#[path = "hashing.rs"]
mod hashing;
#[path = "import_extract.rs"]
mod import_extract;
#[path = "lexer_fuzz.rs"]
mod lexer_fuzz;
#[path = "lifecycle_properties.rs"]
mod lifecycle_properties;
#[path = "lock_roundtrip.rs"]
mod lock_roundtrip;
#[path = "lowering.rs"]
mod lowering;
#[path = "no_text_format.rs"]
mod no_text_format;
#[path = "render.rs"]
mod render;
#[path = "render_roadmap.rs"]
mod render_roadmap;
#[path = "resolved_model.rs"]
mod resolved_model;
#[path = "round_trip.rs"]
mod round_trip;
#[path = "scope_properties.rs"]
mod scope_properties;
#[path = "source_memo.rs"]
mod source_memo;
#[path = "vocabulary.rs"]
mod vocabulary;
#[path = "worked_example.rs"]
mod worked_example;

use akr_core::diagnostics::{Code, Diagnostic, codes as c};
use akr_core::model::{
    Acceptance, CheckMethod, ContentHash, ContentSlot, ContentValue, Kind, Ledger, Outcome,
    Project, Record, RecordBuilder, RevisionId, SealFact, SourceKind, State, key,
};
use akr_core::validate;

// ---------------------------------------------------------------------------------
// harness
// ---------------------------------------------------------------------------------

fn ledger(records: Vec<Record>) -> Ledger {
    let mut ledger = Ledger::new(Project::new("fixtures", &["fx"]));
    ledger.extend(records);
    ledger
}

/// A record with every required slot filled, so a test exercises one rule and not V-008.
fn rec(key_text: &str, revision: u32, kind: Kind) -> RecordBuilder {
    RecordBuilder::new(key_text, revision, kind).filled()
}

fn codes_of(found: &[Diagnostic]) -> Vec<&'static str> {
    found.iter().map(|d| d.code.as_str()).collect()
}

#[track_caller]
fn assert_raises(found: &[Diagnostic], code: Code) {
    assert!(
        found.iter().any(|d| d.code == code),
        "expected {code}, got {:?}",
        codes_of(found)
    );
}

#[track_caller]
fn assert_clean(found: &[Diagnostic]) {
    assert!(
        found.is_empty(),
        "expected no diagnostics, got {:?}",
        codes_of(found)
    );
}

// ---------------------------------------------------------------------------------
// V-001
// ---------------------------------------------------------------------------------

#[test]
fn v001_fails_on_an_unknown_key() {
    let l = ledger(vec![
        rec("fx.work.dangling", 1, Kind::Work)
            .rel(Relation::DependsOn, "@fx.term.missing")
            .build(),
    ]);
    assert_raises(&validate::v001_references_resolve(&l), c::L001);
}

#[test]
fn v001_fails_on_a_missing_revision() {
    let l = ledger(vec![
        rec("fx.term.present", 1, Kind::Term).build(),
        rec("fx.work.pinned", 1, Kind::Work)
            .rel(Relation::DependsOn, "@fx.term.present/7")
            .build(),
    ]);
    assert_raises(&validate::v001_references_resolve(&l), c::L003);
}

#[test]
fn v001_fails_on_a_duplicate_revision_identifier() {
    let l = ledger(vec![
        rec("fx.term.twice", 1, Kind::Term).build(),
        rec("fx.term.twice", 1, Kind::Term).build(),
    ]);
    assert_raises(&validate::v001_references_resolve(&l), c::L041);
}

#[test]
fn v001_passes_when_every_reference_resolves() {
    let l = ledger(vec![
        rec("fx.term.present", 1, Kind::Term).build(),
        rec("fx.work.fine", 1, Kind::Work)
            .rel(Relation::DependsOn, "@fx.term.present")
            .rel(Relation::DependsOn, "@fx.term.present/1")
            .build(),
    ]);
    assert_clean(&validate::v001_references_resolve(&l));
}

// ---------------------------------------------------------------------------------
// V-002
// ---------------------------------------------------------------------------------

#[test]
fn v002_fails_on_an_undeclared_namespace() {
    let l = ledger(vec![rec("nope.term.stranger", 1, Kind::Term).build()]);
    assert_raises(&validate::v002_namespaces_declared(&l), c::L004);
}

#[test]
fn v002_passes_for_a_declared_namespace() {
    let l = ledger(vec![rec("fx.term.local", 1, Kind::Term).build()]);
    assert_clean(&validate::v002_namespaces_declared(&l));
}

// ---------------------------------------------------------------------------------
// V-003
// ---------------------------------------------------------------------------------

#[test]
fn v003_fails_when_a_key_is_split_across_files() {
    let l = ledger(vec![
        rec("fx.policy.split", 1, Kind::Policy)
            .state(State::Superseded)
            .file("a.akr")
            .build(),
        rec("fx.policy.split", 2, Kind::Policy)
            .rel(Relation::Supersedes, "@fx.policy.split/1")
            .file("b.akr")
            .build(),
    ]);
    assert_raises(&validate::v003_one_key_one_file(&l), c::L006);
}

#[test]
fn v003_passes_when_revisions_share_a_file() {
    let l = ledger(vec![
        rec("fx.policy.together", 1, Kind::Policy)
            .state(State::Superseded)
            .file("a.akr")
            .build(),
        rec("fx.policy.together", 2, Kind::Policy)
            .rel(Relation::Supersedes, "@fx.policy.together/1")
            .file("a.akr")
            .build(),
    ]);
    assert_clean(&validate::v003_one_key_one_file(&l));
}

// ---------------------------------------------------------------------------------
// V-004
// ---------------------------------------------------------------------------------

#[test]
fn v004_fails_on_an_unknown_anchor() {
    let l = ledger(vec![
        rec("fx.term.anchored", 1, Kind::Term).build(),
        rec("fx.work.cites", 1, Kind::Work)
            .rel(Relation::DependsOn, "@fx.term.anchored#nope")
            .build(),
    ]);
    assert_raises(&validate::v004_anchors_exist(&l), c::L011);
}

#[test]
fn v004_fails_distinctly_on_a_retired_anchor() {
    let l = ledger(vec![
        rec("fx.policy.anchors", 1, Kind::Policy)
            .state(State::Superseded)
            .claim("gone", "a claim revision 2 retires")
            .build(),
        rec("fx.policy.anchors", 2, Kind::Policy)
            .claim("kept", "a claim that survives")
            .retires(&["gone"])
            .rel(Relation::Supersedes, "@fx.policy.anchors/1")
            .build(),
        rec("fx.assessment.cites", 1, Kind::Assessment)
            .rel(Relation::SupportedBy, "@fx.policy.anchors#gone")
            .build(),
    ]);
    let found = validate::v004_anchors_exist(&l);
    assert_raises(&found, c::L012);
    assert!(
        !found.iter().any(|d| d.code == c::L011),
        "retired must not read as unknown"
    );
}

#[test]
fn v004_passes_for_an_existing_anchor() {
    let l = ledger(vec![
        rec("fx.term.anchored", 1, Kind::Term)
            .claim("here", "an anchor")
            .build(),
        rec("fx.work.cites", 1, Kind::Work)
            .rel(Relation::DependsOn, "@fx.term.anchored#here")
            .build(),
    ]);
    assert_clean(&validate::v004_anchors_exist(&l));
}

// ---------------------------------------------------------------------------------
// V-005
// ---------------------------------------------------------------------------------

#[test]
fn v005_fails_when_a_relation_target_is_out_of_range() {
    let l = ledger(vec![
        rec("fx.obs.something", 1, Kind::Observation).build(),
        rec("fx.work.mistargeted", 1, Kind::Work)
            .rel(Relation::Implements, "@fx.obs.something")
            .build(),
    ]);
    assert_raises(&validate::v005_targets_kind_correct(&l), c::L031);
}

#[test]
fn v005_names_relations_that_accept_the_target_kind() {
    let l = ledger(vec![
        rec("fx.papercut.friction", 1, Kind::Papercut).build(),
        rec("fx.work.remediation", 1, Kind::Work)
            .rel(Relation::Resolves, "@fx.papercut.friction")
            .build(),
    ]);
    let found = validate::v005_targets_kind_correct(&l);
    let diagnostic = found
        .iter()
        .find(|diagnostic| diagnostic.code == c::L031)
        .expect("the invalid relation is diagnosed");
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("relations from work that may target papercut: contradicts, derived_from")
    );
}

#[test]
fn v005_fails_when_a_kind_is_out_of_domain() {
    let l = ledger(vec![
        rec("fx.req.something", 1, Kind::Requirement).build(),
        rec("fx.term.overreaching", 1, Kind::Term)
            .rel(Relation::Implements, "@fx.req.something")
            .build(),
    ]);
    let found = validate::v005_targets_kind_correct(&l);
    assert_raises(&found, c::L032);
    let diagnostic = found
        .iter()
        .find(|diagnostic| diagnostic.code == c::L032)
        .expect("out-of-domain relation is diagnosed");
    assert_eq!(
        diagnostic.message,
        "a term may not declare `implements`; its domain is work, decision"
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("valid term relations for these targets: depends_on, contradicts, derived_from")
    );
}

#[test]
fn v005_milestone_implements_names_domain_and_work_alternative() {
    let l = ledger(vec![
        rec("fx.req.something", 1, Kind::Requirement).build(),
        rec("fx.ms.phase", 1, Kind::Milestone)
            .rel(Relation::Implements, "@fx.req.something")
            .build(),
    ]);
    let found = validate::v005_targets_kind_correct(&l);
    assert_raises(&found, c::L032);
    let diagnostic = found
        .iter()
        .find(|diagnostic| diagnostic.code == c::L032)
        .expect("milestone implements is diagnosed");
    assert!(
        diagnostic.message.contains("its domain is work, decision"),
        "{}",
        diagnostic.message
    );
    let help = diagnostic.help.as_deref().unwrap_or("");
    assert!(
        help.contains(
            "valid milestone relations for these targets: depends_on, contradicts, derived_from"
        ),
        "{help}"
    );
    assert!(
        help.contains("put `implements` on `work` items (`part_of` / `plan_of_record`)"),
        "{help}"
    );
}

#[test]
fn v005_fails_when_a_restricted_slot_target_is_wrong() {
    let l = ledger(vec![
        rec("fx.obs.something", 1, Kind::Observation).build(),
        rec("fx.policy.excepting", 1, Kind::Policy)
            .content(
                ContentSlot::Exceptions,
                ContentValue::Refs(vec![akr_core::model::reference("@fx.obs.something")]),
            )
            .build(),
    ]);
    assert_raises(&validate::v005_targets_kind_correct(&l), c::L033);
}

#[test]
fn v005_passes_for_kind_correct_targets() {
    let l = ledger(vec![
        rec("fx.req.something", 1, Kind::Requirement).build(),
        rec("fx.work.correct", 1, Kind::Work)
            .rel(Relation::Implements, "@fx.req.something")
            .build(),
    ]);
    assert_clean(&validate::v005_targets_kind_correct(&l));
}

// ---------------------------------------------------------------------------------
// V-006
// ---------------------------------------------------------------------------------

#[test]
fn v006_fails_when_a_live_record_pins_a_terminal_target() {
    let l = ledger(vec![
        rec("fx.policy.retired", 1, Kind::Policy)
            .state(State::Withdrawn)
            .build(),
        rec("fx.work.builds-on-withdrawn", 1, Kind::Work)
            .state(State::Active)
            .rel(Relation::DependsOn, "@fx.policy.retired/1")
            .build(),
    ]);
    assert_raises(&validate::v006_historical_references(&l), c::L021);
}

#[test]
fn v006_passes_for_after_pointing_at_a_completed_milestone() {
    let l = ledger(vec![
        rec("fx.milestone.m1", 1, Kind::Milestone)
            .state(State::Completed)
            .build(),
        rec("fx.milestone.m2", 1, Kind::Milestone)
            .state(State::Active)
            .rel(Relation::After, "@fx.milestone.m1/1")
            .build(),
    ]);
    assert_clean(&validate::v006_historical_references(&l));
}

#[test]
fn v006_passes_for_depends_on_pointing_at_a_completed_milestone() {
    let l = ledger(vec![
        rec("fx.milestone.done", 1, Kind::Milestone)
            .state(State::Completed)
            .build(),
        rec("fx.work.next", 1, Kind::Work)
            .state(State::Ready)
            .rel(Relation::DependsOn, "@fx.milestone.done/1")
            .build(),
    ]);
    assert_clean(&validate::v006_historical_references(&l));
}

#[test]
fn v006_passes_for_part_of_a_superseded_plan_when_dispositioned() {
    let l = ledger(vec![
        rec("fx.work.plan", 1, Kind::Work)
            .state(State::Superseded)
            .build(),
        rec("fx.work.plan", 2, Kind::Work)
            .state(State::Active)
            .rel(Relation::Supersedes, "@fx.work.plan/1")
            .disposition("@fx.work.child", Outcome::IntentionallyDropped, None)
            .build(),
        rec("fx.work.child", 1, Kind::Work)
            .state(State::Ready)
            .rel(Relation::PartOf, "@fx.work.plan/1")
            .build(),
    ]);
    assert_clean(&validate::v006_historical_references(&l));
}

/// A11/A13. T031 demands a `resolves` edge before a question may be resolved, and V-006
/// then rejected the pinned form of the edge it had demanded — with the error landing on
/// the answering record rather than on the write the author was making. Resolution
/// satisfies a question the way completion satisfies a prerequisite.
#[test]
fn v006_passes_for_resolves_pointing_at_the_question_it_resolved() {
    let l = ledger(vec![
        rec("fx.question.open-thing", 1, Kind::Question)
            .state(State::Resolved)
            .build(),
        rec("fx.observation.the-answer", 1, Kind::Observation)
            .state(State::Verified)
            .rel(Relation::Resolves, "@fx.question.open-thing/1")
            .build(),
    ]);
    assert_clean(&validate::v006_historical_references(&l));
}

/// The state the real flow actually produces, and the one the first version of this
/// exemption missed. Resolving a question creates a revision: `/2` becomes `resolved` and
/// `/1` becomes `superseded`. A pin at the revision that was open when the answer was
/// written therefore lands on the superseded one — and V-006's help told the author to
/// "use a historical relation and pin it", which is exactly what they had done.
///
/// The first version passed its test and failed every user, because `akr revise`
/// auto-repoints live pins: `resolves [@q/1]` is silently rewritten to `/2` before `check`
/// ever sees it, so a test that builds the record through the CLI never reaches the state
/// the bug lives in. This one builds the ledger directly for that reason.
#[test]
fn v006_passes_for_resolves_pinned_at_the_revision_that_was_open() {
    let l = ledger(vec![
        rec("fx.question.open-thing", 1, Kind::Question)
            .state(State::Superseded)
            .build(),
        rec("fx.question.open-thing", 2, Kind::Question)
            .state(State::Resolved)
            .rel(Relation::Supersedes, "@fx.question.open-thing/1")
            .build(),
        rec("fx.observation.the-answer", 1, Kind::Observation)
            .state(State::Verified)
            .rel(Relation::Resolves, "@fx.question.open-thing/1")
            .build(),
    ]);
    assert_clean(&validate::v006_historical_references(&l));
}

/// D-044. `Supersedes` is a historical relation and an unversioned reference follows the
/// head, so the unversioned form is incoherent in AKR's own terms — and it re-aims itself
/// as its target gains revisions, which is how a LegeOS decision came to assert that one
/// live decision had replaced another with nobody having edited either.
#[test]
fn v006_refuses_an_unversioned_supersedes() {
    let l = ledger(vec![
        rec("fx.decision.old", 1, Kind::Decision)
            .state(State::Superseded)
            .build(),
        rec("fx.decision.new", 1, Kind::Decision)
            .state(State::Active)
            .rel(Relation::Supersedes, "@fx.decision.old")
            .build(),
    ]);
    assert_raises(&validate::v006_historical_references(&l), c::L021);

    // Pinned, at a retired target: the shape the rule is asking for.
    let pinned = ledger(vec![
        rec("fx.decision.old", 1, Kind::Decision)
            .state(State::Superseded)
            .build(),
        rec("fx.decision.new", 1, Kind::Decision)
            .state(State::Active)
            .rel(Relation::Supersedes, "@fx.decision.old/1")
            .build(),
    ]);
    assert_clean(&validate::v006_historical_references(&pinned));

    // The revision chain within one key is untouched: `head()` computes that, and the
    // unversioned form there is not a cross-key claim.
    let chain = ledger(vec![
        rec("fx.decision.x", 1, Kind::Decision)
            .state(State::Superseded)
            .build(),
        rec("fx.decision.x", 2, Kind::Decision)
            .state(State::Active)
            .rel(Relation::Supersedes, "@fx.decision.x/1")
            .build(),
    ]);
    assert_clean(&validate::v006_historical_references(&chain));
}

/// A12. A cross-key `supersedes` edge records the replacement; it does not perform it.
/// Verified 2026-09-08 that neither the pinned nor the unversioned form retires the
/// target, so the defect was never about whether the reference names a revision — and
/// nothing said so, which is how an openarc observation kept re-entering the review queue
/// carrying an edge that claimed it was gone.
#[test]
fn v006_reports_a_supersedes_edge_that_has_not_superseded_anything() {
    let live_target = ledger(vec![
        rec("fx.observation.old", 1, Kind::Observation)
            .state(State::Verified)
            .build(),
        rec("fx.observation.new", 1, Kind::Observation)
            .state(State::Verified)
            .rel(Relation::Supersedes, "@fx.observation.old")
            .build(),
    ]);
    assert_raises(&validate::v006_historical_references(&live_target), c::L021);

    // The pinned form is no different, which is the part that narrows the defect.
    let pinned = ledger(vec![
        rec("fx.observation.old", 1, Kind::Observation)
            .state(State::Verified)
            .build(),
        rec("fx.observation.new", 1, Kind::Observation)
            .state(State::Verified)
            .rel(Relation::Supersedes, "@fx.observation.old/1")
            .build(),
    ]);
    assert_raises(&validate::v006_historical_references(&pinned), c::L021);

    // Once the target really is retired, the edge is telling the truth and says nothing —
    // pinned, which D-044 now requires of a historical relation anyway.
    let retired = ledger(vec![
        rec("fx.observation.old", 1, Kind::Observation)
            .state(State::Superseded)
            .build(),
        rec("fx.observation.new", 1, Kind::Observation)
            .state(State::Verified)
            .rel(Relation::Supersedes, "@fx.observation.old/1")
            .build(),
    ]);
    assert_clean(&validate::v006_historical_references(&retired));
}

#[test]
fn v006_fails_for_part_of_a_superseded_plan_without_a_disposition() {
    let l = ledger(vec![
        rec("fx.work.plan", 1, Kind::Work)
            .state(State::Superseded)
            .build(),
        rec("fx.work.plan", 2, Kind::Work)
            .state(State::Active)
            .rel(Relation::Supersedes, "@fx.work.plan/1")
            .build(),
        rec("fx.work.orphan", 1, Kind::Work)
            .state(State::Ready)
            .rel(Relation::PartOf, "@fx.work.plan/1")
            .build(),
    ]);
    assert_raises(&validate::v006_historical_references(&l), c::L021);
}

// ---------------------------------------------------------------------------------
// V-007
// ---------------------------------------------------------------------------------

#[test]
fn v007_fails_on_a_state_from_another_class() {
    let l = ledger(vec![
        rec("fx.policy.wrong-state", 1, Kind::Policy)
            .state(State::Completed)
            .build(),
    ]);
    assert_raises(&validate::v007_state_legal(&l), c::T011);
}

#[test]
fn v007_passes_for_every_state_of_every_kind() {
    for kind in Kind::ALL {
        for state in kind.class().states() {
            let l = ledger(vec![rec("fx.a.b", 1, *kind).state(*state).build()]);
            assert_clean(&validate::v007_state_legal(&l));
        }
    }
}

// ---------------------------------------------------------------------------------
// V-008
// ---------------------------------------------------------------------------------

#[test]
fn v008_fails_on_a_missing_required_slot() {
    let l = ledger(vec![
        RecordBuilder::new("fx.term.bare", 1, Kind::Term)
            .all_scope()
            .build(),
    ]);
    assert_raises(&validate::v008_slots_present(&l), c::T001);
}

#[test]
fn v008_fails_on_a_slot_the_kind_does_not_define() {
    let l = ledger(vec![
        rec("fx.decision.confused", 1, Kind::Decision)
            .prose(ContentSlot::Rule, "policies have rules; decisions do not")
            .build(),
    ]);
    assert_raises(&validate::v008_slots_present(&l), c::T002);
}

#[test]
fn v008_fails_on_a_milestone_without_acceptance() {
    let mut record = rec("fx.milestone.vague", 1, Kind::Milestone).build();
    record.acceptance = None;
    assert_raises(
        &validate::v008_slots_present(&ledger(vec![record])),
        c::T006,
    );
}

#[test]
fn v008_fails_on_topic_outside_the_normative_class() {
    let l = ledger(vec![
        rec("fx.work.topical", 1, Kind::Work)
            .topic("something")
            .build(),
    ]);
    assert_raises(&validate::v008_slots_present(&l), c::T034);
}

#[test]
fn v008_fails_on_an_acceptance_block_where_it_is_not_permitted() {
    let mut record = rec("fx.term.overreaching", 1, Kind::Term).build();
    record.acceptance = Some(Acceptance::default());
    assert_raises(
        &validate::v008_slots_present(&ledger(vec![record])),
        c::T005,
    );
}

#[test]
fn v008_passes_for_a_filled_record_of_every_kind() {
    for kind in Kind::ALL {
        let l = ledger(vec![rec("fx.a.b", 1, *kind).build()]);
        assert_clean(&validate::v008_slots_present(&l));
    }
}

// ---------------------------------------------------------------------------------
// V-009 / V-010 / V-011
// ---------------------------------------------------------------------------------

#[test]
fn v009_fails_without_observed_at() {
    let l = ledger(vec![
        RecordBuilder::new("fx.obs.rumour", 1, Kind::Observation)
            .prose(ContentSlot::Statement, "something")
            .build(),
    ]);
    assert_raises(&validate::v009_observation_commit(&l), c::T021);
}

#[test]
fn v009_passes_with_observed_at() {
    let l = ledger(vec![rec("fx.obs.sourced", 1, Kind::Observation).build()]);
    assert_clean(&validate::v009_observation_commit(&l));
}

#[test]
fn v010_fails_without_a_result() {
    let l = ledger(vec![
        RecordBuilder::new("fx.evidence.partial", 1, Kind::Evidence)
            .enum_value(ContentSlot::Method, "command")
            .commit(
                ContentSlot::ObservedAt,
                "3f0a1c9d5b7e2648a0d4f1b8c36e9752ad014b6f",
            )
            .build(),
    ]);
    assert_raises(&validate::v010_evidence_slots(&l), c::T022);
}

#[test]
fn v010_passes_with_all_three() {
    let l = ledger(vec![rec("fx.evidence.complete", 1, Kind::Evidence).build()]);
    assert_clean(&validate::v010_evidence_slots(&l));
}

#[test]
fn v011_fails_when_a_resolved_question_records_no_answer() {
    let l = ledger(vec![
        rec("fx.question.unanswered", 1, Kind::Question)
            .state(State::Resolved)
            .build(),
    ]);
    assert_raises(&validate::v011_resolved_question(&l), c::T031);
}

#[test]
fn v011_passes_with_a_resolution_and_a_resolver() {
    let l = ledger(vec![
        rec("fx.question.answered", 1, Kind::Question)
            .state(State::Resolved)
            .prose(ContentSlot::Resolution, "the viewer owns text layout")
            .build(),
        rec("fx.decision.answering", 1, Kind::Decision)
            .state(State::Active)
            .rel(Relation::Resolves, "@fx.question.answered")
            .build(),
    ]);
    assert_clean(&validate::v011_resolved_question(&l));
}

// ---------------------------------------------------------------------------------
// V-012 / V-013
// ---------------------------------------------------------------------------------

#[test]
fn v012_fails_on_two_live_revisions() {
    let l = ledger(vec![
        rec("fx.policy.two-heads", 1, Kind::Policy)
            .state(State::Active)
            .build(),
        rec("fx.policy.two-heads", 2, Kind::Policy)
            .state(State::Active)
            .rel(Relation::Supersedes, "@fx.policy.two-heads/1")
            .build(),
    ]);
    assert_raises(&validate::v012_one_live_head(&l), c::R001);
}

#[test]
fn v012_passes_once_the_earlier_revision_is_superseded() {
    let l = ledger(vec![
        rec("fx.policy.one-head", 1, Kind::Policy)
            .state(State::Superseded)
            .build(),
        rec("fx.policy.one-head", 2, Kind::Policy)
            .state(State::Active)
            .rel(Relation::Supersedes, "@fx.policy.one-head/1")
            .build(),
    ]);
    assert_clean(&validate::v012_one_live_head(&l));
}

#[test]
fn v013_fails_on_a_shared_topic_with_overlapping_scope() {
    let l = ledger(vec![
        rec("fx.policy.loose", 1, Kind::Policy)
            .state(State::Active)
            .topic("tandem-work")
            .build(),
        rec("fx.policy.strict", 1, Kind::Policy)
            .state(State::Active)
            .topic("tandem-work")
            .scope(vec![])
            .path_scope("sim/**")
            .build(),
    ]);
    assert_raises(&validate::v013_topic_exclusivity(&l), c::R002);
}

#[test]
fn v013_passes_for_distinct_topics_and_for_disjoint_scopes() {
    let distinct = ledger(vec![
        rec("fx.policy.a", 1, Kind::Policy)
            .state(State::Active)
            .topic("one")
            .build(),
        rec("fx.policy.b", 1, Kind::Policy)
            .state(State::Active)
            .topic("two")
            .build(),
    ]);
    assert_clean(&validate::v013_topic_exclusivity(&distinct));

    let disjoint = ledger(vec![
        rec("fx.policy.a", 1, Kind::Policy)
            .state(State::Active)
            .topic("same")
            .scope(vec![])
            .path_scope("sim/**")
            .build(),
        rec("fx.policy.b", 1, Kind::Policy)
            .state(State::Active)
            .topic("same")
            .scope(vec![])
            .path_scope("lege/**")
            .build(),
    ]);
    assert_clean(&validate::v013_topic_exclusivity(&disjoint));
}

// ---------------------------------------------------------------------------------
// V-014 / V-015 / V-016
// ---------------------------------------------------------------------------------

#[test]
fn v014_fails_on_a_supersession_cycle() {
    let l = ledger(vec![
        rec("fx.decision.loop", 1, Kind::Decision)
            .state(State::Superseded)
            .rel(Relation::Supersedes, "@fx.decision.loop/2")
            .build(),
        rec("fx.decision.loop", 2, Kind::Decision)
            .state(State::Superseded)
            .rel(Relation::Supersedes, "@fx.decision.loop/1")
            .build(),
    ]);
    assert_raises(&validate::v014_supersession_acyclic(&l), c::R011);
}

#[test]
fn v014_fails_when_supersession_crosses_kinds() {
    let l = ledger(vec![
        rec("fx.obs.old", 1, Kind::Observation)
            .state(State::Superseded)
            .build(),
        rec("fx.decision.new", 1, Kind::Decision)
            .rel(Relation::Supersedes, "@fx.obs.old/1")
            .build(),
    ]);
    assert_raises(&validate::v014_supersession_acyclic(&l), c::R017);
}

#[test]
fn v014_passes_for_a_chain() {
    let l = ledger(vec![
        rec("fx.decision.chain", 1, Kind::Decision)
            .state(State::Superseded)
            .build(),
        rec("fx.decision.chain", 2, Kind::Decision)
            .state(State::Active)
            .rel(Relation::Supersedes, "@fx.decision.chain/1")
            .build(),
    ]);
    assert_clean(&validate::v014_supersession_acyclic(&l));
}

#[test]
fn v015_fails_on_a_dependency_cycle() {
    let l = ledger(vec![
        rec("fx.work.alpha", 1, Kind::Work)
            .rel(Relation::DependsOn, "@fx.work.beta")
            .build(),
        rec("fx.work.beta", 1, Kind::Work)
            .rel(Relation::DependsOn, "@fx.work.alpha")
            .build(),
    ]);
    assert_raises(&validate::v015_structural_acyclic(&l), c::R012);
}

#[test]
fn v015_passes_for_a_chain() {
    let l = ledger(vec![
        rec("fx.work.alpha", 1, Kind::Work)
            .rel(Relation::DependsOn, "@fx.work.beta")
            .build(),
        rec("fx.work.beta", 1, Kind::Work).build(),
    ]);
    assert_clean(&validate::v015_structural_acyclic(&l));
}

#[test]
fn v016_fails_on_an_ordering_cycle() {
    let l = ledger(vec![
        rec("fx.milestone.m1", 1, Kind::Milestone)
            .rel(Relation::After, "@fx.milestone.m2")
            .build(),
        rec("fx.milestone.m2", 1, Kind::Milestone)
            .rel(Relation::After, "@fx.milestone.m1")
            .build(),
    ]);
    assert_raises(&validate::v016_after_acyclic(&l), c::R013);
}

#[test]
fn v016_passes_for_an_ordered_plan() {
    let l = ledger(vec![
        rec("fx.milestone.m1", 1, Kind::Milestone).build(),
        rec("fx.milestone.m2", 1, Kind::Milestone)
            .rel(Relation::After, "@fx.milestone.m1")
            .build(),
    ]);
    assert_clean(&validate::v016_after_acyclic(&l));
}

// ---------------------------------------------------------------------------------
// V-017
// ---------------------------------------------------------------------------------

fn replan(with_disposition: bool) -> Ledger {
    let mut plan2 = rec("fx.work.plan", 2, Kind::Work)
        .state(State::Active)
        .rel(Relation::Supersedes, "@fx.work.plan/1");
    if with_disposition {
        plan2 = plan2.disposition("@fx.work.orphan", Outcome::IntentionallyDropped, None);
    }
    ledger(vec![
        rec("fx.work.plan", 1, Kind::Work)
            .state(State::Superseded)
            .build(),
        plan2.build(),
        rec("fx.work.orphan", 1, Kind::Work)
            .state(State::Ready)
            .rel(Relation::PartOf, "@fx.work.plan/1")
            .build(),
    ])
}

#[test]
fn v017_fails_when_a_replan_drops_a_child_silently() {
    assert_raises(
        &validate::v017_disposition_complete(&replan(false)),
        c::R014,
    );
}

#[test]
fn v017_passes_when_every_unfinished_child_is_dispositioned() {
    assert_clean(&validate::v017_disposition_complete(&replan(true)));
}

#[test]
fn v017_fails_when_into_is_required_or_forbidden() {
    let missing = ledger(vec![
        rec("fx.work.plan", 2, Kind::Work)
            .disposition("@fx.work.child", Outcome::CarriedForward, None)
            .build(),
    ]);
    assert_raises(&validate::v017_disposition_complete(&missing), c::R015);

    let surplus = ledger(vec![
        rec("fx.work.plan", 2, Kind::Work)
            .disposition(
                "@fx.work.child",
                Outcome::IntentionallyDropped,
                Some("@fx.track.t"),
            )
            .build(),
    ]);
    assert_raises(&validate::v017_disposition_complete(&surplus), c::R015);
}

#[test]
fn v017_fails_when_dispositioning_something_that_is_not_a_child() {
    let l = ledger(vec![
        rec("fx.work.plan", 1, Kind::Work)
            .state(State::Superseded)
            .build(),
        rec("fx.work.plan", 2, Kind::Work)
            .state(State::Active)
            .rel(Relation::Supersedes, "@fx.work.plan/1")
            .disposition("@fx.work.unrelated", Outcome::IntentionallyDropped, None)
            .build(),
    ]);
    assert_raises(&validate::v017_disposition_complete(&l), c::R016);
}

// ---------------------------------------------------------------------------------
// V-018 / V-019
// ---------------------------------------------------------------------------------

#[test]
fn v018_fails_on_two_live_plans_for_one_milestone() {
    let l = ledger(vec![
        rec("fx.milestone.target", 1, Kind::Milestone).build(),
        rec("fx.work.plan-a", 1, Kind::Work)
            .state(State::Active)
            .rel(Relation::PlanOfRecord, "@fx.milestone.target")
            .build(),
        rec("fx.work.plan-b", 1, Kind::Work)
            .state(State::Proposed)
            .rel(Relation::PlanOfRecord, "@fx.milestone.target")
            .build(),
    ]);
    assert_raises(&validate::v018_one_plan_of_record(&l), c::R018);
}

#[test]
fn v018_passes_with_one_live_plan() {
    let l = ledger(vec![
        rec("fx.milestone.target", 1, Kind::Milestone).build(),
        rec("fx.work.plan-a", 1, Kind::Work)
            .state(State::Active)
            .rel(Relation::PlanOfRecord, "@fx.milestone.target")
            .build(),
        rec("fx.work.plan-b", 1, Kind::Work)
            .state(State::Abandoned)
            .rel(Relation::PlanOfRecord, "@fx.milestone.target")
            .build(),
    ]);
    assert_clean(&validate::v018_one_plan_of_record(&l));
}

#[test]
fn v019_fails_when_a_floating_reference_resolves_to_a_terminal_head() {
    let l = ledger(vec![
        rec("fx.decision.replaced", 1, Kind::Decision)
            .state(State::Rejected)
            .build(),
        rec("fx.work.resting", 1, Kind::Work)
            .state(State::Active)
            .rel(Relation::DependsOn, "@fx.decision.replaced")
            .build(),
    ]);
    assert_raises(&validate::v019_live_not_on_terminal(&l), c::R021);
}

#[test]
fn v019_accepts_a_completed_dependency_but_not_an_abandoned_one() {
    let completed = ledger(vec![
        rec("fx.milestone.done", 1, Kind::Milestone)
            .state(State::Completed)
            .build(),
        rec("fx.work.next", 1, Kind::Work)
            .state(State::Ready)
            .rel(Relation::DependsOn, "@fx.milestone.done")
            .build(),
    ]);
    assert_clean(&validate::v019_live_not_on_terminal(&completed));

    let abandoned = ledger(vec![
        rec("fx.milestone.dropped", 1, Kind::Milestone)
            .state(State::Abandoned)
            .build(),
        rec("fx.work.next", 1, Kind::Work)
            .state(State::Ready)
            .rel(Relation::DependsOn, "@fx.milestone.dropped")
            .build(),
    ]);
    assert_raises(&validate::v019_live_not_on_terminal(&abandoned), c::R021);
}

#[test]
fn v019_passes_when_the_head_is_live_and_ignores_after_edges() {
    let l = ledger(vec![
        rec("fx.decision.current", 1, Kind::Decision)
            .state(State::Active)
            .build(),
        rec("fx.milestone.done", 1, Kind::Milestone)
            .state(State::Completed)
            .build(),
        rec("fx.work.resting", 1, Kind::Work)
            .state(State::Active)
            .rel(Relation::DependsOn, "@fx.decision.current")
            .rel(Relation::After, "@fx.milestone.done")
            .build(),
    ]);
    assert_clean(&validate::v019_live_not_on_terminal(&l));
}

// ---------------------------------------------------------------------------------
// V-020
// ---------------------------------------------------------------------------------

fn completed_milestone(evidence: &[&str]) -> Ledger {
    ledger(vec![
        rec("fx.evidence.green", 1, Kind::Evidence).build(),
        rec("fx.evidence.red", 1, Kind::Evidence)
            .enum_value(ContentSlot::Result, "fail")
            .build(),
        RecordBuilder::new("fx.milestone.claimed", 1, Kind::Milestone)
            .state(State::Completed)
            .check("the-check", CheckMethod::Command, evidence)
            .filled()
            .build(),
    ])
}

#[test]
fn v020_fails_when_a_check_has_no_passing_evidence() {
    assert_raises(
        &validate::v020_acceptance_satisfied(&completed_milestone(&[])),
        c::R022,
    );
    assert_raises(
        &validate::v020_acceptance_satisfied(&completed_milestone(&["@fx.evidence.red"])),
        c::R022,
    );
}

#[test]
fn v020_passes_when_every_check_is_satisfied() {
    assert_clean(&validate::v020_acceptance_satisfied(&completed_milestone(
        &["@fx.evidence.green"],
    )));
}

#[test]
fn v020_applies_the_descendant_rule_once_git_facts_are_present() {
    use akr_core::model::{Ancestry, Commit};
    let old = Commit::new("3f0a1c9d5b7e2648a0d4f1b8c36e9752ad014b6f").expect("commit");
    let new = Commit::new("7c41d0ba92e6f37518a3cd406b5e2f91d8074a63").expect("commit");

    let mut l = completed_milestone(&["@fx.evidence.green"]);
    // The evidence was observed at `old`; the milestone changed at `new`, which is a
    // descendant of it, so the evidence no longer counts (D-016).
    l.facts
        .last_change
        .insert(RevisionId::new(key("fx.milestone.claimed"), 1), new.clone());
    l.facts.ancestry = Ancestry::from_pairs([(new, old)]);
    assert_raises(&validate::v020_acceptance_satisfied(&l), c::R022);
}

#[test]
fn v020_accepts_evidence_co_committed_with_the_verified_record() {
    use akr_core::model::{Ancestry, Commit};
    let observed = Commit::new("3f0a1c9d5b7e2648a0d4f1b8c36e9752ad014b6f").expect("commit");
    let landed = Commit::new("7c41d0ba92e6f37518a3cd406b5e2f91d8074a63").expect("commit");

    let mut ledger = completed_milestone(&["@fx.evidence.green"]);
    ledger.facts.last_change.insert(
        RevisionId::new(key("fx.milestone.claimed"), 1),
        landed.clone(),
    );
    ledger
        .facts
        .last_change
        .insert(RevisionId::new(key("fx.evidence.green"), 1), landed.clone());
    ledger.facts.ancestry = Ancestry::from_pairs([(landed, observed)]);

    assert_clean(&validate::v020_acceptance_satisfied(&ledger));
}

#[test]
fn v020_keeps_a_co_commit_when_a_successor_preserves_observed_at() {
    use akr_core::model::{Ancestry, Commit, Relation};
    let observed = Commit::new("3f0a1c9d5b7e2648a0d4f1b8c36e9752ad014b6f").expect("commit");
    let landed = Commit::new("7c41d0ba92e6f37518a3cd406b5e2f91d8074a63").expect("commit");
    let repair = Commit::new("9aa1e3c04d5b6e7f8091a2b3c4d5e6f708192a3b").expect("commit");

    // `/2` is what `akr scratch prune` writes: same observation, a new summary, a new
    // last change. The unpinned check follows `/2`. The co-commit lives on `/1`.
    let mut ledger = ledger(vec![
        rec("fx.evidence.green", 1, Kind::Evidence)
            .state(State::Superseded)
            .build(),
        rec("fx.evidence.green", 2, Kind::Evidence)
            .rel(Relation::Supersedes, "@fx.evidence.green/1")
            .prose(
                ContentSlot::Summary,
                "The scratch artefact is no longer cited.",
            )
            .build(),
        RecordBuilder::new("fx.milestone.claimed", 1, Kind::Milestone)
            .state(State::Completed)
            .check("the-check", CheckMethod::Command, &["@fx.evidence.green"])
            .filled()
            .build(),
    ]);
    ledger.facts.last_change.insert(
        RevisionId::new(key("fx.milestone.claimed"), 1),
        landed.clone(),
    );
    ledger
        .facts
        .last_change
        .insert(RevisionId::new(key("fx.evidence.green"), 1), landed.clone());
    ledger
        .facts
        .last_change
        .insert(RevisionId::new(key("fx.evidence.green"), 2), repair.clone());
    ledger.facts.ancestry = Ancestry::from_pairs([(repair, landed.clone()), (landed, observed)]);

    assert_clean(&validate::v020_acceptance_satisfied(&ledger));
}

#[test]
fn v020_does_not_inherit_a_co_commit_across_a_new_observation() {
    use akr_core::model::{Ancestry, Commit, Relation};
    let older = Commit::new("1111111111111111111111111111111111111111").expect("commit");
    let observed = Commit::new("3f0a1c9d5b7e2648a0d4f1b8c36e9752ad014b6f").expect("commit");
    let landed = Commit::new("7c41d0ba92e6f37518a3cd406b5e2f91d8074a63").expect("commit");
    let repair = Commit::new("9aa1e3c04d5b6e7f8091a2b3c4d5e6f708192a3b").expect("commit");

    let mut ledger = ledger(vec![
        rec("fx.evidence.green", 1, Kind::Evidence)
            .state(State::Superseded)
            .build(),
        rec("fx.evidence.green", 2, Kind::Evidence)
            .rel(Relation::Supersedes, "@fx.evidence.green/1")
            .commit(ContentSlot::ObservedAt, older.as_str())
            .build(),
        RecordBuilder::new("fx.milestone.claimed", 1, Kind::Milestone)
            .state(State::Completed)
            .check("the-check", CheckMethod::Command, &["@fx.evidence.green"])
            .filled()
            .build(),
    ]);
    ledger.facts.last_change.insert(
        RevisionId::new(key("fx.milestone.claimed"), 1),
        landed.clone(),
    );
    ledger
        .facts
        .last_change
        .insert(RevisionId::new(key("fx.evidence.green"), 1), landed.clone());
    ledger
        .facts
        .last_change
        .insert(RevisionId::new(key("fx.evidence.green"), 2), repair.clone());
    ledger.facts.ancestry = Ancestry::from_pairs([
        (repair, landed.clone()),
        (landed, observed.clone()),
        (observed, older),
    ]);

    assert_raises(&validate::v020_acceptance_satisfied(&ledger), c::R022);
}

#[test]
fn v020_does_not_inherit_a_co_commit_after_the_work_is_redefined() {
    use akr_core::model::{Ancestry, Commit, Relation};
    let observed = Commit::new("3f0a1c9d5b7e2648a0d4f1b8c36e9752ad014b6f").expect("commit");
    let landed = Commit::new("7c41d0ba92e6f37518a3cd406b5e2f91d8074a63").expect("commit");
    let redefined = Commit::new("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").expect("commit");
    let repair = Commit::new("9aa1e3c04d5b6e7f8091a2b3c4d5e6f708192a3b").expect("commit");

    let mut ledger = ledger(vec![
        rec("fx.evidence.green", 1, Kind::Evidence)
            .state(State::Superseded)
            .build(),
        rec("fx.evidence.green", 2, Kind::Evidence)
            .rel(Relation::Supersedes, "@fx.evidence.green/1")
            .build(),
        RecordBuilder::new("fx.milestone.claimed", 1, Kind::Milestone)
            .state(State::Completed)
            .check("the-check", CheckMethod::Command, &["@fx.evidence.green"])
            .filled()
            .build(),
    ]);
    ledger.facts.last_change.insert(
        RevisionId::new(key("fx.milestone.claimed"), 1),
        redefined.clone(),
    );
    ledger
        .facts
        .last_change
        .insert(RevisionId::new(key("fx.evidence.green"), 1), landed.clone());
    ledger
        .facts
        .last_change
        .insert(RevisionId::new(key("fx.evidence.green"), 2), repair.clone());
    ledger.facts.ancestry = Ancestry::from_pairs([
        (repair, redefined.clone()),
        (redefined, landed.clone()),
        (landed, observed),
    ]);

    assert_raises(&validate::v020_acceptance_satisfied(&ledger), c::R022);
}

// ---------------------------------------------------------------------------------
// D-028: legacy-sourced completion is exempt from the descendant-commit gate
// ---------------------------------------------------------------------------------

/// The same non-descendant setup as
/// [`v020_applies_the_descendant_rule_once_git_facts_are_present`], but on a milestone
/// that optionally carries a `legacy` source.
fn completed_milestone_with_old_evidence(legacy: bool) -> Ledger {
    use akr_core::model::{Ancestry, Commit};
    let old = Commit::new("3f0a1c9d5b7e2648a0d4f1b8c36e9752ad014b6f").expect("commit");
    let new = Commit::new("7c41d0ba92e6f37518a3cd406b5e2f91d8074a63").expect("commit");

    let mut milestone = RecordBuilder::new("fx.milestone.claimed", 1, Kind::Milestone)
        .state(State::Completed)
        .check("the-check", CheckMethod::Command, &["@fx.evidence.green"])
        .filled();
    if legacy {
        milestone = milestone.source(SourceKind::Legacy, Some("docs/legacy/PLAN.md"));
    }

    let mut l = ledger(vec![
        rec("fx.evidence.green", 1, Kind::Evidence).build(),
        milestone.build(),
    ]);
    l.facts
        .last_change
        .insert(RevisionId::new(key("fx.milestone.claimed"), 1), new.clone());
    l.facts.ancestry = Ancestry::from_pairs([(new, old)]);
    l
}

#[test]
fn d028_legacy_source_waives_the_descendant_gate() {
    // (a) completed record + old non-descendant passing evidence + legacy source: no R022.
    let l = completed_milestone_with_old_evidence(true);
    assert_clean(&validate::v020_acceptance_satisfied(&l));
}

#[test]
fn d028_without_a_legacy_source_the_gate_still_applies() {
    // (b) identical setup, no legacy source: R022 as before.
    let l = completed_milestone_with_old_evidence(false);
    assert_raises(&validate::v020_acceptance_satisfied(&l), c::R022);
}

#[test]
fn d028_legacy_source_still_requires_the_evidence_commit_to_exist() {
    // (c) legacy source, but the evidence cites a commit absent from the repository's
    // known ancestry: the descendant comparison is waived, containment is not, so this
    // still fails.
    use akr_core::model::{Ancestry, Commit};
    let known = Commit::new("7c41d0ba92e6f37518a3cd406b5e2f91d8074a63").expect("commit");
    let stranger = Commit::new("8db2c6e194f7a5013b6c0d2e9f47a1c8065de3b1").expect("commit");

    let milestone = RecordBuilder::new("fx.milestone.claimed", 1, Kind::Milestone)
        .state(State::Completed)
        .check("the-check", CheckMethod::Command, &["@fx.evidence.green"])
        .filled()
        .source(SourceKind::Legacy, Some("docs/legacy/PLAN.md"));

    let mut l = ledger(vec![
        rec("fx.evidence.green", 1, Kind::Evidence)
            .commit(ContentSlot::ObservedAt, stranger.as_str())
            .build(),
        milestone.build(),
    ]);
    l.facts.last_change.insert(
        RevisionId::new(key("fx.milestone.claimed"), 1),
        known.clone(),
    );
    // The ancestry has facts (it knows `known`), but never learned of `stranger` — the
    // repository never had it, exactly as `AKR-G011` would flag for an empirical record.
    l.facts.ancestry = Ancestry::from_pairs([(known.clone(), known)]);
    assert_raises(&validate::v020_acceptance_satisfied(&l), c::R022);
}

// ---------------------------------------------------------------------------------
// V-021 / V-022 / V-023
// ---------------------------------------------------------------------------------

#[test]
fn v021_fails_when_an_active_decision_cites_nothing() {
    let l = ledger(vec![
        rec("fx.decision.unmotivated", 1, Kind::Decision)
            .state(State::Active)
            .build(),
    ]);
    assert_raises(&validate::v021_decision_cites(&l), c::R031);
}

/// D-042. The citation an author reaches for first is the measurement that motivated the
/// decision, and until 2026-09-08 that was the one kind V-021 would not count — which is
/// what left normative layers stuck at `proposed` across fifteen audited workspaces.
#[test]
fn v021_passes_when_it_cites_the_observation_that_motivated_it() {
    let l = ledger(vec![
        rec("fx.obs.measured", 1, Kind::Observation)
            .state(State::Verified)
            .build(),
        rec("fx.decision.motivated", 1, Kind::Decision)
            .state(State::Active)
            .rel(Relation::SupportedBy, "@fx.obs.measured")
            .build(),
    ]);
    assert_clean(&validate::v021_decision_cites(&l));
}

/// The rule keeps its teeth: citing only another decision is still citing nothing that
/// grounds it.
#[test]
fn v021_still_fails_when_it_cites_only_another_decision() {
    let l = ledger(vec![
        rec("fx.decision.other", 1, Kind::Decision)
            .state(State::Active)
            .rel(Relation::SupportedBy, "@fx.obs.measured")
            .build(),
        rec("fx.obs.measured", 1, Kind::Observation)
            .state(State::Verified)
            .build(),
        rec("fx.decision.derivative", 1, Kind::Decision)
            .state(State::Active)
            .rel(Relation::DependsOn, "@fx.decision.other")
            .build(),
    ]);
    let raised = validate::v021_decision_cites(&l);
    assert!(
        raised.iter().any(
            |d| d.code == c::R031 && d.primary.message.as_deref().is_none_or(|m| !m.is_empty())
        ),
        "expected AKR-R031 for the derivative decision: {raised:?}"
    );
}

#[test]
fn v021_passes_when_it_cites_a_requirement() {
    let l = ledger(vec![
        rec("fx.req.something", 1, Kind::Requirement)
            .state(State::Active)
            .build(),
        rec("fx.decision.motivated", 1, Kind::Decision)
            .state(State::Active)
            .rel(Relation::Implements, "@fx.req.something")
            .build(),
    ]);
    assert_clean(&validate::v021_decision_cites(&l));
}

#[test]
fn v022_fails_without_provenance() {
    let l = ledger(vec![rec("fx.obs.unsourced", 1, Kind::Observation).build()]);
    assert_raises(&validate::v022_observation_provenance(&l), c::R032);
}

#[test]
fn v022_passes_with_a_method_or_a_source() {
    let with_method = ledger(vec![
        rec("fx.obs.measured", 1, Kind::Observation)
            .enum_value(ContentSlot::Method, "instrumented")
            .build(),
    ]);
    assert_clean(&validate::v022_observation_provenance(&with_method));

    let with_source = ledger(vec![
        rec("fx.obs.cited", 1, Kind::Observation)
            .source(SourceKind::External, Some("artifacts/run.log"))
            .build(),
    ]);
    assert_clean(&validate::v022_observation_provenance(&with_source));
}

#[test]
fn v023_fails_on_an_undispositioned_contradiction() {
    let l = ledger(vec![
        rec("fx.evidence.green", 1, Kind::Evidence).build(),
        rec("fx.obs.drift", 1, Kind::Observation)
            .rel(Relation::Contradicts, "@fx.evidence.green/1")
            .build(),
    ]);
    assert_raises(&validate::v023_contradiction_dispositioned(&l), c::R041);
}

#[test]
fn v023_passes_when_acknowledged_or_when_one_side_is_terminal() {
    let acknowledged = ledger(vec![
        rec("fx.evidence.green", 1, Kind::Evidence).build(),
        rec("fx.obs.drift", 1, Kind::Observation)
            .rel(Relation::Contradicts, "@fx.evidence.green/1")
            .acknowledged(true)
            .build(),
    ]);
    assert_clean(&validate::v023_contradiction_dispositioned(&acknowledged));

    let resolved = ledger(vec![
        rec("fx.evidence.green", 1, Kind::Evidence)
            .state(State::Superseded)
            .build(),
        rec("fx.obs.drift", 1, Kind::Observation)
            .rel(Relation::Contradicts, "@fx.evidence.green/1")
            .build(),
    ]);
    assert_clean(&validate::v023_contradiction_dispositioned(&resolved));
}

// ---------------------------------------------------------------------------------
// V-024
// ---------------------------------------------------------------------------------

fn sealed(recorded: Option<&str>, computed: Option<&str>, lock_present: bool) -> Ledger {
    let mut l = ledger(vec![
        rec("fx.policy.sealed", 1, Kind::Policy)
            .state(State::Active)
            .build(),
    ]);
    l.facts.lock_present = lock_present;
    if recorded.is_some() || computed.is_some() {
        l.facts.seals.insert(
            RevisionId::new(key("fx.policy.sealed"), 1),
            SealFact {
                recorded: recorded.map(|h| ContentHash(h.to_owned())),
                recorded_state: recorded.map(|_| State::Active),
                computed: computed.map(|h| ContentHash(h.to_owned())),
            },
        );
    }
    l
}

#[test]
fn v024_fails_when_a_sealed_revision_was_modified() {
    let l = sealed(Some("sha256:aaaa"), Some("sha256:bbbb"), true);
    assert_raises(&validate::v024_seals_match(&l), c::R051);
}

#[test]
fn v024_fails_when_the_lock_has_no_entry() {
    let l = sealed(None, None, true);
    assert_raises(&validate::v024_seals_match(&l), c::R052);
}

#[test]
fn v024_passes_when_hashes_agree_and_is_silent_without_a_lock() {
    let matching = sealed(Some("sha256:aaaa"), Some("sha256:aaaa"), true);
    assert_clean(&validate::v024_seals_match(&matching));

    // A project that has never been built has nothing to compare against.
    let no_lock = sealed(None, None, false);
    assert_clean(&validate::v024_seals_match(&no_lock));
}

// ---------------------------------------------------------------------------------
// V-025
// ---------------------------------------------------------------------------------

fn artifact(path: &str) -> Ledger {
    ledger(vec![
        rec("fx.evidence.benchmark", 1, Kind::Evidence)
            .state(State::Verified)
            .content(ContentSlot::Artifact, ContentValue::Text(path.to_owned()))
            .build(),
    ])
}

#[test]
fn v025_fails_on_an_artifact_under_the_scratch_directory() {
    // Every spelling of the same disposable place: bare, dot-relative, absolute, and
    // Windows-separated. A path is not a reference the ledger resolves, so the check is
    // textual and has to recognise all of them.
    for path in [
        ".agent/scratch/ocr-benchmark/out.txt",
        "./.agent/scratch/run/score.json",
        "/home/dev/project/.agent/scratch/run/score.json",
        r"C:\work\project\.agent\scratch\run\score.json",
        ".agent/scratch",
    ] {
        let l = artifact(path);
        let found = validate::v025_evidence_artifact_durable(&l);
        assert!(!found.is_empty(), "{path} was accepted");
        assert_raises(&found, c::T023);
    }
}

#[test]
fn v025_passes_on_a_durable_artifact_and_ignores_other_kinds() {
    for path in [
        "docs/benchmarks/2026-08-22.txt",
        ".agent/handoff/notes.md",
        "scratch/out.txt",
        "sources/.agent/scratchpad/out.txt",
    ] {
        assert_clean(&validate::v025_evidence_artifact_durable(&artifact(path)));
    }

    // The rule reads the `artifact` slot, not prose. A papercut describing the problem
    // names scratch paths in its statement and must not trip over itself.
    let prose = ledger(vec![
        rec("fx.papercut.scratch-citations", 1, Kind::Papercut)
            .prose(
                ContentSlot::Statement,
                "38 evidence records cite .agent/scratch/ocr-benchmark paths.",
            )
            .build(),
    ]);
    assert_clean(&validate::v025_evidence_artifact_durable(&prose));
}

#[test]
fn v025_passes_for_an_explicitly_kept_scratch_entry() {
    let mut kept = artifact(".agent/scratch/ocr-benchmark/out.txt");
    kept.facts.scratch_kept.insert("ocr-benchmark".to_owned());
    assert_clean(&validate::v025_evidence_artifact_durable(&kept));

    // Keeping a neighbour does not make the entire scratch tree durable.
    let mut other = artifact(".agent/scratch/other-run/out.txt");
    other.facts.scratch_kept.insert("ocr-benchmark".to_owned());
    assert_raises(&validate::v025_evidence_artifact_durable(&other), c::T023);
}

#[test]
fn v025_ignores_a_superseded_revision_so_the_repair_is_reachable() {
    // Superseding an evidence record leaves the offending revision in the file. A rule
    // that reads every revision therefore survives its own repair, which made this the
    // one rule the sanctioned write path could not satisfy: `revise` was refused because
    // the superseded revision still had to validate (D-037, amended).
    let repaired = ledger(vec![
        rec("fx.evidence.benchmark", 1, Kind::Evidence)
            .state(State::Superseded)
            .content(
                ContentSlot::Artifact,
                ContentValue::Text(".agent/scratch/run/out.txt".to_owned()),
            )
            .build(),
        rec("fx.evidence.benchmark", 2, Kind::Evidence)
            .state(State::Verified)
            .content(
                ContentSlot::Artifact,
                ContentValue::Text("docs/benchmarks/out.txt".to_owned()),
            )
            .build(),
    ]);
    assert_clean(&validate::v025_evidence_artifact_durable(&repaired));

    // A withdrawn revision is equally historical, and the live one is still judged.
    let withdrawn = ledger(vec![
        rec("fx.evidence.benchmark", 1, Kind::Evidence)
            .state(State::Withdrawn)
            .content(
                ContentSlot::Artifact,
                ContentValue::Text(".agent/scratch/run/out.txt".to_owned()),
            )
            .build(),
    ]);
    assert_clean(&validate::v025_evidence_artifact_durable(&withdrawn));
    assert_raises(
        &validate::v025_evidence_artifact_durable(&artifact(".agent/scratch/run/out.txt")),
        c::T023,
    );
}

// ---------------------------------------------------------------------------------
// the catalogue itself
// ---------------------------------------------------------------------------------

#[test]
fn validate_all_is_deterministic_under_shuffled_insertion_order() {
    let build = |reversed: bool| {
        let mut records = vec![
            rec("fx.work.alpha", 1, Kind::Work)
                .rel(Relation::DependsOn, "@fx.work.beta")
                .build(),
            rec("fx.work.beta", 1, Kind::Work)
                .rel(Relation::DependsOn, "@fx.work.alpha")
                .build(),
            rec("fx.decision.unmotivated", 1, Kind::Decision)
                .state(State::Active)
                .build(),
            rec("fx.obs.unsourced", 1, Kind::Observation).build(),
        ];
        if reversed {
            records.reverse();
        }
        validate::validate_all(&ledger(records))
    };
    assert_eq!(
        build(false),
        build(true),
        "diagnostics must not depend on insertion order"
    );
    assert!(!build(false).is_empty());
}

#[test]
fn a_clean_ledger_produces_no_diagnostics_at_all() {
    let l = ledger(vec![
        rec("fx.req.something", 1, Kind::Requirement)
            .state(State::Active)
            .build(),
        rec("fx.decision.motivated", 1, Kind::Decision)
            .state(State::Active)
            .rel(Relation::Implements, "@fx.req.something")
            .file("fx.akr")
            .build(),
        rec("fx.obs.measured", 1, Kind::Observation)
            .enum_value(ContentSlot::Method, "instrumented")
            .file("fx.akr")
            .build(),
    ]);
    assert_clean(&validate::validate_all(&l));
}

use akr_core::model::Relation;

#[test]
fn v025_help_offers_the_repair_that_survives_a_prune() {
    // Both other repairs need the file to still exist. Once `akr scratch prune` has taken
    // it, dropping the slot is the only one left, and a help line that omits it sends the
    // reader looking for a way out there isn't.
    for path in [".agent/scratch/ocr-benchmark/out.txt", ".agent/scratch"] {
        let found = validate::v025_evidence_artifact_durable(&artifact(path));
        let help = found[0].help.as_deref().expect("T023 carries a repair");
        assert!(help.contains("drop the `artifact` slot"), "{path}: {help}");
    }
}

#[test]
fn v020_separates_an_older_commit_from_one_on_another_branch() {
    use akr_core::model::{Ancestry, Commit};
    // `filled()` observes evidence at this commit.
    let observed = Commit::new("3f0a1c9d5b7e2648a0d4f1b8c36e9752ad014b6f").expect("commit");
    let base = Commit::new("1111111111111111111111111111111111111111").expect("commit");
    let landed = Commit::new("7c41d0ba92e6f37518a3cd406b5e2f91d8074a63").expect("commit");
    let claimed = RevisionId::new(key("fx.milestone.claimed"), 1);

    // Genuinely older: the milestone's last change descends from the evidence.
    let mut older = completed_milestone(&["@fx.evidence.green"]);
    older
        .facts
        .last_change
        .insert(claimed.clone(), landed.clone());
    older.facts.ancestry = Ancestry::from_pairs([(landed.clone(), observed.clone())]);
    let found = validate::v020_acceptance_satisfied(&older);
    assert_raises(&found, c::R022);
    assert!(
        found[0].message.contains("predates"),
        "an older commit is an age: {}",
        found[0].message
    );

    // A rewritten history: neither commit reaches the other. Calling that an age sent one
    // reader hunting for a stale check that was never stale.
    let mut diverged = completed_milestone(&["@fx.evidence.green"]);
    diverged.facts.last_change.insert(claimed, landed.clone());
    diverged.facts.ancestry = Ancestry::from_pairs([(landed, base.clone()), (observed, base)]);
    let found = validate::v020_acceptance_satisfied(&diverged);
    assert_raises(&found, c::R022);
    assert!(
        !found[0].message.contains("predates"),
        "a branch is not an age: {}",
        found[0].message
    );
    assert!(
        found[0].message.contains("not an ancestor") && found[0].message.contains("AKR-G012"),
        "and it says which fact it is: {}",
        found[0].message
    );
}

#[test]
fn v020_believes_the_off_branch_fact_over_the_topological_order() {
    use akr_core::model::{Ancestry, Commit};
    // The shape a rewritten history actually produces. `Ancestry` is a topological order,
    // so it always puts one commit first and would call this an age; the reachability fact
    // is the one that knows the evidence sits on a branch this history does not contain.
    let observed = Commit::new("3f0a1c9d5b7e2648a0d4f1b8c36e9752ad014b6f").expect("commit");
    let landed = Commit::new("7c41d0ba92e6f37518a3cd406b5e2f91d8074a63").expect("commit");

    let mut ledger = completed_milestone(&["@fx.evidence.green"]);
    ledger.facts.last_change.insert(
        RevisionId::new(key("fx.milestone.claimed"), 1),
        landed.clone(),
    );
    ledger.facts.ancestry = Ancestry::from_pairs([(landed, observed.clone())]);
    ledger.facts.off_branch.insert(observed);

    let found = validate::v020_acceptance_satisfied(&ledger);
    assert_raises(&found, c::R022);
    assert_eq!(found.len(), 1, "the verdict is unchanged, only the words");
    assert!(
        found[0].message.contains("not in this history"),
        "{}",
        found[0].message
    );
}

// ---------------------------------------------------------------------------------
// V-020 and a check's own recorded pass (D-048)
// ---------------------------------------------------------------------------------

const PASS_COMMIT: &str = "3f0a1c9d5b7e2648a0d4f1b8c36e9752ad014b6f";

fn completed_work_with_pass(method: CheckMethod, stamped: bool) -> Ledger {
    let mut work = rec("fx.work.stamped", 1, Kind::Work)
        .state(State::Completed)
        .check("suite", method, &[])
        .build();
    if stamped {
        let acceptance = work.acceptance.as_mut().expect("the check");
        acceptance.checks[0].passed_at =
            Some(akr_core::model::Commit::new(PASS_COMMIT).expect("a commit"));
    }
    ledger(vec![work])
}

#[test]
fn v020_passes_when_a_command_check_recorded_its_own_pass() {
    assert_clean(&validate::v020_acceptance_satisfied(
        &completed_work_with_pass(CheckMethod::Command, true),
    ));
}

#[test]
fn v020_fails_when_a_recorded_pass_is_on_a_check_that_is_not_a_command() {
    // A manual check has no procedure on the record, so a bare commit says nothing
    // about what was seen. That is what an evidence record is for.
    for method in [CheckMethod::Manual, CheckMethod::Observation] {
        assert_raises(
            &validate::v020_acceptance_satisfied(&completed_work_with_pass(method, true)),
            c::R022,
        );
    }
    assert_raises(
        &validate::v020_acceptance_satisfied(&completed_work_with_pass(
            CheckMethod::Command,
            false,
        )),
        c::R022,
    );
}

// ---------------------------------------------------------------------------------
// V-024 and bookkeeping written in place (D-047, D-048)
// ---------------------------------------------------------------------------------

fn hash_of(record: &Record) -> ContentHash {
    akr_core::hash::content_hash(&akr_core::syntax::record_text(record, "fixtures"))
}

fn traced(entries: &[&str]) -> Record {
    let mut work = rec("fx.work.traced", 1, Kind::Work)
        .state(State::Active)
        .check("suite", CheckMethod::Command, &[])
        .build();
    if !entries.is_empty() {
        work.content.insert(
            ContentSlot::Trace,
            ContentValue::Strings(entries.iter().map(|e| (*e).to_owned()).collect()),
        );
    }
    work
}

/// A ledger holding `now`, whose lock recorded `then` in state `then_state`.
fn drifted(then: &Record, then_state: State, now: Record) -> Ledger {
    let mut l = ledger(vec![now.clone()]);
    l.facts.lock_present = true;
    l.facts.seals.insert(
        now.id.clone(),
        SealFact {
            recorded: Some(hash_of(then)),
            recorded_state: Some(then_state),
            computed: Some(hash_of(&now)),
        },
    );
    l
}

#[test]
fn v024_reports_an_appended_trace_as_lock_drift_not_a_broken_seal() {
    let then = traced(&["chose the file cache because the memo is lost on restart"]);
    let now = traced(&[
        "chose the file cache because the memo is lost on restart",
        "dropped the mmap attempt: Windows holds the handle across a rename",
    ]);
    let found = validate::v024_seals_match(&drifted(&then, State::Active, now));
    assert_raises(&found, c::R052);
    assert!(
        !found.iter().any(|d| d.code == c::R051),
        "{:?}",
        codes_of(&found)
    );

    // The first entry ever written is the same drift: the lock recorded no trace.
    let found = validate::v024_seals_match(&drifted(
        &traced(&[]),
        State::Active,
        traced(&["one reason"]),
    ));
    assert_raises(&found, c::R052);
    assert!(!found.iter().any(|d| d.code == c::R051));
}

#[test]
fn v024_still_calls_a_reworded_trace_entry_a_modified_seal() {
    // Append-only is the whole contract. An entry that changed, or one that vanished
    // from the middle, matches no prefix of the trace and is not bookkeeping.
    let then = traced(&["first reason", "second reason"]);
    for now in [
        traced(&["first reason, reworded", "second reason"]),
        traced(&["second reason"]),
        traced(&["second reason", "first reason"]),
    ] {
        let found = validate::v024_seals_match(&drifted(&then, State::Active, now));
        assert_raises(&found, c::R051);
    }
}

#[test]
fn v024_reports_completion_with_a_recorded_pass_and_a_trace_as_lock_drift() {
    // What `akr complete --pass` leaves behind: the state moved, a check gained
    // `passed_at`, and a trace entry may have been appended in the same session.
    let then = traced(&["first reason"]);
    let mut now = traced(&["first reason", "second reason"]);
    now.state = State::Completed;
    now.acceptance.as_mut().expect("check").checks[0].passed_at =
        Some(akr_core::model::Commit::new(PASS_COMMIT).expect("a commit"));
    let found = validate::v024_seals_match(&drifted(&then, State::Active, now));
    assert_raises(&found, c::R052);
    assert!(
        !found.iter().any(|d| d.code == c::R051),
        "{:?}",
        codes_of(&found)
    );
}

#[test]
fn v024_does_not_excuse_a_changed_intent_because_a_trace_was_also_appended() {
    let then = traced(&["first reason"]);
    let mut now = traced(&["first reason", "second reason"]);
    now.content.insert(
        ContentSlot::Intent,
        ContentValue::prose("A different intent altogether."),
    );
    let found = validate::v024_seals_match(&drifted(&then, State::Active, now));
    assert_raises(&found, c::R051);
}

// ---------------------------------------------------------------------------------
// V-026
// ---------------------------------------------------------------------------------

fn words(count: usize) -> String {
    vec!["word"; count].join(" ")
}

#[test]
fn v026_fails_on_a_trace_entry_over_forty_words() {
    let l = ledger(vec![traced(&["short and to the point", &words(41)])]);
    let found = validate::v026_trace_entry_bounded(&l);
    assert_raises(&found, c::T024);
    assert_eq!(found.len(), 1, "only the long entry is reported");
    assert!(found[0].message.contains("entry 2"), "{}", found[0].message);
}

#[test]
fn v026_passes_at_the_limit_and_ignores_history() {
    // Forty is the limit, not thirty-nine; between 25 and 40 is a note at write time,
    // never a diagnostic.
    assert_clean(&validate::v026_trace_entry_bounded(&ledger(vec![traced(
        &[&words(40), &words(26)],
    )])));

    // A superseded revision is history; a rule that judged it could not be satisfied by
    // any write.
    let mut old = traced(&[&words(60)]);
    old.state = State::Superseded;
    assert_clean(&validate::v026_trace_entry_bounded(&ledger(vec![old])));
}
