//! Exact CONSTRUCT release. The circuit proves the graph up to a bijection on
//! blanks. The verifier fixes the only acceptable spelling by rerunning RDFC.
use crate::{
    answer::Answer,
    interp::{blank_label, released_cell, row_key, Cell, EncodeTerm, ResultValue, Row, Trace},
    plan::{CanonicalOrder, Operator, ParameterId, Plan, ResultForm},
    Error,
};
use oxrdf::{GraphName, NamedOrBlankNode, Quad, Term};
use sha2::Sha256;
use sparq_canon::{
    canonicalize_quads_appendix_a_with, issue_quads_appendix_a_bounded_with, CanonicalizationLimits,
};
use std::collections::BTreeMap;

// Set coverage and blank correspondence both compare pairs quadratically.
const MAX_PAIRS: usize = 128;
const LIMITS: CanonicalizationLimits = CanonicalizationLimits {
    max_quads: MAX_PAIRS,
    max_input_bytes: 1 << 20,
    max_output_bytes: 1 << 20,
    max_hndq_calls: MAX_PAIRS,
    max_permutation_steps: 1 << 20,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    Column(u32),
    Constant(ParameterId),
    Blank(u32),
}

pub(crate) fn check_pairs(rows: u32, triples: usize) -> Result<(), Error> {
    if triples > MAX_PAIRS / rows as usize {
        return Err(Error::Capacity("CONSTRUCT row-template pairs".into()));
    }
    Ok(())
}

impl Plan {
    pub(crate) fn check_graph_capacity(&self) -> Result<(), Error> {
        check_pairs(self.result_schema().capacity, self.template.len())
    }

    /// Rows and columns of the private blank-node labels. An ordered result
    /// fixes its labels by itself, and a ground program releases no blank node.
    pub(crate) fn label_shape(&self) -> Option<[usize; 2]> {
        let schema = match (self.form, &self.nodes[self.result as usize].operator) {
            (ResultForm::Construct, _) => return Some([self.graph_capacity(), 2]),
            (ResultForm::Ask, _) => return None,
            (_, Operator::Distinct(input)) if self.released_set() => {
                &self.nodes[*input as usize].output
            }
            _ if self.result_schema().order == CanonicalOrder::Sequence
                || crate::codegen::ground_scalar_plan(self) =>
            {
                return None
            }
            _ => self.result_schema(),
        };
        Some([schema.capacity as usize, schema.abi_width()])
    }

    pub(crate) fn graph_capacity(&self) -> usize {
        self.result_schema().capacity as usize * self.template.len().max(1)
    }
}

pub(crate) fn wiring(plan: &Plan, term: impl Fn(ParameterId) -> String) -> String {
    use crate::codegen::array;
    // Noir array lengths are positive. One always-invalid triple represents {}.
    if plan.template.is_empty() {
        return "[[core::ops_construct::constant(core::table::unbound()); 3]]".into();
    }
    array(plan.template.iter().map(|triple| {
        array(triple.map(|slot| match slot {
            Slot::Column(v) => format!("core::ops_construct::column({v})"),
            Slot::Constant(p) => format!("core::ops_construct::constant({})", term(p)),
            Slot::Blank(b) => format!("core::ops_construct::blank({b})"),
        }))
    }))
}

pub(crate) fn evaluate(
    plan: &Plan,
    rows: Vec<Row>,
    params: &[Option<Cell>],
    labels: &mut [Vec<u32>],
) -> ResultValue {
    let mut ids = BTreeMap::new();
    let mut graph = BTreeMap::new();
    for (r, row) in rows.iter().enumerate() {
        for (t, template) in plan.template.iter().enumerate() {
            let mut triple = template.map(|slot| match slot {
                Slot::Column(v) => released_cell(row[v as usize]),
                Slot::Constant(p) => released_cell(params[p as usize].expect("term parameter")),
                Slot::Blank(i) => Cell {
                    scope: r as u32 + 1,
                    ..blank_label(i)
                },
            });
            if !valid(&triple) {
                continue;
            }
            for (b, p) in [0, 2].into_iter().enumerate() {
                let c = triple[p];
                if c.kind == 2 {
                    let identity = (matches!(template[p], Slot::Blank(_)), c.scope, c.enc);
                    let next = ids.len() as u32 + 1;
                    let label = *ids.entry(identity).or_insert(next);
                    labels[r * plan.template.len() + t][b] = label;
                    triple[p] = blank_label(label);
                }
            }
            graph.insert(row_key(&triple), triple.to_vec());
        }
    }
    ResultValue::Construct(graph.into_values().collect())
}

