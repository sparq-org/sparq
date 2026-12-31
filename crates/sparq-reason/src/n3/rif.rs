//! The built-ins of RIF-DTB as N3 predicates (`rif-builtins`), written as EYE writes them:
//!
//! ```n3
//! { ?s :price ?p . ( ?p 1.2 ) func:numeric-multiply ?gross } => { ?s :gross ?gross } .
//! { ?s :name ?n . ( ?n "^A" ) pred:matches true } => { ?s a :A } .
//! { ( "42" ) xsd:integer ?i } => { :answer :is ?i } .
//! ```
//!
//! The subject is the list of arguments. The object is the value of a function, or the
//! truth value of a predicate; a variable there is bound to it. `pred:list-contains` also
//! runs through the items of a list, and `pred:iri-string` finds either argument from the
//! other. What the calls mean is in [`crate::rif_dtb`]. Without the feature these
//! predicates are ordinary data.

use super::{Binding, BwCtx, FactIndex, StoreRead, Term};

#[cfg(feature = "rif-builtins")]
pub(crate) use crate::rif_dtb::Builtin as Op;

/// No built-in at all.
#[cfg(not(feature = "rif-builtins"))]
#[derive(Clone, Copy, Debug)]
pub(crate) enum Op {}

/// The RIF built-in a predicate IRI names.
#[cfg(feature = "rif-builtins")]
pub(crate) fn named(iri: &str) -> Option<Op> {
    Op::from_iri(iri)
}

/// The RIF built-in a predicate IRI names.
#[cfg(not(feature = "rif-builtins"))]
pub(crate) fn named(_iri: &str) -> Option<Op> {
    None
}

/// The RIF built-in a premise predicate is.
pub(crate) fn builtin(p: &Term) -> Option<Op> {
    match p {
        Term::Iri(i) => named(i),
        _ => None,
    }
}

#[cfg(not(feature = "rif-builtins"))]
pub(super) fn store_read(op: Op) -> StoreRead {
    match op {}
}

#[cfg(not(feature = "rif-builtins"))]
pub(super) fn ready(op: Op, _subject: &Term, _known: impl Fn(&Term) -> bool) -> bool {
    match op {}
}

#[cfg(not(feature = "rif-builtins"))]
pub(super) fn evaluate(
    op: Op,
    _pat: &[Term; 3],
    _bindings: Vec<Binding>,
    _facts: &FactIndex,
    _bw: &BwCtx,
) -> Vec<Binding> {
    match op {}
}

#[cfg(feature = "rif-builtins")]
pub(super) use with::{evaluate, ready, store_read};

#[cfg(feature = "rif-builtins")]
mod with {
    use super::*;
    use crate::n3::bounded::{self, settle, Pending};
    use crate::n3::{fact_list_refs, parser, refused_term, rep, unify_term, within_depth, Derived, Operand};
    use crate::rif_dtb::{call, canonical, same, Host, Miss, Output, LOCAL};
    use std::rc::Rc;

    /// The items of a list among the arguments may be cells of the store, and so may the
    /// list of arguments when it is not written out.
    pub(crate) fn store_read(op: Op) -> StoreRead {
        if op.walks_a_list(0) {
            StoreRead::MemberListCells
        } else {
            StoreRead::ListCells(Operand::Subject)
        }
    }

    /// Whether the arguments a call needs are known.
    pub(crate) fn ready(op: Op, subject: &Term, known: impl Fn(&Term) -> bool) -> bool {
        match (op, subject) {
            (Op::IriString, Term::List(args)) => args.iter().any(known),
            (Op::ListContains, Term::List(args)) => args.first().is_some_and(known),
            _ => known(subject),
        }
    }

    /// Extend each binding by one call.
    pub(crate) fn evaluate(
        op: Op,
        pat: &[Term; 3],
        bindings: Vec<Binding>,
        facts: &FactIndex,
        bw: &BwCtx,
    ) -> Vec<Binding> {
        let mut next = Vec::with_capacity(bindings.len());
        for b in bindings {
            let call = Call { op, facts, bw, pending: Pending::default() };
            call.solve(pat, b, &mut next);
            bw.settle(call.pending.finish(()));
        }
        next
    }

    struct Call<'a, 'b> {
        op: Op,
        facts: &'a FactIndex,
        bw: &'a BwCtx<'b>,
        pending: Pending,
    }

    impl Host for Call<'_, '_> {
        fn admit(&self, bytes: usize) -> bool {
            !refused_term(&self.bw.truncated, &self.pending, Derived::Rif(self.op), bytes, || bytes)
        }

        fn regex(&self, pattern: &str, text: &str) -> Option<Rc<regex::Regex>> {
            settle(&self.pending, bounded::regex(pattern, text, &self.bw.truncated))
        }

        fn replacing(&self, re: &regex::Regex, text: &str) -> bool {
            bounded::regex_replacements(re, text, &self.bw.truncated)
        }
    }

