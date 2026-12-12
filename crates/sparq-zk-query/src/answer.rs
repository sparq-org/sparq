//! RDF answers reconstructed into the stored plan's public statement.

use crate::{
    credential::SuiteEncoder,
    interp::{self, released_cell, row_key, Cell, EncodeTerm, ResultValue, Row, Table},
    interp_closed_group::AggregateKind,
    interp_closed_order::{order_indices, OrderKey},
    plan::{Operator, Plan},
    plan_closed::ClosedOperator,
    statement::number,
    Error,
};
use oxrdf::{BlankNode, Term};
use sparq_merkle_suite::key_class;

/// Released RDF terms, preserving row order, duplicates and unbound columns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Ask(bool),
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
        if !plan.released_set()
            && plan.disclosure.bindings.is_empty()
            && plan.disclosure.order.is_empty()
        {
            return self.encode(&SuiteEncoder);
        }
        let mut value = self.keyed(&SuiteEncoder)?;
        let ResultValue::Select { variables, rows } = &mut value else {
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
        let ordered = if plan.disclosure.order.is_empty() {
            rows.windows(2).all(|r| row_key(&r[0]) <= row_key(&r[1]))
        } else {
            let order = self.release_order(rows.clone(), &plan.disclosure.order)?;
            order.into_iter().eq(0..rows.len())
        };
        if !ordered {
            return Err(Error::Invalid("result order".into()));
        }
        for cell in rows.iter_mut().flatten() {
            *cell = released_cell(*cell);
        }
        if plan.disclosure.bindings.is_empty() && plan.disclosure.order.is_empty() {
            return Ok(value);
        }
        Ok(plan.project_result(rows))
    }

    fn keyed(&self, encoder: &impl EncodeTerm) -> Result<ResultValue, Error> {
        Ok(match self {
            Self::Ask(value) => ResultValue::Ask(*value),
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
                                        .filter(|n| *n > 0)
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
                                        enc: number(u64::from(label)),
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
        let mut answer = match value {
            ResultValue::Ask(value) => Self::Ask(*value),
            ResultValue::Select { variables, rows } => Self::Select {
                variables: variables.clone(),
                rows: rows
                    .iter()
                    .map(|r| {
                        r.iter()
                            .map(|cell| {
                                if !cell.bound {
                                    return Ok(None);
                                }
                                if cell.kind == 2 {
                                    let label =
                                        u32::from_be_bytes(cell.enc[28..].try_into().unwrap());
                                    if cell.enc[..28] != [0; 28] || label == 0 {
                                        return Err(Error::Invalid(
                                            "result blank-node label".into(),
                                        ));
                                    }
                                    return Ok(Some(Term::BlankNode(
                                        BlankNode::new(format!("b{label}"))
                                            .map_err(|e| Error::Invalid(e.to_string()))?,
                                    )));
                                }
                                catalog
                                    .iter()
                                    .find(|(c, _)| c == cell)
                                    .map(|(_, t)| Some(t.clone()))
                                    .ok_or_else(|| Error::Invalid("missing RDF result term".into()))
                            })
                            .collect()
                    })
                    .collect::<Result<_, Error>>()?,
            },
        };
        if !plan.disclosure.order.is_empty() {
            let ResultValue::Select { rows, .. } = answer.keyed(encoder)? else {
                return Err(Error::Invalid("ORDER BY result form".into()));
            };
            let order = answer.release_order(rows, &plan.disclosure.order)?;
            let Self::Select { rows: terms, .. } = &mut answer else {
                unreachable!()
            };
            let mut original = std::mem::take(terms);
            *terms = order
                .into_iter()
                .map(|i| std::mem::take(&mut original[i]))
                .collect();
        }
        Ok(answer)
    }

    // The table comparator accepts exact lexical keys. Dense ranks over the
    // disclosed strings and IRIs preserve their full order, including long
    // common prefixes. Keep the identity words for the canonical tie-break.
    fn release_order(&self, mut rows: Vec<Row>, keys: &[OrderKey]) -> Result<Vec<usize>, Error> {
        let Self::Select {
            variables,
            rows: terms,
        } = self
        else {
            return Err(Error::Invalid("ORDER BY result form".into()));
        };
        let mut lexicals = Vec::new();
        for (c, term) in rows.iter_mut().flatten().zip(terms.iter().flatten()) {
            match term {
                Some(Term::NamedNode(n)) => lexicals.push((n.as_str(), c)),
                Some(Term::Literal(l)) if l.datatype() == oxrdf::vocab::xsd::STRING => {
                    lexicals.push((l.value(), c));
                }
                Some(Term::Literal(_)) => {
                    // The standalone comparator takes the class separately.
                    c.key[1] = 0;
                    // Dates have their own datatype. The temporal comparator
                    // orders the payload only when the datatypes also match.
                    if c.key_class == key_class::DATE {
                        c.key_class = key_class::DATE_TIME;
                    }
                }
                _ => {}
            }
        }
        lexicals.sort_unstable_by_key(|(text, _)| *text);
        let mut previous = None;
        let mut rank = 0;
        for (text, c) in lexicals {
            if previous != Some(text) {
                rank += 1;
                previous = Some(text);
            }
            c.key_class = key_class::STRING;
            c.key = number(rank);
            c.lang = [0; 32];
        }
        let size = rows.len();
        let mut indexed: Vec<_> = rows.into_iter().enumerate().collect();
        indexed.sort_by_cached_key(|(_, r)| row_key(r));
        let (original, rows): (Vec<_>, Vec<_>) = indexed.into_iter().unzip();
        let order = order_indices(&Table { rows }, variables.len(), keys, size)?;
        Ok(order.into_iter().map(|i| original[i]).collect())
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
