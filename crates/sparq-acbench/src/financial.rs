//! U3 — Financial services generator (bead `sq-i6du2.4`).
//!
//! Generates a dataset modelling a financial institution: clients, accounts,
//! transactions, advisory documents, auditors, and regulators with strict
//! compartmentalization, high policy fan-in per resource, ODRL duties/constraints
//! (retention windows, purpose-of-use, count-limited access), and audit-trail reads.
//!
//! # AC shape stressed
//! - Strict compartmentalization: low public-audience mix (private + shared dominate).
//! - High policy fan-in: `policies_per_resource` drives ODRL policy accrual.
//! - ODRL duties/constraints (levels 1–3 per [`crate::ConstraintComplexity`]):
//!   constraint-bearing intents are ODRL-only in the expressibility matrix — WAC and
//!   ACP emit nothing for them (return [`crate::Expressibility::Unsupported`]).
//! - Audit-trail: read-only access for auditor/regulator agents with purpose constraints.
//!
//! # Expressibility matrix entries (documented asymmetries per design record §2.2)
//! - Any intent with `condition ≠ None` → WAC: Unsupported, ACP: Unsupported, ODRL: Native.
//! - `Audience::Group` → ACP: Expansion(members), WAC: Native (via agentGroup).
//!
//! # File ownership
//! **Only bead `sq-i6du2.4` edits this file.**

use crate::oracle::evaluate;
use crate::{
    compile_acp, compile_odrl, compile_wac, statement, AcModel, AccessMode, Audience,
    CompiledPolicy, Condition, ConstraintComplexity, Effect, ExpectedDecision, GenParams,
    GroupMemberships, IntentRow, QueryClass, QueryFixture, QuerySolution, Request, Scope,
    BENCH_GRANTED_PURPOSE, RDF_TYPE,
};

/// Output of the U3 financial-services generator.
///
/// All fields are deterministic for a given [`GenParams`] (same seed, same output).
pub struct FinancialDataset {
    /// Group IRIs mapped to their agent members.
    pub group_memberships: GroupMemberships,
    /// N-Quads lines forming the data graph (accounts, transactions, advisory docs).
    pub data_nquads: Vec<String>,
    /// Compiled WAC policy graph.
    pub wac_policy: Vec<CompiledPolicy>,
    /// Compiled ACP policy graph.
    pub acp_policy: Vec<CompiledPolicy>,
    /// Compiled ODRL policy graph.
    pub odrl_policy: Vec<CompiledPolicy>,
    /// Model-agnostic intent table (one row per access-control decision point).
    pub intents: Vec<IntentRow>,
    /// Request tuples with expected decisions for W1 / W3 oracle checking.
    pub expected_decisions: Vec<ExpectedDecision>,
    /// W2 SPARQL queries with expected result sets (closed-form).
    pub queries: Vec<QueryFixture>,
}

// ── Namespace constants ──────────────────────────────────────────────────────────────

const BASE: &str = "https://bench.sparq.dev/financial/";
const PURPOSE_AUDIT: &str = "https://bench.sparq.dev/vocab/purpose/audit";
const PURPOSE_RISK: &str = "https://bench.sparq.dev/vocab/purpose/risk-assessment";
/// The one purpose that the oracle takes a request to have, so that a constraint on the
/// purpose is met in some intents and not in others.
const PURPOSE_REPORTING: &str = BENCH_GRANTED_PURPOSE;

// ── Internal helpers ─────────────────────────────────────────────────────────────────

/// Client account container URI (a client's root in the institution).
fn client_uri(client_id: u32) -> String {
    format!("{BASE}client/{client_id}/")
}

/// Account resource URI nested under a client.
fn account_uri(client_id: u32, account_id: u32) -> String {
    format!("{BASE}client/{client_id}/account/{account_id}")
}

/// Transaction resource URI nested under an account.
fn txn_uri(client_id: u32, account_id: u32, txn_id: u32) -> String {
    format!("{BASE}client/{client_id}/account/{account_id}/txn/{txn_id}")
}

/// Advisory document URI (institution-level, not per-client).
fn advisory_uri(doc_id: u32) -> String {
    format!("{BASE}advisory/{doc_id}")
}

/// Agent URI for a client's primary contact agent.
fn client_agent_uri(client_id: u32) -> String {
    format!("{BASE}agent/client/{client_id}")
}

/// Auditor agent URI.
fn auditor_agent_uri(auditor_id: u32) -> String {
    format!("{BASE}agent/auditor/{auditor_id}")
}

