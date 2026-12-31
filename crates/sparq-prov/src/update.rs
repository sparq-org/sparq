//! **SPARQL UPDATE lineage** (sq-xwdd): capture W3C PROV-O provenance for
//! the data a SPARQL `INSERT … WHERE` / `INSERT DATA` / `DELETE …` operation **changes**
//! in a store.
//!
//! # UPDATE *is* derivation (for the inserts) + invalidation (for the deletes)
//!
//! A SPARQL UPDATE mutates a graph in place. The PROV-O reading of that mutation is
//! two-sided and standard:
//!
//! * the triples it **inserts** are *newly generated* data — a [`prov:Entity`] that
//!   was [`prov:wasGeneratedBy`] the update [`prov:Activity`] and, for an
//!   `INSERT … WHERE`, [`prov:wasDerivedFrom`] the matched source(s);
//! * the triples it **deletes** are *retracted* data — a [`prov:Entity`] the activity
//!   [`prov:wasInvalidatedBy`] (PROV-O's term for "ceased to exist / be valid"). We do
//!   **not** claim deletes are "derived"; retraction is invalidation, not generation.
//!
//! This is the same opt-in, lean-core shape as the CONSTRUCT path (`derive_construct`):
//! nothing in sparq's default build depends on it, and capture is exact — we read the
//! engine's **resolved** [`sparq_engine::UpdateEffect`] log (the concrete per-graph
//! triples that the update asked for) and compare it with each graph as it was before the
//! operation, so the lineage reflects what happened, not a re-evaluation of the (possibly
//! non-deterministic) update text. A triple that was already there is not inserted, and one
//! that was not there is not deleted.
//!
//! # What is and is NOT covered
//!
//! Covered: the data-bearing operations — `INSERT DATA`, `DELETE DATA`,
//! `DELETE/INSERT … WHERE` (incl. `USING`), and `LOAD` (the loaded triples are the
//! resolved inserts). Structural operations — `CLEAR` / `DROP` / `CREATE` — change a
//! graph's *existence/emptiness*, not its triples-as-data, and the engine records them
//! as opaque `UpdateEffect::Clear/Drop/Create` markers without a resolved triple set; we
//! count them as activity kinds but emit **no** per-triple entity for them (there is no
//! sound per-triple derivation to assert). A `CLEAR`/`DROP` that retracts existing data
//! is therefore not enumerated triple-by-triple here — only the explicit `DELETE`
//! retractions are. (This is a deliberate honesty boundary, not an oversight.)
//!
//! [`prov:Entity`]: https://www.w3.org/TR/prov-o/#Entity
//! [`prov:Activity`]: https://www.w3.org/TR/prov-o/#Activity
//! [`prov:wasGeneratedBy`]: https://www.w3.org/TR/prov-o/#wasGeneratedBy
//! [`prov:wasDerivedFrom`]: https://www.w3.org/TR/prov-o/#wasDerivedFrom
//! [`prov:wasInvalidatedBy`]: https://www.w3.org/TR/prov-o/#wasInvalidatedBy

use std::collections::HashSet;
use std::time::SystemTime;

use oxrdf::vocab::rdf;
use oxrdf::{Literal, NamedNode, NamedOrBlankNode, Term, Triple};
use spargebra::term::GraphName;
use spargebra::{GraphUpdateOperation, Update};
use sparq_core::Graph;
use sparq_engine::{QueryBudget, UpdateEffect};

use crate::{datetime_literal, mint, prov, ProvConfig};

/// A completed SPARQL UPDATE, with its W3C PROV-O lineage.
///
/// Produced by [`derive_update`]. The update has **already been applied** to the graph
/// (it is captured from the resolved effect log of the in-place application). The record
/// carries the concrete triples the update **inserted** ([`inserted`](Self::inserted) —
/// the *derived* data) and **deleted** ([`deleted`](Self::deleted) — the *retracted*
/// data); [`prov_graph`](Self::prov_graph) materialises the lineage as PROV-O RDF.
#[derive(Clone, Debug)]
pub struct UpdateDerivation {
    inserted: Vec<Triple>,
    deleted: Vec<Triple>,
    activity: NamedNode,
    /// The generated-result entity (the inserts). Always minted/configured even when the
    /// update inserts nothing, so the activity is still a nameable PROV node.
    entity: NamedNode,
    used: Vec<NamedNode>,
    agent: Option<NamedNode>,
    started: SystemTime,
    ended: SystemTime,
    query: String,
    /// Operation-kind label surfaced on the activity (e.g. `"INSERT DATA"`,
    /// `"DELETE/INSERT WHERE"`, `"SPARQL UPDATE"` for a mixed/multi-op body).
    kind: &'static str,
}

impl UpdateDerivation {
    /// The triples the update **inserted** — the newly *generated* (derived) data.
    ///
    /// An operation inserts a triple if it is in a graph after the operation and was not in
    /// that graph before. A triple that two graphs get is listed twice.
    pub fn inserted(&self) -> &[Triple] {
        &self.inserted
    }

    /// The triples the update **deleted** — the *retracted* (invalidated) data.
    ///
    /// An operation deletes a triple if it was in a graph before the operation and is not in
    /// that graph after. Those that `CLEAR` or `DROP` remove are not listed.
    pub fn deleted(&self) -> &[Triple] {
        &self.deleted
    }

    /// The activity IRI ([`prov:Activity`](https://www.w3.org/TR/prov-o/#Activity)).
    pub fn activity(&self) -> &NamedNode {
        &self.activity
    }

    /// The generated-result entity IRI ([`prov:Entity`](https://www.w3.org/TR/prov-o/#Entity)),
    /// naming the set of inserted triples.
    pub fn entity(&self) -> &NamedNode {
        &self.entity
    }

    /// The configured input-source IRIs, in their original order.
    // sq-cg237
    pub fn used_inputs(&self) -> &[NamedNode] {
        &self.used
    }

    /// Start/end wall-clock instants of the update activity.
    pub fn timing(&self) -> (SystemTime, SystemTime) {
        (self.started, self.ended)
    }

