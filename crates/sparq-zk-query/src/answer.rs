//! RDF answers reconstructed into the stored plan's public statement.

use crate::{
    credential::SuiteEncoder,
    interp::{self, released_cell, row_key, Cell, EncodeTerm, ResultValue, Row},
    interp_closed_group::AggregateKind,
    interp_closed_order::OrderKey,
    plan::{Operator, Plan},
    plan_closed::ClosedOperator,
    statement::number,
    Error,
};
use oxrdf::{BlankNode, Term};
use sparq_core::temporal::ExactTemporal;
use sparq_merkle_suite::key_class;
use sparq_substrate::numeric::{as_numeric, cmp_plain_decimal, f64_exact_decimal, Num};
use sparq_substrate::compare::{compare_terms, CompareTerm, LiteralKind, TermClass};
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
        if plan.released_set() {
            let mut seen = std::collections::BTreeSet::new();
            if !rows.iter().all(|r| seen.insert(row_key(r))) {
                return Err(Error::Invalid("duplicate released binding".into()));
            }
        }
        let ordered = if plan.disclosure.order.is_empty() {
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
                    BlankNode::new(format!("b{label}"))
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
            let mut timezone = None;
            for (row, terms) in rows.iter().zip(terms) {
                let i = key.column;
                let cell = row
                    .get(i)
                    .ok_or_else(|| Error::Invalid("ORDER BY column".into()))?;
                let term = ReleasedKey::new(*cell, terms[i].as_ref())?;
                if term.kind == LiteralKind::DateTime {
                    let class = cell.key_class;
                    if timezone.replace(class).is_some_and(|old| old != class) {
                        return Err(Error::Unsupported(
                            "ORDER BY mixed timezone comparison pending".into(),
                        ));
                    }
                }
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
    cell: Cell,
    kind: LiteralKind,
    lexical: &'a str,
    numeric: Option<Num>,
    temporal: Option<ExactTemporal<'a>>,
}

impl<'a> ReleasedKey<'a> {
    fn new(cell: Cell, term: Option<&'a Term>) -> Result<Self, Error> {
        use key_class::*;
        let (kind, lexical) = match term {
            None => (LiteralKind::Other, ""),
            Some(Term::BlankNode(b)) => (LiteralKind::Other, b.as_str()),
            Some(Term::NamedNode(n)) => (LiteralKind::Other, n.as_str()),
            Some(Term::Literal(l)) => {
                let kind = match cell.key_class {
                    DECIMAL => LiteralKind::Numeric,
                    BOOLEAN => LiteralKind::Boolean,
                    DATE_TIME | LOCAL_DATE_TIME => LiteralKind::DateTime,
                    DATE => LiteralKind::Date,
                    STRING | STRING_PREFIX => LiteralKind::String,
                    NONE if l.language().is_some() => LiteralKind::Lang,
                    UNREPRESENTABLE => {
                        return Err(Error::Capacity("ORDER BY comparison capacity".into()))
                    }
                    DOUBLE => {
                        return Err(Error::Unsupported(
                            "ORDER BY double arithmetic pending".into(),
                        ))
                    }
                    _ => {
                        return Err(Error::Unsupported(
                            "ORDER BY literal datatype or lexical form".into(),
                        ))
                    }
                };
                (kind, l.value())
            }
            _ => return Err(Error::Unsupported("ORDER BY term".into())),
        };
        Ok(Self {
            cell,
            kind,
            lexical,
            numeric: None,
            temporal: None,
        })
    }

    // A signed aggregate may read terms with no compact comparison key.
    // Use the checked preimage to refine the engine's total order.
    fn operand(cell: Cell, term: Option<&'a Term>) -> Self {
        use oxrdf::vocab::xsd;
        let mut key = Self {
            cell,
            kind: LiteralKind::Other,
            lexical: "",
            numeric: None,
            temporal: None,
        };
        match term {
            Some(Term::NamedNode(iri)) => key.lexical = iri.as_str(),
            Some(Term::Literal(l)) => {
                key.lexical = l.value();
                let dt = l.datatype();
                key.numeric = as_numeric(l);
                key.temporal = ExactTemporal::of_lit(l.value(), dt.as_str());
                key.kind = if key.numeric.is_some() || crate::numeric::plain(l) {
                    LiteralKind::Numeric
                } else if dt == xsd::BOOLEAN {
                    LiteralKind::Boolean
                } else if key.temporal.is_some() {
                    if dt == xsd::DATE {
                        LiteralKind::Date
                    } else {
                        LiteralKind::DateTime
                    }
                } else if dt == xsd::STRING {
                    LiteralKind::String
                } else if l.language().is_some() {
                    LiteralKind::Lang
                } else {
                    LiteralKind::Other
                };
            }
            _ => (),
        }
        key
    }
}

pub(crate) fn aggregate_less(a: Cell, x: Option<&Term>, b: Cell, y: Option<&Term>) -> bool {
    if a.kind == 2 && b.kind == 2 {
        return row_key(&[a]) < row_key(&[b]);
    }
    compare_terms(&ReleasedKey::operand(a, x), &ReleasedKey::operand(b, y)) == Some(Ordering::Less)
}

impl CompareTerm for ReleasedKey<'_> {
    fn term_class(&self) -> TermClass {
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
        self.numeric
            .map(Num::f64)
            .or_else(|| self.lexical.parse().ok())
    }
    fn exact_cmp(&self, other: &Self) -> Option<Ordering> {
        if let (Some(a), Some(b)) = (self.numeric, other.numeric) {
            if let (Some(x), Some(y)) = (a.to_dec(), b.to_dec()) {
                if x.cmp(y).is_none() {
                    return cmp_plain_decimal(self.lexical, other.lexical);
                }
            }
            return Some(a.cmp_total(b));
        }
        if self.kind == LiteralKind::Numeric && other.kind == LiteralKind::Numeric {
            let exact = |n: Option<Num>| match n {
                Some(n) if n.to_dec().is_none() => f64_exact_decimal(n.f64()),
                _ => None,
            };
            let a = exact(self.numeric);
            let b = exact(other.numeric);
            return cmp_plain_decimal(
                a.as_deref().unwrap_or(self.lexical),
                b.as_deref().unwrap_or(other.lexical),
            );
        }
        Some(self.cell.key.cmp(&other.cell.key))
    }
    fn strict_cmp(&self, other: &Self) -> Option<Ordering> {
        if let (Some(a), Some(b)) = (self.temporal, other.temporal) {
            return Some(a.compare_total(b));
        }
        match self.kind {
            LiteralKind::Boolean
                if self.cell.key_class == key_class::NONE
                    || other.cell.key_class == key_class::NONE =>
            {
                None
            }
            LiteralKind::String | LiteralKind::Lang | LiteralKind::Other => {
                Some(self.lexical.cmp(other.lexical))
            }
            _ => self.exact_cmp(other),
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
