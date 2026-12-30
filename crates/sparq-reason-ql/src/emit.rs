//! Map gated queries to DL-Lite atoms and back. Each disjunct restores its
//! answer columns before the branch's VALUES and FILTER read them. A generated
//! existential must avoid even those projected names that disappeared from the body.
//! An inverse or range rewrite can require an explicit RDF subject check.

#![cfg(feature = "experimental")]

use crate::cq::{ConjunctiveQuery, CqError, ValuesBlock};
use crate::dllite::{rdf_type_iri, Role};
use crate::perfectref::{Atom, Cq, Literal, Term};
use rustc_hash::{FxHashMap, FxHashSet};
use spargebra::algebra::{Expression, Function, GraphPattern};
use spargebra::term::{
    GroundTerm, NamedNode, NamedNodePattern, TermPattern, TriplePattern, Variable,
};

/// Use a fresh id per blank node label so shared occurrences remain joins.
pub fn cq_to_atoms(cq: &ConjunctiveQuery) -> Result<Option<Cq>, CqError> {
    let rdf_type = rdf_type_iri();
    let mut atoms = Vec::with_capacity(cq.atoms.len());
    let mut bnode_ids: FxHashMap<String, u32> = FxHashMap::default();
    let mut next_bnode_id: u32 = 0;
    for tp in &cq.atoms {
        let pred = match &tp.predicate {
            NamedNodePattern::NamedNode(n) => n.clone(),
            // The gate already rejects variable predicates; keep the arm total/honest.
            NamedNodePattern::Variable(_) => {
                return Err(CqError::OutOfScope(
                    "variable predicate is not a DL-Lite atom".into(),
                ))
            }
        };
        if pred == rdf_type {
            // Class atom: subject is the arg, object must be a NAMED class.
            let arg = term_pattern_to_term_with_bnode(
                &tp.subject,
                &mut bnode_ids,
                &mut next_bnode_id,
            )?;
            let class = match &tp.object {
                TermPattern::NamedNode(c) => c.as_str().to_string(),
                // Defence in depth: `rdf:type _:b` is rejected — a blank node is not a named
                // class. This cannot be a distinguished existential in the class position.
                // sq-pbz04.3.6
                TermPattern::BlankNode(_) => {
                    return Err(CqError::OutOfScope(
                        "rdf:type object is a blank node, not a named class \
                         (fail-closed sq-pbz04.3.6: blank-node class names are not DL-Lite)"
                            .into(),
                    ))
                }
                _ => {
                    return Err(CqError::OutOfScope(
                        "rdf:type object must be a named class for DL-Lite rewriting".into(),
                    ))
                }
            };
            atoms.push(Atom::Class { class, arg });
        } else {
            // Role atom: subject + object are terms, predicate is the role IRI.
            // B2: literals are now permitted in object position. sq-pbz04.3.1
            // sq-pbz04.3.6: blank nodes in subject/object positions are now existentials.
            let s = term_pattern_to_term_with_bnode(
                &tp.subject,
                &mut bnode_ids,
                &mut next_bnode_id,
            )?;
            let o = term_pattern_to_term_with_bnode(
                &tp.object,
                &mut bnode_ids,
                &mut next_bnode_id,
            )?;
            atoms.push(Atom::Role {
                role: Role::named(pred.as_str()),
                s,
                o,
            });
        }
    }
    let answer = cq.distinguished.iter().map(|v| v.as_str().to_string()).collect();
    let mut subjects = Vec::new();
    for term in &cq.thing_subjects {
        subjects.push(term_pattern_to_term_with_bnode(
            term,
            &mut bnode_ids,
            &mut next_bnode_id,
        )?);
    }
    // Inverse paths can put a literal constant in subject position.
    if subjects
        .iter()
        .chain(atoms.iter().map(Atom::subject))
        .any(|t| matches!(t, Term::Lit(_)))
    {
        return Ok(None);
    }
    Ok(Some(Cq::with_subjects(atoms, answer, subjects)))
}

fn term_pattern_to_term_with_bnode(
    t: &TermPattern,
    bnode_ids: &mut FxHashMap<String, u32>,
    next_id: &mut u32,
) -> Result<Term, CqError> {
    match t {
        TermPattern::Variable(v) => Ok(Term::Var(v.as_str().to_string())),
        TermPattern::NamedNode(n) => Ok(Term::Const(n.as_str().to_string())),
        TermPattern::BlankNode(b) => {
            let label = b.as_str().to_string();
            let id = *bnode_ids.entry(label).or_insert_with(|| {
                let id = *next_id;
                *next_id += 1;
                id
            });
            Ok(Term::Unbound(id))
        }
        TermPattern::Literal(lit) => Ok(Term::Lit(Literal(lit.clone()))),
        TermPattern::Triple(_) => Err(CqError::OutOfScope(
            "RDF-star quoted-triple term is out of DL-Lite scope".into(),
        )),
    }
}

/// Keep the UNION tree shallow even for a large rewriting. The empty union
/// has no solutions, whereas an empty BGP has one (the empty binding).
fn union(mut parts: Vec<GraphPattern>) -> GraphPattern {
    match parts.len() {
        0 => GraphPattern::Values {
            variables: Vec::new(),
            bindings: Vec::new(),
        },
        1 => parts.pop().unwrap(),
        n => {
            let right = parts.split_off(n / 2);
            GraphPattern::Union {
                left: Box::new(union(parts)),
                right: Box::new(union(right)),
            }
        }
    }
}

fn ucq_to_pattern(ucq: Vec<Cq>, cq: &ConjunctiveQuery) -> GraphPattern {
    let base = union(ucq.iter().map(cq_to_pattern).collect());
    let with_values = apply_values_blocks(base, &cq.values_blocks);
    apply_filter_exprs(with_values, &cq.filter_exprs)
}