    /// The PROV-O lineage of this update as an RDF graph (a `Vec<Triple>`).
    ///
    /// Emits, for the update activity `A`, the generated entity `E` (the inserts), and
    /// each configured input `Iᵢ`:
    ///
    /// - `A a prov:Activity`, `A rdfs:label "<kind>"`
    /// - `A prov:qualifiedAssociation/prov:hadPlan P`, `P a prov:Plan ; prov:value "<sparql>"`
    /// - `A prov:startedAtTime "…"^^xsd:dateTime`, `A prov:endedAtTime "…"^^xsd:dateTime`
    /// - `E a prov:Entity`, `E prov:wasGeneratedBy A` — **only when the update inserted
    ///   data** (no inserts ⇒ no generated entity, which is the correct PROV reading: a
    ///   pure-delete update generated nothing)
    /// - `A prov:used Iᵢ`, `E prov:wasDerivedFrom Iᵢ` (for each input; the
    ///   `wasDerivedFrom` only when there is an `E`)
    /// - `A prov:wasAssociatedWith G` (if an agent is configured)
    /// - for **deletes**: one fresh blank-node `prov:Entity` per retracted triple,
    ///   `… prov:wasInvalidatedBy A`. Deletes are invalidations, not derivations, so they
    ///   are never `wasGeneratedBy`/`wasDerivedFrom`.
    ///
    /// All IRIs are absolute (deleted-entity nodes are blank), so the graph is valid
    /// PROV-O and round-trips through any RDF parser.
    pub fn prov_graph(&self) -> Vec<Triple> {
        let a = NamedOrBlankNode::NamedNode(self.activity.clone());
        let e = NamedOrBlankNode::NamedNode(self.entity.clone());
        let mut out = crate::plan_record(&self.activity, &self.query, self.agent.as_ref());
        let mut push = |s: NamedOrBlankNode, p: NamedNode, o: Term| {
            out.push(Triple {
                subject: s,
                predicate: p,
                object: o,
            });
        };

        // Activity type, operation label and timing.
        push(
            a.clone(),
            NamedNode::from(rdf::TYPE),
            Term::NamedNode(prov("Activity")),
        );
        push(
            a.clone(),
            NamedNode::new_unchecked("http://www.w3.org/2000/01/rdf-schema#label"),
            Term::Literal(Literal::new_simple_literal(self.kind)),
        );
        push(
            a.clone(),
            prov("startedAtTime"),
            Term::Literal(datetime_literal(self.started)),
        );
        push(
            a.clone(),
            prov("endedAtTime"),
            Term::Literal(datetime_literal(self.ended)),
        );

        if let Some(agent) = &self.agent {
            push(
                a.clone(),
                prov("wasAssociatedWith"),
                Term::NamedNode(agent.clone()),
            );
        }

        // Generated entity (the inserts). A pure-delete update generates nothing, so we
        // only assert the result entity + generation/derivation edges when it inserted.
        if !self.inserted.is_empty() {
            push(
                e.clone(),
                NamedNode::from(rdf::TYPE),
                Term::NamedNode(prov("Entity")),
            );
            push(
                e.clone(),
                prov("wasGeneratedBy"),
                Term::NamedNode(self.activity.clone()),
            );
            for input in &self.used {
                push(
                    e.clone(),
                    prov("wasDerivedFrom"),
                    Term::NamedNode(input.clone()),
                );
            }
        }
        // `prov:used` is on the activity regardless of whether anything was inserted — the
        // activity consulted those inputs (the WHERE/USING dataset) even if no row matched.
        for input in &self.used {
            push(a.clone(), prov("used"), Term::NamedNode(input.clone()));
        }

        // Deleted triples: each retracted triple is an entity the activity invalidated.
        // (The retracted triple's terms are not re-stated — a deleted triple no longer
        // exists in the store, so we name it by a fresh blank-node entity, not by value.)
        for _ in &self.deleted {
            let de = NamedOrBlankNode::BlankNode(oxrdf::BlankNode::default());
            push(
                de.clone(),
                NamedNode::from(rdf::TYPE),
                Term::NamedNode(prov("Entity")),
            );
            push(
                de,
                prov("wasInvalidatedBy"),
                Term::NamedNode(self.activity.clone()),
            );
        }
        out
    }

    /// The PROV-O lineage serialised as N-Triples (also a valid Turtle document).
    pub fn prov_ntriples(&self) -> String {
        sparq_engine::triples_to_ntriples(&self.prov_graph())
    }

    /// The same PROV-O lineage as [`prov_graph`](Self::prov_graph), serialised as
    /// prefix-compacted Turtle.
    ///
    /// sq-ijw35
    pub fn prov_turtle(&self) -> String {
        crate::triples_to_prov_turtle(&self.prov_graph())
    }
}

/// Apply a SPARQL UPDATE to `graph` **in place**, capturing W3C PROV-O lineage for the
/// data it changes.
///
/// The update is evaluated through the engine's effect-capturing in-place path
/// ([`sparq_engine::update_in_place_algebra_capturing`]), so the returned [`UpdateDerivation`]
/// records the **resolved** triples that were actually inserted (the derived data, a
/// `prov:Entity` that `wasGeneratedBy` the activity) and deleted (retracted data, each a
/// `prov:Entity` the activity `wasInvalidatedBy`) — not a re-evaluation of the text.
///
/// On a parse error or a failing non-`SILENT` `LOAD`, `graph` is left in whatever
/// partially-applied state the update reached (identical to
/// [`sparq_engine::update_in_place`]) and no derivation is returned.
///
/// ```
/// use sparq_core::Graph;
/// use sparq_prov::{derive_update, ProvConfig};
/// use oxrdf::NamedNode;
///
/// let mut g = Graph::load_str("@prefix ex: <http://ex/> . ex:a ex:age 30 .", "turtle").unwrap();
/// let cfg = ProvConfig::with_inputs([NamedNode::new_unchecked("http://ex/src")]);
/// let d = derive_update(
///     &mut g,
///     "PREFIX ex: <http://ex/> INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }",
///     cfg,
/// ).unwrap();
/// assert_eq!(d.inserted().len(), 1); // ex:a ex:years 30
/// let lineage = d.prov_graph();      // its PROV-O record
/// ```
pub fn derive_update(
    graph: &mut Graph,
    sparql: &str,
    config: ProvConfig,
) -> Result<UpdateDerivation, String> {
    derive_update_with_budget(graph, sparql, config, &QueryBudget::unlimited())
}

