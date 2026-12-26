//! The tool declarations of `docs/08-mcp.md` §2, with their JSON schemas.
//!
//! The list is **closed for 0.1** — no `knowledge.query`, no `knowledge.build`, no
//! `knowledge.delete`. §2 gives a reason for each absence and they are all the same
//! reason: a tool is a contract, and every tool that exists is one an agent will lean on.
//! The escape valve is `knowledge.search`, which returns records rather than rows (§6).

use akr_core::json::Value;

/// Every tool in the closed MCP catalogue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolId {
    /// `knowledge.secret_put`
    SecretPut,
    /// `knowledge.secret_get`
    SecretGet,
    /// `knowledge.secret_resolve`
    SecretResolve,
    /// `knowledge.config_get`
    ConfigGet,
    /// `knowledge.config_edit`
    ConfigEdit,
    /// `knowledge.search`
    Search,
    /// `knowledge.start`
    Start,
    /// `knowledge.explain`
    Explain,
    /// `knowledge.get`
    Get,
    /// `knowledge.context`
    Context,
    /// `knowledge.source_list`
    SourceList,
    /// `knowledge.source_add`
    SourceAdd,
    /// `knowledge.source_search`
    SourceSearch,
    /// `knowledge.source_get`
    SourceGet,
    /// `knowledge.source_verify`
    SourceVerify,
    /// `knowledge.source_supersede`
    SourceSupersede,
    /// `knowledge.source_status`
    SourceStatus,
    /// `knowledge.source_dependents`
    SourceDependents,
    /// `knowledge.source_finalize`
    SourceFinalize,
    /// `knowledge.impact`
    Impact,
    /// `knowledge.why`
    Why,
    /// `knowledge.validate`
    Validate,
    /// `knowledge.propose`
    Propose,
    /// `knowledge.propose_many`
    ProposeMany,
    /// `knowledge.revise`
    Revise,
    /// `knowledge.supersede`
    Supersede,
    /// `knowledge.complete`
    Complete,
    /// `knowledge.trace`
    Trace,
    /// `knowledge.evidence_add`
    EvidenceAdd,
    /// `knowledge.evidence_add_many`
    EvidenceAddMany,
    /// `knowledge.handoff_capsule`
    HandoffCapsule,
    /// `knowledge.handoff_session_begin`
    HandoffSessionBegin,
    /// `knowledge.handoff_session_show`
    HandoffSessionShow,
    /// `knowledge.handoff_session_end`
    HandoffSessionEnd,
    /// `knowledge.handoff_create`
    HandoffCreate,
    /// `knowledge.handoff_list`
    HandoffList,
    /// `knowledge.handoff_open`
    HandoffOpen,
    /// `knowledge.handoff_expand`
    HandoffExpand,
    /// `knowledge.handoff_reveal`
    HandoffReveal,
    /// `knowledge.handoff_verify`
    HandoffVerify,
    /// `knowledge.handoff_result`
    HandoffResult,
    /// `knowledge.handoff_results`
    HandoffResults,
    /// `knowledge.handoff_coverage`
    HandoffCoverage,
    /// `knowledge.handoff_discard`
    HandoffDiscard,
    /// `knowledge.papercut`
    Papercut,
    /// `knowledge.papercut_reopen`
    PapercutReopen,
    /// `knowledge.review_queue`
    ReviewQueue,
}

impl ToolId {
    /// The canonical dotted tool name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::SecretPut => "knowledge.secret_put",
            Self::SecretGet => "knowledge.secret_get",
            Self::SecretResolve => "knowledge.secret_resolve",
            Self::ConfigGet => "knowledge.config_get",
            Self::ConfigEdit => "knowledge.config_edit",
            Self::Search => "knowledge.search",
            Self::Start => "knowledge.start",
            Self::Explain => "knowledge.explain",
            Self::Get => "knowledge.get",
            Self::Context => "knowledge.context",
            Self::SourceList => "knowledge.source_list",
            Self::SourceAdd => "knowledge.source_add",
            Self::SourceSearch => "knowledge.source_search",
            Self::SourceGet => "knowledge.source_get",
            Self::SourceVerify => "knowledge.source_verify",
            Self::SourceSupersede => "knowledge.source_supersede",
            Self::SourceStatus => "knowledge.source_status",
            Self::SourceDependents => "knowledge.source_dependents",
            Self::SourceFinalize => "knowledge.source_finalize",
            Self::Impact => "knowledge.impact",
            Self::Why => "knowledge.why",
            Self::Validate => "knowledge.validate",
            Self::Propose => "knowledge.propose",
            Self::ProposeMany => "knowledge.propose_many",
            Self::Revise => "knowledge.revise",
            Self::Supersede => "knowledge.supersede",
            Self::Complete => "knowledge.complete",
            Self::Trace => "knowledge.trace",
            Self::EvidenceAdd => "knowledge.evidence_add",
            Self::EvidenceAddMany => "knowledge.evidence_add_many",
            Self::HandoffCapsule => "knowledge.handoff_capsule",
            Self::HandoffSessionBegin => "knowledge.handoff_session_begin",
            Self::HandoffSessionShow => "knowledge.handoff_session_show",
            Self::HandoffSessionEnd => "knowledge.handoff_session_end",
            Self::HandoffCreate => "knowledge.handoff_create",
            Self::HandoffList => "knowledge.handoff_list",
            Self::HandoffOpen => "knowledge.handoff_open",
            Self::HandoffExpand => "knowledge.handoff_expand",
            Self::HandoffReveal => "knowledge.handoff_reveal",
            Self::HandoffVerify => "knowledge.handoff_verify",
            Self::HandoffResult => "knowledge.handoff_result",
            Self::HandoffResults => "knowledge.handoff_results",
            Self::HandoffCoverage => "knowledge.handoff_coverage",
            Self::HandoffDiscard => "knowledge.handoff_discard",
            Self::Papercut => "knowledge.papercut",
            Self::PapercutReopen => "knowledge.papercut_reopen",
            Self::ReviewQueue => "knowledge.review_queue",
        }
    }

    /// Resolves either the dotted or underscored host-safe name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        TOOLS
            .iter()
            .find(|tool| tool.name == name || host_safe_name(tool.name) == name)
            .map(|tool| tool.id)
    }

    /// Whether the tool mutates the workspace.
    #[must_use]
    pub fn writes(self) -> bool {
        TOOLS
            .iter()
            .find(|tool| tool.id == self)
            .is_some_and(|tool| tool.writes)
    }
}

/// One tool, as `tools/list` reports it.
pub struct Tool {
    /// Typed tool identifier.
    pub id: ToolId,
    /// The tool name.
    pub name: &'static str,
    /// One line, shown to the agent.
    pub description: &'static str,
    /// Whether the tool changes the workspace.
    ///
    /// Usually that means `.akr/records/`. It also covers the advisor-packet store
    /// under `.agent/handoffs/` (D-040), which is not the ledger but is still a file
    /// this tool creates: `readOnlyHint` and `--surface read` both read this field, and
    /// both would be lying if a tool that wrote a packet reported itself read-only.
    pub writes: bool,
}

