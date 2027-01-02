//! RDF answers reconstructed into the stored plan's public statement.

use crate::{
    credential::SuiteEncoder,
    interp::{self, released_cell, row_key, Cell, EncodeTerm, ResultValue},
    plan::{CanonicalOrder, Plan},
    value_order::release_order,
    Error,
};
use oxrdf::{BlankNode, Term};
use std::collections::BTreeMap;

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
            let Self::Select { rows: released, .. } = self else {
                return Err(Error::Invalid("result form".into()));
            };
            let vocabulary: Vec<_> = released.iter().flatten().flatten().cloned().collect();
            let terms = crate::lexical::Terms::new(plan, &vocabulary, &SuiteEncoder)?;
            for row in rows.iter() {
                let base = plan.base_row(row);
                if plan.expand_row(&base, &params, &terms)? != *row {
                    return Err(Error::Invalid("released expression".into()));
                }
            }
        }
        if plan.released_distinct() {
            let mut seen = std::collections::BTreeSet::new();
            if !rows.iter().all(|r| seen.insert(row_key(r))) {
                return Err(Error::Invalid("duplicate released binding".into()));
            }
        }
        let ordered = if plan.result_schema().order == CanonicalOrder::Sequence {
            // The circuit proves the whole sequence.
            true
        } else {
            let order = release_order(terms, &plan.disclosure.order)?;
            order.into_iter().eq(0..rows.len())
        };
        if !ordered {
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
            Self::Select { variables, rows } => {
                // Labels are b0, b1, ... by first appearance in the rows.
                let mut next = 0;
                let mut cell = |term: &Option<Term>| match term {
                    None => Ok(Cell::default()),
                    Some(Term::BlankNode(b)) => {
                        let label = blank_label(b)?;
                        if label > next {
                            return Err(invalid_label());
                        }
                        next = next.max(label + 1);
                        Ok(interp::blank_label(label + 1))
                    }
                    Some(term) => encoder.encode(term),
                };
                let rows = rows.iter().map(|row| row.iter().map(&mut cell).collect());
                ResultValue::Select {
                    variables: variables.clone(),
                    rows: rows.collect::<Result<_, Error>>()?,
                }
            }
        })
    }
    /// Release a canonical RDF answer using the trusted plan and vocabulary.
    /// Exact aggregate results are re-encoded from their computed spellings.
    pub fn release(
        value: &ResultValue,
        plan: &Plan,
        vocabulary: &[Term],
        encoder: &impl EncodeTerm,
    ) -> Result<Self, Error> {
        Self::release_with_labels(value, plan, vocabulary, encoder, None)
    }

    pub(crate) fn release_with_labels<'a>(
        value: &ResultValue,
        plan: &Plan,
        vocabulary: impl IntoIterator<Item = &'a Term>,
        encoder: &impl EncodeTerm,
        mut labels: Option<&mut [Vec<u32>]>,
    ) -> Result<Self, Error> {
        let mut catalog: Vec<_> = vocabulary.into_iter().cloned().collect();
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
                    return Err(invalid_label());
                }
                return Ok(Some(Term::BlankNode(
                    BlankNode::new(format!("b{}", label - 1))
                        .map_err(|e| Error::Invalid(e.to_string()))?,
                )));
            }
            // COUNT, SUM and AVG can produce terms absent from the source.
            // Check the exact RDF identity before returning any such spelling.
            // This also avoids enumerating every possible count of a large join.
            if let Some(term) = cell.opening.term(cell.kind) {
                if released_cell(encoder.encode(&term)?) == *cell {
                    return Ok(Some(term));
                }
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
        if plan.result_schema().order == CanonicalOrder::TermEncoding {
            if let Self::Select { rows: terms, .. } = &mut answer {
                let order = release_order(terms, &plan.disclosure.order)?;
                let mut original = std::mem::take(terms);
                *terms = order
                    .into_iter()
                    .map(|i| std::mem::take(&mut original[i]))
                    .collect();
            }
        }
        // Number the blank nodes by first appearance in the presented rows.
        if let Self::Select { rows, .. } = &mut answer {
            let mut names = BTreeMap::new();
            for term in rows.iter_mut().flatten() {
                if let Some(Term::BlankNode(b)) = term {
                    let next = names.len();
                    let label = *names.entry(blank_label(b)?).or_insert(next as u32);
                    *b = BlankNode::new_unchecked(format!("b{label}"));
                }
            }
            for n in labels.iter_mut().flat_map(|rows| rows.iter_mut()).flatten() {
                if *n != 0 {
                    let label = names.get(&(*n - 1));
                    *n = label.ok_or_else(invalid_label)? + 1;
                }
            }
        }
        Ok(answer)
    }
}

fn invalid_label() -> Error {
    Error::Invalid("result blank-node label".into())
}

/// The number of a released label, which has one spelling.
fn blank_label(b: &BlankNode) -> Result<u32, Error> {
    let label = b.as_str().strip_prefix('b').and_then(|s| s.parse().ok());
    label
        .filter(|n| *n < u32::MAX && b.as_str() == format!("b{n}"))
        .ok_or_else(invalid_label)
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