/// [`derive_update`] under a cooperative [`QueryBudget`] (bounds a `… WHERE` whose
/// pattern blows up, exactly as a budgeted `SELECT` is bounded). The limits hold for all
/// operations of the update together.
pub fn derive_update_with_budget(
    graph: &mut Graph,
    sparql: &str,
    config: ProvConfig,
    budget: &QueryBudget,
) -> Result<UpdateDerivation, String> {
    let started = (config.clock)();
    let update = sparq_engine::parse_update_rec2013(sparql)?;
    let kind = kind_label(&update.operations);
    let (inserted, deleted) = apply(graph, update, budget)?;
    let ended = (config.clock)();

    let activity = config
        .activity
        .unwrap_or_else(|| mint("activity", started, ended, sparql));
    let entity = config
        .entity
        .unwrap_or_else(|| mint("entity", started, ended, sparql));

    Ok(UpdateDerivation {
        inserted,
        deleted,
        activity,
        entity,
        used: config.used,
        agent: config.agent,
        started,
        ended,
        query: sparql.to_string(),
        kind,
    })
}

/// The name of a graph, `None` for the default graph, and a triple in it.
type Quad = (Option<Term>, [Term; 3]);

/// Applies the operations one after the other. Returns the triples that they inserted and
/// deleted.
fn apply(
    graph: &mut Graph,
    update: Update,
    budget: &QueryBudget,
) -> Result<(Vec<Triple>, Vec<Triple>), String> {
    let bases: Vec<_> = (0..update.operations.len())
        .map(|index| update.base_of(index).cloned())
        .collect();
    let (mut inserted, mut deleted) = (Vec::new(), Vec::new());
    let mut budget = budget.clone();
    for (operation, base_iri) in update.operations.into_iter().zip(bases) {
        let update = Update {
            base_iri,
            operations: vec![operation],
            operation_bases: Vec::new(),
        };
        let (effects, before) = apply_one(graph, &update, &budget)?;
        if let [GraphUpdateOperation::DeleteInsert { .. }] = update.operations[..] {
            // The limit is one for all operations, but the engine sees only one at a time.
            budget.max_bytes = budget
                .max_bytes
                .map(|max| max.saturating_sub(bytes(&effects)));
        }
        let (inserts, deletes) = partition_effects(effects);
        let after: HashSet<&Quad> = inserts.iter().collect();
        let mut seen = HashSet::new();
        for quad in &inserts {
            if !before.contains(quad) && seen.insert(quad) {
                inserted.extend(terms_to_triple(&quad.1));
            }
        }
        for quad in &deletes {
            if before.contains(quad) && !after.contains(quad) && seen.insert(quad) {
                deleted.extend(terms_to_triple(&quad.1));
            }
        }
    }
    Ok((inserted, deleted))
}

/// Applies an update of one operation. Returns its effects and those of their triples that
/// were in the dataset before.
fn apply_one(
    graph: &mut Graph,
    update: &Update,
    budget: &QueryBudget,
) -> Result<(Vec<UpdateEffect>, HashSet<Quad>), String> {
    if let Some(effects) = sparq_engine::where_update_effects(graph, update, None, budget)? {
        let before = present(graph, quads(&effects))?;
        sparq_engine::apply_effects(graph, &effects)?;
        return Ok((effects, before));
    }
    // Only the document tells which triples a LOAD inserts, so this needs the old graphs.
    let old = match update.operations[..] {
        [GraphUpdateOperation::Load {
            ref destination, ..
        }] => Some(only(graph, destination).map_err(|error| error.to_string())?),
        _ => None,
    };
    let listed = quads_in_text(&update.operations[0]);
    let mut before = present(graph, listed.iter().map(|(name, terms)| (name, terms)))?;
    let effects =
        sparq_engine::update_in_place_algebra_capturing(graph, update, None, None, budget)?;
    if let Some(old) = old {
        before = present(&old, quads(&effects))?;
    }
    Ok((effects, before))
}

/// The default graph and at most one named graph of a dataset. No other graph is opened, so a
/// damaged one does no harm.
fn only(graph: &Graph, name: &GraphName) -> std::io::Result<Graph> {
    let GraphName::NamedNode(name) = name else {
        return Ok(graph.fork_scoped(&[]));
    };
    let name = Term::from(name.clone());
    graph.try_named_graph(&name)?;
    Ok(graph.fork_scoped(&[name]))
}

/// What the engine counts for the triples of a `DELETE` or `INSERT` with a `WHERE`.
fn bytes(effects: &[UpdateEffect]) -> usize {
    fn term_bytes(term: &Term) -> usize {
        let text = match term {
            Term::NamedNode(node) => node.as_str().len(),
            Term::BlankNode(node) => node.as_str().len(),
            Term::Literal(literal) => {
                literal.value().len()
                    + literal.datatype().as_str().len()
                    + literal.language().map_or(0, str::len)
            }
            Term::Triple(_) => term.to_string().len(),
        };
        size_of::<Term>() + text
    }
    quads(effects)
        .flat_map(|(name, terms)| name.iter().chain(terms))
        .map(term_bytes)
        .sum()
}

/// Those of `quads` that are in the dataset.
fn present<'a>(
    graph: &Graph,
    quads: impl Iterator<Item = (&'a Option<Term>, &'a [Term; 3])>,
) -> Result<HashSet<Quad>, String> {
    let mut present = HashSet::new();
    for (name, terms) in quads {
        let graph = match name {
            None => Some(graph),
            Some(name) => graph
                .try_named_graph(name)
                .map_err(|error| error.to_string())?,
        };
        let there = graph.is_some_and(|graph| {
            let ids = terms.each_ref().map(|term| graph.id_of(term));
            matches!(ids, [Some(s), Some(p), Some(o)] if graph.store().contains([s, p, o]))
        });
        if there {
            present.insert((name.clone(), terms.clone()));
        }
    }
    Ok(present)
}

