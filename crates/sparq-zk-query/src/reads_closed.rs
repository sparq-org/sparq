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
    /// Boolean columns that need no opening (`codegen::flags`).
    pub flags: Vec<usize>,
}
impl ReadSite {
    pub fn name(&self, node: usize) -> String {
        format!("closed_reads_{node}_{}", self.input)
    }
    /// The checked input as the evaluators read it.
    pub fn view(&self, node: usize) -> String {
        format!("view_{node}_{}", self.input)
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
        // Only a negated value read tells an error from false.
        Predicate::Not(a) => match &**a {
            Predicate::Expression(_) | Predicate::And(..) | Predicate::Or(..) => false,
            a => identity_strings(a),
        },
        Predicate::And(a, b) | Predicate::Or(a, b) => identity_strings(a) && identity_strings(b),
        Predicate::Exists(_) | Predicate::SemiJoin(_) => true,
        // Membership reads no value, so it never forces a value-mode site; it is
        // not an identity-string read either (see codegen::identity_string_reads).
        Predicate::Membership { .. } => true,
    }
}
fn flags(p: &Predicate, out: &mut BTreeMap<Var, bool>) {
    match p {
        Predicate::Expression(e) => crate::codegen::flags(e, out),
        Predicate::Arithmetic(e) => {
            let mut mark = |v| {
                out.insert(v, false);
            };
            e.left.visit_variables(&mut mark);
            e.right.visit_variables(&mut mark);
        }
        Predicate::Not(a) => flags(a, out),
        Predicate::And(a, b) | Predicate::Or(a, b) => {
            flags(a, out);
            flags(b, out);
        }
        Predicate::Exists(_) | Predicate::SemiJoin(_) | Predicate::Membership { .. } => (),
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
    let mut flagged = BTreeMap::new();
    if let Some(filter) = text {
        inputs.push(filter.input);
        identities = !filter
            .steps
            .iter()
            .any(|s| matches!(s, crate::plan_reads::TextStep::Not(_)));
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
                flags(p, &mut flagged);
                // BIND leaves its variable unbound after an error.
                let binds = matches!(
                    &plan.nodes()[node].operator,
                    Operator::Closed(C::BindBoolean { .. })
                );
                identities = !binds && identity_strings(p);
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
            Operator::Closed(C::Compute { input, bindings }) => {
                for (_, expr) in bindings {
                    crate::codegen::term_reads(expr, plan.parameters(), &mut typed, 0);
                }
                inputs.push(*input);
            }
            Operator::Closed(C::Group {
                input, aggregates, ..
            }) => {
                use crate::interp_closed_group::AggregateKind as A;
                typed.extend(
                    aggregates
                        .iter()
                        .filter(|a| {
                            !a.lexical && matches!(a.kind, A::Sum | A::Avg | A::Min | A::Max)
                        })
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
            let schema = &plan.nodes()[input as usize].output.variables;
            let is_flag = |v| {
                typed.contains_key(v)
                    && flagged.get(v) == Some(&true)
                    && plan.boolean_column(input, *v)
            };
            let flags: Vec<_> = (0..schema.len()).filter(|&i| is_flag(&schema[i])).collect();
            let (columns, profiles): (Vec<_>, Vec<_>) = schema
                .iter()
                .enumerate()
                .filter(|(i, _)| !flags.contains(i))
                .filter_map(|(i, v)| {
                    let profile = *typed.get(v)?;
                    // As for an ordinary FILTER, a materialized predicate
                    // can only supply a Boolean or an unbound cell. Infer
                    // this per input so a shared variable keeps its other
                    // producer's checks.
                    let profile = crate::codegen::column_profile(plan, input, *v, profile);
                    Some((i, profile & !strip))
                })
                .unzip();
            (!(columns.is_empty() && flags.is_empty())).then_some(ReadSite {
                input,
                columns,
                profiles,
                flags,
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
        for (query, [ordinary, extrema, numbers], constants, [closed_sites, flags]) in [
            (
                "ASK { <urn:s> <urn:p> ?n FILTER (?n + 1 = 4 || ?n = true) }",
                [1, 0, 1],
                2,
                [1, 1],
            ),
            (
                "ASK { <urn:s> <urn:p> ?n FILTER EXISTS {
                VALUES (?n ?flag) { (UNDEF true) }
                FILTER (?flag = true && (?n = true || !(?n + 1 < 4)))
            } }",
                [4, 0, 4],
                8,
                [8, 4],
            ),
            (
                "SELECT ?s (SUM(?n) AS ?sum) WHERE { ?s <urn:p> ?n } GROUP BY ?s",
                [1, 0, 1],
                0,
                [0, 0],
            ),
            (
                "SELECT (SUM(?n) AS ?sum) (MIN(?n) AS ?lo) WHERE { ?s <urn:p> ?n }",
                [1, 1, 1],
                0,
                [0, 0],
            ),
            (
                "SELECT (MAX(?n) AS ?hi) (MIN(?n) AS ?lo) WHERE { ?s <urn:p> ?n }",
                [1, 1, 0],
                0,
                [0, 0],
            ),
            (
                "ASK { GRAPH ?g { ?s <urn:p> ?n } FILTER (?n + 1 > 3) }",
                [1, 0, 1],
                2,
                [0, 1],
            ),
        ] {
            let plan = lower(query, bounds).unwrap();
            let names: Vec<_> = (0..plan.nodes().len())
                .flat_map(|i| {
                    sites(&plan, i, None)
                        .into_iter()
                        .filter(|site| !site.columns.is_empty())
                        .map(move |site| site.name(i))
                })
                .collect();
            assert_eq!(names.len(), closed_sites, "{query}");
            for (package, expected, flags) in [
                (generate(&plan).unwrap(), names.as_slice(), flags),
                (
                    generate_suite_fixture(&plan).unwrap(),
                    names.as_slice(),
                    flags,
                ),
                (generate_operator_fixture(&plan).unwrap(), &[][..], 0),
            ] {
                let source = &package.files[&format!("{}/src/main.nr", package.name)];
                // The numerical path authenticates the complete per-row
                // preimage against its input cell even in operator fixtures.
                assert_eq!(
                    source.matches("ops_lexical::open(").count(),
                    ordinary,
                    "{query}"
                );
                assert_eq!(
                    source.matches("ops_extrema::read(").count(),
                    extrema,
                    "{query}"
                );
                assert_eq!(
                    source.matches("ops_number::known(").count(),
                    constants,
                    "{query}"
                );
                assert_eq!(
                    source.matches("ops_number::read(").count(),
                    numbers,
                    "{query}"
                );
                let calls: Vec<_> = source
                    .lines()
                    .filter(|line| line.contains("ops_core_reads::check"))
                    .collect();
                assert_eq!(calls.len(), expected.len(), "{query}: {calls:?}");
                // The arithmetic predicate materializes a Boolean column. The
                // FILTER that reads it checks its cells without an opening.
                assert_eq!(
                    source.matches("ops_core_reads::flags(").count(),
                    flags,
                    "{query}"
                );
                let closed = expected
                    .iter()
                    .filter(|s| s.starts_with("closed_reads_"))
                    .count();
                assert_eq!(source.matches("closed_reads_").count(), 2 * closed);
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
    fn closed_if_reads_the_materialized_boolean_with_its_own_profile() {
        let query = "SELECT ?s (IF(?x, 1, 0) AS ?v) { ?s <urn:p> ?x }";
        let plan = lower(
            query,
            Bounds {
                credentials: 1,
                quads_per_credential: 4,
                rows_per_table: 4,
            },
        )
        .unwrap();
        let reads = (0..plan.nodes().len())
            .flat_map(|i| sites(&plan, i, None))
            .collect::<Vec<_>>();
        let [site] = reads.as_slice() else {
            panic!("expected one predicate read")
        };
        assert_eq!(site.profiles, [crate::codegen::READ_BOOLEAN]);
        assert_eq!(site.columns.len(), 1);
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
                "0f05795610bec6400aa9b5c4bb2c262d7735ed86f0e7cb00803fd54f6e1317ab",
            ),
            (
                "ASK { <urn:s> <urn:p> ?n FILTER EXISTS {
                    VALUES (?n ?flag) { (UNDEF true) }
                    FILTER (?flag = true && (?n = true || !(?n + 1 < 4)))
                } }",
                true,
                "3ef05a9ac575bee122dcdb4a91ab3ea6517269f8d2343a878616931b95ba87be",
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
                        predicate:
                            Predicate::Expression(
                                crate::plan::Expr::Or(..) | crate::plan::Expr::And(..),
                            ),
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
            }
            assert_eq!(
                blake3::Hash::from(plan.hash()).to_hex().as_str(),
                expected_hash,
                "{query}",
            );
        }
    }
}