/// Regulator agent URI.
fn regulator_agent_uri(reg_id: u32) -> String {
    format!("{BASE}agent/regulator/{reg_id}")
}

/// Advisor agent URI (relationship manager for multiple clients).
fn advisor_agent_uri(advisor_id: u32) -> String {
    format!("{BASE}agent/advisor/{advisor_id}")
}

/// Group URI for the advisory group of an advisor, who is its member.
fn advisory_group_uri(advisor_id: u32) -> String {
    format!("{BASE}group/advisory/{advisor_id}")
}

// ── Data-graph generation ────────────────────────────────────────────────────────────

const SCHEMA: &str = "https://schema.org/";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

/// The statement that a property of `subject` in the `schema:` vocabulary has this value.
fn property(subject: &str, name: &str, value: &str) -> String {
    statement(subject, &format!("{SCHEMA}{name}"), value)
}

/// The statement that `subject` has this type of the `schema:` vocabulary.
fn typed(subject: &str, class: &str) -> String {
    statement(subject, RDF_TYPE, &format!("<{SCHEMA}{class}>"))
}

/// Emit N-Quads for one client: container + accounts + transactions.
fn emit_client_nquads(
    nquads: &mut Vec<String>,
    client_id: u32,
    n_accounts: u32,
    n_txns_per_account: u32,
) {
    let client = client_uri(client_id);
    nquads.push(typed(&client, "Organization"));
    nquads.push(property(
        &client,
        "identifier",
        &format!("\"{client_id}\"^^<{XSD}integer>"),
    ));

    for account_id in 0..n_accounts {
        let account = account_uri(client_id, account_id);
        nquads.push(typed(&account, "BankAccount"));
        nquads.push(property(
            &account,
            "accountHolderName",
            &format!("<{client}>"),
        ));
        nquads.push(property(&client, "owns", &format!("<{account}>")));

        for txn_id in 0..n_txns_per_account {
            let txn = txn_uri(client_id, account_id, txn_id);
            nquads.push(typed(&txn, "MoneyTransfer"));
            nquads.push(property(&txn, "accountId", &format!("<{account}>")));
            nquads.push(property(
                &txn,
                "amount",
                &format!("\"{txn_id}00\"^^<{XSD}decimal>"),
            ));
        }
    }
}

/// Emit N-Quads for advisory documents (institution-level).
fn emit_advisory_nquads(nquads: &mut Vec<String>, doc_id: u32) {
    let doc = advisory_uri(doc_id);
    nquads.push(typed(&doc, "Report"));
    nquads.push(property(
        &doc,
        "identifier",
        &format!("\"{doc_id}\"^^<{XSD}integer>"),
    ));
}

// ── Intent-table generation ──────────────────────────────────────────────────────────

/// Build the temporal window strings for a given index (deterministic, no wall-clock).
fn temporal_window(idx: u32) -> (String, String) {
    let year_start = 2020 + (idx / 4) % 10;
    let year_end = year_start + 2;
    (
        format!("{year_start}-01-01T00:00:00Z"),
        format!("{year_end}-01-01T00:00:00Z"),
    )
}

/// Choose a purpose IRI in a round-robin deterministic manner. The purpose that requests
/// have comes first, so that also a client with two accounts has an intent that applies.
fn purpose_for(idx: u32) -> &'static str {
    match idx % 3 {
        0 => PURPOSE_REPORTING,
        1 => PURPOSE_AUDIT,
        _ => PURPOSE_RISK,
    }
}