fn valid(row: &[Cell]) -> bool {
    row.len() == 3 && row.iter().all(|c| c.bound) && row[0].kind != 3 && row[1].kind == 1
}

pub(crate) fn check_rows(plan: &Plan, rows: &[Row]) -> Result<(), Error> {
    if plan.form() != ResultForm::Construct {
        return Err(Error::Invalid("result form".into()));
    }
    if rows.len() > plan.result_schema().capacity as usize * plan.template.len() {
        return Err(Error::Capacity("CONSTRUCT triples".into()));
    }
    if !rows.iter().all(|r| valid(r))
        || rows.windows(2).any(|rs| row_key(&rs[0]) >= row_key(&rs[1]))
    {
        return Err(Error::Invalid("CONSTRUCT triple set".into()));
    }
    Ok(())
}

fn canonical(quads: &[Quad]) -> Result<String, Error> {
    canonicalize_quads_appendix_a_with::<Sha256>(quads, Some(&LIMITS))
        .map_err(|_| Error::Capacity("CONSTRUCT canonicalization".into()))
}

fn canonical_label(name: &str) -> Result<u32, Error> {
    name.strip_prefix("c14n")
        .and_then(|s| s.parse::<u32>().ok())
        .and_then(|n| n.checked_add(1))
        .ok_or_else(|| Error::Invalid("CONSTRUCT blank label".into()))
}

pub(crate) fn release(
    rows: &[Row],
    resolve: impl Fn(&Cell) -> Result<Option<Term>, Error>,
    hints: Option<&mut [Vec<u32>]>,
) -> Result<Answer, Error> {
    let mut quads = Vec::with_capacity(rows.len());
    for row in rows {
        let invalid = || Error::Invalid("CONSTRUCT triple".into());
        let subject = match resolve(&row[0])? {
            Some(Term::NamedNode(n)) => NamedOrBlankNode::NamedNode(n),
            Some(Term::BlankNode(b)) => NamedOrBlankNode::BlankNode(b),
            _ => return Err(invalid()),
        };
        let Some(Term::NamedNode(predicate)) = resolve(&row[1])? else {
            return Err(invalid());
        };
        quads.push(Quad::new(
            subject,
            predicate,
            resolve(&row[2])?.ok_or_else(invalid)?,
            GraphName::DefaultGraph,
        ));
    }
    let ntriples = canonical(&quads)?;
    if let Some(hints) = hints.filter(|h| h.iter().flatten().any(|&n| n != 0)) {
        let labels = issue_quads_appendix_a_bounded_with::<Sha256>(&quads, &LIMITS)
            .map_err(|_| Error::Capacity("CONSTRUCT canonicalization".into()))?;
        for n in hints.iter_mut().flatten().filter(|n| **n != 0) {
            let name = labels
                .get(&format!("b{}", *n - 1))
                .ok_or_else(|| Error::Invalid("CONSTRUCT blank label".into()))?;
            *n = canonical_label(name)?;
        }
    }
    Ok(Answer::Construct { ntriples })
}

impl Trace {
    /// The table of a terminal set holds the released terms and labels.
    pub(crate) fn place_released_set(&mut self, plan: &Plan) -> Result<(), Error> {
        if plan.released_set() {
            if let ResultValue::Select { rows, .. } = plan.circuit_result(&self.result)? {
                self.tables[plan.result_node() as usize].rows = rows;
            }
        }
        Ok(())
    }

    /// Resolve the released terms before rendering a witness. This fixes the
    /// result digest of the statement and the private correspondence of blank
    /// nodes to released labels. The returned answer is the one to present.
    pub fn release(
        &mut self,
        plan: &Plan,
        vocabulary: &[Term],
        encoder: &impl EncodeTerm,
    ) -> Result<Answer, Error> {
        let mut labels = self.labels.clone();
        // SUM and AVG can create RDF terms absent from both the request
        // and the graph. Recover their lexical forms before private keys
        // are discarded. Only identities present in the result are released.
        let mut vocabulary = vocabulary.to_vec();
        vocabulary.extend(self.lexical.computed().cloned());
        for (node, table) in plan.nodes().iter().zip(&self.tables) {
            use crate::{plan::Operator, plan_closed::ClosedOperator};
            if let Operator::Closed(ClosedOperator::Group {
                keys, aggregates, ..
            }) = &node.operator
            {
                for (i, agg) in aggregates.iter().enumerate() {
                    if !agg.lexical && agg.total() {
                        for row in &table.rows {
                            let cell = row[keys.len() + i];
                            if cell.bound {
                                vocabulary.push(crate::witness_closed::computed(cell)?);
                            }
                        }
                    }
                }
            }
        }
        let answer = Answer::release_with_labels(
            &self.result,
            plan,
            &vocabulary,
            encoder,
            Some(&mut labels),
        )?;
        self.labels = labels;
        self.result = answer.encode(encoder)?;
        if let ResultValue::Select { rows, .. } = &mut self.result {
            if plan.result_schema().order == CanonicalOrder::TermEncoding {
                rows.sort_by_key(|r| row_key(r));
            }
        }
        self.place_released_set(plan)?;
        self.result_digest = plan.commitment_hash().digest(&answer.canonical_result()?);
        Ok(answer)
    }
}

