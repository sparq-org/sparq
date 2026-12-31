//! U4 — Research-data consortium generator (bead `sq-i6du2.5`).
//!
//! Generates a dataset modelling a research consortium: datasets, papers-in-progress,
//! instruments, and consortium membership rolls with temporal embargo constraints,
//! very large flat groups, public-after-embargo flips (churn workload), and
//! authenticated-agent-wide grants.
//!
//! # AC shape stressed
//! - **Temporal ODRL constraints** (`odrl:dateTime` embargo-until): every dataset resource
//!   carries an embargo window that gates read access. WAC and ACP cannot express these
//!   constraints; all embargo intents are ODRL-only in the expressibility matrix.
//! - **Very large flat groups**: `members_per_group` drives consortium membership roll size
//!   (no nesting depth needed — flat consortium list).
//! - **Authenticated-agent-wide grants**: instruments and membership rolls are visible to
//!   all authenticated consortium members (no resource-level enumeration needed).
//! - **Embargo flips** (W3 churn): each flip removes the embargo constraint from one
//!   dataset and turns the ODRL permission into an unconditional public allow; the oracle
//!   emits exact pre-flip and post-flip decision deltas by construction.
//!
//! # Clock discipline
//! The generator uses a **pinned epoch** (`PINNED_EPOCH_SECS`) in place of any
//! wall-clock call. All temporal embargo windows are expressed as offsets from this
//! epoch so the output is deterministic across platforms and runs.
//!
//! # File ownership
//! **Only bead `sq-i6du2.5` edits this file.**
//!
//! # Oracle independence
//! Expected decisions are computed by the procedural evaluator of this crate over the intent
//! table ([`crate::oracle`]). It never calls sparq's N3 rule engine, `AclIndex`, or
//! `sparq-policy` evaluator.

use rand::prelude::SmallRng;
use rand::{Rng, SeedableRng};

use crate::oracle::evaluate;
use crate::project_mgmt::ChurnStep;
use crate::workload::AclWrite;
use crate::{
    compile_acp, compile_odrl, compile_wac, statement, AcModel, AccessMode, Audience,
    CompiledPolicy, Condition, Decision, Effect, ExpectedDecision, Expressibility, GenParams,
    GroupMemberships, IntentRow, QueryClass, QueryFixture, QuerySolution, Request, Scope, RDF_TYPE,
};

// ── Pinned epoch ─────────────────────────────────────────────────────────────────────

/// The instant at which the oracle evaluates temporal conditions, [`BENCH_EVAL_INSTANT`],
/// in Unix seconds. No wall-clock call is made anywhere in this module; all dates are
/// offsets from this constant.
///
/// [`BENCH_EVAL_INSTANT`]: crate::BENCH_EVAL_INSTANT
const PINNED_EPOCH_SECS: i64 = 1_783_296_000; // 2026-07-06T00:00:00Z

/// One day in seconds (used for embargo-window arithmetic).
const DAY_SECS: i64 = 86_400;

// ── Vocabulary ────────────────────────────────────────────────────────────────────────

const DCTERMS_TITLE: &str = "http://purl.org/dc/terms/title";
const SCHEMA_DATASET: &str = "<https://schema.org/Dataset>";
const SCHEMA_ARTICLE: &str = "<https://schema.org/Article>";
const SCHEMA_INSTRUMENT: &str = "<https://schema.org/Instrument>";

// ── Internal dataset structures ───────────────────────────────────────────────────────

/// A single research dataset resource in the consortium.
struct DatasetResource {
    /// Base URI for this dataset.
    uri: String,
    /// Which institution owns it.
    institution_idx: usize,
    /// Embargo end time (epoch seconds, pinned clock). `None` = no embargo (public).
    embargo_end_secs: Option<i64>,
    /// The consortium membership group IRI that may read this after embargo.
    group_uri: String,
}

impl DatasetResource {
    /// Its title, as a term.
    fn title(&self) -> String {
        format!("\"Dataset {}\"", self.uri)
    }
}

/// A paper-in-progress resource.
struct PaperResource {
    uri: String,
    /// Only the owner and consortium group can read.
    group_uri: String,
}

/// An instrument resource (shared read for all authenticated agents).
struct InstrumentResource {
    uri: String,
}