/// Generate intents for one client's account container, accounts, and transactions.
///
/// Financial compartmentalization rules (by construction; no public access):
/// 1. The client's own agent has full read/write/control access to their container subtree
///    (WAC/ACP/ODRL native, `Condition::None`).
/// 2. The assigned advisor group has read-only subtree access (WAC/ACP/ODRL, no condition).
/// 3. Auditors have read-only access to each account, with a usage condition determined by
///    `constraint_complexity` (ODRL-only for levels ≥ Temporal; WAC/ACP: Unsupported).
/// 4. Regulators have read-only access to transactions with a retention window (ODRL-only
///    for levels ≥ Temporal; WAC/ACP: Unsupported).
/// 5. Extra policy fan-in intents per account exercise `policies_per_resource` (ODRL-only
///    for constrained levels, plain agent allows otherwise).
#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_lines)]
fn intents_for_client(
    intents: &mut Vec<IntentRow>,
    client_id: u32,
    advisor_id: u32,
    auditor_id: u32,
    regulator_id: u32,
    n_accounts: u32,
    n_txns_per_account: u32,
    constraint_complexity: &ConstraintComplexity,
    policy_fan_in: u8,
) {
    let client_agent = client_agent_uri(client_id);
    let advisor_group = advisory_group_uri(advisor_id);
    let auditor = auditor_agent_uri(auditor_id);
    let regulator = regulator_agent_uri(regulator_id);
    let container = client_uri(client_id);

    // 1. Client owns their container: full subtree access, no condition.
    intents.push(IntentRow {
        audience: Audience::Agent(client_agent.clone()),
        scope: Scope::Subtree,
        mode: AccessMode::full(),
        condition: Condition::None,
        effect: Effect::Allow,
        resource_uri: container.clone(),
    });

    // 2. Advisor group: read-only subtree access, no condition (WAC/ACP/ODRL native).
    intents.push(IntentRow {
        audience: Audience::Group(advisor_group.clone()),
        scope: Scope::Subtree,
        mode: AccessMode::read_only(),
        condition: Condition::None,
        effect: Effect::Allow,
        resource_uri: container.clone(),
    });

    // 3. Auditor: read-only access to each account, with constraint depending on level.
    for account_id in 0..n_accounts {
        let acct_uri = account_uri(client_id, account_id);
        let auditor_condition = match constraint_complexity {
            ConstraintComplexity::None => Condition::None,
            ConstraintComplexity::Temporal => {
                let (start, end) = temporal_window(account_id);
                Condition::Temporal { start, end }
            }
            ConstraintComplexity::PurposeOrCount => {
                Condition::Purpose(purpose_for(account_id).to_owned())
            }
            ConstraintComplexity::Compound => {
                let (start, end) = temporal_window(account_id);
                Condition::And(
                    Box::new(Condition::Temporal { start, end }),
                    Box::new(Condition::Purpose(purpose_for(account_id).to_owned())),
                )
            }
        };

        intents.push(IntentRow {
            audience: Audience::Agent(auditor.clone()),
            scope: Scope::Resource,
            mode: AccessMode::read_only(),
            condition: auditor_condition,
            effect: Effect::Allow,
            resource_uri: acct_uri.clone(),
        });

        // 4. Regulator: read-only access to transactions with retention window constraint.
        for txn_id in 0..n_txns_per_account {
            let txn_resource = txn_uri(client_id, account_id, txn_id);
            let reg_condition = match constraint_complexity {
                ConstraintComplexity::None => Condition::None,
                ConstraintComplexity::Temporal => {
                    // Retention window: transactions accessible for a fixed deterministic window.
                    let year_start = 2019 + (txn_id % 5);
                    let year_end = year_start + 7;
                    Condition::Temporal {
                        start: format!("{year_start}-01-01T00:00:00Z"),
                        end: format!("{year_end}-01-01T00:00:00Z"),
                    }
                }
                ConstraintComplexity::PurposeOrCount => {
                    // Count-limited access (audit reads allowed up to a fixed count).
                    Condition::Count(5 + (txn_id % 10))
                }
                ConstraintComplexity::Compound => {
                    let year_start = 2019 + (txn_id % 5);
                    let year_end = year_start + 7;
                    Condition::And(
                        Box::new(Condition::Temporal {
                            start: format!("{year_start}-01-01T00:00:00Z"),
                            end: format!("{year_end}-01-01T00:00:00Z"),
                        }),
                        Box::new(Condition::Purpose(PURPOSE_REPORTING.to_owned())),
                    )
                }
            };

            intents.push(IntentRow {
                audience: Audience::Agent(regulator.clone()),
                scope: Scope::Resource,
                mode: AccessMode::read_only(),
                condition: reg_condition,
                effect: Effect::Allow,
                resource_uri: txn_resource,
            });
        }

        // 5. Extra policy fan-in: additional purpose-constrained intents per account.
        //    These are ODRL-only for any constraint level ≥ Temporal (WAC/ACP: Unsupported).
        for extra in 1..policy_fan_in {
            let extra_condition = match constraint_complexity {
                ConstraintComplexity::None => Condition::None,
                _ => Condition::Purpose(purpose_for(u32::from(extra)).to_owned()),
            };
            let extra_advisor = advisor_agent_uri(advisor_id + u32::from(extra));
            intents.push(IntentRow {
                audience: Audience::Agent(extra_advisor),
                scope: Scope::Resource,
                mode: AccessMode::read_only(),
                condition: extra_condition,
                effect: Effect::Allow,
                resource_uri: acct_uri.clone(),
            });
        }
    }
}