/// The catalogue, in §2's order.
pub const TOOLS: &[Tool] = &[
    Tool {
        id: ToolId::SecretPut,
        name: ToolId::SecretPut.name(),
        description: "Store a local-only secret entry from a private UTF-8 file. Returns an opaque {{secret:<id>}} citation, never the value. Cite it in public text; public outputs render [*]. Keep the input file private too.",
        writes: true,
    },
    Tool {
        id: ToolId::SecretGet,
        name: ToolId::SecretGet.name(),
        description: "Read a private citation: [*] by default and when absent. Only reveal=true returns local data; do not reveal credentials to a remote agent.",
        writes: false,
    },
    Tool {
        id: ToolId::SecretResolve,
        name: ToolId::SecretResolve.name(),
        description: "Render citations in a local document: [*] by default; reveal=true explicitly reads local values. Never write resolved output to public records or published files.",
        writes: false,
    },
    Tool {
        id: ToolId::ConfigGet,
        name: ToolId::ConfigGet.name(),
        description: "Read .akr/project.akr through the supported configuration surface (akr config show).",
        writes: false,
    },
    Tool {
        id: ToolId::ConfigEdit,
        name: ToolId::ConfigEdit.name(),
        description: "Edit project configuration through the locked, validated write pipeline. Matches akr config set and config untracked add/remove; invalid edits write nothing. Run akr build afterwards.",
        writes: true,
    },
    Tool {
        id: ToolId::Search,
        name: ToolId::Search.name(),
        description: "Search the ledger. Ranks; never authorises — nothing enters a context \
                      bundle because it matched a query. A missing or stale disposable index \
                      is refreshed from the loaded ledger before results are returned.",
        writes: false,
    },
    Tool {
        id: ToolId::Start,
        name: ToolId::Start.name(),
        description: "Read the validated project handoff, then orient a new task to nearby planning records.",
        writes: false,
    },
    Tool {
        id: ToolId::Explain,
        name: ToolId::Explain.name(),
        description: "Explain a diagnostic code, rule identifier, or record kind.",
        writes: false,
    },
    Tool {
        id: ToolId::Get,
        name: ToolId::Get.name(),
        description: "Retrieve one record by reference. `detail` controls the size: \
                      `summary`, `body` (default: includes acceptance checks), or \
                      `canonical` for the raw AKR source text. Ask for canonical only \
                      when you need the syntax itself; if it truncates, retry with body.",
        writes: false,
    },
    Tool {
        id: ToolId::Context,
        name: ToolId::Context.name(),
        description: "Assemble the deterministic context bundle for a goal: what governs \
                      this work, what it rests on, and what is questionable.",
        writes: false,
    },
    Tool {
        id: ToolId::SourceList,
        name: ToolId::SourceList.name(),
        description: "List registered source documents and their retention state.",
        writes: false,
    },
    Tool {
        id: ToolId::SourceAdd,
        name: ToolId::SourceAdd.name(),
        description: "Register an immutable source document from a local path.",
        writes: true,
    },
    Tool {
        id: ToolId::SourceSearch,
        name: ToolId::SourceSearch.name(),
        description: "Search the immutable source library — registered outside advice, \
                      audits and reports. Results are NON-AUTHORITATIVE: they say where a \
                      passage is, never that the project adopted it. Punctuation is safe \
                      here; `mode: \"literal\"` verifies an exact substring.",
        writes: false,
    },
    Tool {
        id: ToolId::SourceGet,
        name: ToolId::SourceGet.name(),
        description: "Read a passage of a registered source. NON-AUTHORITATIVE. The \
                      default detail is `section`, not the whole document; ask for \
                      `whole` only when the entire report is genuinely wanted.",
        writes: false,
    },
    Tool {
        id: ToolId::SourceVerify,
        name: ToolId::SourceVerify.name(),
        description: "Verify hashes and retained fragments of every registered source.",
        writes: false,
    },
    Tool {
        id: ToolId::SourceSupersede,
        name: ToolId::SourceSupersede.name(),
        description: "Replace a registered source with a new immutable version.",
        writes: true,
    },
    Tool {
        id: ToolId::SourceStatus,
        name: ToolId::SourceStatus.name(),
        description: "Show one source's availability, references, and retained fragments.",
        writes: false,
    },
    Tool {
        id: ToolId::SourceDependents,
        name: ToolId::SourceDependents.name(),
        description: "List exact and lineage record references to a source.",
        writes: false,
    },
    Tool {
        id: ToolId::SourceFinalize,
        name: ToolId::SourceFinalize.name(),
        description: "Retain cited fragments or metadata, then optionally remove the full source.",
        writes: true,
    },
    Tool {
        id: ToolId::Impact,
        name: ToolId::Impact.name(),
        description: "What rests on a record, or what a commit range would invalidate. Call \
                      before proposing a supersession.",
        writes: false,
    },
    Tool {
        id: ToolId::Why,
        name: ToolId::Why.name(),
        description: "Why a repository file is the way it is: the records whose scope or \
                      watches govern it, most specific first. --all includes dead-state \
                      heads and evidence.",
        writes: false,
    },
    Tool {
        id: ToolId::Validate,
        name: ToolId::Validate.name(),
        description: "Run stages A-D over the ledger as it stands on disk. Call after a \
                      batch of writes and before handing work back to a human.",
        writes: false,
    },
    Tool {
        id: ToolId::Propose,
        name: ToolId::Propose.name(),
        description: "Create revision 1 of a new key. An existing key is an error: a \
                      proposal is never silently turned into a revision. Pass `acceptance` \
                      to author its checks — required for a milestone (V-008). To create \
                      several connected records in one atomic pass (such as a track plus \
                      ordered milestones linked by `part_of` or `after`), use \
                      `knowledge.propose_many` instead of parallel or sequential calls.",
        writes: true,
    },
    Tool {
        id: ToolId::ProposeMany,
        name: ToolId::ProposeMany.name(),
        description: "Create revision 1 of several new keys (1–100) in one atomic pass. All \
                      records are parsed, lowered, and validated together before anything is \
                      written, so forward or mutual references (`part_of`, `after`, \
                      `depends_on`, `plan_of_record`, `implements`) between records in the \
                      same batch resolve without sequential calls. Either every record lands \
                      or none does.",
        writes: true,
    },
    Tool {
        id: ToolId::Revise,
        name: ToolId::Revise.name(),
        description: "Create the next revision of an existing key. `base_rev` must equal \
                      the current head, or the call fails with a conflict. An explicit \
                      state lands on the successor; changed sealed content without one \
                      starts proposed for re-acceptance.",
        writes: true,
    },
    Tool {
        id: ToolId::Supersede,
        name: ToolId::Supersede.name(),
        description: "Replace a record in one atomic write, disposing of every unfinished \
                      part_of child. A new_key that does not exist is created from the \
                      propose-style content fields in the same write — the way to replace \
                      a decision on the same topic, or a verified observation or evidence \
                      record. An existing proposed new_key gains the edge; a sealed one \
                      gains revision n+1 with its body unchanged. Missing children are \
                      listed in the error.",
        writes: true,
    },
    Tool {
        id: ToolId::Complete,
        name: ToolId::Complete.name(),
        description: "Move a milestone or work record to completed, or pass partial: true \
                      to stamp passing checks without completing yet. Every acceptance check \
                      must be satisfied for full completion. A `command` check you ran and \
                      saw pass records itself: {\"checks\": {\"suite\": {\"passed_at\": \
                      \"HEAD\"}}} — no evidence record (D-048). Anything else cites evidence \
                      created with knowledge.evidence_add: {\"checks\": {\"no-placeholder-assets\": \
                      \"@sys.evidence.asset-audit/1\"}}.",
        writes: true,
    },
    Tool {
        id: ToolId::Trace,
        name: ToolId::Trace.name(),
        description: "Append why to a work or milestone record, a line at a time (D-047). Part of your \
                      job is to help the next agent understand what happened here: what \
                      was asked, what you found in the code as it stood, and why that led \
                      to what you did — dead ends included. One reason per entry, about \
                      25 words (40 is refused); more entries for a change with more \
                      impact, never longer ones. Never restate the diff: git has it. \
                      Edits the head in place: no revision, no acceptance check reopened.",
        writes: true,
    },
    Tool {
        id: ToolId::EvidenceAdd,
        name: ToolId::EvidenceAdd.name(),
        description: "Record what was observed: result, method, and the commit it was \
                      observed at (defaults to HEAD). For a measurement, a failure, an \
                      artefact or a manual observation — a `command` check that simply \
                      passed needs no evidence record (knowledge.complete, passed_at). \
                      Deliberately has no field for what the evidence verifies (D-016) — \
                      cite it from a check's verified_by or from knowledge.complete.",
        writes: true,
    },
    Tool {
        id: ToolId::EvidenceAddMany,
        name: ToolId::EvidenceAddMany.name(),
        description: "Record up to 100 evidence observations atomically. The workspace is \
                      opened once and the resulting ledger is validated and written once; \
                      if any item is invalid, none are written.",
        writes: true,
    },
    Tool {
        id: ToolId::HandoffCapsule,
        name: ToolId::HandoffCapsule.name(),
        description: "The project capsule: toolchain, layout, build and test commands, namespaces,\
                      what is authoritative and what is generated. Derived from the workspace, so\
                      no agent has to rediscover it.",
        writes: false,
    },
    Tool {
        id: ToolId::HandoffSessionBegin,
        name: ToolId::HandoffSessionBegin.name(),
        description: "Open a handoff session. `request` is the user's request VERBATIM; every\
                      packet cut afterwards inherits it, and a narrowed assignment renders beneath\
                      it so the narrowing stays visible. Call this once, before delegating.",
        writes: true,
    },
    Tool {
        id: ToolId::HandoffSessionShow,
        name: ToolId::HandoffSessionShow.name(),
        description: "The open session: its verbatim request, workspace drift, and every packet\
                      cut from it with whether it has answered.",
        writes: false,
    },
    Tool {
        id: ToolId::HandoffSessionEnd,
        name: ToolId::HandoffSessionEnd.name(),
        description: "Close the open session. Its capsule and packets stay readable.",
        writes: true,
    },
    Tool {
        id: ToolId::HandoffCreate,
        name: ToolId::HandoffCreate.name(),
        description: "Cut a packet for another agent. `mode` decides what it sees of YOUR\
                      judgement: worker (sees your notes - continuing your job), scout (withheld -\
                      exploring independently), reviewer (withheld - checking your output),\
                      advisor (withheld, then a recorded reveal and a comparison). `scope`\
                      defaults to the whole project; narrow it only when the user did. Your\
                      findings go in `worker_notes`.",
        writes: true,
    },
    Tool {
        id: ToolId::HandoffList,
        name: ToolId::HandoffList.name(),
        description: "The packets this workspace holds, with mode, role, and whether each is\
                      answered.",
        writes: false,
    },
    Tool {
        id: ToolId::HandoffOpen,
        name: ToolId::HandoffOpen.name(),
        description: "Open a packet: the mode's contract, the verbatim request, your assignment\
                      and scope, the inherited project and session capsules, what earlier\
                      packets already read and ran, what is already established, what not to\
                      repeat, and what to return. The text is the whole briefing; the\
                      structured content is an index into it. A child agent calls this INSTEAD\
                      of knowledge.start - the orientation is already in the packet.",
        writes: false,
    },
    Tool {
        id: ToolId::HandoffExpand,
        name: ToolId::HandoffExpand.name(),
        description: "Read one section of a packet: task, workspace, project, session, scope,\
                      assignment or inherited (what earlier packets read, ran and changed).\
                      Cheaper than re-opening the whole packet.",
        writes: false,
    },
    Tool {
        id: ToolId::HandoffReveal,
        name: ToolId::HandoffReveal.name(),
        description: "Release the parent's worker notes, and record that it happened. Call it\
                      after your own pass, then compare: what did either side miss?",
        writes: true,
    },
    Tool {
        id: ToolId::HandoffVerify,
        name: ToolId::HandoffVerify.name(),
        description: "Does the packet still describe this tree? Reports exact or drifted, and\
                      names what moved.",
        writes: false,
    },
    Tool {
        id: ToolId::HandoffResult,
        name: ToolId::HandoffResult.name(),
        description: "File what you found. Findings, evidence, changes, uncertainties, follow-up -\
                      and COVERAGE: what you read, searched, ran, and deliberately did not open.\
                      Coverage is what stops the next agent re-reading what you already read.",
        writes: true,
    },
    Tool {
        id: ToolId::HandoffResults,
        name: ToolId::HandoffResults.name(),
        description: "Read what came back, for one packet or for the whole open session.",
        writes: false,
    },
    Tool {
        id: ToolId::HandoffCoverage,
        name: ToolId::HandoffCoverage.name(),
        description: "What the session has and has not looked at, rolled up across every result.\
                      Delegate the next wave against this rather than against a hunch.",
        writes: false,
    },
    Tool {
        id: ToolId::HandoffDiscard,
        name: ToolId::HandoffDiscard.name(),
        description: "Delete a packet, capsule or result. All of it is disposable; nothing durable\
                      is lost.",
        writes: true,
    },
    Tool {
        id: ToolId::Papercut,
        name: ToolId::Papercut.name(),
        description: "Log a small friction hit while working — a tool call that missed \
                      and had to be retried, a confusing setup step, a flaky command, a \
                      stale cache, a misleading error, a non-obvious gotcha. One or two \
                      sentences: what you were doing, what got in the way (a guess at the \
                      cause/fix is a bonus). Do this proactively, in the moment, even \
                      though none of these are blocking — logged together they show where \
                      the project needs sanding down (D-027).",
        writes: true,
    },
    Tool {
        id: ToolId::PapercutReopen,
        name: ToolId::PapercutReopen.name(),
        description: "Reopen a closed papercut by clearing `closed_at` in a new revision, \
                      preserving the closed revision in history.",
        writes: true,
    },
    Tool {
        id: ToolId::ReviewQueue,
        name: ToolId::ReviewQueue.name(),
        description: "List stale records, at-risk records, and advisory closure/signoff \
                      candidates (all-checks-satisfied work, manual-only signoff blockers, \
                      terminal-children milestones, and active work missing trace or acceptance).",
        writes: false,
    },
];