/// A consortium membership roll.
struct MembershipRoll {
    /// Group IRI (vcard:Group / flat list).
    group_uri: String,
    /// Member IRIs.
    members: Vec<String>,
}

// ── Output struct ─────────────────────────────────────────────────────────────────────

/// Output of the U4 research-data-consortium generator.
pub struct ConsortiumDataset {
    /// Group IRIs mapped to their resolved agent members, including nested membership.
    pub group_memberships: GroupMemberships,
    /// N-Quads lines forming the data graph.
    pub data_nquads: Vec<String>,
    /// Compiled WAC policy graph.
    pub wac_policy: Vec<CompiledPolicy>,
    /// Compiled ACP policy graph.
    pub acp_policy: Vec<CompiledPolicy>,
    /// Compiled ODRL policy graph.
    pub odrl_policy: Vec<CompiledPolicy>,
    /// Model-agnostic intent table.
    pub intents: Vec<IntentRow>,
    /// Request tuples with expected decisions.
    pub expected_decisions: Vec<ExpectedDecision>,
    /// W2 SPARQL query fixtures.
    pub queries: Vec<QueryFixture>,
    /// W3 embargo-flip churn steps with exact expected decision deltas.
    pub embargo_flips: Vec<ChurnStep>,
}

// ── Generator entry point ─────────────────────────────────────────────────────────────