pub(crate) fn encode(ntriples: &str, encoder: &impl EncodeTerm) -> Result<ResultValue, Error> {
    if ntriples.len() > LIMITS.max_output_bytes {
        return Err(Error::Capacity("CONSTRUCT answer bytes".into()));
    }
    let triples = sparq_canon::parse_ntriples(ntriples)
        .map_err(|_| Error::Invalid("CONSTRUCT N-Triples".into()))?;
    if triples.len() > MAX_PAIRS {
        return Err(Error::Capacity("CONSTRUCT triples".into()));
    }
    let mut quads = Vec::with_capacity(triples.len());
    for t in triples {
        if matches!(t.object, Term::Triple(_)) {
            return Err(Error::Excluded("triple term".into()));
        }
        quads.push(t.in_graph(GraphName::DefaultGraph));
    }
    if canonical(&quads)? != ntriples {
        return Err(Error::Invalid("noncanonical CONSTRUCT answer".into()));
    }
    let cell = |term: Term| match term {
        Term::BlankNode(b) => Ok(blank_label(canonical_label(b.as_str())?)),
        _ => encoder.encode(&term).map(released_cell),
    };
    let mut rows = Vec::with_capacity(quads.len());
    for q in quads {
        rows.push(vec![
            cell(q.subject.into())?,
            cell(q.predicate.into())?,
            cell(q.object)?,
        ]);
    }
    rows.sort_by_key(|r| row_key(r));
    Ok(ResultValue::Construct(rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{capacity::Bounds, lower::lower};

    fn plan() -> Plan {
        lower(
            "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }",
            Bounds {
                credentials: 1,
                quads_per_credential: 4,
                rows_per_table: 2,
            },
        )
        .unwrap()
    }

    #[test]
    fn template_and_projection_obey_the_same_pair_limit() {
        let refused = Err(Error::Capacity("CONSTRUCT row-template pairs".into()));
        assert_eq!(check_pairs(1, MAX_PAIRS), Ok(()));
        assert_eq!(check_pairs(1, MAX_PAIRS + 1), refused);
        let mut plan = plan();
        plan.template.resize(MAX_PAIRS / 2, plan.template[0]);
        assert_eq!(plan.check_graph_capacity(), Ok(()));
        plan.template.push(plan.template[0]);
        assert_eq!(plan.check_graph_capacity(), refused);
    }

    #[test]
    fn public_table_requires_distinct_ordered_rdf_triples() {
        let plan = plan();
        let iri = Cell {
            kind: 1,
            ..blank_label(1)
        };
        let first = vec![iri, iri, blank_label(1)];
        let second = vec![iri, iri, blank_label(2)];
        assert_eq!(check_rows(&plan, &[first.clone(), second.clone()]), Ok(()));
        for rows in [
            vec![first.clone(), first.clone()],
            vec![second, first],
            vec![vec![iri, blank_label(1), iri]],
        ] {
            assert_eq!(
                check_rows(&plan, &rows),
                Err(Error::Invalid("CONSTRUCT triple set".into()))
            );
        }
    }

    #[test]
    fn a_deeply_nested_released_graph_is_refused() {
        struct NoTerms;
        impl EncodeTerm for NoTerms {
            fn encode(&self, _: &Term) -> Result<Cell, Error> {
                unreachable!("the graph is refused before its terms are encoded")
            }
        }
        let levels = 25_000;
        let graph = format!(
            "<a:s> <a:p> {}<a:o>{} .\n",
            "<<(<a:s> <a:p> ".repeat(levels),
            ")>>".repeat(levels)
        );
        assert!(graph.len() < LIMITS.max_output_bytes);
        assert_eq!(
            encode(&graph, &NoTerms).unwrap_err(),
            Error::Invalid("CONSTRUCT N-Triples".into())
        );
    }
}