/// The name a host that rejects `.` in MCP tool names will accept.
///
/// MCP 2025-11-25 allows dots (`admin.tools.list`). Grok Build 1.0.25 still requires
/// `^[a-zA-Z_][a-zA-Z0-9_-]{0,63}$` and silently drops the rest, so a session attaches
/// with `tool_count: 0` while `grok mcp doctor` reports the full catalogue. The
/// underscored form is what that host is advertised; [`canonical_tool_name`] maps it
/// back so `tools/call` still hits the same arm.
#[must_use]
pub fn host_safe_name(name: &str) -> String {
    name.replace('.', "_")
}

/// The catalogue name for a `tools/call`, whether the host sent the dotted form or
/// the underscored one [`host_safe_name`] advertises.
#[must_use]
pub fn canonical_tool_name(name: &str) -> Option<&'static str> {
    ToolId::from_name(name).map(ToolId::name)
}

/// Whether `name` matches Grok Build 1.0.25's advertised-tool regex.
#[must_use]
pub fn is_host_safe_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') || name.len() > 64 {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The input schema for a tool, or `None` if the name is unknown.
#[must_use]
pub fn input_schema(name: &str) -> Option<Value> {
    ToolId::from_name(name).map(input_schema_for)
}

/// The input schema for a typed tool identifier.
#[must_use]
pub fn input_schema_for(id: ToolId) -> Value {
    match id {
        ToolId::SecretPut => object(
            vec![(
                "from",
                string(
                    "Private local UTF-8 input file. Contents are stored locally and never echoed; keep this input file private too.",
                ),
            )],
            &["from"],
        ),
        ToolId::SecretGet => object(
            vec![
                (
                    "ref",
                    string("Opaque {{secret:<id>}} citation or 32 lowercase hex identifier."),
                ),
                (
                    "reveal",
                    boolean(
                        "Explicitly allow the local value in this tool response. Default false ([*]); do not reveal credentials to remote agents.",
                    ),
                ),
            ],
            &["ref"],
        ),
        ToolId::SecretResolve => object(
            vec![
                (
                    "from",
                    string("Local document with inline opaque secret citations; never modified."),
                ),
                (
                    "reveal",
                    boolean(
                        "Explicitly allow local values in this response. Default false ([*]); resolved output must stay private.",
                    ),
                ),
            ],
            &["from"],
        ),
        ToolId::ConfigGet => object(Vec::new(), &[]),
        ToolId::ConfigEdit => object(
            vec![
                (
                    "action",
                    enumeration(
                        "The configuration operation.",
                        &[
                            "replace",
                            "add_untracked",
                            "remove_untracked",
                            "add_moved",
                            "remove_moved",
                        ],
                    ),
                ),
                (
                    "configuration",
                    string("replace: complete AKR project-file text, retaining the project name."),
                ),
                (
                    "path",
                    string("add_untracked/remove_untracked: exact declared path glob."),
                ),
                (
                    "from",
                    string("add_moved/remove_moved: the path space as records wrote it."),
                ),
                ("to", string("add_moved: where that path space lives now.")),
            ],
            &["action"],
        ),
        ToolId::Search => object(
            vec![
                (
                    "query",
                    string(
                        "Natural-language terms to search for (or empty / `*` to list with filters). \
                         Ordinary multi-word queries match any term and rank records matching more first.",
                    ),
                ),
                ("kinds", string_array("Restrict to these record kinds.")),
                ("states", string_array("Restrict to these states.")),
                (
                    "slot",
                    string(
                        "Optional slot name to restrict matching to (e.g. `intent`, `trace`, `acceptance`).",
                    ),
                ),
                (
                    "limit",
                    integer("Maximum results. Default 20, maximum 100."),
                ),
                (
                    "offset",
                    integer("Zero-based ranked-result offset. Use `next_offset` to continue."),
                ),
            ],
            &[],
        ),
        ToolId::Start => object(
            vec![
                ("task", string("What the agent should start working on.")),
                ("paths", string_array("Path globs the work will touch.")),
                ("budget_tokens", integer("Approximate token budget.")),
            ],
            &["task"],
        ),
        ToolId::Explain => object(
            vec![(
                "subject",
                string("Diagnostic code, rule id, or record kind to explain."),
            )],
            &["subject"],
        ),
        ToolId::Get => object(
            vec![
                (
                    "ref",
                    string("A reference in any of the four forms of D-009."),
                ),
                ("history", boolean("Include every revision of the key.")),
                (
                    "relations",
                    boolean("Include inbound and outbound relations."),
                ),
                (
                    "detail",
                    string(
                        "`summary` (identity, state, scope, relation counts, freshness, \
                         source locators), `body` (the default: adds slots, claims, \
                         acceptance checks and full relations) or `canonical` (adds the \
                         raw AKR source text). Ask for `canonical` only when you need \
                         the syntax itself; if it truncates, retry with `body` — \
                         `summary` drops the acceptance block.",
                    ),
                ),
            ],
            &["ref"],
        ),
        ToolId::Context => object(
            vec![
                (
                    "goal",
                    string(
                        "A live milestone, work item or track. A bare key, @key, or a \
                         pin to its current head is accepted; historical pins, anchors, \
                         and terminal records are retrieval-only.",
                    ),
                ),
                ("paths", string_array("Path globs the work will touch.")),
                (
                    "budget_tokens",
                    integer("Approximate token budget. Defaults to 6000."),
                ),
                (
                    "section",
                    string(
                        "Optional single section to return: goal, milestone, work-items, \
                         plan-of-record, normative, dependencies, acceptance, observations, \
                         questions, contradictions, or staleness.",
                    ),
                ),
            ],
            &["goal"],
        ),
        ToolId::SourceList => object(
            vec![
                (
                    "all_versions",
                    boolean("Include superseded source registrations."),
                ),
                (
                    "limit",
                    integer("Maximum sources to return. Default 50, maximum 200."),
                ),
                ("offset", integer("Zero-based source offset. Default 0.")),
            ],
            &[],
        ),
        ToolId::SourceAdd => object(
            vec![
                ("path", string("Local Markdown file to register.")),
                ("id", string("Optional stable source id.")),
                ("title", string("Optional human-readable title.")),
                ("origin", string("external or internal-reference.")),
                ("observed_at", string("Optional observed Git commit.")),
                ("scope", string("Optional project path glob.")),
            ],
            &["path"],
        ),
        ToolId::SourceSearch => object(
            vec![
                ("query", string("What to look for. Punctuation is safe.")),
                (
                    "mode",
                    string(
                        "`text` (default) escapes punctuation into ordinary terms, \
                         `literal` verifies an exact substring against the registered \
                         bytes, `fts` passes a raw FTS5 expression through.",
                    ),
                ),
                (
                    "documents",
                    string_array("Restrict to these registered source ids."),
                ),
                (
                    "all_versions",
                    boolean("Include documents a later registration supersedes."),
                ),
                (
                    "limit",
                    integer("Maximum results. Default 10, maximum 100."),
                ),
                (
                    "offset",
                    integer("Zero-based ranked-result offset. Use `next_offset` to continue."),
                ),
            ],
            &["query"],
        ),
        ToolId::SourceGet => object(
            vec![
                (
                    "chunk",
                    string("A chunk id from knowledge.source_search. Exclusive with `id`."),
                ),
                (
                    "id",
                    string("A registered source id. Exclusive with `chunk`."),
                ),
                (
                    "detail",
                    string(
                        "`snippet` (the chunk alone), `section` (the chunk and its \
                         neighbours, the default) or `whole` (the entire document).",
                    ),
                ),
                (
                    "lines",
                    string("A line range `a:b` within the document, with `id`."),
                ),
            ],
            &[],
        ),
        ToolId::SourceVerify => object(Vec::new(), &[]),
        ToolId::SourceSupersede => object(
            vec![
                ("old_id", string("Existing source id.")),
                ("new_path", string("Local replacement Markdown file.")),
                ("new_id", string("Optional replacement source id.")),
            ],
            &["old_id", "new_path"],
        ),
        ToolId::SourceStatus => object(vec![("id", string("Source id."))], &["id"]),
        ToolId::SourceDependents => object(vec![("id", string("Source id."))], &["id"]),
        ToolId::SourceFinalize => object(
            vec![
                ("id", string("Source id.")),
                ("retain", string("cited (default) or metadata.")),
                ("context", string("exact or block (default).")),
                (
                    "remove_file",
                    boolean("Remove the full source after durable retention."),
                ),
                (
                    "dry_run",
                    boolean("Report the plan without changing files."),
                ),
            ],
            &["id"],
        ),
        ToolId::Impact => object(
            vec![
                (
                    "ref",
                    string("A record reference. Exclusive with git_diff."),
                ),
                (
                    "git_diff",
                    string("A commit range `A..B`, full 40-hex on both ends."),
                ),
                (
                    "depth",
                    integer("Maximum propagation depth. Default unbounded."),
                ),
            ],
            &[],
        ),
        ToolId::Why => object(
            vec![
                (
                    "path",
                    string(
                        "A repo-relative path. Backslashes, a leading ./ and an absolute \
                         path inside the workspace are accepted; the file need not exist.",
                    ),
                ),
                (
                    "all",
                    boolean("Include dead-state heads and evidence records. Default false."),
                ),
                ("limit", integer("Maximum records to return. Default 20.")),
            ],
            &["path"],
        ),
        ToolId::Validate => object(
            vec![
                (
                    "review_clean",
                    boolean("Also fail when the review queue is not empty."),
                ),
                (
                    "limit",
                    integer(
                        "Maximum diagnostics to return. Defaults to 5; use with offset to page.",
                    ),
                ),
                (
                    "offset",
                    integer("Zero-based diagnostic offset. Defaults to 0."),
                ),
            ],
            &[],
        ),
        ToolId::Propose => propose_record_schema(true),
        ToolId::ProposeMany => object(
            vec![(
                "records",
                Value::object(vec![
                    ("type", Value::string("array")),
                    (
                        "description",
                        Value::string(
                            "Records to create in one atomic transaction. Sibling records in \
                             this array may reference each other.",
                        ),
                    ),
                    ("items", propose_record_schema(false)),
                    ("minItems", Value::integer(1)),
                    ("maxItems", Value::integer(100)),
                ]),
            )],
            &["records"],
        ),
        ToolId::Revise => object(
            vec![
                ("key", string("The key to revise.")),
                ("title", string("Replace the title.")),
                ("state", string("Move along the class's lifecycle.")),
                ("scope", scope_schema()),
                (
                    "topic",
                    string(
                        "Replace the exclusivity handle, normative kinds only. Omit to \
                         keep the head's.",
                    ),
                ),
                ("slots", compact_slots_schema()),
                ("claims", claims_schema()),
                (
                    "retired_claims",
                    string_array("Anchors this revision drops (D-011)."),
                ),
                ("relations", compact_relations_schema()),
                ("dispositions", dispositions_schema()),
                (
                    "acceptance",
                    acceptance_schema(
                        "Replaces the acceptance block. Omit to keep the head's checks.",
                    ),
                ),
                (
                    "no_acceptance",
                    string(
                        "Explicit opt-out reason when revising a `work` record to have no \
                         acceptance checks (stamps `no_acceptance: <reason>` into `note`).",
                    ),
                ),
                ("sources", sources_schema()),
                ("acknowledged", acknowledged_schema()),
                (
                    "base_rev",
                    integer(
                        "The revision the edit was made against. Must equal the current \
                         head, or the call fails with a conflict.",
                    ),
                ),
            ],
            &["key", "base_rev"],
        ),
        ToolId::Supersede => object(
            vec![
                ("old_key", string("The key whose head is retired.")),
                (
                    "new_key",
                    string(
                        "The superseding key. Defaults to old_key (revision n+1 replaces \
                         n). A key that does not exist yet is created in this write from \
                         the content fields below, as knowledge.propose would; an \
                         existing one is linked as it stands and the content fields \
                         must be omitted.",
                    ),
                ),
                (
                    "kind",
                    string("The new successor's kind; defaults to, and must equal, old_key's."),
                ),
                ("title", string("The new successor's one-line label.")),
                (
                    "state",
                    string("The new successor's state; defaults to its class's initial state."),
                ),
                ("scope", scope_schema()),
                (
                    "topic",
                    string(
                        "The new successor's exclusivity handle, normative kinds only. It \
                         may be old_key's topic: the old head is retired in the same write.",
                    ),
                ),
                ("slots", compact_slots_schema()),
                ("claims", claims_schema()),
                ("relations", compact_relations_schema()),
                (
                    "acceptance",
                    acceptance_schema("The new successor's acceptance block."),
                ),
                ("sources", sources_schema()),
                ("acknowledged", acknowledged_schema()),
                ("dispositions", dispositions_schema()),
            ],
            &["old_key"],
        ),
        ToolId::Complete => object(
            vec![
                ("key", string("The milestone or work record to complete.")),
                (
                    "checks",
                    Value::object(vec![
                        ("type", Value::string("object")),
                        (
                            "description",
                            Value::string(
                                "check id -> how it is satisfied. For a `command` check \
                                 that passed: {\"passed_at\": \"HEAD\"} or a full 40-hex \
                                 commit (D-048). For a `manual` check signed off directly: \
                                 {\"signoff\": \"<note>\"}. Otherwise an evidence reference \
                                 in a D-009 form: \"@sys.evidence.asset-audit/1\", created \
                                 with knowledge.evidence_add first.",
                            ),
                        ),
                        (
                            "additionalProperties",
                            Value::object(vec![(
                                "oneOf",
                                Value::array(vec![
                                    Value::object(vec![("type", Value::string("string"))]),
                                    object(
                                        vec![(
                                            "passed_at",
                                            string("HEAD, or the full 40-hex commit."),
                                        )],
                                        &["passed_at"],
                                    ),
                                    object(
                                        vec![(
                                            "signoff",
                                            string(
                                                "Manual signoff note (creates manual pass evidence).",
                                            ),
                                        )],
                                        &["signoff"],
                                    ),
                                ]),
                            )]),
                        ),
                    ]),
                ),
                (
                    "partial",
                    boolean(
                        "Stamp passing checks onto the head in place without moving the \
                         record's state to `completed`. Default false.",
                    ),
                ),
            ],
            &["key"],
        ),
        ToolId::Trace => object(
            vec![
                ("key", string("The work record whose trace grows.")),
                (
                    "entries",
                    Value::object(vec![
                        ("type", Value::string("array")),
                        (
                            "description",
                            Value::string(
                                "One reasoning step each: why this approach, what the \
                                 code as found forced, what was tried and dropped. About \
                                 25 words; over 40 is AKR-T024.",
                            ),
                        ),
                        (
                            "items",
                            Value::object(vec![("type", Value::string("string"))]),
                        ),
                        ("minItems", Value::integer(1)),
                    ]),
                ),
            ],
            &["key", "entries"],
        ),
        ToolId::EvidenceAdd => evidence_schema(),
        ToolId::EvidenceAddMany => object(
            vec![(
                "evidence",
                Value::object(vec![
                    ("type", Value::string("array")),
                    (
                        "description",
                        Value::string("Evidence records to create in one atomic transaction."),
                    ),
                    ("items", evidence_schema()),
                    ("minItems", Value::integer(1)),
                    ("maxItems", Value::integer(100)),
                ]),
            )],
            &["evidence"],
        ),
        ToolId::HandoffCapsule => object(
            vec![
                (
                    "refresh",
                    boolean("Re-derive from the workspace instead of reading the stored capsule."),
                ),
                (
                    "boundaries",
                    string_array(
                        "Architectural boundaries. The one field nothing derives, so it is \
                         carried forward across refreshes.",
                    ),
                ),
            ],
            &[],
        ),
        ToolId::HandoffSessionBegin => object(
            vec![
                (
                    "request",
                    string(
                        "The user's request, VERBATIM. Every packet cut from this session \
                         inherits it. A parent may narrow a child's assignment, and the \
                         narrowing renders beneath this so the child can see it happened.",
                    ),
                ),
                (
                    "goal",
                    string("The governing planning key, if the work has one."),
                ),
                ("governing", string_array("Records that govern the work.")),
                (
                    "constraints",
                    string_array("Constraints the work must respect."),
                ),
                (
                    "commands",
                    string_array("Commands run this session, as `command` or `command=result`."),
                ),
                (
                    "baselines",
                    string_array("Measurements already established."),
                ),
                (
                    "evidence",
                    string_array("Evidence records already written."),
                ),
                ("artifacts", string_array("Artefacts already produced.")),
                (
                    "budget_tokens",
                    integer("Approximate token budget for the embedded session head."),
                ),
            ],
            &["request"],
        ),
        ToolId::HandoffSessionShow => object(Vec::new(), &[]),
        ToolId::HandoffSessionEnd => object(Vec::new(), &[]),
        ToolId::HandoffCreate => object(
            vec![
                (
                    "mode",
                    string(
                        "worker (sees your notes; continuing your job), scout (notes \
                         withheld; exploring independently), reviewer (notes withheld; \
                         checking your output), advisor (notes withheld, then revealed and \
                         compared).",
                    ),
                ),
                (
                    "task",
                    string(
                        "The assignment. May be narrower than the session request, which is \
                         inherited and rendered above it. Omit for `advisor` to inherit the \
                         request unchanged.",
                    ),
                ),
                (
                    "role",
                    string("What the child is: `performance-scout`, `api-reviewer`."),
                ),
                (
                    "by",
                    string("Who is cutting the packet: a model or harness name."),
                ),
                (
                    "inherits",
                    string_array(
                        "Extra ids to inherit beyond the open session — usually an earlier \
                         packet, so a follow-up sees what its predecessor examined.",
                    ),
                ),
                (
                    "scope",
                    string_array(
                        "Where the child may look, as path globs. Defaults to the whole \
                         project. Narrowing it to what you examined hands the child your \
                         blind spot as a boundary.",
                    ),
                ),
                (
                    "known",
                    string_array(
                        "Facts already established, so the child does not re-establish them.",
                    ),
                ),
                (
                    "skip",
                    string_array(
                        "Work the child must not repeat: expensive commands, discovery \
                         already done, a dependency build.",
                    ),
                ),
                (
                    "expect",
                    string_array("What the child should return. Defaults to the mode's list."),
                ),
                (
                    "commands",
                    string_array("Commands specific to this assignment."),
                ),
                (
                    "worker_notes",
                    object(
                        vec![
                            (
                                "hypotheses",
                                string_array("Where you suspect the answer lies."),
                            ),
                            ("examined", string_array("What you read.")),
                            (
                                "not_examined",
                                string_array(
                                    "What you did not read. The half of coverage usually lost.",
                                ),
                            ),
                            ("approaches", string_array("Approaches you would propose.")),
                            (
                                "searches",
                                string_array(
                                    "Searches you ran, so one that found nothing is not run twice.",
                                ),
                            ),
                        ],
                        &[],
                    ),
                ),
            ],
            &["mode"],
        ),
        ToolId::HandoffList => object(Vec::new(), &[]),
        ToolId::HandoffOpen => object(
            vec![("packet", string("The packet id, e.g. sc-7f29d3a10b44."))],
            &["packet"],
        ),
        ToolId::HandoffExpand => object(
            vec![
                ("packet", string("The packet id.")),
                (
                    "section",
                    string(
                        "One of: task, workspace, project, session, scope, assignment, \
                         inherited.",
                    ),
                ),
            ],
            &["packet", "section"],
        ),
        ToolId::HandoffReveal => object(vec![("packet", string("The packet id."))], &["packet"]),
        ToolId::HandoffVerify => object(vec![("packet", string("The packet id."))], &["packet"]),
        ToolId::HandoffResult => object(
            vec![
                ("packet", string("The packet this answers.")),
                ("by", string("Who is filing.")),
                (
                    "findings",
                    string_array("Findings, most significant first."),
                ),
                (
                    "evidence",
                    string_array("Source locations, records or artefacts backing them."),
                ),
                (
                    "changes",
                    string_array("What you changed. Empty means you changed nothing."),
                ),
                (
                    "uncertainties",
                    string_array("What you are not sure about."),
                ),
                (
                    "follow_up",
                    string_array("What you would do next, or have somebody else do."),
                ),
                (
                    "commands",
                    string_array("Commands you ran, as `command` or `command=result`."),
                ),
                (
                    "read",
                    string_array("Files you read, optionally `path:start-end`."),
                ),
                ("searched", string_array("Queries you ran.")),
                ("tested", string_array("Suites or benchmarks you ran.")),
                (
                    "not_examined",
                    string_array(
                        "What was in scope and you deliberately did not open. As important \
                         as `read`: a file nobody names might have been ruled out in a \
                         second or never noticed, and only one of those is delegable.",
                    ),
                ),
            ],
            &["packet"],
        ),
        ToolId::HandoffResults => object(
            vec![(
                "packet",
                string("One packet's results. Omit for every packet of the open session."),
            )],
            &[],
        ),
        ToolId::HandoffCoverage => object(Vec::new(), &[]),
        ToolId::HandoffDiscard => object(
            vec![(
                "packet",
                string("The id of the packet, capsule or result to remove."),
            )],
            &["packet"],
        ),
        ToolId::Papercut => object(
            vec![
                (
                    "message",
                    string(
                        "One or two sentences: what you were doing, what got in the way, \
                         and optionally a guess at the cause or fix.",
                    ),
                ),
                (
                    "agent",
                    string("Who hit it: your model or harness name, e.g. \"claude\"."),
                ),
                (
                    "namespace",
                    string(
                        "Namespace for the key. Never required: the default is where \
                         this project's papercuts already go, falling back to the \
                         namespace carrying the most records.",
                    ),
                ),
                (
                    "about",
                    string(
                        "What the friction was WITH, when that is not this project — a \
                         tool name such as \"akr\". Leave it out for this project's own \
                         code or setup. Use it whenever the thing that got in your way \
                         was the tooling rather than the repository you are working in: \
                         that is how the report reaches whoever maintains the tool.",
                    ),
                ),
                (
                    "observed_at",
                    string(
                        "Optional 40-hex commit hash the friction was observed at. Defaults to HEAD.",
                    ),
                ),
            ],
            &["message", "agent"],
        ),
        ToolId::PapercutReopen => object(
            vec![("key", string("The closed papercut key to reopen."))],
            &["key"],
        ),
        ToolId::ReviewQueue => object(
            vec![
                ("stale_only", boolean("Return only stale records.")),
                ("at_risk_only", boolean("Return only at-risk records.")),
                (
                    "closure_only",
                    boolean("Return only closure, signoff, and acceptance-hygiene candidates."),
                ),
                (
                    "kinds",
                    string_array("Restrict results to these record kinds."),
                ),
            ],
            &[],
        ),
    }
}

