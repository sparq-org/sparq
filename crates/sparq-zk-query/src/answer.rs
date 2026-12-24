//! RDF answers reconstructed into the stored plan's public statement.

use crate::{
    canonical_result::row_keys,
    credential::SuiteEncoder,
    interp::{self, released_cell, row_key, Cell, EncodeTerm, ResultValue},
    interp_closed_group::AggregateKind,
    plan::{Operator, Plan},
    plan_closed::ClosedOperator,
    statement::number,
    Error,
};
use oxrdf::{BlankNode, Term};

/// Released RDF terms, preserving row order, duplicates and unbound columns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Ask(bool),
    /// RDFC-1.0 canonical N-Triples of the complete result graph.
    Construct {
        ntriples: String,
    },
    Select {
        variables: Vec<String>,
        rows: Vec<Vec<Option<Term>>>,
    },
}
impl Answer {
    pub fn encode(&self, encoder: &impl EncodeTerm) -> Result<ResultValue, Error> {
        let mut value = self.keyed(encoder)?;
        if let ResultValue::Select { rows, .. } = &mut value {
            for cell in rows.iter_mut().flatten() {
                *cell = released_cell(*cell);
            }
        }
        Ok(value)
    }

    /// Check the released answer and derive the circuit result. Both native
    /// and WebAssembly verification must use this before proof verification.
    pub fn encode_for_plan(&self, plan: &Plan) -> Result<ResultValue, Error> {
        if matches!(self, Self::Construct { .. })
            || plan.form() == crate::plan::ResultForm::Construct
        {
            let value = self.encode(&SuiteEncoder)?;
            let ResultValue::Construct(rows) = &value else {
                return Err(Error::Invalid("result form".into()));
            };
            crate::construct::check_rows(plan, rows)?;
            return Ok(value);
        }
        if plan.form() == crate::plan::ResultForm::Ask {
            return match self {
                Self::Ask(value) => Ok(ResultValue::Ask(*value)),
                _ => Err(Error::Invalid("result form".into())),
            };
        }
        let mut value = self.keyed(&SuiteEncoder)?;
        let (ResultValue::Select { variables, rows }, Self::Select { rows: terms, .. }) =
            (&mut value, self)
        else {
            return Err(Error::Invalid("result form".into()));
        };
        plan.check_release(variables, rows)?;
        if !plan.disclosure.bindings.is_empty() {
            let params = interp::parameter_cells(plan.parameters(), &SuiteEncoder)?;
            for row in rows.iter() {
                let base = plan.base_row(row);
                if plan.expand_row(&base, &params)? != *row {
                    return Err(Error::Invalid("released expression".into()));
                }
            }
        }
        if plan.released_set() {
            let mut seen = std::collections::BTreeSet::new();
            if !rows.iter().all(|r| seen.insert(row_key(r))) {
                return Err(Error::Invalid("duplicate released binding".into()));
            }
        }
        if row_keys(terms, rows, &plan.disclosure.order)?
            .windows(2)
            .any(|k| k[0].compare(&k[1]).is_gt())
        {
            return Err(Error::Invalid("result order".into()));
        }
        for cell in rows.iter_mut().flatten() {
            *cell = released_cell(*cell);
        }
        // Presented rows follow the canonical result. The statement sorts the
        // proved columns by identity.
        Ok(plan.project_result(rows))
    }

