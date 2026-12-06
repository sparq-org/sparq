//! Whole-input value-read sites for closed operators, shared by codegen and witness.
use crate::{
    closed_arith::Integer,
    codegen::{READ_ALL, READ_STRING},
    plan::{NodeId, Operator, Plan, Slot, Var},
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
fn arithmetic(e: &Integer, profiles: &mut BTreeMap<Var, u32>) {
    match e {
        Integer::Term(Slot::Variable(v)) => {
            profiles.insert(*v, READ_ALL);
        }
        Integer::Term(_) => (),
        Integer::Add(a, b) | Integer::Subtract(a, b) | Integer::Multiply(a, b) => {
            arithmetic(a, profiles);
            arithmetic(b, profiles);
        }
    }
}
fn profiles(p: &Predicate, plan: &Plan, out: &mut BTreeMap<Var, u32>) {
    match p {
        Predicate::Expression(e) => crate::codegen::read_profiles(e, plan.parameters(), out),
        Predicate::Arithmetic(e) => {
            // Arithmetic consumes the numeric key regardless of sibling comparisons.
            arithmetic(&e.left, out);
            arithmetic(&e.right, out);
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
pub(crate) fn sites(plan: &Plan, node: usize) -> Vec<ReadSite> {
    let mut inputs = vec![];
    let mut identities = false;
    let mut typed = BTreeMap::new();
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
                    .filter(|a| matches!(a.kind, A::Sum | A::Avg | A::Min | A::Max))
                    .filter_map(|a| a.operand.map(|v| (v, READ_ALL))),
            );
            inputs.push(*input);
        }
        _ => (),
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
                "332b361712089a436cc61966bfbb46c8b9c26d48ec58298aa67fad6b4140b4fa",
            ),
            (
                "ASK { <urn:s> <urn:p> ?n FILTER EXISTS {
                    VALUES (?n ?flag) { (UNDEF true) }
                    FILTER (?flag = true && (?n = true || !(?n + 1 < 4)))
                } }",
                true,
                "1b062fbf20c5fb2e876cadcdcd9bc925a11587d38e091332ea2def6751fb1b35",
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
            let sites = sites(&plan, node);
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
                    const READ_BOOLEAN: u32 = 1 << 5;
                    assert_eq!(profiles["flag"], READ_BOOLEAN);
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