/// Generate intents for institution-level advisory documents.
///
/// Advisory docs are accessible only to assigned advisors, with usage constraints
/// determined by `constraint_complexity` (ODRL-only for levels ≥ Temporal).
fn intents_for_advisory(
    intents: &mut Vec<IntentRow>,
    doc_id: u32,
    advisor_id: u32,
    constraint_complexity: &ConstraintComplexity,
) {
    let advisor = advisor_agent_uri(advisor_id);
    let doc = advisory_uri(doc_id);

    let read_condition = match constraint_complexity {
        ConstraintComplexity::None => Condition::None,
        ConstraintComplexity::Temporal => {
            let (start, end) = temporal_window(doc_id);
            Condition::Temporal { start, end }
        }
        ConstraintComplexity::PurposeOrCount => {
            Condition::Purpose(purpose_for(doc_id).to_owned())
        }
        ConstraintComplexity::Compound => {
            let (start, end) = temporal_window(doc_id);
            Condition::And(
                Box::new(Condition::Temporal { start, end }),
                Box::new(Condition::Purpose(purpose_for(doc_id).to_owned())),
            )
        }
    };

    // Read with potential constraint.
    intents.push(IntentRow {
        audience: Audience::Agent(advisor.clone()),
        scope: Scope::Resource,
        mode: AccessMode::read_only(),
        condition: read_condition,
        effect: Effect::Allow,
        resource_uri: doc.clone(),
    });

    // Write access always unconstrained (advisors own their documents).
    intents.push(IntentRow {
        audience: Audience::Agent(advisor),
        scope: Scope::Resource,
        mode: AccessMode { read: false, write: true, control: false },
        condition: Condition::None,
        effect: Effect::Allow,
        resource_uri: doc,
    });
}

// ── Request + oracle ground-truth generation ─────────────────────────────────────────

/// Build the expected-decisions table from the intent table for all three models.
///
/// Requests are constructed deterministically from the corpus structure:
/// - Per client: client's own agent reading their container (expect Allow — subtree intent).
/// - Per client: the client's advisor reading the container (expect Allow through the group).
/// - Per client: auditor reading each account, and regulator reading each transaction. At
///   every level of `constraint_complexity` the conditions of some of them are met and those
///   of others are not, except for the auditor's windows, which are all over.
/// - Cross-client: a client's agent reading another client's container (expect Deny).
/// - Unknown agent: completely unknown agent (expect Deny for all models — fail-closed).
fn build_expected_decisions(
    intents: &[IntentRow],
    groups: &GroupMemberships,
    client_ids: &[u32],
    n_advisors: u32,
    n_accounts: u32,
    n_txns_per_account: u32,
    [auditor, regulator]: [&str; 2],
) -> Vec<ExpectedDecision> {
    let mut reads: Vec<(String, String)> = Vec::new();

    for &client_id in client_ids {
        let agent = client_agent_uri(client_id);
        reads.push((agent.clone(), client_uri(client_id)));
        reads.push((
            advisor_agent_uri(client_id % n_advisors),
            client_uri(client_id),
        ));
        for account_id in 0..n_accounts {
            reads.push((auditor.to_owned(), account_uri(client_id, account_id)));
            for txn_id in 0..n_txns_per_account {
                let txn = txn_uri(client_id, account_id, txn_id);
                reads.push((regulator.to_owned(), txn));
            }
        }
        if client_ids.contains(&(client_id + 1)) {
            reads.push((agent, client_uri(client_id + 1)));
        }
    }
    reads.push((format!("{BASE}agent/unknown/9999"), account_uri(0, 0)));

    let mut decisions = Vec::new();
    for (agent, resource) in reads {
        let request = Request {
            agent,
            client: None,
            resource,
            mode: AccessMode::read_only(),
        };
        for model in [AcModel::Wac, AcModel::Acp, AcModel::Odrl] {
            let decision = evaluate(&model, &request, intents, groups);
            decisions.push(ExpectedDecision {
                request: request.clone(),
                model,
                decision,
            });
        }
    }
    decisions
}

// ── W2 query fixtures ────────────────────────────────────────────────────────────────