    fn keyed(&self, encoder: &impl EncodeTerm) -> Result<ResultValue, Error> {
        Ok(match self {
            Self::Ask(value) => ResultValue::Ask(*value),
            Self::Construct { ntriples } => return crate::construct::encode(ntriples, encoder),
            Self::Select { variables, rows } => ResultValue::Select {
                variables: variables.clone(),
                rows: rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|term| match term {
                                None => Ok(Cell::default()),
                                Some(Term::BlankNode(b)) => {
                                    let label = b
                                        .as_str()
                                        .strip_prefix('b')
                                        .and_then(|s| s.parse::<u32>().ok())
                                        .filter(|n| *n < u32::MAX)
                                        .ok_or_else(|| {
                                            Error::Invalid("result blank-node label".into())
                                        })?;
                                    if b.as_str() != format!("b{label}") {
                                        return Err(Error::Invalid(
                                            "result blank-node label".into(),
                                        ));
                                    }
                                    Ok(Cell {
                                        bound: true,
                                        kind: 2,
                                        // CIRC-13 numbers label b<j> as j + 1.
                                        enc: number(u64::from(label) + 1),
                                        ..Cell::default()
                                    })
                                }
                                Some(term) => encoder.encode(term),
                            })
                            .collect()
                    })
                    .collect::<Result<_, Error>>()?,
            },
        })
    }
    /// Release a canonical RDF answer using the trusted plan and vocabulary.
    /// COUNT results resolve within the public row bound.
    pub fn release(
        value: &ResultValue,
        plan: &Plan,
        vocabulary: &[Term],
        encoder: &impl EncodeTerm,
    ) -> Result<Self, Error> {
        Self::release_with_labels(value, plan, vocabulary, encoder, None)
    }

    pub(crate) fn release_with_labels(
        value: &ResultValue,
        plan: &Plan,
        vocabulary: &[Term],
        encoder: &impl EncodeTerm,
        labels: Option<&mut [[u32; 2]]>,
    ) -> Result<Self, Error> {
        let mut catalog = vocabulary.to_vec();
        catalog.extend([true, false].map(|value| Term::Literal(oxrdf::Literal::from(value))));
        catalog.extend(
            [
                crate::credential::VERIFIED_ISSUER,
                crate::credential::VERIFIED_ISSUERS,
            ]
            .map(|iri| oxrdf::NamedNode::new_unchecked(iri).into()),
        );
        catalog.extend(plan.parameters().iter().filter_map(|p| {
            if let crate::plan::Parameter::Term(t) = p {
                Some(t.clone())
            } else {
                None
            }
        }));
        if plan.nodes().iter().any(|node| {
            matches!(
                &node.operator,
                Operator::Closed(ClosedOperator::Group { aggregates, .. })
                    if aggregates.iter().any(|a| matches!(a.kind, AggregateKind::Count | AggregateKind::CountAll))
            )
        }) {
            catalog.extend(
                (0..=plan.bounds().rows_per_table).map(|n| oxrdf::Literal::from(n).into()),
            );
        }
        let catalog: Vec<_> = catalog
            .into_iter()
            .map(|term| {
                encoder
                    .encode(&term)
                    .map(|cell| (crate::interp::released_cell(cell), term))
            })
            .collect::<Result<_, _>>()?;
        let resolve = |cell: &Cell| {
            if !cell.bound {
                return Ok(None);
            }
            if cell.kind == 2 {
                let label = u32::from_be_bytes(cell.enc[28..].try_into().unwrap());
                if cell.enc[..28] != [0; 28] || label == 0 {
                    return Err(Error::Invalid("result blank-node label".into()));
                }
                return Ok(Some(Term::BlankNode(
                    BlankNode::new(format!("b{}", label - 1))
                        .map_err(|e| Error::Invalid(e.to_string()))?,
                )));
            }
            catalog
                .iter()
                .find(|(c, _)| c == cell)
                .map(|(_, t)| Some(t.clone()))
                .ok_or_else(|| Error::Invalid("missing RDF result term".into()))
        };
        let mut answer = match value {
            ResultValue::Ask(value) => Self::Ask(*value),
            ResultValue::Construct(rows) => {
                crate::construct::check_rows(plan, rows)?;
                return crate::construct::release(rows, resolve, labels);
            }
            ResultValue::Select { variables, rows } => Self::Select {
                variables: variables.clone(),
                rows: rows
                    .iter()
                    .map(|r| r.iter().map(resolve).collect())
                    .collect::<Result<_, Error>>()?,
            },
        };
        if let ResultValue::Select { rows, .. } = answer.keyed(encoder)? {
            let Self::Select { rows: terms, .. } = &mut answer else {
                unreachable!()
            };
            let mut keyed: Vec<_> = row_keys(terms, &rows, &plan.disclosure.order)?
                .into_iter()
                .zip(std::mem::take(terms))
                .collect();
            keyed.sort_by(|a, b| a.0.compare(&b.0));
            *terms = keyed.into_iter().map(|(_, row)| row).collect();
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{capacity::Bounds, credential::SuiteEncoder, interp::evaluate, lower::lower};

    #[test]
    fn releases_empty_count_without_a_supplied_integer() {
        let plan = lower(
            "SELECT (COUNT(*) AS ?n) { ?s ?p ?o }",
            Bounds {
                credentials: 1,
                quads_per_credential: 4,
                rows_per_table: 2,
            },
        )
        .unwrap();
        let trace = evaluate(&plan, &[], &SuiteEncoder).unwrap();
        assert_eq!(
            Answer::release(&trace.result, &plan, &[], &SuiteEncoder).unwrap(),
            Answer::Select {
                variables: vec!["n".into()],
                rows: vec![vec![Some(oxrdf::Literal::from(0).into())]],
            }
        );
    }
}