/// The output schema for each tool, or `None` for a name that is not one.
///
/// Every tool answers with a JSON object, so this is one shape rather than forty-four.
#[must_use]
pub fn output_schema(name: &str) -> Option<Value> {
    ToolId::from_name(name).map(output_schema_for)
}

/// The output schema for a typed tool identifier.
#[must_use]
pub fn output_schema_for(_id: ToolId) -> Value {
    Value::object(vec![("type", Value::string("object"))])
}

fn propose_record_schema(full_docs: bool) -> Value {
    object(
        vec![
            (
                "key",
                string(
                    "The new logical key, dot-delimited: namespace.topic.slug. The \
                     first segment must be a namespace declared in .akr/project.akr.",
                ),
            ),
            (
                "kind",
                if full_docs {
                    kind_schema()
                } else {
                    compact_kind_schema()
                },
            ),
            ("title", string("The one-line label.")),
            ("state", string("Override the class's initial state.")),
            ("scope", scope_schema()),
            (
                "topic",
                string(
                    "The exclusivity handle, normative kinds only. A topic is one \
                     lowercase ASCII segment containing letters, digits or internal \
                     hyphens; it is not a dot-delimited key.",
                ),
            ),
            (
                "slots",
                if full_docs {
                    slots_schema()
                } else {
                    compact_slots_schema()
                },
            ),
            ("claims", claims_schema()),
            (
                "relations",
                if full_docs {
                    relations_schema()
                } else {
                    compact_relations_schema()
                },
            ),
            (
                "acceptance",
                acceptance_schema(
                    "Required for milestones (V-008) and new live `work` records unless `no_acceptance` is given.",
                ),
            ),
            (
                "no_acceptance",
                string(
                    "Explicit opt-out reason when proposing a `work` record without acceptance checks (e.g. exploratory work).",
                ),
            ),
            ("sources", sources_schema()),
            ("acknowledged", acknowledged_schema()),
        ],
        &["key", "kind", "title"],
    )
}