/// Build W2 query fixtures, four queries for each of the three models.
///
/// - Q-point: explicit `GRAPH` lookup of the first client's first account, by that client.
/// - Q-scan: the accounts of all clients, by the first client.
/// - Q-join: the accounts of all clients with their transactions, by the first client.
/// - Q-agg: COUNT of all accounts and transactions, by the regulator, who may read only
///   transactions, and those only if the conditions are met.
///
/// Expected result rows are closed-form (derived from the data shape and the intent table,
/// not from running any sparq evaluator).
fn build_queries(
    client_ids: &[u32],
    intents: &[IntentRow],
    n_accounts: u32,
    n_txns_per_account: u32,
    groups: &GroupMemberships,
    regulator: &str,
) -> Vec<QueryFixture> {
    let known = account_uri(client_ids[0], 0);
    let holder = format!("<{}>", client_uri(client_ids[0]));
    let point = [
        [&format!("<{RDF_TYPE}>"), &format!("<{SCHEMA}BankAccount>")],
        [&format!("<{SCHEMA}accountHolderName>"), &holder],
    ]
    .map(|[predicate, object]| QuerySolution::new([predicate, object], [&known]));

    let mut accounts = Vec::new();
    let mut transactions = Vec::new();
    let mut transfers = Vec::new();
    for &client_id in client_ids {
        for account_id in 0..n_accounts {
            let account = account_uri(client_id, account_id);
            let account_iri = format!("<{account}>");
            accounts.push(QuerySolution::new([&account_iri], [&account]));
            for txn_id in 0..n_txns_per_account {
                let txn = txn_uri(client_id, account_id, txn_id);
                let txn_iri = format!("<{txn}>");
                transactions.push(QuerySolution::new([&txn_iri], [&txn]));
                transfers.push(QuerySolution::new(
                    [&account_iri, &txn_iri],
                    [&account, &txn],
                ));
            }
        }
    }

    let client = client_agent_uri(client_ids[0]);
    let queries = [
        (
            QueryClass::Point,
            format!("SELECT ?p ?o WHERE {{ GRAPH <{known}> {{ <{known}> ?p ?o }} }}"),
            client.as_str(),
            point.to_vec(),
        ),
        (
            QueryClass::Scan,
            format!("SELECT ?acct WHERE {{ ?acct <{RDF_TYPE}> <{SCHEMA}BankAccount> }}"),
            client.as_str(),
            accounts.clone(),
        ),
        (
            QueryClass::Join,
            format!(
                "SELECT ?acct ?txn WHERE {{ \
                 ?acct <{RDF_TYPE}> <{SCHEMA}BankAccount> . \
                 ?txn <{SCHEMA}accountId> ?acct }}"
            ),
            client.as_str(),
            transfers,
        ),
        (
            QueryClass::Aggregate,
            format!(
                "SELECT (COUNT(?res) AS ?count) WHERE {{ \
                 {{ ?res <{RDF_TYPE}> <{SCHEMA}BankAccount> }} UNION \
                 {{ ?res <{RDF_TYPE}> <{SCHEMA}MoneyTransfer> }} }}"
            ),
            regulator,
            [accounts, transactions].concat(),
        ),
    ];
    QueryFixture::for_all_models(queries, intents, groups)
}

// ── Main generator ───────────────────────────────────────────────────────────────────

