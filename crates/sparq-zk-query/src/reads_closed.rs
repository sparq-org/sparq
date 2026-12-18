//! Whole-input value-read sites for closed operators, shared by codegen and witness.
use crate::{
    codegen::{READ_ALL, READ_STRING},
    plan::{NodeId, Operator, Plan, Var},
    plan_closed::{ClosedOperator as C, Predicate},
};
use std::collections::BTreeMap;

pub(crate) struct ReadSite {
    pub input: NodeId,
    pub columns: Vec<usize>,
    /// One datatype profile per column (`codegen::READ_*` bits).
    pub profiles: Vec<u32>,
    pub identity_strings: bool,
}
impl ReadSite {
    pub fn name(&self, node: usize) -> String {
        format!("closed_reads_{node}_{}", self.input)
    }
    pub fn profiled(&self) -> bool {
        self.profiles.iter().any(|&p| p != READ_ALL)
    }
}
fn profiles(p: &Predicate, plan: &Plan, out: &mut BTreeMap<Var, u32>) {
    match p {
        Predicate::Expression(e) => crate::codegen::read_profiles(e, plan.parameters(), out),
        Predicate::Arithmetic(e) => {
            // Arithmetic consumes the numeric key regardless of sibling comparisons.
            let mut mark = |v| {
                out.insert(v, READ_ALL);
            };
            e.left.visit_variables(&mut mark);
            e.right.visit_variables(&mut mark);
        }
        Predicate::Not(a) => profiles(a, plan, out),
        Predicate::And(a, b) | Predicate::Or(a, b) => {
            profiles(a, plan, out);
            profiles(b, plan, out);
        }
        // EXISTS reads table cardinality. Its child value consumers get their own sites.
        Predicate::Exists(_) | Predicate::SemiJoin(_) => (),
        // FILTER membership is a term-identity test, not a value read: no site.
        Predicate::Membership { .. } => (),
    }
}
fn identity_strings(p: &Predicate) -> bool {
    match p {
        Predicate::Expression(e) => crate::codegen::identity_string_reads(e),
        Predicate::Arithmetic(_) => false,
        Predicate::Not(a) => identity_strings(a),
        Predicate::And(a, b) | Predicate::Or(a, b) => identity_strings(a) && identity_strings(b),
        Predicate::Exists(_) | Predicate::SemiJoin(_) => true,
        // Membership reads no value, so it never forces a value-mode site; it is
        // not an identity-string read either (see codegen::identity_string_reads).
        Predicate::Membership { .. } => true,
    }
}
pub(crate) fn sites(
    plan: &Plan,
    node: usize,
    text: Option<&crate::plan_reads::TextFilter>,
) -> Vec<ReadSite> {
    let mut inputs = vec![];
    let mut identities = false;
    let mut typed = BTreeMap::new();
    if let Some(filter) = text {
        inputs.push(filter.input);
        identities = true;
        for step in &filter.steps {
            if let crate::plan_reads::TextStep::Ordinary(p) = step {
                profiles(p, plan, &mut typed);
                identities &= identity_strings(p);
            }
        }
    } else {
        match &plan.nodes()[node].operator {
            Operator::Closed(
                C::Filter {
                    input,
                    predicate: p,
                    context,
                }
                | C::BindBoolean {
                    input,
                    predicate: p,
                    context,
                    ..
                },
            ) => {
                profiles(p, plan, &mut typed);
                identities = identity_strings(p);
                inputs.push(*input);
                inputs.extend(context);
            }
            Operator::Closed(C::LeftJoin {
                left,
                right,
                condition: Some(e),
                context,
            }) => {
                crate::codegen::read_profiles(e, plan.parameters(), &mut typed);
                identities = crate::codegen::identity_string_reads(e);
                inputs.extend([*left, *right]);
                inputs.extend(context);
            }
            Operator::Closed(C::Group {
                input, aggregates, ..
            }) => {
                use crate::interp_closed_group::AggregateKind as A;
                typed.extend(
                    aggregates
                        .iter()
                        .filter(|a| matches!(a.kind, A::Min | A::Max))
                        .filter_map(|a| a.operand.map(|v| (v, READ_ALL))),
                );
                inputs.push(*input);
            }
            _ => (),
        }
    }
    inputs.sort_unstable();
    inputs.dedup();
    // Identity-mode strings never reach a value check.
    let strip = if identities { READ_STRING } else { 0 };
    inputs
        .into_iter()
        .filter_map(|input| {
            let (columns, profiles): (Vec<_>, Vec<_>) = plan.nodes()[input as usize]
                .output
                .variables
                .iter()
                .enumerate()
                .filter_map(|(i, v)| {
                    let profile = *typed.get(v)?;
                    Some((i, profile & !strip))
                })
                .unzip();
            (!columns.is_empty()).then_some(ReadSite {
                input,
                columns,
                profiles,
                identity_strings: identities,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{capacity::Bounds, lower::lower};

    #[test]
    fn generated_checks_cover_each_closed_read_site_in_authenticated_modes() {
        use crate::codegen::{generate, generate_operator_fixture, generate_suite_fixture};

        let bounds = Bounds {
            credentials: 2,
            quads_per_credential: 2,
            rows_per_table: 4,
        };
        for query in [
            "ASK { <urn:s> <urn:p> ?n FILTER (?n + 1 = 4 || ?n = true) }",
            "ASK { <urn:s> <urn:p> ?n FILTER EXISTS {
                VALUES (?n ?flag) { (UNDEF true) }
                FILTER (?flag = true && (?n = true || !(?n + 1 < 4)))
            } }",
            "SELECT (SUM(?n) AS ?sum) WHERE { ?s <urn:p> ?n }",
            "SELECT (SUM(?n) AS ?sum) (MIN(?n) AS ?lo) WHERE { ?s <urn:p> ?n }",
            "ASK { GRAPH ?g { ?s <urn:p> ?n } FILTER (?n + 1 > 3) }",
        ] {
            let plan = lower(query, bounds).unwrap();
            let names: Vec<_> = (0..plan.nodes().len())
                .flat_map(|i| {
                    sites(&plan, i, None)
                        .into_iter()
                        .map(move |site| site.name(i))
                })
                .collect();
            let totals: Vec<_> = plan
                .read_capacities()
                .unwrap()
                .into_iter()
                .enumerate()
                .flat_map(|(i, site)| {
                    site.numbers
                        .into_iter()
                        .map(move |c| format!("numbers_{i}_{c}"))
                })
                .collect();
            assert!(!names.is_empty() || !totals.is_empty(), "{query}");
            assert_eq!(totals.len(), usize::from(query.contains("SUM")));
            for (package, expected) in [
                (generate(&plan).unwrap(), names.as_slice()),
                (generate_suite_fixture(&plan).unwrap(), names.as_slice()),
                (generate_operator_fixture(&plan).unwrap(), &[][..]),
            ] {
                let source = &package.files[&format!("{}/src/main.nr", package.name)];
                for name in &totals {
                    assert_eq!(source.matches(&format!("{name}: ")).count(), 1, "{query}");
                    assert!(source.contains(&format!(", {name});")), "{query}");
                }
                let calls: Vec<_> = source
                    .lines()
                    .filter(|line| line.contains("ops_core_reads::"))
                    .collect();
                assert_eq!(calls.len(), expected.len(), "{query}: {calls:?}");
                assert_eq!(source.matches("closed_reads_").count(), 2 * expected.len());
                for name in expected {
                    assert_eq!(source.matches(&format!("{name}: ")).count(), 1, "{query}");
                    let arg = format!(", {name},");
                    assert_eq!(
                        calls.iter().filter(|line| line.contains(&arg)).count(),
                        1,
                        "{query}: {name}"
                    );
                }
            }
        }
    }

    #[test]
    fn mixed_arithmetic_requires_full_reads_on_each_input() {
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: 1,
            rows_per_table: 1,
        };
        for (query, contextual, expected_hash) in [
            (
                "ASK { <urn:s> <urn:p> ?n FILTER (?n + 1 = 4 || ?n = true) }",
                false,
                "a4ada07aeaeb7844fe3a7c161f180506bfae4dd628e7e6807f2a90c014f9c054",
            ),
            (
                "ASK { <urn:s> <urn:p> ?n FILTER EXISTS {
                    VALUES (?n ?flag) { (UNDEF true) }
                    FILTER (?flag = true && (?n = true || !(?n + 1 < 4)))
                } }",
                true,
                "272ab5d52afa6c9c424044cfbfa5b7089201a45c3a5bfe865a7377347cee63b8",
            ),
        ] {
            let plan = lower(query, bounds).unwrap();
            let (node, input, context) = plan
                .nodes()
                .iter()
                .enumerate()
                .find_map(|(i, node)| match &node.operator {
                    Operator::Closed(C::Filter {
                        input,
                        predicate: Predicate::Or(..) | Predicate::And(..),
                        context,
                    }) => Some((i, *input, *context)),
                    _ => None,
                })
                .unwrap();
            assert_eq!(context.is_some(), contextual);
            let sites = sites(&plan, node, None);
            assert_eq!(sites.len(), 1 + usize::from(contextual));
            for table in [Some(input), context].into_iter().flatten() {
                let site = sites.iter().find(|site| site.input == table).unwrap();
                let profiles: BTreeMap<_, _> = site
                    .columns
                    .iter()
                    .zip(&site.profiles)
                    .map(|(&column, &profile)| {
                        let var = plan.nodes()[table as usize].output.variables[column];
                        (plan.variable_names()[var as usize].as_str(), profile)
                    })
                    .collect();
                assert_eq!(profiles["n"], READ_ALL);
                if contextual && table == input {
                    assert_eq!(profiles["flag"], READ_ALL);
                }
                assert!(!site.identity_strings);
            }
            assert_eq!(
                blake3::Hash::from(plan.hash()).to_hex().as_str(),
                expected_hash,
                "{query}",
            );
        }
    }
}