fn compact_kind_schema() -> Value {
    let written = akr_core::model::Kind::written();
    Value::object(vec![
        ("type", Value::string("string")),
        (
            "description",
            Value::string(
                "Record kind (see knowledge.propose or knowledge.explain for per-kind slot contracts).",
            ),
        ),
        (
            "enum",
            Value::array(
                written
                    .iter()
                    .map(|kind| Value::string(kind.name()))
                    .collect(),
            ),
        ),
    ])
}

fn compact_slots_schema() -> Value {
    Value::object(vec![
        ("type", Value::string("object")),
        (
            "description",
            Value::string(format!(
                "Content slots for the record's kind ({}). Use `knowledge.explain` for slot guidance.",
                slot_contract_summary()
            )),
        ),
        ("additionalProperties", Value::bool(true)),
    ])
}

fn compact_relations_schema() -> Value {
    let properties = akr_core::model::Relation::ALL
        .iter()
        .map(|relation| {
            (
                relation.name().to_owned(),
                string_array("Record references."),
            )
        })
        .collect();
    Value::object(vec![
        ("type", Value::string("object")),
        (
            "description",
            Value::string(
                "relation name -> array of references (see knowledge.propose or knowledge.explain for domain/range rules).",
            ),
        ),
        ("properties", Value::Object(properties)),
        ("additionalProperties", Value::bool(false)),
    ])
}