    impl Call<'_, '_> {
        fn solve(&self, pat: &[Term; 3], b: Binding, out: &mut Vec<Binding>) {
            let Some(args) = self.arguments(&pat[0], &b) else { return };
            if !args.iter().all(Term::is_ground) {
                return self.search(pat, &args, b, out);
            }
            let value = match call(self.op, &args, self) {
                Ok(Output::Term(t)) => t,
                Ok(Output::Truth(v)) => truth(v),
                Err(miss) => return self.missed(miss),
            };
            let bytes = bounded::term_bytes(&value);
            if self.admit(bytes) {
                self.yield_value(&pat[2], &value, b, out);
            }
        }

        fn missed(&self, miss: Miss) {
            match miss {
                Miss::Unrepresentable => {
                    let _: Option<()> = rep(&self.pending, None);
                }
                Miss::Undefined => self.bw.truncated.note_undefined(),
            }
        }

        /// Bind the object to a call's value, or compare them as values.
        fn yield_value(&self, object: &Term, value: &Term, mut b: Binding, out: &mut Vec<Binding>) {
            let run = &self.bw.truncated;
            let Some(wanted) = bounded::substitute(object, &b, run) else { return };
            let holds = if wanted.is_ground() {
                match same(&wanted, value) {
                    Ok(holds) => holds,
                    Err(miss) => return self.missed(miss),
                }
            } else {
                unify_term(object, value, &mut b, run)
            };
            if holds && within_depth(&b, self.bw) {
                out.push(b);
            }
        }

        /// A call with an argument that is not known. Two predicates can find it where they
        /// are true; everything else about such a call is undecided.
        fn search(&self, pat: &[Term; 3], args: &[Term], b: Binding, out: &mut Vec<Binding>) {
            let run = &self.bw.truncated;
            let extend = |arg: &Term, value: &Term, out: &mut Vec<Binding>| {
                let mut b = b.clone();
                if self.bw.work.charge(1, run) && unify_term(arg, value, &mut b, run) {
                    self.yield_value(&pat[2], &truth(true), b, out);
                }
            };
            match (self.op, args) {
                (Op::ListContains, [Term::List(items), item]) if items.iter().all(Term::is_ground) => {
                    for i in items {
                        let bytes = bounded::term_bytes(i);
                        if !run.search(1) || !self.admit(bytes) {
                            return;
                        }
                        extend(item, i, out);
                    }
                }
                (Op::IriString, [Term::Iri(iri), text]) if !iri.starts_with(LOCAL) => {
                    if self.admit(bounded::string_term_bytes(iri.len())) {
                        extend(text, &Term::Lit(iri.clone(), XSD_STRING.into(), None), out);
                    }
                }
                (Op::IriString, [iri, text @ Term::Lit(..)]) => {
                    // no-match: ill-typed (what is no string names nothing)
                    if let Ok(Term::Lit(text, dt, None)) = canonical(text) {
                        // no-match: ill-typed (what is no IRI names nothing)
                        let valid = oxiri::Iri::parse(text.as_str()).is_ok();
                        let names = dt == XSD_STRING && valid && !text.starts_with(LOCAL);
                        if names && self.admit(bounded::string_term_bytes(text.len())) {
                            extend(iri, &Term::Iri(text), out);
                        }
                    }
                }
                _ => return self.undecided(),
            }
            let wanted = bounded::substitute(&pat[2], &b, run);
            if wanted.is_none_or(|wanted| same(&wanted, &truth(true)) != Ok(true)) {
                self.undecided();
            }
        }

        /// Something about this call stays open, so a negation over it concludes nothing.
        fn undecided(&self) {
            self.bw.undecided.set(self.bw.undecided.get() + 1);
        }

        /// The arguments with the binding applied, and the lists among them that the call
        /// walks read from the store where they are written as cells.
        fn arguments(&self, subject: &Term, b: &Binding) -> Option<Vec<Term>> {
            let mut args = match bounded::substitute(subject, b, &self.bw.truncated)? {
                Term::List(args) => args,
                Term::Var(_) => {
                    self.undecided();
                    return None;
                }
                cells => self.cells(&cells)?,
            };
            for (i, arg) in args.iter_mut().enumerate() {
                if self.op.walks_a_list(i) && matches!(arg, Term::Iri(_) | Term::Blank(_)) {
                    if let Some(items) = self.cells(arg) {
                        *arg = Term::List(items);
                    }
                }
            }
            Some(args)
        }

        /// The items of a list the store holds as `rdf:first`/`rdf:rest` cells.
        fn cells(&self, head: &Term) -> Option<Vec<Term>> {
            let items = settle(&self.pending, fact_list_refs(head, self.facts, &self.bw.truncated))?;
            let bytes = items
                .iter()
                .map(|i| bounded::term_bytes(i))
                .fold(bounded::TERM_NODE_BYTES, usize::saturating_add);
            self.admit(bytes).then(|| items.into_iter().cloned().collect())
        }
    }

    const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";

    fn truth(v: bool) -> Term {
        Term::Lit(v.to_string(), parser::XSD_BOOLEAN.into(), None)
    }
}