/// Generate a U4 research-data-consortium dataset.
///
/// # Invariants
/// - **Determinism**: same `params` → same output on every call, platform, and rustc
///   version. Only `SmallRng::seed_from_u64(params.seed)` is used for randomness; no
///   wall-clock, thread ID, or OS entropy enters the output path.
/// - **Pinned clock**: embargo windows use the pinned epoch constant (`PINNED_EPOCH_SECS`,
///   the instant at which the oracle evaluates every condition) as the reference, not `SystemTime::now()`. This guarantees
///   byte-identical N-Quads and decisions.
/// - **Embargo flips** in `embargo_flips` produce exact decision deltas by construction
///   (the oracle evaluates the post-flip intent table directly; no sparq evaluator is
///   called).
/// - **Fail-closed default**: any request not matched by a policy is `Decision::Deny`.
///
/// # AC shape produced
/// - All embargo constraints are `Condition::Temporal` and compile only to ODRL
///   (`Expressibility::Unsupported` for WAC and ACP).
/// - Consortium-member read grants use `Audience::Group` (large flat groups).
/// - Instrument access uses `Audience::Authenticated` (wide grants).
/// - Owner write/control uses `Audience::Owner` (narrow, per-resource).
///
/// # Panics
/// Panics if `params.validate()` fails.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn generate(params: &GenParams) -> ConsortiumDataset {
    params.validate().expect("GenParams must be valid");

    let mut rng = SmallRng::seed_from_u64(params.seed);

    // ── 1. Derive counts from scale factor ────────────────────────────────────────────
    let n_institutions = (2 + params.sf as usize).min(16);
    let datasets_per_institution = (4 * params.sf as usize).max(4);
    let papers_per_institution = (2 * params.sf as usize).max(2);
    let n_instruments = (2 + params.sf as usize).max(2);
    let members_per_group = (params.members_per_group as usize).max(2);
    let n_agents = (params.n_agents as usize).max(4);

    let base = "https://consortium.example/";

    // ── 2. Build membership rolls (flat groups, one per institution) ───────────────────
    let mut rolls: Vec<MembershipRoll> = Vec::with_capacity(n_institutions);
    let mut all_agents: Vec<String> = Vec::with_capacity(n_agents);

    for inst_idx in 0..n_institutions {
        let group_uri = format!("{base}inst{inst_idx}/members");
        let mut members: Vec<String> = Vec::with_capacity(members_per_group);
        for m_idx in 0..members_per_group {
            let agent = format!("{base}agents/inst{inst_idx}-m{m_idx}");
            members.push(agent.clone());
            if all_agents.len() < n_agents {
                all_agents.push(agent);
            }
        }
        rolls.push(MembershipRoll { group_uri, members });
    }
    // Pad all_agents to n_agents with cross-institution agents.
    while all_agents.len() < n_agents {
        let idx = all_agents.len();
        all_agents.push(format!("{base}agents/extra{idx}"));
    }

    let group_memberships: GroupMemberships = rolls
        .iter()
        .map(|roll| {
            (
                roll.group_uri.clone(),
                roll.members.iter().cloned().collect(),
            )
        })
        .collect();

    // ── 3. Build dataset resources ────────────────────────────────────────────────────
    let mut datasets: Vec<DatasetResource> = Vec::new();
    for (inst_idx, roll) in rolls.iter().enumerate().take(n_institutions) {
        let group_uri = roll.group_uri.clone();
        for ds_idx in 0..datasets_per_institution {
            let uri = format!("{base}inst{inst_idx}/datasets/ds{ds_idx}");
            // Deterministically decide embargo: ~60% have embargo.
            let has_embargo = rng.gen_bool(0.6);
            let embargo_end_secs = if has_embargo {
                // Embargo windows: some already expired (before pinned epoch),
                // some in the future (after). The churn workload flips future ones.
                let offset_days: i64 = rng.gen_range(-30_i64..180_i64);
                Some(PINNED_EPOCH_SECS + offset_days * DAY_SECS)
            } else {
                None // No embargo — public data.
            };
            datasets.push(DatasetResource {
                uri,
                institution_idx: inst_idx,
                embargo_end_secs,
                group_uri: group_uri.clone(),
            });
        }
    }

    // ── 4. Build paper resources ──────────────────────────────────────────────────────
    let mut papers: Vec<PaperResource> = Vec::new();
    for (inst_idx, roll) in rolls.iter().enumerate().take(n_institutions) {
        let group_uri = roll.group_uri.clone();
        for p_idx in 0..papers_per_institution {
            let uri = format!("{base}inst{inst_idx}/papers/p{p_idx}");
            papers.push(PaperResource { uri, group_uri: group_uri.clone() });
        }
    }

    // ── 5. Build instrument resources ─────────────────────────────────────────────────
    let instruments: Vec<InstrumentResource> = (0..n_instruments)
        .map(|i| InstrumentResource { uri: format!("{base}instruments/inst{i}") })
        .collect();

    // ── 6. Build N-Quads data graph ───────────────────────────────────────────────────
    let mut data_nquads: Vec<String> = Vec::new();

    for ds in &datasets {
        data_nquads.push(statement(&ds.uri, RDF_TYPE, SCHEMA_DATASET));
        data_nquads.push(statement(&ds.uri, DCTERMS_TITLE, &ds.title()));
    }

    for paper in &papers {
        data_nquads.push(statement(&paper.uri, RDF_TYPE, SCHEMA_ARTICLE));
        let title = format!("\"Paper {}\"", paper.uri);
        data_nquads.push(statement(&paper.uri, DCTERMS_TITLE, &title));
    }

    for instr in &instruments {
        data_nquads.push(statement(&instr.uri, RDF_TYPE, SCHEMA_INSTRUMENT));
    }

    // Membership rolls (vcard:Group with hasMember).
    for roll in &rolls {
        let group = &roll.group_uri;
        data_nquads.push(statement(
            group,
            RDF_TYPE,
            "<http://www.w3.org/2006/vcard/ns#Group>",
        ));
        for member in &roll.members {
            data_nquads.push(statement(
                group,
                "http://www.w3.org/2006/vcard/ns#hasMember",
                &format!("<{member}>"),
            ));
            data_nquads.push(statement(
                member,
                "https://schema.org/memberOf",
                &format!("<{group}>"),
            ));
        }
    }

    // ── 7. Build intent table ─────────────────────────────────────────────────────────
    let mut intents: Vec<IntentRow> = Vec::new();

    // Dataset intents.
    for ds in &datasets {
        // 7a. Owner gets full access (no condition — expressible in all models).
        intents.push(IntentRow {
            audience: Audience::Owner,
            scope: Scope::Resource,
            mode: AccessMode::full(),
            condition: Condition::None,
            effect: Effect::Allow,
            resource_uri: ds.uri.clone(),
        });

        match ds.embargo_end_secs {
            None => {
                // No embargo: public read.
                intents.push(IntentRow {
                    audience: Audience::Public,
                    scope: Scope::Resource,
                    mode: AccessMode::read_only(),
                    condition: Condition::None,
                    effect: Effect::Allow,
                    resource_uri: ds.uri.clone(),
                });
                // Consortium members can also write (no condition).
                intents.push(IntentRow {
                    audience: Audience::Group(ds.group_uri.clone()),
                    scope: Scope::Resource,
                    mode: AccessMode { read: true, write: true, control: false },
                    condition: Condition::None,
                    effect: Effect::Allow,
                    resource_uri: ds.uri.clone(),
                });
            }
            Some(embargo_end) => {
                // Embargoed: consortium members can read BUT only within a temporal
                // window [PINNED_EPOCH, embargo_end). ODRL-only (WAC/ACP unsupported).
                let embargo_start_iso = epoch_secs_to_iso(PINNED_EPOCH_SECS);
                let embargo_end_iso = epoch_secs_to_iso(embargo_end);
                intents.push(IntentRow {
                    audience: Audience::Group(ds.group_uri.clone()),
                    scope: Scope::Resource,
                    mode: AccessMode::read_only(),
                    condition: Condition::Temporal {
                        start: embargo_start_iso,
                        end: embargo_end_iso,
                    },
                    effect: Effect::Allow,
                    resource_uri: ds.uri.clone(),
                });
            }
        }
    }

    // Paper intents: owner + consortium-group read.
    for paper in &papers {
        // Owner full access.
        intents.push(IntentRow {
            audience: Audience::Owner,
            scope: Scope::Resource,
            mode: AccessMode::full(),
            condition: Condition::None,
            effect: Effect::Allow,
            resource_uri: paper.uri.clone(),
        });
        // Consortium group read.
        intents.push(IntentRow {
            audience: Audience::Group(paper.group_uri.clone()),
            scope: Scope::Resource,
            mode: AccessMode::read_only(),
            condition: Condition::None,
            effect: Effect::Allow,
            resource_uri: paper.uri.clone(),
        });
    }

    // Instrument intents: authenticated read for all.
    for instr in &instruments {
        intents.push(IntentRow {
            audience: Audience::Authenticated,
            scope: Scope::Resource,
            mode: AccessMode::read_only(),
            condition: Condition::None,
            effect: Effect::Allow,
            resource_uri: instr.uri.clone(),
        });
    }

    // ── 8. Compile per-model policies ────────────────────────────────────────────────
    let mut wac_policy: Vec<CompiledPolicy> = Vec::new();
    let mut acp_policy: Vec<CompiledPolicy> = Vec::new();
    let mut odrl_policy: Vec<CompiledPolicy> = Vec::new();

    for row in &intents {
        wac_policy.push(compile_wac(row));
        acp_policy.push(compile_acp(row, &group_memberships));
        odrl_policy.push(compile_odrl(row));
    }

    // ── 9. Build expected decisions ───────────────────────────────────────────────────
    let mut expected_decisions: Vec<ExpectedDecision> = Vec::new();

    // For each dataset, generate oracle decisions for representative agents.
    for ds in &datasets {
        let owner_agent = format!("{}#owner", ds.uri);
        let owner_req = Request {
            agent: owner_agent.clone(),
            client: None,
            resource: ds.uri.clone(),
            mode: AccessMode::read_only(),
        };
        // Owner always allowed (unconditional full intent).
        for model in [AcModel::Wac, AcModel::Acp, AcModel::Odrl] {
            expected_decisions.push(ExpectedDecision {
                request: owner_req.clone(),
                model: model.clone(),
                decision: evaluate(&model, &owner_req, &intents, &group_memberships),
            });
        }

        // A consortium member from the owning institution.
        if let Some(first_member) = rolls[ds.institution_idx].members.first() {
            let member_req = Request {
                agent: first_member.clone(),
                client: None,
                resource: ds.uri.clone(),
                mode: AccessMode::read_only(),
            };
            for model in [AcModel::Wac, AcModel::Acp, AcModel::Odrl] {
                expected_decisions.push(ExpectedDecision {
                    request: member_req.clone(),
                    model: model.clone(),
                    decision: evaluate(&model, &member_req, &intents, &group_memberships),
                });
            }
        }

        // An external / anonymous agent (always Deny for embargoed datasets).
        let ext_req = Request {
            agent: format!("{base}external/stranger"),
            client: None,
            resource: ds.uri.clone(),
            mode: AccessMode::read_only(),
        };
        for model in [AcModel::Wac, AcModel::Acp, AcModel::Odrl] {
            expected_decisions.push(ExpectedDecision {
                request: ext_req.clone(),
                model: model.clone(),
                decision: evaluate(&model, &ext_req, &intents, &group_memberships),
            });
        }
    }

    // For instruments: authenticated agents should be allowed.
    for instr in &instruments {
        if let Some(agent) = all_agents.first() {
            let req = Request {
                agent: agent.clone(),
                client: None,
                resource: instr.uri.clone(),
                mode: AccessMode::read_only(),
            };
            for model in [AcModel::Wac, AcModel::Acp, AcModel::Odrl] {
                expected_decisions.push(ExpectedDecision {
                    request: req.clone(),
                    model: model.clone(),
                    decision: evaluate(&model, &req, &intents, &group_memberships),
                });
            }
        }
    }

    // ── 10. Build W2 query fixtures ───────────────────────────────────────────────────
    let queries = build_queries(
        &datasets,
        &papers,
        &instruments,
        &all_agents[0],
        &intents,
        &group_memberships,
    );

    // ── 11. Build embargo-flip churn steps (W3) ───────────────────────────────────────
    //
    // For each embargoed dataset whose embargo has NOT yet expired
    // (embargo_end > PINNED_EPOCH), generate one flip step that:
    //  - removes the temporal ODRL policy triples
    //  - adds a new unconditional public-read permission across all models
    //  - records exact decision deltas (agents that change from Deny to Allow).
    let mut embargo_flips: Vec<ChurnStep> = Vec::new();

    for ds in &datasets {
        if let Some(embargo_end) = ds.embargo_end_secs {
            if embargo_end <= PINNED_EPOCH_SECS {
                // Already expired — not a meaningful churn (would produce no delta).
                continue;
            }

            // The ODRL permission row that will be removed (the temporal-conditioned one).
            let old_row = IntentRow {
                audience: Audience::Group(ds.group_uri.clone()),
                scope: Scope::Resource,
                mode: AccessMode::read_only(),
                condition: Condition::Temporal {
                    start: epoch_secs_to_iso(PINNED_EPOCH_SECS),
                    end: epoch_secs_to_iso(embargo_end),
                },
                effect: Effect::Allow,
                resource_uri: ds.uri.clone(),
            };
            let old_odrl = compile_odrl(&old_row);

            // The new row: unconditional public read (embargo lifted).
            let new_row = IntentRow {
                audience: Audience::Public,
                scope: Scope::Resource,
                mode: AccessMode::read_only(),
                condition: Condition::None,
                effect: Effect::Allow,
                resource_uri: ds.uri.clone(),
            };
            let new_wac = compile_wac(&new_row);
            let new_acp = compile_acp(&new_row, &group_memberships);
            let new_odrl = compile_odrl(&new_row);

            let delta_remove = old_odrl.nquads.clone();
            let mut delta_add = new_wac.nquads.clone();
            delta_add.extend(new_acp.nquads.clone());
            delta_add.extend(new_odrl.nquads.clone());

            // Post-flip intent table: replace temporal row with unconditional public row.
            let post_flip_intents: Vec<IntentRow> = intents
                .iter()
                .filter(|r| {
                    !(r.resource_uri == ds.uri
                        && matches!(&r.condition, Condition::Temporal { .. }))
                })
                .cloned()
                .chain(std::iter::once(new_row.clone()))
                .collect();

            // Expected deltas: agents whose decision changes after the flip.
            let mut expected_deltas: Vec<ExpectedDecision> = Vec::new();

            let ext_req = Request {
                agent: format!("{base}external/stranger"),
                client: None,
                resource: ds.uri.clone(),
                mode: AccessMode::read_only(),
            };
            for model in [AcModel::Wac, AcModel::Acp, AcModel::Odrl] {
                let pre_dec = evaluate(&model, &ext_req, &intents, &group_memberships);
                let post_dec = evaluate(&model, &ext_req, &post_flip_intents, &group_memberships);
                if pre_dec != post_dec {
                    expected_deltas.push(ExpectedDecision {
                        request: ext_req.clone(),
                        model: model.clone(),
                        decision: post_dec,
                    });
                }
            }

            if let Some(member) = rolls[ds.institution_idx].members.first() {
                let member_req = Request {
                    agent: member.clone(),
                    client: None,
                    resource: ds.uri.clone(),
                    mode: AccessMode::read_only(),
                };
                for model in [AcModel::Wac, AcModel::Acp, AcModel::Odrl] {
                    let pre_dec = evaluate(&model, &member_req, &intents, &group_memberships);
                    let post_dec =
                        evaluate(&model, &member_req, &post_flip_intents, &group_memberships);
                    if pre_dec != post_dec {
                        expected_deltas.push(ExpectedDecision {
                            request: member_req.clone(),
                            model: model.clone(),
                            decision: post_dec,
                        });
                    }
                }
            }

            // Always record at least one delta (post-flip external-agent ODRL state).
            if expected_deltas.is_empty() {
                expected_deltas.push(ExpectedDecision {
                    request: ext_req.clone(),
                    model: AcModel::Odrl,
                    decision: evaluate(
                        &AcModel::Odrl,
                        &ext_req,
                        &post_flip_intents,
                        &group_memberships,
                    ),
                });
            }

            embargo_flips.push(ChurnStep {
                description: format!("Embargo lifted on <{}>", ds.uri),
                writes: vec![AclWrite::Revoke(old_row), AclWrite::Grant(new_row)],
                delta_add,
                delta_remove,
                expected_deltas,
            });
        }
    }

    // Guarantee at least one embargo flip exists (design record §3, B5 invariant).
    // If the RNG produced no future-embargo datasets, synthesise one deterministically.
    if embargo_flips.is_empty() {
        let synth_uri = format!("{base}synthetic/embargoed-ds");
        let synth_end = PINNED_EPOCH_SECS + 90 * DAY_SECS; // 90 days in the future
        let synth_group = format!("{base}synthetic/group");

        let old_row = IntentRow {
            audience: Audience::Group(synth_group.clone()),
            scope: Scope::Resource,
            mode: AccessMode::read_only(),
            condition: Condition::Temporal {
                start: epoch_secs_to_iso(PINNED_EPOCH_SECS),
                end: epoch_secs_to_iso(synth_end),
            },
            effect: Effect::Allow,
            resource_uri: synth_uri.clone(),
        };
        let old_odrl = compile_odrl(&old_row);

        let new_row = IntentRow {
            audience: Audience::Public,
            scope: Scope::Resource,
            mode: AccessMode::read_only(),
            condition: Condition::None,
            effect: Effect::Allow,
            resource_uri: synth_uri.clone(),
        };
        let new_wac = compile_wac(&new_row);
        let new_acp = compile_acp(&new_row, &group_memberships);
        let new_odrl = compile_odrl(&new_row);

        let ext_req = Request {
            agent: format!("{base}external/stranger"),
            client: None,
            resource: synth_uri.clone(),
            mode: AccessMode::read_only(),
        };
        let expected_deltas = vec![ExpectedDecision {
            request: ext_req.clone(),
            model: AcModel::Odrl,
            decision: Decision::Allow,
        }];

        let mut delta_add = new_wac.nquads;
        delta_add.extend(new_acp.nquads);
        delta_add.extend(new_odrl.nquads);

        embargo_flips.push(ChurnStep {
            description: format!("Embargo lifted on <{synth_uri}> (synthetic)"),
            writes: vec![AclWrite::Revoke(old_row), AclWrite::Grant(new_row)],
            delta_add,
            delta_remove: old_odrl.nquads,
            expected_deltas,
        });
    }

    ConsortiumDataset {
        group_memberships,
        data_nquads,
        wac_policy,
        acp_policy,
        odrl_policy,
        intents,
        expected_decisions,
        queries,
        embargo_flips,
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────────────

/// Build W2 query fixtures, four queries for each of the three models.
///
/// - Q-point: explicit `GRAPH` lookup of an embargoed dataset, by its owner.
/// - Q-scan: all datasets, by somebody who isn't signed in.
/// - Q-join: every paper with every instrument, by a member of the consortium.
/// - Q-agg: COUNT of all datasets, by the member.
fn build_queries(
    datasets: &[DatasetResource],
    papers: &[PaperResource],
    instruments: &[InstrumentResource],
    member: &str,
    intents: &[IntentRow],
    groups: &GroupMemberships,
) -> Vec<QueryFixture> {
    // The first dataset under embargo, or the first one if none is.
    let known = datasets
        .iter()
        .find(|d| d.embargo_end_secs.is_some())
        .unwrap_or(&datasets[0]);
    let title = known.title();
    let point = [(RDF_TYPE, SCHEMA_DATASET), (DCTERMS_TITLE, &title)].map(|(predicate, object)| {
        QuerySolution::new([&format!("<{predicate}>"), object], [&known.uri])
    });

    let owner = format!("{}#owner", known.uri);

    let all_datasets: Vec<QuerySolution> = datasets
        .iter()
        .map(|d| QuerySolution::new([&format!("<{}>", d.uri)], [&d.uri]))
        .collect();

    let mut pairs = Vec::new();
    for paper in papers {
        for instrument in instruments {
            pairs.push(QuerySolution::new(
                [
                    &format!("<{}>", paper.uri),
                    &format!("<{}>", instrument.uri),
                ],
                [&paper.uri, &instrument.uri],
            ));
        }
    }

    let queries = [
        (
            QueryClass::Point,
            format!(
                "SELECT ?p ?o WHERE {{ GRAPH <{0}> {{ <{0}> ?p ?o }} }}",
                known.uri
            ),
            owner.as_str(),
            point.to_vec(),
        ),
        (
            QueryClass::Scan,
            format!("SELECT ?dataset WHERE {{ ?dataset <{RDF_TYPE}> {SCHEMA_DATASET} }}"),
            "",
            all_datasets.clone(),
        ),
        (
            QueryClass::Join,
            format!(
                "SELECT ?paper ?instr WHERE {{ \
                 ?paper <{RDF_TYPE}> {SCHEMA_ARTICLE} . \
                 ?instr <{RDF_TYPE}> {SCHEMA_INSTRUMENT} }}"
            ),
            member,
            pairs,
        ),
        (
            QueryClass::Aggregate,
            format!(
                "SELECT (COUNT(?dataset) AS ?cnt) WHERE {{ \
                 ?dataset <{RDF_TYPE}> {SCHEMA_DATASET} }}"
            ),
            member,
            all_datasets,
        ),
    ];
    QueryFixture::for_all_models(queries, intents, groups)
}

/// Convert a pinned-epoch Unix timestamp (seconds) to an ISO 8601 dateTime string.
///
/// Uses fixed-arithmetic conversion (no `chrono`, no `SystemTime`) to avoid any
/// non-deterministic or platform-specific behaviour.
///
/// # Format
/// `"YYYY-MM-DDTHH:MM:SSZ"` (always UTC, no fractional seconds).
fn epoch_secs_to_iso(secs: i64) -> String {
    // Civil calendar from days since Unix epoch.
    // Reference: https://howardhinnant.github.io/date_algorithms.html
    let (days, time_secs) = if secs >= 0 {
        (secs / 86_400, secs % 86_400)
    } else {
        // Floor division for negative values.
        let d = (secs - 86_399) / 86_400;
        let t = secs - d * 86_400;
        (d, t)
    };

    let z = days + 719_468;
    let era: i64 = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };

    let hh = time_secs / 3600;
    let mm = (time_secs % 3600) / 60;
    let ss = time_secs % 60;

    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

// ── Expressibility matrix note ────────────────────────────────────────────────────────

/// Return the expressibility classification for a U4 intent row and model.
///
/// Documented asymmetries (design record §2.2):
/// - `Condition::Temporal` → [`Expressibility::Unsupported`] for WAC and ACP;
///   [`Expressibility::Native`] for ODRL.
/// - `Audience::Group` with `Condition::None` → [`Expressibility::Native`] for WAC
///   (uses `acl:agentGroup`); [`Expressibility::Expansion`] for ACP
///   (per-member expansion); [`Expressibility::Native`] for ODRL (`PartyCollection`).
#[must_use]
pub fn expressibility_for(
    row: &IntentRow,
    model: &AcModel,
    groups: &GroupMemberships,
) -> Expressibility {
    match model {
        AcModel::Wac => compile_wac(row).expressibility,
        AcModel::Acp => compile_acp(row, groups).expressibility,
        AcModel::Odrl => compile_odrl(row).expressibility,
    }
}

#[cfg(test)]
mod tests {
    use super::{epoch_secs_to_iso, PINNED_EPOCH_SECS};

    /// Embargoes are dated from the instant at which the oracle asks for them.
    #[test]
    fn embargoes_and_oracle_share_one_instant() {
        assert_eq!(
            epoch_secs_to_iso(PINNED_EPOCH_SECS),
            crate::BENCH_EVAL_INSTANT
        );
    }
}