fn evidence_schema() -> Value {
    object(
        vec![
            (
                "key",
                string(
                    "The new evidence key, dot-delimited: namespace.topic.slug, e.g. \
                     sys.evidence.asset-audit.",
                ),
            ),
            (
                "result",
                enumeration("What was observed.", &["pass", "fail", "inconclusive"]),
            ),
            (
                "method",
                enumeration("How it was observed.", &evidence_method_values()),
            ),
            (
                "command",
                string("The exact command that was run, for method command."),
            ),
            (
                "artifact",
                string("A repository path to the artefact, if one exists."),
            ),
            (
                "summary",
                string(
                    "What was observed, with the numbers. Not stored when it only repeats \
                     the title.",
                ),
            ),
            (
                "capture",
                string(
                    "Optional raw capture file to stream-hash into summary with byte count. Requires summary. May be in scratch; it is not copied or cited as an artifact and need not persist.",
                ),
            ),
            (
                "observed_at",
                string("The full 40-hex commit the observation was made at. Defaults to HEAD."),
            ),
            (
                "title",
                string(
                    "The one-line label. Defaults to the summary's opening words, or the \
                     key.",
                ),
            ),
        ],
        &["key", "result", "method"],
    )
}

/// `kind`: the closed enumeration of D-001, with each kind's typed contract in
/// the description — generated from the same tables the type-checker reads, so an agent
/// learns what a kind needs before the first `AKR-T001` rather than from it.
fn kind_schema() -> Value {
    let mut description = String::from("The record kind. Contracts per kind: ");
    let written = akr_core::model::Kind::written();
    for (index, kind) in written.iter().enumerate() {
        if index > 0 {
            description.push_str("; ");
        }
        let slots: Vec<String> = kind
            .content_slots()
            .iter()
            .map(|spec| {
                format!(
                    "{}: {} {}",
                    spec.slot.name(),
                    spec.slot.value_type(),
                    if spec.required {
                        "required"
                    } else {
                        "optional"
                    }
                )
            })
            .collect();
        description.push_str(kind.name());
        description.push_str(" slots [");
        description.push_str(&slots.join(", "));
        if kind.requires_acceptance() {
            description.push_str(", acceptance required");
        }
        description.push_str("]; relations [");
        description.push_str(
            &akr_core::model::Relation::ALL
                .iter()
                .filter(|relation| relation.domain().accepts(*kind))
                .map(|relation| relation.name())
                .collect::<Vec<_>>()
                .join(", "),
        );
        description.push(']');
    }
    description.push('.');
    // D-046: the retired kinds stay readable and are named here once, so an agent that
    // remembers `requirement` learns where it went instead of meeting AKR-T008.
    let retired: Vec<String> = akr_core::model::Kind::ALL
        .iter()
        .filter_map(|kind| {
            kind.folds_into()
                .map(|into| format!("{} -> {}", kind.name(), into.name()))
        })
        .collect();
    description.push_str(" Retired, not accepted for a new key: ");
    description.push_str(&retired.join(", "));
    description.push('.');
    Value::object(vec![
        ("type", Value::string("string")),
        ("description", Value::string(description)),
        (
            "enum",
            Value::array(
                written
                    .iter()
                    .map(|kind| Value::string(kind.name()))
                    .collect(),
            ),
        ),
    ])
}