pub fn ucq_to_pattern_per_branch(branches: Vec<(Vec<Cq>, &ConjunctiveQuery)>) -> GraphPattern {
    union(
        branches
            .into_iter()
            .filter(|(disjuncts, _)| !disjuncts.is_empty())
            .map(|(disjuncts, cq)| ucq_to_pattern(disjuncts, cq))
            .collect(),
    )
}

/// Wrap `body` in `Join { body, Values { variables, bindings } }` for each VALUES block.
/// SPARQL VALUES as a join pattern is the standard way to inject constant bindings.
fn apply_values_blocks(body: GraphPattern, blocks: &[ValuesBlock]) -> GraphPattern {
    blocks.iter().fold(body, |acc, vb| {
        // Convert `Vec<Vec<GroundTerm>>` back to `Vec<Vec<Option<GroundTerm>>>` as spargebra expects.
        let bindings: Vec<Vec<Option<GroundTerm>>> = vb.bindings.iter()
            .map(|row| row.iter().map(|gt| Some(gt.clone())).collect())
            .collect();
        GraphPattern::Join {
            left: Box::new(acc),
            right: Box::new(GraphPattern::Values {
                variables: vb.variables.clone(),
                bindings,
            }),
        }
    })
}

/// Wrap `body` in `Filter { expr, inner: body }` for each collected FILTER expression.
/// Multiple FILTERs are applied innermost-first (the order they were collected).
fn apply_filter_exprs(body: GraphPattern, exprs: &[spargebra::algebra::Expression]) -> GraphPattern {
    exprs.iter().fold(body, |acc, expr| GraphPattern::Filter {
        expr: expr.clone(),
        inner: Box::new(acc),
    })
}

/// A repeated blank node is a join. Memoise its name within the disjunct.
fn cq_to_pattern(cq: &Cq) -> GraphPattern {
    let rdf_type = NamedNodePattern::NamedNode(rdf_type_iri());
    let mut fresh_ids: FxHashMap<u32, u32> = FxHashMap::default();
    let mut next_fresh = 0u32;
    // The query can have a variable with such a name itself.
    let mut taken: FxHashSet<String> = cq.answer.iter().map(|(name, _)| name.clone()).collect();
    taken.extend(
        cq.atoms
            .iter()
            .flat_map(Atom::terms)
            .filter_map(|t| match t {
                Term::Var(v) => Some(v.clone()),
                _ => None,
            }),
    );
    let mut fresh_name = |id: u32| {
        // Memoise: an internal Unbound id maps to ONE stable per-Bgp variable name (small local
        // index, so emitted names are compact and order-stable). Equal ids → the same variable,
        // preserving the shared-existential JOIN; distinct ids → distinct variables.
        let n = *fresh_ids.entry(id).or_insert_with(|| {
            while taken.contains(&format!("__ql{next_fresh}")) {
                next_fresh += 1;
            }
            let cur = next_fresh;
            next_fresh += 1;
            cur
        });
        Variable::new_unchecked(format!("__ql{}", n))
    };
    let mut patterns = Vec::with_capacity(cq.atoms.len());
    for atom in &cq.atoms {
        match atom {
            Atom::Class { class, arg } => {
                patterns.push(TriplePattern {
                    subject: term_to_pattern(arg, &mut fresh_name),
                    predicate: rdf_type.clone(),
                    object: TermPattern::NamedNode(NamedNode::new_unchecked(class.clone())),
                });
            }
            Atom::Role { role, s, o } => {
                // Roles are stored forward (the rewriter forward-normalises inverses), so emit
                // the named property directly between subject and object.
                patterns.push(TriplePattern {
                    subject: term_to_pattern(s, &mut fresh_name),
                    predicate: NamedNodePattern::NamedNode(NamedNode::new_unchecked(
                        role.iri.clone(),
                    )),
                    object: term_to_pattern(o, &mut fresh_name),
                });
            }
        }
    }
    let mut body = GraphPattern::Bgp { patterns };
    for term in cq.guards() {
        let TermPattern::Variable(v) = term_to_pattern(term, &mut fresh_name) else {
            unreachable!("only variables can need a subject guard");
        };
        body = GraphPattern::Filter {
            expr: Expression::Not(Box::new(Expression::FunctionCall(
                Function::IsLiteral,
                vec![Expression::Variable(v)],
            ))),
            inner: Box::new(body),
        };
    }
    for (name, term) in &cq.answer {
        if matches!(term, Term::Var(v) if v == name) {
            continue;
        }
        // The unifier resolves chains, so every source is a constant or a
        // surviving body variable, independent of the order of the BINDs.
        let expression = match term_to_pattern(term, &mut fresh_name) {
            TermPattern::Variable(v) => Expression::Variable(v),
            TermPattern::NamedNode(n) => Expression::NamedNode(n),
            TermPattern::Literal(l) => Expression::Literal(l),
            _ => unreachable!("only names and literals are answer constants"),
        };
        body = GraphPattern::Extend {
            inner: Box::new(body),
            variable: Variable::new_unchecked(name.clone()),
            expression,
        };
    }
    body
}

fn term_to_pattern(t: &Term, fresh: &mut impl FnMut(u32) -> Variable) -> TermPattern {
    match t {
        Term::Var(v) => TermPattern::Variable(Variable::new_unchecked(v.clone())),
        Term::Const(c) => TermPattern::NamedNode(NamedNode::new_unchecked(c.clone())),
        Term::Unbound(id) => TermPattern::Variable(fresh(*id)),
        Term::Lit(lit) => TermPattern::Literal(lit.0.clone()),
    }
}