/// Generate a U3 financial-services dataset.
///
/// # Invariants
/// - **Determinism**: same `params` → same `FinancialDataset` every call.
///   Nothing here is left to chance, so `params.seed` changes nothing, and
///   no wall-clock, OS entropy, or thread-local state is used.
/// - **Fail-closed oracle**: every `ExpectedDecision` with no matching allow rule
///   has `decision = Deny`. Verified by `tests/financial.rs::generate_u3_oracle_fail_closed`.
/// - **Independent oracle**: expected decisions are computed from the intent table
///   without calling any sparq evaluator (see [`crate::oracle`]).
/// - **Constraint intents are ODRL-only**: any [`IntentRow`] with `condition ≠ None`
///   produces [`crate::Expressibility::Unsupported`] from [`compile_wac`] and
///   [`compile_acp`]. Verified by `tests/financial.rs::generate_u3_constraint_intents_odrl_only`.
///
/// # Dataset shape (linear in `sf`)
/// - `sf + 1` clients, each with 2 accounts and 3 transactions in each of them. With one
///   client alone, there would be nobody to keep away from the accounts.
/// - `sf/2 + 1` institution-level advisory documents.
/// - 1 auditor, 1 regulator, `sf/2 + 1` advisors.
///
/// # Panics
/// Panics if `params.validate()` fails.
#[must_use]
pub fn generate(params: &GenParams) -> FinancialDataset {
    params.validate().expect("GenParams must be valid (U3 financial generator)");

    // Derived counts (all linear in sf).
    let n_clients = params.sf.saturating_add(1);
    let n_accounts_per_client: u32 = 2;
    let n_txns_per_account: u32 = 3;
    let n_advisors = (params.sf / 2 + 1).max(1);
    let n_advisory_docs = (params.sf / 2 + 1).max(1);
    let auditor_id: u32 = 0;
    let regulator_id: u32 = 0;

    // ── Data graph ───────────────────────────────────────────────────────────────────
    let mut data_nquads: Vec<String> = Vec::new();

    let client_ids: Vec<u32> = (0..n_clients).collect();

    for &client_id in &client_ids {
        emit_client_nquads(
            &mut data_nquads,
            client_id,
            n_accounts_per_client,
            n_txns_per_account,
        );
    }
    for doc_id in 0..n_advisory_docs {
        emit_advisory_nquads(&mut data_nquads, doc_id);
    }

    // Each advisory group holds the advisor of the same number.
    let mut group_memberships = GroupMemberships::new();
    for advisor_id in 0..n_advisors {
        let (group, advisor) = (
            advisory_group_uri(advisor_id),
            advisor_agent_uri(advisor_id),
        );
        data_nquads.push(statement(
            &group,
            RDF_TYPE,
            "<http://www.w3.org/2006/vcard/ns#Group>",
        ));
        data_nquads.push(statement(
            &group,
            "http://www.w3.org/2006/vcard/ns#hasMember",
            &format!("<{advisor}>"),
        ));
        group_memberships.entry(group).or_default().insert(advisor);
    }

    // ── Intent table ─────────────────────────────────────────────────────────────────
    let mut intents: Vec<IntentRow> = Vec::new();

    for &client_id in &client_ids {
        let advisor_id = client_id % n_advisors;
        intents_for_client(
            &mut intents,
            client_id,
            advisor_id,
            auditor_id,
            regulator_id,
            n_accounts_per_client,
            n_txns_per_account,
            &params.constraint_complexity,
            params.policies_per_resource,
        );
    }
    for doc_id in 0..n_advisory_docs {
        let advisor_id = doc_id % n_advisors;
        intents_for_advisory(
            &mut intents,
            doc_id,
            advisor_id,
            &params.constraint_complexity,
        );
    }

    // ── Per-model policy compilation ─────────────────────────────────────────────────
    let wac_policy: Vec<CompiledPolicy> = intents.iter().map(compile_wac).collect();
    let acp_policy: Vec<CompiledPolicy> = intents
        .iter()
        .map(|row| compile_acp(row, &group_memberships))
        .collect();
    let odrl_policy: Vec<CompiledPolicy> = intents.iter().map(compile_odrl).collect();

    // ── Expected decisions ───────────────────────────────────────────────────────────
    let auditor = auditor_agent_uri(auditor_id);
    let regulator = regulator_agent_uri(regulator_id);
    let expected_decisions = build_expected_decisions(
        &intents,
        &group_memberships,
        &client_ids,
        n_advisors,
        n_accounts_per_client,
        n_txns_per_account,
        [&auditor, &regulator],
    );

    // ── W2 queries ───────────────────────────────────────────────────────────────────
    let queries = build_queries(
        &client_ids,
        &intents,
        n_accounts_per_client,
        n_txns_per_account,
        &group_memberships,
        &regulator,
    );

    FinancialDataset {
        group_memberships,
        data_nquads,
        wac_policy,
        acp_policy,
        odrl_policy,
        intents,
        expected_decisions,
        queries,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_and_purposes_differ_between_accounts() {
        let years = |index| {
            let (start, end) = temporal_window(index);
            assert!(start.ends_with("-01-01T00:00:00Z") && end.ends_with("-01-01T00:00:00Z"));
            [&start[..4], &end[..4]].map(|year| year.parse::<u32>().unwrap())
        };
        // Four accounts share a window of two years, and after ten windows it starts again.
        assert_eq!(
            [0, 3, 4, 39, 40].map(years),
            [
                [2020, 2022],
                [2020, 2022],
                [2021, 2023],
                [2029, 2031],
                [2020, 2022]
            ]
        );
        assert_eq!(
            [0, 1, 2, 3].map(purpose_for),
            [
                PURPOSE_REPORTING,
                PURPOSE_AUDIT,
                PURPOSE_RISK,
                PURPOSE_REPORTING
            ]
        );
    }
}