fn object(properties: Vec<(&str, Value)>, required: &[&str]) -> Value {
    Value::object(vec![
        ("type", Value::string("object")),
        (
            "properties",
            Value::Object(
                properties
                    .into_iter()
                    .map(|(name, schema)| (name.to_owned(), schema))
                    .collect(),
            ),
        ),
        (
            "required",
            Value::array(required.iter().map(|name| Value::string(*name)).collect()),
        ),
        ("additionalProperties", Value::bool(false)),
    ])
}

fn string(description: &str) -> Value {
    Value::object(vec![
        ("type", Value::string("string")),
        ("description", Value::string(description)),
    ])
}

fn integer(description: &str) -> Value {
    Value::object(vec![
        ("type", Value::string("integer")),
        ("description", Value::string(description)),
    ])
}

fn boolean(description: &str) -> Value {
    Value::object(vec![
        ("type", Value::string("boolean")),
        ("description", Value::string(description)),
    ])
}

fn enumeration(description: &str, values: &[&str]) -> Value {
    Value::object(vec![
        ("type", Value::string("string")),
        ("description", Value::string(description)),
        (
            "enum",
            Value::array(values.iter().map(|v| Value::string(*v)).collect()),
        ),
    ])
}

/// The `check.method` values (D-016), taken from `CheckMethod::ALL` rather than
/// duplicated here, so the tool schema can never drift from the ledger's own enum.
fn check_method_values() -> Vec<&'static str> {
    akr_core::model::CheckMethod::ALL
        .iter()
        .map(|method| method.name())
        .collect()
}

/// The `evidence.method` values (D-016), taken directly from the same per-kind enum
/// table the type-checker reads (`Kind::content_enum_values`), so this can never drift
/// from `spec/tables/vocabulary.json`.
fn evidence_method_values() -> Vec<&'static str> {
    akr_core::model::Kind::Evidence
        .content_enum_values(akr_core::model::ContentSlot::Method)
        .unwrap_or(&[])
        .to_vec()
}

/// The `disposition.outcome` values, taken from `Outcome::ALL` — the same table
/// `tools.rs` parses the argument against, so the schema cannot advertise a value the
/// dispatcher would then reject.
fn outcome_values() -> Vec<&'static str> {
    akr_core::model::Outcome::ALL
        .iter()
        .map(|outcome| outcome.name())
        .collect()
}

fn string_array(description: &str) -> Value {
    Value::object(vec![
        ("type", Value::string("array")),
        ("description", Value::string(description)),
        (
            "items",
            Value::object(vec![("type", Value::string("string"))]),
        ),
    ])
}

/// `slots` accepts any slot of the record's kind, including `note` on planning kinds
/// (D-026). The kind's own table is what validates it, so the schema stays open here and
/// the refusal — `AKR-T002` for a slot the kind does not have — comes from the grammar.
fn slots_schema() -> Value {
    Value::object(vec![
        ("type", Value::string("object")),
        (
            "description",
            Value::string(format!(
                "Content slots for the selected kind. Exact contracts: {}. Topic is a \
                 separate top-level field and is only valid on normative kinds. Planning \
                 kinds accept optional `note` (D-026): operator commentary, rendered in \
                 views for terminal records. Closed slots: {}. What each is for: {} Say \
                 why, never what changed: git holds the diff.",
                slot_contract_summary(),
                enum_slot_summary(),
                slot_guidance_summary(),
            )),
        ),
        ("additionalProperties", Value::bool(true)),
    ])
}

/// What the prose slots are for, from the vocabulary's `doc` lines (D-049).
///
/// The audit behind D-047 found no surface that told an agent what `intent` or `context`
/// should hold, and that agents filled them with a restatement of the diff. The text is
/// the vocabulary's, so `akr explain` prints the same words. The bookkeeping slots a tool
/// fills are left out: an agent never writes them through this object.
fn slot_guidance_summary() -> String {
    use akr_core::model::{ContentSlot, Kind};
    let mut clauses: Vec<String> = Vec::new();
    for kind in Kind::written() {
        if kind == Kind::Papercut {
            continue;
        }
        for spec in kind.content_slots() {
            if matches!(spec.slot, ContentSlot::Note | ContentSlot::Trace) {
                continue;
            }
            if let Some(doc) = kind.slot_doc(spec.slot) {
                clauses.push(format!("{}.{}: {doc}", kind.name(), spec.slot.name()));
            }
        }
    }
    clauses.join(" ")
}

