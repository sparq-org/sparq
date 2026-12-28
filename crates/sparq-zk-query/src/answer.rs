//! RDF answers reconstructed into the stored plan's public statement.

use crate::{
    credential::SuiteEncoder,
    interp::{self, released_cell, row_key, Cell, EncodeTerm, ResultValue, Row},
    interp_closed_order::OrderKey,
    plan::{CanonicalOrder, Plan, Var},
    statement::number,
    Error,
};
use oxrdf::{BlankNode, Term};
use sparq_core::temporal::{ExactTemporal, TemporalKind};
use sparq_merkle_suite::key_class;
use sparq_substrate::compare::{compare_terms, CompareTerm, LiteralKind, TermClass};
use sparq_substrate::numeric::{cmp_plain_decimal, f64_exact_decimal, parse_xsd_f64, Num};
use std::cmp::Ordering;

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
        if !plan.released_distinct()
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
        } else if plan.disclosure.order.is_empty() {
            rows.windows(2).all(|r| row_key(&r[0]) <= row_key(&r[1]))
        } else {
            let order = self.release_order(rows, &plan.disclosure.order)?;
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
        labels: Option<&mut [[u32; 2]]>,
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
                    return Err(Error::Invalid("result blank-node label".into()));
                }
                return Ok(Some(Term::BlankNode(
                    BlankNode::new(format!("b{label}"))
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
        if !plan.disclosure.order.is_empty() {
            let ResultValue::Select { rows, .. } = answer.keyed(encoder)? else {
                return Err(Error::Invalid("ORDER BY result form".into()));
            };
            let order = answer.release_order(&rows, &plan.disclosure.order)?;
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

    // The statement is canonical by identity. Sort it stably from the last
    // key to the first so only genuine ties retain that canonical order.
    fn release_order(&self, rows: &[Row], keys: &[OrderKey]) -> Result<Vec<usize>, Error> {
        let Self::Select { rows: terms, .. } = self else {
            return Err(Error::Invalid("ORDER BY result form".into()));
        };
        let mut order: Vec<_> = (0..rows.len()).collect();
        order.sort_by_cached_key(|&i| row_key(&rows[i]));
        for key in keys.iter().rev() {
            let mut column = Vec::with_capacity(rows.len());
            for (row, terms) in rows.iter().zip(terms) {
                let i = key.column;
                let cell = row
                    .get(i)
                    .ok_or_else(|| Error::Invalid("ORDER BY column".into()))?;
                let lexical = match terms[i].as_ref() {
                    Some(Term::BlankNode(b)) => b.as_str(),
                    Some(Term::NamedNode(iri)) => iri.as_str(),
                    Some(Term::Literal(l)) => l.value(),
                    _ => "",
                };
                let term = ReleasedKey::new(cell, lexical, false)?;
                column.push(term);
            }
            order.sort_by(|&a, &b| {
                let cmp = compare_terms(&column[a], &column[b]).expect("validated scalar keys");
                if key.descending {
                    cmp.reverse()
                } else {
                    cmp
                }
            });
        }
        Ok(order)
    }
}

/// Adapter for the engine's total order. Value keys come from re-encoding
/// the released term. Lexical comparisons use the entire RDF spelling.
struct ReleasedKey<'a> {
    cell: &'a Cell,
    kind: LiteralKind,
    lexical: &'a str,
    absolute: bool,
    number: Option<Num>,
    temporal: Option<ExactTemporal<'a>>,
}

impl<'a> ReleasedKey<'a> {
    fn new(cell: &'a Cell, lexical: &'a str, absolute: bool) -> Result<Self, Error> {
        use key_class::*;
        let dt = cell.opening.parts()[1];
        let number = Num::of_parts(lexical, dt).map(|n| if absolute { n.abs() } else { n });
        if absolute && number.is_none() && crate::numeric::plain_parts(lexical, dt) {
            return Err(crate::numeric::beyond());
        }
        // The suite comparison payload can omit valid instants, including
        // timezone-bearing dates and the end-of-day spelling of midnight.
        // A value without an instant has no position at all.
        let temporal = if absolute {
            None
        } else {
            crate::temporal::place(lexical, dt)?
        };
        let kind = match cell.key_class {
            _ if number.is_some() => LiteralKind::Numeric,
            // A valid exact lexical may exceed the arithmetic tower or the
            // comparison key scale. ORDER BY still compares its full value.
            DECIMAL => LiteralKind::Numeric,
            UNREPRESENTABLE
                if dt == oxrdf::vocab::xsd::DECIMAL.as_str()
                    || dt
                        .strip_prefix("http://www.w3.org/2001/XMLSchema#")
                        .is_some_and(sparq_merkle_suite::keys::integer_type) =>
            {
                LiteralKind::Numeric
            }
            BOOLEAN => LiteralKind::Boolean,
            _ if matches!(temporal, Some(t) if t.kind == TemporalKind::DateTime) => {
                LiteralKind::DateTime
            }
            _ if temporal.is_some() => LiteralKind::Date,
            STRING | STRING_PREFIX => LiteralKind::String,
            _ => match dt {
                "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString" => LiteralKind::Lang,
                _ => LiteralKind::Other,
            },
        };
        Ok(Self {
            cell,
            kind,
            lexical,
            absolute,
            number,
            temporal,
        })
    }

    fn exact_lexical(&self) -> Option<String> {
        match self.number {
            Some(n) if n.to_dec().is_some() => Some(n.lexical()),
            Some(n) => f64_exact_decimal(n.f64()),
            None => Some(self.lexical.to_owned()),
        }
    }
}

/// Stable sorts put the projected RDF identities after all explicit keys.
/// Ordinals can only distinguish occurrences with identical projections.
pub(crate) fn permutation(
    rows: &[Row],
    schema: &[Var],
    projection: &[Var],
    keys: &[crate::plan::SortKey],
    derived: &crate::lexical::Terms,
) -> Result<Vec<usize>, Error> {
    let mut order: Vec<_> = (0..rows.len()).collect();
    order.sort_by_cached_key(|&i| {
        projection
            .iter()
            .map(|&v| interp::lookup(schema, &rows[i], v).identity())
            .collect::<Vec<_>>()
    });
    for key in keys.iter().rev() {
        let Some(column) = key.column else { continue };
        let values: Vec<_> = rows
            .iter()
            .map(|row| {
                let cell = &row[column];
                ReleasedKey::new(cell, cell.lexical(derived), key.absolute)
            })
            .collect::<Result<_, _>>()?;
        order.sort_by(|&a, &b| {
            let cmp = compare_terms(&values[a], &values[b]).expect("scalar keys");
            if key.descending {
                cmp.reverse()
            } else {
                cmp
            }
        });
    }
    Ok(order)
}

/// Refuse a member that has no position in the total order.
pub(crate) fn check_position(c: Cell, terms: &crate::lexical::Terms) -> Result<(), Error> {
    ReleasedKey::new(&c, c.lexical(terms), false).map(drop)
}

pub(crate) fn aggregate_less(
    a: Cell,
    b: Cell,
    terms: &crate::lexical::Terms,
) -> Result<bool, Error> {
    let order = compare_terms(
        &ReleasedKey::new(&a, a.lexical(terms), false)?,
        &ReleasedKey::new(&b, b.lexical(terms), false)?,
    );
    Ok(order.expect("scalar keys").is_lt())
}

impl CompareTerm for ReleasedKey<'_> {
    fn term_class(&self) -> TermClass {
        if self.absolute && self.number.is_none() {
            return TermClass::ErrorOrUnbound;
        }
        match self.cell.kind {
            0 => TermClass::ErrorOrUnbound,
            1 => TermClass::Iri,
            2 => TermClass::Blank,
            _ => TermClass::Literal,
        }
    }
    fn literal_kind(&self) -> LiteralKind {
        self.kind
    }
    fn value_str(&self) -> Option<String> {
        Some(self.lexical.to_owned())
    }
    fn as_f64(&self) -> Option<f64> {
        self.number
            .map(Num::f64)
            .or_else(|| parse_xsd_f64(self.lexical))
    }
    fn exact_cmp(&self, other: &Self) -> Option<Ordering> {
        if let (Some(a), Some(b)) = (self.number, other.number) {
            if let (Some(x), Some(y)) = (a.to_dec(), b.to_dec()) {
                if let Some(cmp) = x.cmp(y) {
                    return Some(cmp);
                }
            } else {
                return Some(a.cmp_total(b));
            }
        }
        cmp_plain_decimal(&self.exact_lexical()?, &other.exact_lexical()?)
    }
    fn strict_cmp(&self, other: &Self) -> Option<Ordering> {
        if let (Some(a), Some(b)) = (self.temporal, other.temporal) {
            return Some(a.compare_total(b));
        }
        match self.kind {
            LiteralKind::DateTime | LiteralKind::Date => {
                Some(self.temporal?.compare_total(other.temporal?))
            }
            LiteralKind::String | LiteralKind::Lang | LiteralKind::Other => {
                Some(self.lexical.cmp(other.lexical))
            }
            _ => Some(self.cell.key.cmp(&other.cell.key)),
        }
    }
    fn triple_parts(&self) -> Option<[Self; 3]> {
        None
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