fn quads(effects: &[UpdateEffect]) -> impl Iterator<Item = (&Option<Term>, &[Term; 3])> {
    effects.iter().flat_map(|effect| {
        let (name, inserts, deletes) = match effect {
            UpdateEffect::Delta {
                slot,
                inserts,
                deletes,
            } => (slot, &inserts[..], &deletes[..]),
            _ => (&None, &[][..], &[][..]),
        };
        inserts
            .iter()
            .chain(deletes)
            .map(move |terms| (name, terms))
    })
}

/// The triples of an `INSERT DATA` or `DELETE DATA`. The engine gives the blank nodes of an
/// `INSERT DATA` new names, so whether a triple with the old name is there makes no difference.
fn quads_in_text(operation: &GraphUpdateOperation) -> Vec<Quad> {
    let quad = |name: &GraphName, triple: Triple| {
        let name = match name {
            GraphName::DefaultGraph => None,
            GraphName::NamedNode(name) => Some(Term::from(name.clone())),
        };
        let terms = [
            triple.subject.into(),
            triple.predicate.into(),
            triple.object,
        ];
        (name, terms)
    };
    match operation {
        GraphUpdateOperation::InsertData { data } => data
            .iter()
            .cloned()
            .map(|q| quad(&q.graph_name, Triple::new(q.subject, q.predicate, q.object)))
            .collect(),
        GraphUpdateOperation::DeleteData { data } => data
            .iter()
            .cloned()
            .map(|q| quad(&q.graph_name, Triple::new(q.subject, q.predicate, q.object)))
            .collect(),
        _ => Vec::new(),
    }
}

/// Splits the resolved effect log into the triples to insert and those to delete, in the order
/// of the log. Structural effects (CLEAR/DROP/CREATE) carry no resolved triples, so they
/// contribute nothing here (see the module docs).
fn partition_effects(effects: Vec<UpdateEffect>) -> (Vec<Quad>, Vec<Quad>) {
    let (mut inserted, mut deleted) = (Vec::new(), Vec::new());
    for effect in effects {
        if let UpdateEffect::Delta {
            slot,
            inserts,
            deletes,
        } = effect
        {
            inserted.extend(inserts.into_iter().map(|terms| (slot.clone(), terms)));
            deleted.extend(deletes.into_iter().map(|terms| (slot.clone(), terms)));
        }
    }
    (inserted, deleted)
}

/// A resolved `[subject, predicate, object]` term-triple → an `oxrdf::Triple`.
///
/// In well-formed RDF the subject is a NamedNode or BlankNode and the predicate a
/// NamedNode; the engine only ever produces such triples for the data operations (the
/// SPARQL grammar forbids a literal/triple-term subject or a non-IRI predicate). A
/// malformed shape is skipped rather than panicking — defensive, never expected.
fn terms_to_triple(terms: &[Term; 3]) -> Option<Triple> {
    let subject = match &terms[0] {
        Term::NamedNode(n) => NamedOrBlankNode::NamedNode(n.clone()),
        Term::BlankNode(b) => NamedOrBlankNode::BlankNode(b.clone()),
        _ => return None,
    };
    let predicate = match &terms[1] {
        Term::NamedNode(n) => n.clone(),
        _ => return None,
    };
    Some(Triple {
        subject,
        predicate,
        object: terms[2].clone(),
    })
}