/// Every written kind's slots, generated from the vocabulary table used by the
/// type-checker. Retired kinds (D-046) are left out: no new record may take one.
fn slot_contract_summary() -> String {
    akr_core::model::Kind::written()
        .iter()
        .map(|kind| {
            let slots = kind
                .content_slots()
                .iter()
                .map(|spec| {
                    format!(
                        "{}:{}:{}",
                        spec.slot.name(),
                        spec.slot.value_type(),
                        if spec.required {
                            "required"
                        } else {
                            "optional"
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("{} [{}]", kind.name(), slots)
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The `acknowledged` marker, on both write tools.
fn acknowledged_schema() -> Value {
    boolean(
        "Marks a declared `contradicts` edge as knowingly tolerated (D-023). Two live \
         records that contradict each other fail V-023 (AKR-R041) unless one of them sets \
         this; acknowledging is a legitimate ledger state, and dropping the relation \
         instead loses the contradiction. Carried forward by knowledge.revise unless the \
         call names it.",
    )
}

/// Every enum content slot in the vocabulary, with its members, as one clause.
///
/// `slots` is one free-form object across thirteen kinds, so the members of a closed slot
/// had nowhere to be advertised and were discovered by having a call refused: `method` on
/// an observation reads as an obvious place for `measurement`, and the allowed words only
/// appeared in the error (`akr.papercut.collated-19-papercuts-from-evidence-intake`, from
/// openarc). There are four such slots in the whole language, so naming all four costs a
/// line and takes the guess out of it.
fn enum_slot_summary() -> String {
    let mut clauses: Vec<String> = Vec::new();
    for kind in akr_core::model::Kind::written() {
        for spec in kind.content_slots() {
            if let Some(values) = kind.content_enum_values(spec.slot) {
                clauses.push(format!(
                    "{}.{} is one of {}",
                    kind.name(),
                    spec.slot.name(),
                    values.join("|")
                ));
            }
        }
    }
    clauses.join("; ")
}

fn scope_schema() -> Value {
    Value::object(vec![
        ("type", Value::string("array")),
        (
            "description",
            Value::string(
                "Scope terms. Compact strings are \"all\", a bare path glob such as \
                 \"src/**\", or an \"@key\" reference. Typed objects use exactly \
                 {form:\"all\"}, {form:\"path\",glob:\"src/**\"}, or \
                 {form:\"ref\",ref:\"@key\"}.",
            ),
        ),
        (
            "items",
            Value::object(vec![(
                "oneOf",
                Value::array(vec![
                    string("Compact scope term: all, a bare path glob, or @key."),
                    object(
                        vec![("form", enumeration("All project paths.", &["all"]))],
                        &["form"],
                    ),
                    object(
                        vec![
                            ("form", enumeration("Path-glob scope.", &["path"])),
                            ("glob", string("Repository path glob, for example src/**.")),
                        ],
                        &["form", "glob"],
                    ),
                    object(
                        vec![
                            ("form", enumeration("Record-reference scope.", &["ref"])),
                            (
                                "ref",
                                string("Record reference, for example @sys.track.ui."),
                            ),
                        ],
                        &["form", "ref"],
                    ),
                ]),
            )]),
        ),
    ])
}

fn claims_schema() -> Value {
    Value::object(vec![
        ("type", Value::string("array")),
        (
            "description",
            Value::string("Addressable claims, each with an anchor and text."),
        ),
        (
            "items",
            object(
                vec![
                    ("anchor", string("The anchor.")),
                    ("text", string("The claim.")),
                ],
                &["anchor", "text"],
            ),
        ),
    ])
}

fn relations_schema() -> Value {
    let properties = akr_core::model::Relation::ALL
        .iter()
        .map(|relation| {
            // Each relation names both the kinds it may point at (range) and the kinds
            // that may declare it (domain). A proposer reading only target kinds tried to
            // declare `implements` on milestones and failed six calls in a row.
            let targets = match relation.range() {
                akr_core::model::Range::Any => "References to any kind.".to_owned(),
                akr_core::model::Range::SameKind => {
                    "References to records of the same kind as this one.".to_owned()
                }
                akr_core::model::Range::Kinds(kinds) => format!(
                    "References to: {} (V-005).",
                    kinds
                        .iter()
                        .map(|kind| kind.name())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            };
            let sources = match relation.domain() {
                akr_core::model::Domain::Any => "Declared on any kind.".to_owned(),
                akr_core::model::Domain::Kinds(kinds) => format!(
                    "Declared on: {}.",
                    kinds
                        .iter()
                        .map(|kind| kind.name())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            };
            (
                relation.name().to_owned(),
                string_array(&format!("{targets} {sources}")),
            )
        })
        .collect();
    Value::object(vec![
        ("type", Value::string("object")),
        (
            "description",
            Value::string(
                "relation name -> array of references. Both source and target kinds are \
                 constrained (V-005): `implements` belongs on `work` and `decision` \
                 (targeting requirement, policy, constraint or decision), not on \
                 `milestone` or `track` — a milestone uses `depends_on` for \
                 prerequisites, while `work` items (`part_of` / `plan_of_record` the \
                 milestone) declare `implements`. Use depends_on for a prerequisite; a \
                 completed planning prerequisite remains satisfied. Use derived_from \
                 for provenance rather than prerequisite ordering. A `contradicts` edge \
                 between two live records needs `acknowledged: true` on one of them, or \
                 one side superseded, or it fails V-023 (AKR-R041). Pin a revision \
                 (`@key/2`) only to cite that revision for good: an unpinned `@key` \
                 follows the head, and a pinned reference to a revision that a later one \
                 supersedes fails V-006 (AKR-L021). When proposing a connected batch \
                 whose relations (`part_of`, `after`, `depends_on`) reference each \
                 other, use `knowledge.propose_many` instead of parallel \
                 `knowledge.propose` calls.",
            ),
        ),
        ("properties", Value::Object(properties)),
        ("additionalProperties", Value::bool(false)),
    ])
}

fn source_schema() -> Value {
    Value::object(vec![
        ("type", Value::string("object")),
        (
            "description",
            Value::string("One source attribution for the record."),
        ),
        (
            "properties",
            Value::Object(
                vec![
                    (
                        "kind".to_owned(),
                        enumeration(
                            "legacy, external or internal",
                            &["legacy", "external", "internal"],
                        ),
                    ),
                    (
                        "path".to_owned(),
                        string("Path to the source file this record was authored from."),
                    ),
                    ("url".to_owned(), string("URL to the source material.")),
                    (
                        "excerpt".to_owned(),
                        string("Excerpt of the source material associated with this record."),
                    ),
                    (
                        "document".to_owned(),
                        string("Registered source document id for an exact citation."),
                    ),
                    (
                        "role".to_owned(),
                        enumeration(
                            "How the source contributes to this record.",
                            &["origin", "rationale", "evidence", "constraint", "example"],
                        ),
                    ),
                    (
                        "start_byte".to_owned(),
                        integer("First cited byte, inclusive."),
                    ),
                    (
                        "end_byte".to_owned(),
                        integer("First byte after the cited passage."),
                    ),
                    (
                        "start_line".to_owned(),
                        integer("First cited line, one-based."),
                    ),
                    (
                        "end_line".to_owned(),
                        integer("Last cited line, one-based."),
                    ),
                    (
                        "excerpt_hash".to_owned(),
                        string("Optional sha256 hash of the cited bytes."),
                    ),
                    (
                        "use".to_owned(),
                        string("What the project adopted or retained from this source."),
                    ),
                ]
                .into_iter()
                .collect(),
            ),
        ),
        (
            "required",
            Value::array(vec![Value::string("kind".to_owned())]),
        ),
        ("additionalProperties", Value::bool(false)),
    ])
}

fn sources_schema() -> Value {
    Value::object(vec![
        ("type", Value::string("array")),
        (
            "description",
            Value::string(
                "Source attributions for the record. A citation given by line \
                 (start_line/end_line with no bytes) also needs `document`, the id of a \
                 registered source: the byte offsets are read off the registered bytes, \
                 and `path` is not a substitute for it. Give start_byte and end_byte \
                 instead if the document is not in the library.",
            ),
        ),
        ("items", source_schema()),
    ])
}

/// `acceptance`: the checks a milestone or work record must satisfy to complete (D-016).
/// Milestones require a non-empty acceptance block to exist at all (V-008), so this is
/// what lets `knowledge.propose` create one instead of forcing `akr propose --from`.
fn acceptance_schema(description: &str) -> Value {
    Value::object(vec![
        ("type", Value::string("array")),
        ("description", Value::string(description)),
        (
            "items",
            object(
                vec![
                    (
                        "id",
                        string("The check identifier, unique within the record."),
                    ),
                    ("statement", string("The observable outcome.")),
                    (
                        "method",
                        enumeration("How the check is carried out.", &check_method_values()),
                    ),
                    ("command", string("The exact command, for method command.")),
                    (
                        "verified_by",
                        string_array("Evidence references that already satisfy this check."),
                    ),
                ],
                &["id", "statement", "method"],
            ),
        ),
    ])
}

fn dispositions_schema() -> Value {
    Value::object(vec![
        ("type", Value::string("array")),
        (
            "description",
            Value::string(
                "One entry per unfinished part_of child (D-017). A missing one is refused \
                 and the children are listed in the error payload.",
            ),
        ),
        (
            "items",
            object(
                vec![
                    ("child", string("The child's key.")),
                    (
                        "outcome",
                        enumeration("What became of the child.", &outcome_values()),
                    ),
                    (
                        "into",
                        string("Where it went, where the outcome needs one."),
                    ),
                    ("note", string("Why.")),
                ],
                &["child", "outcome"],
            ),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_safe_names_are_unique_and_match_grok_regex() {
        let mut seen = std::collections::BTreeSet::new();
        for tool in TOOLS {
            let safe = host_safe_name(tool.name);
            assert!(
                is_host_safe_name(&safe),
                "{safe} must match ^[a-zA-Z_][a-zA-Z0-9_-]{{0,63}}$"
            );
            assert!(seen.insert(safe.clone()), "host-safe name {safe} collides");
            assert_eq!(canonical_tool_name(&safe), Some(tool.name));
            assert_eq!(canonical_tool_name(tool.name), Some(tool.name));
        }
        assert!(canonical_tool_name("not-a-tool").is_none());
    }

    #[test]
    fn authoring_schema_names_scope_forms_and_exact_kind_slots() {
        let schema = input_schema("knowledge.propose").expect("propose schema");
        let rendered = schema.to_pretty();
        for required in [
            "oneOf",
            "glob",
            "Compact scope term",
            "decision [decision:text:required",
            "work [intent:text:required",
            "Topic is a separate top-level field",
        ] {
            assert!(
                rendered.contains(required),
                "missing {required:?}: {rendered}"
            );
        }
    }
}