fn kind_label(operations: &[spargebra::GraphUpdateOperation]) -> &'static str {
    use spargebra::GraphUpdateOperation::*;
    match operations {
        [InsertData { .. }] => "INSERT DATA",
        [DeleteData { .. }] => "DELETE DATA",
        [op @ DeleteInsert { .. }] if !op.is_graph_copy() => "DELETE/INSERT WHERE",
        [Load { .. }] => "LOAD",
        _ => "SPARQL UPDATE",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::vocab::xsd;
    use std::collections::HashSet;
    use std::time::{Duration, UNIX_EPOCH};

    const DATA: &str = r#"
        @prefix ex: <http://ex/> .
        ex:alice ex:age 30 ; ex:name "Alice" .
        ex:bob   ex:age 25 ; ex:name "Bob" .
    "#;

    fn g() -> Graph {
        Graph::load_str(DATA, "turtle").unwrap()
    }

    fn fixed_clock() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_700_000_000)
    }

    fn cfg() -> ProvConfig {
        ProvConfig {
            clock: fixed_clock,
            used: vec![NamedNode::new_unchecked("http://ex/source-graph")],
            ..ProvConfig::default()
        }
    }

    fn line(t: &Triple) -> String {
        format!("{} {} {} .", t.subject, t.predicate, t.object)
    }

    fn lines(d: &UpdateDerivation) -> HashSet<String> {
        d.prov_graph().iter().map(line).collect()
    }

    #[test]
    fn kind_label_ignores_a_trailing_prologue() {
        let body = "INSERT DATA { <urn:s> <urn:p> 1 } ; PREFIX x: <urn:x:>";
        for (tail, label) in [
            ("", "INSERT DATA"),
            (" # next\nbase <http://e/>", "INSERT DATA"),
            (" CLEAR ALL", "SPARQL UPDATE"),
        ] {
            let parsed = sparq_engine::parse_update_rec2013(&format!("{body}{tail}")).unwrap();
            assert_eq!(kind_label(&parsed.operations), label);
        }
    }

    #[test]
    fn insert_where_records_generation_and_derivation() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }",
            cfg(),
        )
        .unwrap();

        // The derived data: one renamed triple per matched subject; nothing retracted.
        assert_eq!(d.inserted().len(), 2);
        assert!(d.deleted().is_empty());
    }

    /// sq-cg237: the direct accessor exposes the configured input and agrees
    /// with the update activity's materialised `prov:used` edge.
    #[test]
    fn update_used_inputs_are_exposed_and_materialised() {
        let source = NamedNode::new_unchecked("http://ex/update-source");
        let mut graph = g();
        let derivation = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }",
            ProvConfig::with_inputs([source.clone()]),
        )
        .unwrap();

        assert_eq!(derivation.used_inputs(), std::slice::from_ref(&source));
        assert_eq!(derivation.used_inputs().len(), 1);

        let activity = NamedOrBlankNode::NamedNode(derivation.activity().clone());
        assert!(derivation.prov_graph().iter().any(|triple| {
            triple.subject == activity
                && triple.predicate.as_str() == "http://www.w3.org/ns/prov#used"
                && triple.object == Term::NamedNode(source.clone())
        }));
    }

    #[test]
    fn insert_where_is_applied_in_place() {
        let mut graph = g();
        derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }",
            cfg(),
        )
        .unwrap();
        // The store now contains the inserted triples.
        let n = sparq_engine::construct(
            &graph,
            "PREFIX ex: <http://ex/> CONSTRUCT { ?s ex:years ?a } WHERE { ?s ex:years ?a }",
        )
        .unwrap();
        assert_eq!(n.len(), 2);
    }

    #[test]
    fn insert_where_emits_core_prov_shape() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }",
            cfg(),
        )
        .unwrap();

        let ls = lines(&d);
        let a = d.activity().as_str();
        let e = d.entity().as_str();

        assert!(ls.contains(&format!(
            "<{a}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/prov#Activity> ."
        )));
        assert!(ls.contains(&format!(
            "<{e}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/prov#Entity> ."
        )));
        assert!(ls.contains(&format!(
            "<{e}> <http://www.w3.org/ns/prov#wasGeneratedBy> <{a}> ."
        )));
        assert!(ls.contains(&format!(
            "<{a}> <http://www.w3.org/ns/prov#used> <http://ex/source-graph> ."
        )));
        assert!(ls.contains(&format!(
            "<{e}> <http://www.w3.org/ns/prov#wasDerivedFrom> <http://ex/source-graph> ."
        )));
        // The activity is labelled with the operation kind.
        assert!(ls.contains(&format!(
            "<{a}> <http://www.w3.org/2000/01/rdf-schema#label> \"DELETE/INSERT WHERE\" ."
        )));
        // Timing: the fixed clock = 2023-11-14T22:13:20Z, typed xsd:dateTime.
        assert!(ls.contains(&format!(
            "<{a}> <http://www.w3.org/ns/prov#startedAtTime> \"2023-11-14T22:13:20Z\"^^<{}> .",
            xsd::DATE_TIME.as_str()
        )));
        assert!(ls.iter().any(|l| l.contains("#endedAtTime>")));
    }

    #[test]
    fn insert_data_is_a_generation_with_no_where_match() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> INSERT DATA { ex:carol ex:age 40 }",
            cfg(),
        )
        .unwrap();
        assert_eq!(d.inserted().len(), 1);
        assert!(d.deleted().is_empty());
        let ls = lines(&d);
        let a = d.activity().as_str();
        // The kind label distinguishes INSERT DATA from INSERT...WHERE.
        assert!(ls.contains(&format!(
            "<{a}> <http://www.w3.org/2000/01/rdf-schema#label> \"INSERT DATA\" ."
        )));
        // Still has a generated entity.
        assert!(ls.iter().any(|l| l.contains("#wasGeneratedBy>")));
    }

    #[test]
    fn delete_insert_where_records_both_sides() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> \
             DELETE { ?s ex:age ?a } INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }",
            cfg(),
        )
        .unwrap();
        assert_eq!(d.inserted().len(), 2, "two ex:years inserts");
        assert_eq!(d.deleted().len(), 2, "two ex:age deletes");

        let ls = lines(&d);
        let a = d.activity().as_str();
        // Each delete is an entity the activity INVALIDATED — never generated/derived.
        let inval: Vec<_> = ls
            .iter()
            .filter(|l| l.contains("#wasInvalidatedBy>"))
            .collect();
        assert_eq!(inval.len(), 2, "one wasInvalidatedBy per deleted triple");
        assert!(inval.iter().all(|l| l.ends_with(&format!("<{a}> ."))));
        // No invalidated entity is also derived-from.
        assert!(ls
            .iter()
            .all(|l| { !(l.contains("#wasInvalidatedBy>") && l.contains("#wasDerivedFrom>")) }));
    }

    #[test]
    fn pure_delete_generates_nothing() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> DELETE { ?s ex:name ?n } WHERE { ?s ex:name ?n }",
            cfg(),
        )
        .unwrap();
        assert!(d.inserted().is_empty());
        assert_eq!(d.deleted().len(), 2);

        let ls = lines(&d);
        // A pure-delete update GENERATED nothing: no result-entity type, no
        // wasGeneratedBy, no wasDerivedFrom.
        assert!(ls.iter().all(|l| !l.contains("#wasGeneratedBy>")));
        assert!(ls.iter().all(|l| !l.contains("#wasDerivedFrom>")));
        // ...but the activity still records `used` (it consulted the inputs).
        assert!(ls.iter().any(|l| l.contains("#used>")));
        // ...and each retracted triple is invalidated.
        assert_eq!(
            ls.iter()
                .filter(|l| l.contains("#wasInvalidatedBy>"))
                .count(),
            2
        );
    }

    #[test]
    fn prov_graph_is_valid_rdf_and_round_trips() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> \
             DELETE { ?s ex:age ?a } INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }",
            cfg(),
        )
        .unwrap();
        let nt = d.prov_ntriples();
        let reloaded = Graph::load_str(&nt, "turtle").expect("PROV-O output must be valid RDF");
        assert_eq!(reloaded.len(), d.prov_graph().len());

        use oxttl::NTriplesParser;
        let parsed: Vec<_> = NTriplesParser::new()
            .for_reader(nt.as_bytes())
            .collect::<Result<_, _>>()
            .expect("emitted lineage must be well-formed N-Triples");
        assert_eq!(parsed.len(), d.prov_graph().len());
    }

    /// sq-ijw35: the UpdateDerivation Turtle method preserves every
    /// provenance triple, and the inserted-result entity uses the registered prefix.
    #[test]
    fn prov_turtle_round_trips_the_exact_update_graph() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }",
            cfg(),
        )
        .unwrap();

        let turtle = d.prov_turtle();
        assert!(
            turtle.contains("prov:Entity"),
            "expected the prefix-compacted result entity in {turtle}"
        );

        let parsed: Vec<_> = oxttl::TurtleParser::new()
            .for_slice(turtle.as_bytes())
            .collect::<Result<_, _>>()
            .expect("emitted lineage must be well-formed Turtle");
        let expected = d.prov_graph();
        assert_eq!(parsed.len(), expected.len());
        assert_eq!(
            parsed.into_iter().collect::<HashSet<_>>(),
            expected.into_iter().collect::<HashSet<_>>()
        );
    }

    #[test]
    fn explicit_iris_and_agent_are_honoured() {
        let mut graph = g();
        let activity = NamedNode::new_unchecked("http://ex/act/1");
        let entity = NamedNode::new_unchecked("http://ex/result/1");
        let agent = NamedNode::new_unchecked("http://ex/service");
        let config = ProvConfig {
            activity: Some(activity.clone()),
            entity: Some(entity.clone()),
            agent: Some(agent.clone()),
            used: vec![NamedNode::new_unchecked("http://ex/g")],
            clock: fixed_clock,
        };
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }",
            config,
        )
        .unwrap();
        assert_eq!(d.activity(), &activity);
        assert_eq!(d.entity(), &entity);
        assert!(lines(&d).contains(
            "<http://ex/act/1> <http://www.w3.org/ns/prov#wasAssociatedWith> <http://ex/service> ."
        ));
    }

    #[test]
    fn minted_iris_are_stable_for_the_same_update() {
        let q = "PREFIX ex: <http://ex/> INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }";
        let a = derive_update(&mut g(), q, cfg()).unwrap();
        let b = derive_update(&mut g(), q, cfg()).unwrap();
        assert_eq!(a.activity(), b.activity());
        assert_eq!(a.entity(), b.entity());
        let c = derive_update(
            &mut g(),
            "PREFIX ex: <http://ex/> INSERT DATA { <http://ex/x> <http://ex/p> 1 }",
            cfg(),
        )
        .unwrap();
        assert_ne!(a.activity(), c.activity());
    }

    #[test]
    fn rejects_query_text_not_an_update() {
        // A SELECT is not a valid UPDATE — the engine's parser rejects it.
        assert!(derive_update(&mut g(), "SELECT * WHERE { ?s ?p ?o }", cfg()).is_err());
    }

    #[test]
    fn labels_follow_parsed_operations() {
        for (text, label) in [
            ("INSERT DATA { <urn:s> <urn:p> 1 } # a; b", "INSERT DATA"),
            (
                "DELETE WHERE {} ; # trailing comment",
                "DELETE/INSERT WHERE",
            ),
            (
                "INSERT {} WHERE { FILTER(1 < 2) } ; CLEAR DEFAULT",
                "SPARQL UPDATE",
            ),
            ("ADD DEFAULT TO <urn:g>", "SPARQL UPDATE"),
            // A copy onto itself is no operation.
            (
                "INSERT DATA { <urn:s> <urn:p> 1 } ; ADD DEFAULT TO DEFAULT",
                "INSERT DATA",
            ),
        ] {
            let derivation = derive_update(&mut Graph::new(), text, cfg()).unwrap();
            assert_eq!(derivation.kind, label, "{text}");
        }
    }

    #[test]
    fn kind_label_classifies_operations() {
        for (text, label) in [
            (
                "BASE <http://e/> INSERT DATA { <s> <p> 'a; b' } ;",
                "INSERT DATA",
            ),
            (
                "PREFIX x: <urn:x:> DELETE DATA { x:s x:p 1 }",
                "DELETE DATA",
            ),
            ("DELETE WHERE { ?s ?p ?o }", "DELETE/INSERT WHERE"),
            ("INSERT {} WHERE {}", "DELETE/INSERT WHERE"),
            (
                "WITH <urn:g> DELETE { ?s ?p ?o } WHERE { ?s ?p ?o }",
                "DELETE/INSERT WHERE",
            ),
            (
                "INSERT { ?s <urn:p> 1 ; <urn:q> 2 } USING <urn:g> WHERE { ?s ?p ?o }",
                "DELETE/INSERT WHERE",
            ),
            ("LOAD <http://ex/doc>", "LOAD"),
            ("CLEAR DEFAULT", "SPARQL UPDATE"),
            ("CREATE GRAPH <urn:g>", "SPARQL UPDATE"),
            ("DROP GRAPH <urn:g>", "SPARQL UPDATE"),
            ("COPY DEFAULT TO <urn:g>", "SPARQL UPDATE"),
            ("MOVE DEFAULT TO <urn:g>", "SPARQL UPDATE"),
            ("ADD DEFAULT TO DEFAULT", "SPARQL UPDATE"),
            (
                "INSERT DATA { <urn:a;b> <urn:p> 'a; b' } ; DROP DEFAULT",
                "SPARQL UPDATE",
            ),
        ] {
            let update = sparq_engine::parse_update_rec2013(text).unwrap();
            assert_eq!(kind_label(&update.operations), label, "{text}");
        }
    }

    #[test]
    fn empty_inputs_omit_used_and_derived_edges() {
        let config = ProvConfig {
            clock: fixed_clock,
            ..ProvConfig::default()
        };
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }",
            config,
        )
        .unwrap();
        let prov = d.prov_graph();
        assert!(prov
            .iter()
            .all(|t| t.predicate.as_str() != "http://www.w3.org/ns/prov#used"));
        assert!(prov
            .iter()
            .all(|t| t.predicate.as_str() != "http://www.w3.org/ns/prov#wasDerivedFrom"));
        // The generation edge survives (there were inserts).
        assert!(prov
            .iter()
            .any(|t| t.predicate.as_str() == "http://www.w3.org/ns/prov#wasGeneratedBy"));
    }

    // ── sq-bif.4: UPDATE-lineage correctness-suite additions — uncovered branches in
    // the effect partitioning, kind classification, and edge cases. ────────

    /// `UpdateDerivation::timing()` reports the captured activity window; under a fixed
    /// clock the start equals the end and both equal the configured instant.
    #[test]
    fn update_timing_reports_the_captured_instants() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }",
            cfg(),
        )
        .unwrap();
        let (started, ended) = d.timing();
        assert_eq!(started, fixed_clock());
        assert_eq!(ended, fixed_clock());
        assert!(ended >= started);
    }

    /// PROV: a generated entity "did not exist before generation". So an `INSERT DATA` of a
    /// triple that is already there generates nothing, but is still an activity.
    #[test]
    fn insert_data_of_a_present_triple_generates_nothing() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            // ex:alice ex:age 30 is already in DATA.
            "PREFIX ex: <http://ex/> INSERT DATA { ex:alice ex:age 30 }",
            cfg(),
        )
        .unwrap();
        assert!(d.inserted().is_empty());
        assert!(d.deleted().is_empty());
        let ls = lines(&d);
        assert!(!ls.iter().any(|l| l.contains("#wasGeneratedBy>")));
        assert!(ls.contains(&format!(
            "<{}> <http://www.w3.org/2000/01/rdf-schema#label> \"INSERT DATA\" .",
            d.activity().as_str()
        )));
    }

    /// Only what existed can be invalidated. So a `DELETE DATA` of a triple that is not there
    /// invalidates nothing, but is still an activity.
    #[test]
    fn delete_data_of_an_absent_triple_invalidates_nothing() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> DELETE DATA { ex:nobody ex:age 99 }",
            cfg(),
        )
        .unwrap();
        assert!(d.deleted().is_empty());
        assert!(d.inserted().is_empty());
        let ls = lines(&d);
        assert!(!ls.iter().any(|l| l.contains("#wasInvalidatedBy>")));
        assert!(ls.contains(&format!(
            "<{}> <http://www.w3.org/2000/01/rdf-schema#label> \"DELETE DATA\" .",
            d.activity().as_str()
        )));
    }

    /// A `DELETE … WHERE` whose pattern matches nothing genuinely commits no delta, so the
    /// engine records no `Delta` effect: the derivation retracts nothing and emits no
    /// invalidation entity (a true no-op retraction — the correct PROV reading).
    #[test]
    fn delete_where_no_match_is_a_noop() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> DELETE { ?s ex:age ?a } WHERE { ?s ex:nonexistent ?a }",
            cfg(),
        )
        .unwrap();
        assert!(d.inserted().is_empty());
        assert!(d.deleted().is_empty(), "no WHERE match ⇒ no retraction");
        let ls = lines(&d);
        assert!(ls.iter().all(|l| !l.contains("#wasInvalidatedBy>")));
        assert!(ls.iter().all(|l| !l.contains("#wasGeneratedBy>")));
        // The activity still ran and consulted its inputs.
        assert!(ls.iter().any(|l| l.contains("#used>")));
    }

    /// `DELETE DATA` of present triples is a pure invalidation — each retracted triple is
    /// a fresh blank-node `prov:Entity` `wasInvalidatedBy` the activity, never generated.
    #[test]
    fn delete_data_invalidates_each_present_triple() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> DELETE DATA { ex:alice ex:age 30 . ex:bob ex:age 25 }",
            cfg(),
        )
        .unwrap();
        assert_eq!(d.deleted().len(), 2);
        assert!(d.inserted().is_empty());
        let ls = lines(&d);
        let inval = ls.iter().filter(|l| l.contains("#wasInvalidatedBy>")).count();
        assert_eq!(inval, 2, "one invalidation entity per deleted triple");
        // Each invalidated entity is a fresh blank node (no IRI subject for retracted
        // triples — they no longer exist to be named by value).
        assert!(ls
            .iter()
            .filter(|l| l.contains("#wasInvalidatedBy>"))
            .all(|l| l.starts_with("_:")));
        // A pure delete generates nothing.
        assert!(ls.iter().all(|l| !l.contains("#wasGeneratedBy>")));
    }

    /// Structural ops (`CLEAR`/`DROP`/`CREATE`) carry no resolved triple set, so the
    /// derivation enumerates no inserts/deletes and emits no per-triple entity — the
    /// deliberate honesty boundary documented in the module. They still parse + apply.
    #[test]
    fn structural_ops_emit_no_per_triple_entity() {
        for op in [
            "CLEAR DEFAULT",
            "DROP SILENT DEFAULT",
            "CREATE SILENT GRAPH <http://ex/g>",
        ] {
            let mut graph = g();
            let d = derive_update(&mut graph, op, cfg()).unwrap();
            assert!(d.inserted().is_empty(), "{} inserts nothing", op);
            assert!(d.deleted().is_empty(), "{} enumerates no deletes", op);
            let ls = lines(&d);
            // No generated entity, no per-triple invalidation entity.
            assert!(
                ls.iter().all(|l| !l.contains("#wasGeneratedBy>")),
                "{} must not generate an entity",
                op
            );
            assert!(
                ls.iter().all(|l| !l.contains("#wasInvalidatedBy>")),
                "{} must not enumerate invalidations",
                op
            );
            // …but it IS recorded as an activity (kind label "SPARQL UPDATE").
            assert!(ls.iter().any(|l| l.contains("#Activity>")));
        }
    }

    /// The emitted lineage of a pure-delete update is well-formed RDF with blank-node
    /// invalidation entities, and round-trips through both the loader and an independent
    /// N-Triples parser.
    #[test]
    fn pure_delete_lineage_round_trips() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> DELETE { ?s ex:name ?n } WHERE { ?s ex:name ?n }",
            cfg(),
        )
        .unwrap();
        let nt = d.prov_ntriples();
        let reloaded = Graph::load_str(&nt, "turtle").expect("PROV-O must be valid RDF");
        assert_eq!(reloaded.len(), d.prov_graph().len());
        use oxttl::NTriplesParser;
        let parsed: Vec<_> = NTriplesParser::new()
            .for_reader(nt.as_bytes())
            .collect::<Result<_, _>>()
            .expect("well-formed N-Triples");
        assert_eq!(parsed.len(), d.prov_graph().len());
    }

    /// `terms_to_triple` defensively rejects a malformed resolved triple — a literal or
    /// blank-node *predicate*, or a literal *subject* — by skipping it (returning `None`)
    /// rather than panicking. The SPARQL grammar never produces these, but the converter
    /// is the boundary, so the guard is exercised directly.
    #[test]
    fn terms_to_triple_skips_malformed_shapes() {
        use oxrdf::{BlankNode, Literal, NamedNode as NN};
        let iri = || Term::NamedNode(NN::new_unchecked("http://ex/p"));
        let lit = || Term::Literal(Literal::new_simple_literal("x"));
        let blank = || Term::BlankNode(BlankNode::default());

        // Well-formed: IRI subject, IRI predicate, any object.
        assert!(terms_to_triple(&[iri(), iri(), lit()]).is_some());
        // Well-formed: blank-node subject.
        assert!(terms_to_triple(&[blank(), iri(), iri()]).is_some());
        // Malformed: literal subject ⇒ skipped.
        assert!(terms_to_triple(&[lit(), iri(), iri()]).is_none());
        // Malformed: literal predicate ⇒ skipped.
        assert!(terms_to_triple(&[iri(), lit(), iri()]).is_none());
        // Malformed: blank-node predicate ⇒ skipped.
        assert!(terms_to_triple(&[iri(), blank(), iri()]).is_none());
    }

    /// `partition_effects` splits a `Delta` effect log into inserts / deletes preserving
    /// capture order. Built from a `Delta` (the only externally-expressible variant — its
    /// fields erase to `Option<Term>` + `[Term; 3]`), so the converter is exercised on a
    /// hand-built log; the structural-marker skip path is covered by the real-engine
    /// `structural_ops_emit_no_per_triple_entity` test.
    #[test]
    fn partition_effects_splits_and_preserves_order() {
        use oxrdf::NamedNode as NN;
        let term = |s: &str| Term::NamedNode(NN::new_unchecked(s));
        let t = |o: &str| [term("http://ex/s"), term("http://ex/p"), term(o)];
        let effects = vec![UpdateEffect::Delta {
            slot: None, // default graph
            inserts: vec![t("http://ex/a"), t("http://ex/b")],
            deletes: vec![t("http://ex/c")],
        }];
        let (inserted, deleted) = partition_effects(effects);
        let in_default = |o: &str| (None, t(o));
        assert_eq!(
            inserted,
            [in_default("http://ex/a"), in_default("http://ex/b")]
        );
        assert_eq!(deleted, [in_default("http://ex/c")]);
    }

    /// `UpdateDerivation::prov_graph()` for an INSERT…WHERE update (inserts non-empty,
    /// 1 used input, no agent) must emit exactly 13 triples across the activity,
    /// association, plan, generated entity and input.
    /// Pinning the count kills mutations that drop any single `push()` call.
    #[test]
    fn insert_where_prov_graph_exact_triple_count() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }",
            cfg(),
        )
        .unwrap();
        // 4 activity + 5 plan and association + 3 entity (inserts non-empty) + 1 used = 13
        assert_eq!(
            d.prov_graph().len(),
            13,
            "INSERT WHERE with 1 input emits 13 prov triples"
        );
    }

    /// For a pure-DELETE update (2 deleted triples, 1 used input, no agent), the exact
    /// count is: 4 activity + 5 plan and association + 0 entity (inserts empty) + 1 used + 4 invalidation
    /// (2 × entity-type + wasInvalidatedBy) = 14. sq-qcnn.39
    #[test]
    fn pure_delete_prov_graph_exact_triple_count() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> DELETE { ?s ex:name ?n } WHERE { ?s ex:name ?n }",
            cfg(),
        )
        .unwrap();
        assert_eq!(d.deleted().len(), 2, "two name triples deleted");
        // 4 activity + 5 plan and association + 1 used + 4 invalidation (2 × rdf:type + wasInvalidatedBy) = 14
        assert_eq!(
            d.prov_graph().len(),
            14,
            "pure DELETE with 2 deletes + 1 input emits 14 prov triples"
        );
    }

    /// For a DELETE/INSERT WHERE (2 inserts, 2 deletes, 1 used input), the exact count
    /// is: 4 activity + 5 plan and association + 3 entity + 1 used + 4 invalidation = 17. sq-qcnn.39
    #[test]
    fn delete_insert_prov_graph_exact_triple_count() {
        let mut graph = g();
        let d = derive_update(
            &mut graph,
            "PREFIX ex: <http://ex/> \
             DELETE { ?s ex:age ?a } INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }",
            cfg(),
        )
        .unwrap();
        assert_eq!(d.inserted().len(), 2, "two inserts");
        assert_eq!(d.deleted().len(), 2, "two deletes");
        // 4 activity + 5 plan and association + 3 entity (wasGeneratedBy + type + wasDerivedFrom×1)
        // + 1 used + 4 invalidation = 17
        assert_eq!(
            d.prov_graph().len(),
            17,
            "DELETE/INSERT WHERE with 2 inserts + 2 deletes + 1 input emits 17 prov triples"
        );
    }

    #[test]
    fn update_prov_graph_contains_query_recipe() {
        let q = "PREFIX ex: <http://ex/> INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }";
        let mut graph = g();
        let d = derive_update(&mut graph, q, cfg()).unwrap();
        crate::tests::assert_plan(&d.prov_ntriples(), d.activity(), q);
    }

    /// Pins the exact minted activity and entity IRIs for a known UPDATE derivation
    /// (fixed clock + fixed query text). The IRI is:
    ///   `urn:sparq:prov:{role}:{s_nanos:x}-{e_nanos:x}-{fnv1a(query):016x}`
    /// where s_nanos = e_nanos = 1_700_000_000 * 1_000_000_000 = 0x17979cfe362a0000
    /// and fnv1a("PREFIX ex: <http://ex/> INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }")
    /// = 0x5125ddbf0b0c39fd.
    /// This kills any arithmetic mutation in `mint()` that alters the FNV-1a output,
    /// exercising the UPDATE call path specifically. sq-qcnn.39
    #[test]
    fn minted_iri_for_update_has_exact_known_value() {
        let q = "PREFIX ex: <http://ex/> INSERT { ?s ex:years ?a } WHERE { ?s ex:age ?a }";
        let d = derive_update(&mut g(), q, cfg()).unwrap();
        assert_eq!(
            d.activity().as_str(),
            "urn:sparq:prov:activity:17979cfe362a0000-17979cfe362a0000-5125ddbf0b0c39fd",
            "activity IRI must match FNV-1a XOR hash of the update text + fixed-clock nanos"
        );
        assert_eq!(
            d.entity().as_str(),
            "urn:sparq:prov:entity:17979cfe362a0000-17979cfe362a0000-5125ddbf0b0c39fd",
            "entity IRI must match FNV-1a XOR hash of the update text + fixed-clock nanos"
        );
    }
}
