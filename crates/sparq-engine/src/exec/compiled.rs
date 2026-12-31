use super::*;
use std::borrow::Cow;

// ── Expression compilation (sq-7d3dj.4) ──────────────────────────────────────────────────
//
// Walk each `Expression` tree ONCE per operator (before the row loop), resolving every
// `Variable`/`Bound` node to its column index in the operator's `Bindings`.  The per-row
// eval then uses `row[c]` directly, eliminating the per-row `b.col(v)` linear scan.
// This is also the substrate the flat compiled-expression program (sq-7d3dj.11) builds on.
// sq-7d3dj.4

/// Expression with all `Variable` / `Bound` nodes pre-resolved to column indices in the
/// operator's `Bindings`. Built once before the row loop by [`compile_expr`]; evaluated
/// per-row by [`eval_compiled`] without any per-row `Bindings` column-map scan.
// Every step of an evaluation branches on the variant. A tag of its own is one load, where a
// tag folded into a field of a variant takes several instructions to decode.
#[derive(Clone, Debug)]
#[repr(u8)]
pub(super) enum CompiledExpr {
    /// Pre-resolved column: `Some(c)` → `row[c]`; `None` → variable not in scope (always unbound).
    Var(Option<usize>),
    /// An outer EXISTS term, including blank nodes and computed literals.
    Captured(std::sync::Arc<Term>),
    CapturedBound,
    /// `BOUND(?v)`: `Some(c)` → `row[c] != NO_ID`; `None` → always `false`.
    BoundCol(Option<usize>),
    NamedNode(oxrdf::NamedNode),
    /// A constant; the flag caches whether it is a valid exact-numeric lexical.
    Literal(Literal, bool),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Not(Box<Self>),
    Equal(Box<Self>, Box<Self>),
    /// (sq-7d3dj.30.11) `=` where BOTH operands are statically proven non-literal (a
    /// column bound only in subject/predicate positions, or a constant IRI). Evaluated by RAW-ID
    /// (in)equality — skips the per-row term materialisation the general `Equal` arm performs.
    /// Result-identical to `Equal` for these operands (canonicalising dict: IRI/bnode `=` is id
    /// equality; unbound operand is a type error). Only produced under `id-filter-fastpath`.
    #[cfg(feature = "id-filter-fastpath")]
    IdEqNonLit(IdOperand, IdOperand),
    SameTerm(Box<Self>, Box<Self>),
    Greater(Box<Self>, Box<Self>),
    GreaterOrEqual(Box<Self>, Box<Self>),
    Less(Box<Self>, Box<Self>),
    LessOrEqual(Box<Self>, Box<Self>),
    Add(Box<Self>, Box<Self>),
    Subtract(Box<Self>, Box<Self>),
    Multiply(Box<Self>, Box<Self>),
    Divide(Box<Self>, Box<Self>),
    UnaryPlus(Box<Self>),
    UnaryMinus(Box<Self>),
    If(Box<Self>, Box<Self>, Box<Self>),
    Coalesce(Vec<Self>),
    In(Box<Self>, Vec<Self>),
    FunctionCall(spargebra::algebra::Function, Vec<Self>),
    /// `EXISTS` is kept uncompiled: it re-evaluates the inner graph pattern per row.
    Exists(Box<GraphPattern>),
}

/// (sq-7d3dj.30.11) A `=`/`!=` operand resolved to a single RAW ID at eval time:
/// a bound column, or a constant IRI (resolved once against the graph dictionary). Both forms
/// are statically non-literal (columns proven so by `nonliteral_vars`; a NamedNode is an IRI).
#[cfg(feature = "id-filter-fastpath")]
#[derive(Clone, Debug)]
pub(super) enum IdOperand {
    /// `row[c]` — a column proven non-literal by the static analysis.
    Col(usize),
    /// A constant IRI. Its raw id (or `NO_ID` if the IRI is absent from the dictionary, in which
    /// case it can never equal any bound id) is resolved once at rewrite time.
    ConstIri(oxrdf::NamedNode),
}

/// Rewrites eligible `Equal(a, c)` nodes of a compiled FILTER expression into the id-level
/// [`CompiledExpr::IdEqNonLit`] fast path, in place. A node is eligible iff BOTH operands are
/// statically non-literal — a `Var(Some(c))` whose column `c` is in `nonlit_cols`, or a constant
/// `NamedNode` (always an IRI). `!=` is `Not(Equal(..))`, so rewriting the inner `Equal` covers it.
/// Everything else (numeric / temporal / possibly-literal operands, unresolved columns) is left
/// untouched and takes the existing exact path. (sq-7d3dj.30.11).
#[cfg(feature = "id-filter-fastpath")]
pub(super) fn idfast_rewrite(e: &mut CompiledExpr, nonlit_cols: &FxHashSet<usize>) {
    use CompiledExpr as C;
    // A non-literal operand descriptor, or `None` if the operand could be a literal / is not a
    // single-id term (arithmetic, function call, …).
    fn nonlit_operand(e: &CompiledExpr, nonlit_cols: &FxHashSet<usize>) -> Option<IdOperand> {
        match e {
            C::Var(Some(c)) if nonlit_cols.contains(c) => Some(IdOperand::Col(*c)),
            C::NamedNode(n) => Some(IdOperand::ConstIri(n.clone())),
            _ => None,
        }
    }
    match e {
        C::Equal(a, c) => {
            // Recurse first so nested Equals inside operands are handled uniformly (operands of an
            // Equal are never themselves the (in)equality we fast-path, but keep the walk total).
            idfast_rewrite(a, nonlit_cols);
            idfast_rewrite(c, nonlit_cols);
            if let (Some(l), Some(r)) =
                (nonlit_operand(a, nonlit_cols), nonlit_operand(c, nonlit_cols))
            {
                *e = C::IdEqNonLit(l, r);
            }
        }
        C::And(a, c)
        | C::Or(a, c)
        | C::Greater(a, c)
        | C::GreaterOrEqual(a, c)
        | C::Less(a, c)
        | C::LessOrEqual(a, c)
        | C::Add(a, c)
        | C::Subtract(a, c)
        | C::Multiply(a, c)
        | C::Divide(a, c)
        | C::SameTerm(a, c) => {
            idfast_rewrite(a, nonlit_cols);
            idfast_rewrite(c, nonlit_cols);
        }
        C::Not(a) | C::UnaryPlus(a) | C::UnaryMinus(a) => idfast_rewrite(a, nonlit_cols),
        C::If(a, b, c) => {
            idfast_rewrite(a, nonlit_cols);
            idfast_rewrite(b, nonlit_cols);
            idfast_rewrite(c, nonlit_cols);
        }
        C::Coalesce(es) | C::In(_, es) | C::FunctionCall(_, es) => {
            // `In(a, list)` keeps `a` unchanged (its top-level shape is not an Equal), but its list
            // items are ordinary expressions; only the list items recurse here (a is not rewritten
            // because `IN` is not an `=`; leaving it exact is correct and simplest).
            for x in es {
                idfast_rewrite(x, nonlit_cols);
            }
        }
        C::IdEqNonLit(..)
        | C::Var(_)
        | C::Captured(_)
        | C::CapturedBound
        | C::BoundCol(_)
        | C::NamedNode(_)
        | C::Literal(..)
        | C::Exists(_) => {}
    }
}

/// A compiled constant with its exact-numeric validity checked once, not per row.
pub(super) fn compiled_literal(l: &Literal) -> CompiledExpr {
    CompiledExpr::Literal(l.clone(), exact_lexical_of_literal(l).is_some())
}

/// A captured literal takes the same shortcuts as a constant.
pub(super) fn captured_literal(term: &Term) -> Option<&Literal> {
    match term {
        Term::Literal(l) => Some(l),
        _ => None,
    }
}

/// Walk `e` once, resolving all `Variable`/`Bound` nodes to column indices. sq-7d3dj.4.
pub(super) fn compile_expr(e: &Expression, b: &Bindings, local: &LocalVocab) -> CompiledExpr {
    use Expression::*;
    match e {
        Variable(v) => match local.correlation.get(v) {
            // An expression can name a long outer string many times.
            Some(term) if computed_strings::is_long(term) => CompiledExpr::Captured(term.clone()),
            Some(term) => match &**term {
                Term::NamedNode(n) => CompiledExpr::NamedNode(n.clone()),
                Term::Literal(l) => compiled_literal(l),
                _ => CompiledExpr::Captured(term.clone()),
            },
            None => CompiledExpr::Var(b.col(v)),
        },
        Bound(v) if local.correlation.contains_key(v) => CompiledExpr::CapturedBound,
        Bound(v) => CompiledExpr::BoundCol(b.col(v)),
        NamedNode(n) => CompiledExpr::NamedNode(n.clone()),
        Literal(l) => compiled_literal(l),
        And(a, d) => CompiledExpr::And(Box::new(compile_expr(a, b, local)), Box::new(compile_expr(d, b, local))),
        Or(a, d) => CompiledExpr::Or(Box::new(compile_expr(a, b, local)), Box::new(compile_expr(d, b, local))),
        Not(a) => CompiledExpr::Not(Box::new(compile_expr(a, b, local))),
        Equal(a, d) => CompiledExpr::Equal(Box::new(compile_expr(a, b, local)), Box::new(compile_expr(d, b, local))),
        SameTerm(a, d) => CompiledExpr::SameTerm(Box::new(compile_expr(a, b, local)), Box::new(compile_expr(d, b, local))),
        Greater(a, d) => CompiledExpr::Greater(Box::new(compile_expr(a, b, local)), Box::new(compile_expr(d, b, local))),
        GreaterOrEqual(a, d) => {
            CompiledExpr::GreaterOrEqual(Box::new(compile_expr(a, b, local)), Box::new(compile_expr(d, b, local)))
        }
        Less(a, d) => CompiledExpr::Less(Box::new(compile_expr(a, b, local)), Box::new(compile_expr(d, b, local))),
        LessOrEqual(a, d) => {
            CompiledExpr::LessOrEqual(Box::new(compile_expr(a, b, local)), Box::new(compile_expr(d, b, local)))
        }
        Add(a, d) => CompiledExpr::Add(Box::new(compile_expr(a, b, local)), Box::new(compile_expr(d, b, local))),
        Subtract(a, d) => CompiledExpr::Subtract(Box::new(compile_expr(a, b, local)), Box::new(compile_expr(d, b, local))),
        Multiply(a, d) => CompiledExpr::Multiply(Box::new(compile_expr(a, b, local)), Box::new(compile_expr(d, b, local))),
        Divide(a, d) => CompiledExpr::Divide(Box::new(compile_expr(a, b, local)), Box::new(compile_expr(d, b, local))),
        UnaryPlus(a) => CompiledExpr::UnaryPlus(Box::new(compile_expr(a, b, local))),
        UnaryMinus(a) => CompiledExpr::UnaryMinus(Box::new(compile_expr(a, b, local))),
        If(cond, t, f) => CompiledExpr::If(
            Box::new(compile_expr(cond, b, local)),
            Box::new(compile_expr(t, b, local)),
            Box::new(compile_expr(f, b, local)),
        ),
        Coalesce(es) => CompiledExpr::Coalesce(es.iter().map(|ce| compile_expr(ce, b, local)).collect()),
        In(a, list) => {
            CompiledExpr::In(Box::new(compile_expr(a, b, local)), list.iter().map(|ce| compile_expr(ce, b, local)).collect())
        }
        FunctionCall(f, args) => {
            CompiledExpr::FunctionCall(f.clone(), args.iter().map(|ce| compile_expr(ce, b, local)).collect())
        }
        Exists(inner) => CompiledExpr::Exists(inner.clone()),
    }
}

/// Whether a compiled expression contains an arithmetic sub-expression (`+ - * /`). Mirrors
/// [`expr_has_arith`]. sq-7d3dj.4.
pub(super) fn compiled_expr_has_arith(e: &CompiledExpr) -> bool {
    use CompiledExpr::*;
    match e {
        Add(..) | Subtract(..) | Multiply(..) | Divide(..) => true,
        UnaryPlus(a) | UnaryMinus(a) => compiled_expr_has_arith(a),
        _ => false,
    }
}

// sq-ev41x: `Num` / `Dec` / `ArithOp` / `RoundMode` and the XSD lexical helpers
// (`apply_f64`, `parse_xsd_f64`, `parse_xsd_f32`, `fmt_xsd_double`) MOVED to
// `sparq_substrate::numeric` (imported at the top of this file). The only `Num` operation
// that produced an engine-private `Value` — `canonical_term` — stays here as a free helper,
// since the substrate must not know about the engine's `Value`/`Term`. Everything else is
// the substrate's `Num` verbatim, so behaviour is unchanged.

/// A numeric aggregate result as a term. Decimal fractions use the shared trim;
/// floating tiers retain the conventions of [`Num::canonical_lexical`].
pub(super) fn num_canonical_term(n: Num) -> Value {
    Value::Term(Term::Literal(Literal::new_typed_literal(
        if matches!(n, Num::Dec(_)) { numeric_lexical(n) } else { n.canonical_lexical() }, n.datatype())))
}

pub(super) fn effective_boolean(v: &Value, semantics: crate::EbvSemantics) -> bool {
    ebv(v, semantics) == Some(true)
}

/// SPARQL effective boolean value, three-valued: `None` is a TYPE ERROR (unbound,
/// non-literal terms and unknown datatypes). Invalid numeric/boolean lexicals
/// instead have false EBV per SPARQL 1.1 §17.2.2, or error under the pinned
/// 1.2 draft, independently of arithmetic capacity errors.
pub(super) fn ebv(v: &Value, semantics: crate::EbvSemantics) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::Num(n) => Some(!n.is_zero() && !n.is_nan()),
        Value::Unbound | Value::Error => None,
        Value::Term(Term::Literal(l)) => {
            if l.language().is_some() {
                // SPARQL 1.1 §17.2.2 gives every plain literal, language-tagged ones
                // included, a length-based EBV. The 1.2 draft makes rdf:langString /
                // rdf:dirLangString a type error (`expression/not-not` pins this down);
                // directional strings postdate the Recommendation, so they error in both.
                return (semantics == crate::EbvSemantics::Rec2013 && l.direction().is_none())
                    .then(|| !l.value().is_empty());
            }
            let dt = l.datatype().as_str();
            if dt == xsd::BOOLEAN.as_str() {
                // Raw RDF booleans have exactly four lexical forms.
                // Constructor whitespace normalization applies only to string inputs.
                as_bool_val(v).or_else(|| (semantics == crate::EbvSemantics::Rec2013).then_some(false))
            } else if is_numeric_dt(l) {
                // EBV needs zero/NaN classification, not finite arithmetic.
                // Validate datatype facets before inspecting exact decimal digits;
                // converting them to f64 could underflow a nonzero value to false.
                if !sparq_core::numeric_literal_valid(l.value(), dt) {
                    (semantics == crate::EbvSemantics::Rec2013).then_some(false)
                } else if sparq_core::is_integer_datatype(dt) || dt == xsd::DECIMAL.as_str() {
                    Some(l.value().bytes().any(|b| matches!(b, b'1'..=b'9')))
                } else {
                    // Float/double zero is measured in that datatype's value space.
                    Num::of_literal(l).map(|n| !n.is_zero() && !n.is_nan())
                }
            } else if dt == xsd::STRING.as_str() {
                Some(!l.value().is_empty())
            } else {
                None
            }
        }
        Value::Term(_) => None,
    }
}

/// General expression operands share the constructor capacity boundary.
///
/// A long text counts as rows here and where a function returns one, so that every operand is
/// counted once, however many of them one expression has.
pub(super) fn checked_term_value(term: Term) -> Result<Value, String> {
    budget::check_text(computed_strings::term_bytes(&term))?;
    if let Term::Literal(literal) = &term {
        budget::check_temporal(literal.value(), literal.datatype().as_str())?;
    }
    Ok(Value::Term(term))
}

pub(super) fn eval_expr(graph: &Graph, local: &LocalVocab, b: &Bindings, row: &[Id], e: &Expression) -> Result<Value, String> {
    use Expression::*;
    match e {
        Variable(v) if local.correlation.contains_key(v) => checked_term_value(Term::clone(&local.correlation[v])),
        Variable(v) => match b.col(v) {
            // Always return the original term so term identity is preserved
            // (sameTerm, BIND passthrough, STR, etc.). The numeric fast path that
            // skips this materialisation lives in `eval_numeric`, used only by the
            // arithmetic / comparison operators where only the value matters.
            Some(c) if row[c] != NO_ID => checked_term_value(term_of(graph, local, row[c]).unwrap()),
            _ => Ok(Value::Unbound),
        },
        NamedNode(n) => Ok(Value::Term(Term::NamedNode(n.clone()))),
        Literal(l) => {
            budget::check_temporal(l.value(), l.datatype().as_str())?;
            budget::check_text(l.value().len())?;
            Ok(Value::Term(Term::Literal(l.clone())))
        },
        And(a, c) => {
            // SPARQL 3-valued logic, short-circuiting: false dominates, so once the
            // left is false we return false WITHOUT evaluating the right (which may be
            // an error or an unsupported expression that would otherwise abort).
            let x = ebv3(&eval_expr(graph, local, b, row, a)?, local.ebv_semantics);
            if x == Some(false) {
                return Ok(Value::Bool(false));
            }
            let y = ebv3(&eval_expr(graph, local, b, row, c)?, local.ebv_semantics);
            Ok(and3(x, y))
        }
        Or(a, c) => {
            // SPARQL 3-valued logic, short-circuiting: true dominates.
            let x = ebv3(&eval_expr(graph, local, b, row, a)?, local.ebv_semantics);
            if x == Some(true) {
                return Ok(Value::Bool(true));
            }
            let y = ebv3(&eval_expr(graph, local, b, row, c)?, local.ebv_semantics);
            Ok(or3(x, y))
        }
        Not(a) => Ok(match ebv3(&eval_expr(graph, local, b, row, a)?, local.ebv_semantics) {
            Some(v) => Value::Bool(!v),
            None => Value::Error, // !error = error
        }),
        Equal(a, c) => equal_expr(graph, local, b, row, a, c),
        SameTerm(a, c) => {
            let x = eval_expr(graph, local, b, row, a)?;
            let y = while_held(local, &x, || eval_expr(graph, local, b, row, c))?;
            Ok(same_term_value(&x, &y))
        }
        Greater(a, c) => cmp_expr(graph, local, b, row, a, c, |o| o == Ordering::Greater),
        GreaterOrEqual(a, c) => cmp_expr(graph, local, b, row, a, c, |o| o != Ordering::Less),
        Less(a, c) => cmp_expr(graph, local, b, row, a, c, |o| o == Ordering::Less),
        LessOrEqual(a, c) => cmp_expr(graph, local, b, row, a, c, |o| o != Ordering::Greater),
        Add(a, c) => arith(graph, local, b, row, a, c, ArithOp::Add),
        Subtract(a, c) => arith(graph, local, b, row, a, c, ArithOp::Sub),
        Multiply(a, c) => arith(graph, local, b, row, a, c, ArithOp::Mul),
        Divide(a, c) => arith(graph, local, b, row, a, c, ArithOp::Div),
        UnaryPlus(a) => Ok(unary_plus(eval_expr(graph, local, b, row, a)?)),
        UnaryMinus(a) => {
            // Typed negation: the result keeps the argument's (promoted) numeric
            // datatype; a non-numeric operand is a type error.
            let v = eval_expr(graph, local, b, row, a)?;
            Ok(as_numeric(&v).and_then(|n| numeric_capacity::unary(n, Num::neg)).map(Value::Num).unwrap_or(Value::Error))
        }
        Bound(v) => Ok(Value::Bool(local.correlation.contains_key(v)
            || b.col(v).map(|c| row[c] != NO_ID).unwrap_or(false))),
        If(cond, t, f) => {
            // A type error in the condition propagates (it does NOT silently select
            // the else branch).
            match ebv3(&eval_expr(graph, local, b, row, cond)?, local.ebv_semantics) {
                Some(true) => eval_expr(graph, local, b, row, t),
                Some(false) => eval_expr(graph, local, b, row, f),
                None => Ok(Value::Error),
            }
        }
        Coalesce(es) => {
            // Returns the first argument that evaluates without error (unbound and
            // type errors are both skipped).
            for e in es {
                let v = eval_expr(graph, local, b, row, e)?;
                if !matches!(v, Value::Unbound | Value::Error) {
                    return Ok(v);
                }
            }
            Ok(Value::Error)
        }
        In(a, list) => {
            // `?x IN (..)` is the disjunction of `?x = e` under SPARQL `=` semantics:
            // true on the first match; otherwise a type error if ANY comparison
            // errored (e.g. an unbound operand), else false. Preserving the error
            // matters outside a plain FILTER (BIND, COALESCE).
            let x = eval_expr(graph, local, b, row, a)?;
            let held = local.strings.scoped();
            held.add_value(&x)?;
            let bytes = computed_strings::value_bytes(&x);
            let mut errored = false;
            for c in list {
                budget::check_text(bytes)?;
                let y = eval_expr(graph, local, b, row, c)?;
                match values_equal(&x, &y) {
                    Some(true) => return Ok(Value::Bool(true)),
                    Some(false) => {}
                    None => errored = true,
                }
            }
            Ok(if errored { Value::Error } else { Value::Bool(false) })
        }
        FunctionCall(f, args) => eval_function(graph, local, b, row, f, args),
        Exists(inner) => Ok(Value::Bool(eval_exists(graph, local, b, row, inner)?)),
    }
}

/// Evaluate EXISTS for a single outer solution in the current active graph.
pub(super) fn eval_exists(graph: &Graph, local: &LocalVocab, b: &Bindings, row: &[Id], inner: &GraphPattern) -> Result<bool, String> {
    // (sq-7d3dj.30.11, PR #1785 review) Defence-in-depth against the id-fast column set
    // leaking into EXISTS re-entry: install an EMPTY set for the whole inner evaluation, so a
    // nested FILTER computes its OWN set against its OWN `Bindings` (via the wrapped dispatch) and
    // never inherits the outer pattern's column indices — which index a DIFFERENT layout. (The
    // consuming `apply_filter_scalar` already drains the set before the row loop, so by the time
    // this per-row re-entry runs the thread-local is empty anyway; this guard makes the invariant
    // hold regardless of future changes to WHEN the drain happens.)
    #[cfg(feature = "id-filter-fastpath")]
    return with_idfast_nonlit_cols(FxHashSet::default(), || {
        eval_exists_inner(graph, local, b, row, inner)
    });
    #[cfg(not(feature = "id-filter-fastpath"))]
    eval_exists_inner(graph, local, b, row, inner)
}

pub(super) fn eval_exists_inner(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    row: &[Id],
    inner: &GraphPattern,
) -> Result<bool, String> {
    // zk-trace: the inner pattern is re-run per outer row; tag its scans
    // `in_exists` and suppress their steps / filter obligations (EXISTS is
    // outside the stage-1 verifiable fragment — sparq-zk::verify rejects it;
    // the tag is for forensics, not proofs).
    #[cfg(feature = "zk")]
    let _zk = crate::zk::exists_scope();

    // SPARQL 1.1 §18.6 substitutes every bound outer variable,
    // including variables used only in FILTER expressions. A separate local
    // vocabulary preserves actual term identity across graph/local ID spaces.
    let mut inner_local = LocalVocab {
        correlation: local.correlation.clone(),
        substitute_nested_exists: local.substitute_nested_exists
            || exists_domain::has_projection_or_optional(inner),
        ..local.nested()
    };
    for (column, variable) in b.vars.iter().enumerate() {
        if row[column] == NO_ID || inner_local.correlation.contains_key(variable) {
            continue;
        }
        // The copy lives as long as the inner vocabulary, which counts it.
        inner_local.strings.hold_id_of(&local.strings, row[column])?;
        if let Some(term) = term_of(graph, local, row[column]) {
            inner_local.correlation.insert(variable.clone(), std::sync::Arc::new(term));
        }
    }
    if context::needed(local, inner) {
        return context::exists(graph, &mut inner_local, inner);
    }

    let correlated = inner_local
        .correlation
        .keys()
        .any(|v| antijoin::pattern_has_var(inner, v));
    if !correlated {
        // Reuse the ASK first-solution path with tracing still armed. Its
        // rows can bind a variable left free by UNDEF, so a nested EXISTS
        // still inherits the substitution rule.
        let sliced = GraphPattern::Slice {
            inner: Box::new(inner.clone()),
            start: 0,
            length: Some(1),
        };
        let b1 = eval_modified(graph, &mut inner_local, &sliced)?;
        budget::check(b1.rows.len())?;
        return Ok(!b1.rows.is_empty());
    }

    if inner_local.substitute_nested_exists
        || exists_domain::required(inner, &inner_local.correlation)
    {
        inner_local.substitute_exists_domains = true;
        let result = eval_graph_pattern(graph, &mut inner_local, inner)?;
        return Ok(!result.rows.is_empty());
    }

    let inner_b = eval_graph_pattern(graph, &mut inner_local, inner)?;
    budget::check(inner_b.rows.len())?;
    // Include inherited captures: a nested EXISTS can refer to a
    // grandparent variable absent from its immediate parent's solution columns.
    let shared: Vec<(usize, &Term, Option<Id>)> = inner_b
        .vars
        .iter()
        .enumerate()
        .filter_map(|(ic, v)| {
            inner_local
                .correlation
                .get(v)
                .map(|term| (ic, &**term, graph.id_of(term)))
        })
        .collect();
    Ok(inner_b.rows.iter().any(|irow| {
        shared.iter().all(|&(column, term, id)| {
            exists_domain::compatible_cell(&inner_local, irow[column], term, id)
        })
    }))
}

// Num::neg promotes a number beyond i128 to double. Decline this image before the tie
// recheck can negate the original digits. Nearby values sharing it also take the typed path.
// A scaled decimal with an i128::MIN mantissa already misses the cache. Canonical answers,
// whose integers end at i64, don't take these shortcuts.
fn cached_negation(value: f64) -> Option<f64> {
    (value != i128::MIN as f64).then_some(-value)
}

fn decimal_negation(d: Dec) -> Option<Dec> {
    Some(Dec { mant: d.mant.checked_neg()?, scale: d.scale })
}

/// Fast comparison operand lookup for variables, literals and unary signs.
/// Callers already route binary arithmetic through exact or typed evaluation.
/// A cache miss or possible negation overflow also requires the typed path.
pub(super) fn eval_numeric(graph: &Graph, local: &LocalVocab, b: &Bindings, row: &[Id], e: &Expression) -> Option<f64> {
    use Expression::*;
    match e {
        Variable(v) if local.correlation.contains_key(v) => None,
        Variable(v) => {
            let c = b.col(v)?;
            let id = row[c];
            if id == NO_ID {
                None
            } else if is_local(id) {
                // Computed values resolve through the local vocab's numeric cache
                // (no term clone, no per-row lexical re-parse).
                local.numeric(id)
            } else {
                graph.numeric_value(id)
            }
        }
        // sq-6b1lj: the CONSTANT operand is datatype-aware and validated verbatim too
        // (`numeric_cache_f64`), so a datatype-ill-formed literal constant (`"1.5"^^xsd:integer`)
        // is a type error on this fast comparison path exactly as the graph-term side is.
        Literal(l) => numeric_cache_f64(l),
        UnaryPlus(a) => eval_numeric(graph, local, b, row, a),
        UnaryMinus(a) => cached_negation(eval_numeric(graph, local, b, row, a)?),
        _ => None,
    }
}

/// Fast temporal (xsd:dateTime / xsd:dateTimeStamp / xsd:date) evaluation that never
/// materialises a term: a variable bound to a graph term resolves through the
/// borrowed dictionary lexical; constants and BIND-computed terms borrow their
/// original literal too. Parsing is linear in the literal length. Returns `None` for anything
/// non-temporal or ill-formed, so the caller falls back to the general path (which
/// yields the exact type-error semantics). Used only where the VALUE matters
/// (comparison operators); term identity is never needed there.
pub(super) fn eval_temporal<'a>(graph: &'a Graph, local: &'a LocalVocab, b: &Bindings, row: &[Id], e: &'a Expression) -> Option<ExactTemporal<'a>> {
    use Expression::*;
    match e {
        Variable(v) if local.correlation.contains_key(v) => None,
        Variable(v) => {
            let c = b.col(v)?;
            let id = row[c];
            if id == NO_ID {
                None
            } else if is_local(id) {
                // Computed values are rare; parse through the local vocab term.
                temporal_of_term(local.term(id))
            } else {
                temporal_of_id(graph, id)
            }
        }
        Literal(l) => temporal_of_lit(l),
        _ => None,
    }
}

/// The temporal value of a term, if it is a well-formed dateTime/date literal.
pub(super) fn temporal_of_term(t: &Term) -> Option<ExactTemporal<'_>> {
    match t {
        Term::Literal(l) => temporal_of_lit(l),
        _ => None,
    }
}

pub(super) fn temporal_of_lit(l: &Literal) -> Option<ExactTemporal<'_>> {
    if l.language().is_some() {
        return None;
    }
    budget::check_temporal(l.value(), l.datatype().as_str()).ok()?;
    ExactTemporal::of_lit(l.value(), l.datatype().as_str())
}

/// Stored temporal values obey the same evaluation domain as constructors.
pub(super) fn temporal_of_id(graph: &Graph, id: Id) -> Option<ExactTemporal<'_>> {
    if dict::is_inline(id) { return None; }
    // Capacity checks remain input-based even for malformed/out-of-cache values.
    // Native unbounded evaluation avoids dictionary/year parsing on the hot path.
    if budget::temporal_capacity_active() {
        if let dict::TermParts::Lit { value, datatype, .. } = graph.dict().term_parts(id) {
            budget::check_temporal(value, datatype).ok()?;
        }
    }
    graph.exact_temporal_value(id)
}

/// Compares a stored temporal id with an exact constant, skipping the exact key when
/// the cached f64 instants alone decide the order.
///
/// The cached instant of a value is within a few ulps (plus a sub-femtosecond
/// fraction error) of its exact instant, so a cached difference beyond `margin`
/// (and beyond the fourteen-hour window for mixed timezone presence) has the sign
/// of the exact difference. Everything closer, every capacity-checked evaluation
/// and every id without a cached value takes the exact comparison.
#[inline]
pub(super) fn temporal_cmp_of_id(graph: &Graph, id: Id, exact: ExactTemporal<'_>, approx: Option<Temporal>) -> Option<std::cmp::Ordering> {
    if let Some(c) = approx {
        if !budget::temporal_capacity_active() {
            if let Some(v) = graph.temporal_value(id) {
                if v.kind != c.kind {
                    return None;
                }
                if let Some(order) = approx_temporal_order(v, c) {
                    return Some(order);
                }
            }
        }
    }
    exact_temporal_cmp_of_id(graph, id, exact)
}

/// The exact fallback of [`temporal_cmp_of_id`], kept out of line so the cached
/// fast path stays small enough to inline into scans.
#[inline(never)]
pub(super) fn exact_temporal_cmp_of_id(graph: &Graph, id: Id, exact: ExactTemporal<'_>) -> Option<std::cmp::Ordering> {
    temporal_of_id(graph, id).and_then(|v| ExactTemporal::compare(v, exact))
}

/// The order of two same-family cached temporals when their f64 instants alone
/// decide it (see [`temporal_cmp_of_id`]); `None` means "use the exact keys".
#[inline]
pub(super) fn approx_temporal_order(v: Temporal, c: Temporal) -> Option<std::cmp::Ordering> {
    let d = v.instant - c.instant;
    let margin = 1.0 + 8.0 * f64::EPSILON * (v.instant.abs() + c.instant.abs());
    let band = if v.has_tz == c.has_tz { 0.0 } else { 14.0 * 3600.0 };
    if d > band + margin {
        Some(std::cmp::Ordering::Greater)
    } else if d < -(band + margin) {
        Some(std::cmp::Ordering::Less)
    } else {
        None
    }
}

/// The cached approximate temporal of a graph-term variable or a constant, for
/// [`approx_temporal_order`] only. `None` (including under an active temporal
/// capacity budget) sends the caller to the exact path.
pub(super) fn eval_approx_temporal(graph: &Graph, local: &LocalVocab, b: &Bindings, row: &[Id], e: &Expression) -> Option<Temporal> {
    if budget::temporal_capacity_active() {
        return None;
    }
    match e {
        Expression::Variable(v) if local.correlation.contains_key(v) => None,
        Expression::Variable(v) => {
            let id = row[b.col(v)?];
            if id == NO_ID || is_local(id) { None } else { graph.temporal_value(id) }
        }
        Expression::Literal(l) if l.language().is_none() => Temporal::of_lit(l.value(), l.datatype().as_str()),
        _ => None,
    }
}

/// Whether two distinct exact values can share the cached image `x`. Cached decimals have at
/// most [`f64::DIGITS`] significant digits (`sparq_core::numeric_cache_value`), so their images
/// are distinct, as are those of integers below 2^53. Only larger integers can collide.
#[inline]
fn tie_needs_exact_recheck(x: f64) -> bool {
    x.abs() >= (1_u64 << f64::MANTISSA_DIGITS) as f64
}

/// The lexical form of an expression IF it is an exact-valued numeric operand (an
/// integer subtype or xsd:decimal — NOT float/double). Used to re-check comparisons that
/// the f64 fast path collapsed. Only reached when [`tie_needs_exact_recheck`] holds, so the
/// allocation is rare.
pub(super) fn eval_exact_lexical(graph: &Graph, local: &LocalVocab, b: &Bindings, row: &[Id], e: &Expression) -> Option<String> {
    use Expression::*;
    match e {
        Variable(v) if local.correlation.contains_key(v) => None,
        Variable(v) => {
            let id = row[b.col(v)?];
            if id == NO_ID {
                None
            } else if is_local(id) {
                exact_lexical_of_term(local.term(id))
            } else {
                graph.exact_numeric_lexical(id)
            }
        }
        Literal(_) => exact_lexical_of_term(&eval_expr(graph, local, b, row, e).ok().and_then(|v| match v {
            Value::Term(t) => Some(t),
            _ => None,
        })?),
        UnaryPlus(a) => eval_exact_lexical(graph, local, b, row, a),
        UnaryMinus(a) => eval_exact_lexical(graph, local, b, row, a).map(|s| match s.strip_prefix('-') {
            Some(r) => r.to_string(),
            None => format!("-{s}"),
        }),
        _ => None,
    }
}

// Every exact lexical shortcut validates the original RDF datatype first.
pub(super) fn exact_lexical_of_literal(l: &Literal) -> Option<&str> {
    (l.language().is_none() && sparq_core::exact_numeric_literal_valid(l.value(), l.datatype().as_str()))
        .then_some(l.value())
}

pub(super) fn exact_lexical_of_term(t: &Term) -> Option<String> {
    match t {
        Term::Literal(l) => exact_lexical_of_literal(l).map(str::to_owned),
        _ => None,
    }
}

// ── Compiled-expression helpers (sq-7d3dj.4) ─────────────────────────────────────────────
// Mirror of `eval_numeric` / `eval_temporal` / `eval_dec` / `eval_exact_lexical` for
// [`CompiledExpr`]: no `Bindings` look-up per row — `Var(c)` uses `row[c]` directly.
// sq-7d3dj.4

/// Fast numeric evaluation on a pre-compiled expression. Mirrors [`eval_numeric`]. sq-7d3dj.4.
pub(super) fn eval_compiled_numeric(graph: &Graph, local: &LocalVocab, row: &[Id], e: &CompiledExpr) -> Option<f64> {
    use CompiledExpr::*;
    match e {
        Var(col) => {
            let c = (*col)?;
            let id = row[c];
            if id == NO_ID { None } else if is_local(id) { local.numeric(id) } else { graph.numeric_value(id) }
        }
        // sq-6b1lj: datatype-aware, verbatim-validated constant, matching `eval_numeric`.
        Literal(l, _) => numeric_cache_f64(l),
        Captured(term) => captured_literal(term).and_then(numeric_cache_f64),
        UnaryPlus(a) => eval_compiled_numeric(graph, local, row, a),
        UnaryMinus(a) => cached_negation(eval_compiled_numeric(graph, local, row, a)?),
        _ => None,
    }
}

/// Fast temporal evaluation on a pre-compiled expression. Mirrors [`eval_temporal`]. sq-7d3dj.4.
pub(super) fn eval_compiled_temporal<'a>(graph: &'a Graph, local: &'a LocalVocab, row: &[Id], e: &'a CompiledExpr) -> Option<ExactTemporal<'a>> {
    use CompiledExpr::*;
    match e {
        Var(col) => {
            let c = (*col)?;
            let id = row[c];
            if id == NO_ID {
                None
            } else if is_local(id) {
                temporal_of_term(local.term(id))
            } else {
                temporal_of_id(graph, id)
            }
        }
        Literal(l, _) => temporal_of_lit(l),
        Captured(term) => temporal_of_term(term),
        _ => None,
    }
}

/// Mirrors [`eval_approx_temporal`] on a pre-compiled expression.
pub(super) fn eval_compiled_approx_temporal(graph: &Graph, row: &[Id], e: &CompiledExpr) -> Option<Temporal> {
    if budget::temporal_capacity_active() {
        return None;
    }
    let literal = match e {
        CompiledExpr::Var(col) => {
            let id = row[(*col)?];
            return if id == NO_ID || is_local(id) { None } else { graph.temporal_value(id) };
        }
        CompiledExpr::Literal(l, _) => l,
        CompiledExpr::Captured(term) => captured_literal(term)?,
        _ => return None,
    };
    if literal.language().is_some() {
        return None;
    }
    Temporal::of_lit(literal.value(), literal.datatype().as_str())
}

/// Borrow the digits only after checking the original datatype, including integer subtype facets.
/// Inline integers have no dictionary record and are handled by the caller.
fn exact_digits<'a>(graph: &'a Graph, local: &'a LocalVocab, id: Id) -> Option<&'a str> {
    if id == NO_ID {
        return None;
    }
    if is_local(id) {
        let Term::Literal(l) = local.term(id) else {
            return None;
        };
        return exact_lexical_of_literal(l).filter(|digits| !budget::stop_after_text(digits.len()));
    }
    match graph.dict().term_parts(id) {
        dict::TermParts::Lit {
            value,
            datatype,
            lang: None,
        } if sparq_core::exact_numeric_literal_valid(value, datatype) => {
            (!budget::stop_after_text(value.len())).then_some(value)
        }
        _ => None,
    }
}

/// Exact decimal evaluation on a pre-compiled expression. Mirrors [`eval_dec`]. sq-7d3dj.4.
pub(super) fn eval_compiled_dec(graph: &Graph, local: &LocalVocab, row: &[Id], e: &CompiledExpr) -> Option<Dec> {
    use CompiledExpr::*;
    match e {
        Var(col) => {
            let c = (*col)?;
            let id = row[c];
            if dict::is_inline(id) {
                Some(Dec {
                    mant: (id - dict::INLINE_BASE).into(),
                    scale: 0,
                })
            } else {
                Dec::parse(exact_digits(graph, local, id)?)
            }
        }
        Literal(l, exact) => if *exact { Dec::parse(l.value()) } else { None },
        Captured(term) => exact_lexical_of_term(term).and_then(|s| Dec::parse(&s)),
        Add(a, d) => eval_compiled_dec(graph, local, row, a)?.checked_add(eval_compiled_dec(graph, local, row, d)?),
        Subtract(a, d) => {
            eval_compiled_dec(graph, local, row, a)?.checked_sub(eval_compiled_dec(graph, local, row, d)?)
        }
        Multiply(a, d) => {
            eval_compiled_dec(graph, local, row, a)?.checked_mul(eval_compiled_dec(graph, local, row, d)?)
        }
        UnaryPlus(a) => eval_compiled_dec(graph, local, row, a),
        UnaryMinus(a) => decimal_negation(eval_compiled_dec(graph, local, row, a)?),
        _ => None,
    }
}

/// Exact lexical form for precise decimal/integer comparison. Mirrors [`eval_exact_lexical`]. sq-7d3dj.4.
pub(super) fn eval_compiled_exact_lexical<'a>(
    graph: &'a Graph,
    local: &'a LocalVocab,
    row: &[Id],
    e: &'a CompiledExpr,
) -> Option<Cow<'a, str>> {
    use CompiledExpr::*;
    match e {
        Var(col) => {
            let c = (*col)?;
            let id = row[c];
            if dict::is_inline(id) {
                Some(Cow::Owned((id - dict::INLINE_BASE).to_string()))
            } else {
                exact_digits(graph, local, id).map(Cow::Borrowed)
            }
        }
        Literal(l, exact) => exact.then(|| Cow::Borrowed(l.value())),
        Captured(term) => captured_literal(term).and_then(exact_lexical_of_literal).map(Cow::Borrowed),
        UnaryPlus(a) => eval_compiled_exact_lexical(graph, local, row, a),
        UnaryMinus(a) => eval_compiled_exact_lexical(graph, local, row, a).map(|s| Cow::Owned(match s.strip_prefix('-') {
            Some(r) => r.to_string(),
            None => format!("-{s}"),
        })),
        _ => None,
    }
}

// Keep existing callers on the substrate's single exact decimal comparator.
pub(super) use sparq_substrate::numeric::cmp_plain_decimal as cmp_decimal_str;

/// `true` if the expression performs arithmetic (`+ - * /`, possibly under a unary sign), so a
/// comparison over it must not use the untyped f64 fast path: integer/decimal arithmetic is
/// decided exactly, and float/double arithmetic in its promoted tier by the typed evaluator
/// (e.g. `"16777217"^^xsd:float + 1` rounds to 16777216 in the float tier).
/// The cache handles unary signs unless negation could overflow.
/// Numeric functions are not evaluated by the fast path at all.
pub(super) fn expr_has_arith(e: &Expression) -> bool {
    use Expression::*;
    match e {
        Add(..) | Subtract(..) | Multiply(..) | Divide(..) => true,
        UnaryPlus(a) | UnaryMinus(a) => expr_has_arith(a),
        _ => false,
    }
}

/// Evaluates an expression EXACTLY as a fixed-point decimal, for integer/decimal operands
/// and `+ - *`. `None` for anything not exactly representable this way (division, doubles,
/// non-numeric operands, overflow) — the caller then uses the typed evaluator.
pub(super) fn eval_dec(graph: &Graph, local: &LocalVocab, b: &Bindings, row: &[Id], e: &Expression) -> Option<Dec> {
    use Expression::*;
    match e {
        Variable(v) if local.correlation.contains_key(v) => None,
        Variable(v) => {
            let id = row[b.col(v)?];
            if id == NO_ID {
                None
            } else if is_local(id) {
                exact_lexical_of_term(local.term(id)).and_then(|s| Dec::parse(&s))
            } else {
                Dec::parse(&graph.exact_numeric_lexical(id)?)
            }
        }
        Literal(l) => Dec::parse(exact_lexical_of_literal(l)?),
        Add(a, c) => eval_dec(graph, local, b, row, a)?.checked_add(eval_dec(graph, local, b, row, c)?),
        Subtract(a, c) => eval_dec(graph, local, b, row, a)?.checked_sub(eval_dec(graph, local, b, row, c)?),
        Multiply(a, c) => eval_dec(graph, local, b, row, a)?.checked_mul(eval_dec(graph, local, b, row, c)?),
        UnaryPlus(a) => eval_dec(graph, local, b, row, a),
        UnaryMinus(a) => decimal_negation(eval_dec(graph, local, b, row, a)?),
        _ => None,
    }
}

/// An ORDERING comparison (`<`, `>`, `<=`, `>=`). SPARQL only orders operands of
/// compatible types (numeric vs numeric, boolean vs boolean, or two literals of the
/// same datatype); anything else is a TYPE ERROR (`Value::Error`), which a FILTER
/// turns into "excluded". (Distinct from the lenient total order `compare_values`
/// used by ORDER BY / MIN / MAX, which must order across every type.)
pub(super) fn cmp_expr(graph: &Graph, local: &LocalVocab, b: &Bindings, row: &[Id], a: &Expression, c: &Expression, f: impl Fn(Ordering) -> bool) -> Result<Value, String> {
    if budget::full_comparison() {
        let x = eval_expr(graph, local, b, row, a)?;
        let y = while_held(local, &x, || eval_expr(graph, local, b, row, c))?;
        return Ok(relational_value(&x, &y, false, f));
    }
    // EXACT path: integer/decimal arithmetic (`+ - *`) must not round through f64, which
    // can flip an ordering (`0.1 + 0.2` < `0.3` in f64). Only attempted when arithmetic is
    // present (the common, arithmetic-free comparison keeps the f64 fast path below).
    let arith = expr_has_arith(a) || expr_has_arith(c);
    if arith {
        if let (Some(da), Some(db)) = (eval_dec(graph, local, b, row, a), eval_dec(graph, local, b, row, c)) {
            if let Some(o) = da.cmp(db) {
                return Ok(Value::Bool(f(o)));
            }
        }
    }
    // Fast path: both sides numeric -> compare f64 directly, no term materialised.
    // Reaching here means BOTH operands are numeric, so a `None` partial_cmp is a
    // NaN value (op:numeric ordering of NaN is false) — NOT a cross-type error.
    let fast = if arith { None } else { eval_numeric(graph, local, b, row, a).zip(eval_numeric(graph, local, b, row, c)) };
    if let Some((x, y)) = fast {
        // f64 rounding is monotonic — it only ever COLLAPSES distinct values to equal,
        // never flips an ordering. So re-check exactly ONLY when f64 says equal and distinct
        // values can share that f64 (integers from 2^53).
        if x == y && tie_needs_exact_recheck(x) {
            if let (Some(la), Some(lb)) = (eval_exact_lexical(graph, local, b, row, a), eval_exact_lexical(graph, local, b, row, c)) {
                if let Some(ord) = cmp_decimal_str(&la, &lb) {
                    return Ok(Value::Bool(f(ord)));
                }
            }
        }
        // An unequal pair that `xs:float` promotion could tie takes the typed path below.
        if x == y || !f32_promotion_may_tie(x, y) {
            return Ok(Value::Bool(x.partial_cmp(&y).map(&f).unwrap_or(false)));
        }
    }
    // Cached f64 instants decide same-family pairs that are far apart; anything
    // closer falls through to the exact keys below.
    if let (Some(va), Some(vb)) = (eval_approx_temporal(graph, local, b, row, a), eval_approx_temporal(graph, local, b, row, c)) {
        if va.kind == vb.kind {
            if let Some(o) = approx_temporal_order(va, vb) {
                return Ok(Value::Bool(f(o)));
            }
        }
    }
    // Fast path: both sides temporal -> compare exact borrowed timeline values, no term
    // materialised. `None` from `cmp_t` is exactly the strict path's type-error cases
    // (cross-family dateTime vs date, or mixed timezone presence inside the ±14h window).
    if let (Some(ta), Some(tb)) = (eval_temporal(graph, local, b, row, a), eval_temporal(graph, local, b, row, c)) {
        return Ok(match ExactTemporal::compare(ta, tb) {
            Some(o) => Value::Bool(f(o)),
            None => Value::Error,
        });
    }
    let x = eval_expr(graph, local, b, row, a)?;
    let y = while_held(local, &x, || eval_expr(graph, local, b, row, c))?;
    Ok(relational_value(&x, &y, arith, f))
}

/// The typed result of a relational operator (`<`, `<=`, `>`, `>=`) once both operands are
/// evaluated. An incomparable pair is a type error, EXCEPT two numerics that are unordered
/// because one is NaN: XPath `op:numeric-less-than` / `-greater-than` return false there,
/// whether the NaN is stored or computed. Other unordered numeric pairs are false only when
/// `arith` sent the comparison here (an arithmetic operand the f64 fast path used to decide).
pub(super) fn relational_value(x: &Value, y: &Value, arith: bool, f: impl Fn(Ordering) -> bool) -> Value {
    check_comparison_capacity(x, y);
    // A NaN operand (stored NaN misses the numeric cache and lands here) is false, never a
    // type error, matching the strict-capacity path and XPath numeric comparisons.
    if let (Some(a), Some(b)) = (comparison_numeric(x), comparison_numeric(y)) {
        if a.is_nan() || b.is_nan() {
            return Value::Bool(false);
        }
    }
    match value_compare_strict(x, y).or_else(|| binary_cmp(x, y)) {
        Some(o) => Value::Bool(f(o)),
        None if arith && as_numeric(x).is_some() && as_numeric(y).is_some() => Value::Bool(false),
        None => Value::Error,
    }
}

/// SPARQL `=` (and, negated, `!=`). See [`values_equal`].
pub(super) fn equal_expr(graph: &Graph, local: &LocalVocab, b: &Bindings, row: &[Id], a: &Expression, c: &Expression) -> Result<Value, String> {
    if budget::full_comparison() {
        let x = eval_expr(graph, local, b, row, a)?;
        let y = while_held(local, &x, || eval_expr(graph, local, b, row, c))?;
        return Ok(values_equal(&x, &y).map(Value::Bool).unwrap_or(Value::Error));
    }
    // EXACT integer/decimal arithmetic equality (see `cmp_expr`) — `0.1 + 0.2 = 0.3`.
    let arith = expr_has_arith(a) || expr_has_arith(c);
    if arith {
        if let (Some(da), Some(db)) = (eval_dec(graph, local, b, row, a), eval_dec(graph, local, b, row, c)) {
            if let Some(o) = da.cmp(db) {
                return Ok(Value::Bool(o == Ordering::Equal));
            }
        }
    }
    // Fast path: both numeric (NaN == NaN is false, matching op:numeric-equal).
    let fast = if arith { None } else { eval_numeric(graph, local, b, row, a).zip(eval_numeric(graph, local, b, row, c)) };
    if let Some((x, y)) = fast {
        // Re-check exactly when f64 says equal (see `cmp_expr`): distinct integers from 2^53
        // can share an f64 and must not be reported equal.
        if x == y && tie_needs_exact_recheck(x) {
            if let (Some(la), Some(lb)) = (eval_exact_lexical(graph, local, b, row, a), eval_exact_lexical(graph, local, b, row, c)) {
                if let Some(ord) = cmp_decimal_str(&la, &lb) {
                    return Ok(Value::Bool(ord == Ordering::Equal));
                }
            }
        }
        // An unequal pair that `xs:float` promotion could tie takes the typed path below.
        if x == y || !f32_promotion_may_tie(x, y) {
            return Ok(Value::Bool(x == y));
        }
    }
    // Fast path: both temporal. Same-family operands decide by timeline (`None` =
    // the indeterminate mixed-timezone window -> type error); dateTime and date are
    // DISJOINT value spaces -> known different (matching `values_equal`).
    if let (Some(ta), Some(tb)) = (eval_temporal(graph, local, b, row, a), eval_temporal(graph, local, b, row, c)) {
        if ta.kind != tb.kind {
            return Ok(Value::Bool(false));
        }
        return Ok(match ExactTemporal::compare(ta, tb) {
            Some(o) => Value::Bool(o == Ordering::Equal),
            None => Value::Error,
        });
    }
    let x = eval_expr(graph, local, b, row, a)?;
    let y = while_held(local, &x, || eval_expr(graph, local, b, row, c))?;
    Ok(match values_equal(&x, &y) {
        Some(eq) => Value::Bool(eq),
        None => Value::Error,
    })
}

/// Datatype family of a literal-valued operand, the basis for OPEN-WORLD `=` and
/// the ordering operators: only operands within a comparable family decide; unknown
/// datatypes and ill-formed lexicals are type errors unless the terms are identical.
pub(super) enum LitKind<'a> {
    /// A numeric-datatype operand; `None` = ill-formed or beyond the arithmetic tower.
    Num(Option<Num>),
    Str(&'a str),
    /// A boolean-datatype operand; `None` = ill-formed lexical.
    Bool(Option<bool>),
    /// xsd:dateTime / xsd:dateTimeStamp on the timeline; `None` = ill-formed.
    DateTime(Option<ExactTimeline<'a>>),
    /// xsd:date on the timeline (midnight); `None` = ill-formed.
    Date(Option<ExactTimeline<'a>>),
    /// xsd:time, a duration, or a Gregorian datatype such as xsd:gYear; `None` = ill-formed.
    OtherTime(Option<OtherTime<'a>>),
    /// xsd:hexBinary or xsd:base64Binary; `None` = ill-formed.
    Binary(Option<Binary<'a>>),
    /// Another XSD datatype (anyURI, token, …): (datatype IRI, lexical).
    OtherXsd(&'a str, &'a str),
    /// Language-tagged: (lowercased tag, value, base direction).
    Lang(String, &'a str, Option<oxrdf::BaseDirection>),
    /// A literal of a NON-XSD (unknown) datatype: open-world, never decidable.
    Unknown,
    NotLiteral,
}

pub(super) fn lit_kind(v: &Value) -> LitKind<'_> {
    match v {
        Value::Num(n) => LitKind::Num(Some(*n)),
        Value::Bool(b) => LitKind::Bool(Some(*b)),
        Value::Term(Term::Literal(l)) => {
            if let Some(tag) = l.language() {
                if l.direction().is_some() && budget::canonical_answers() {
                    return LitKind::Unknown;
                }
                return LitKind::Lang(tag.to_ascii_lowercase(), l.value(), l.direction());
            }
            let dt = l.datatype();
            if is_numeric_dt(l) {
                LitKind::Num(Num::of_literal(l))
            } else if dt == xsd::STRING {
                LitKind::Str(l.value())
            } else if dt == xsd::BOOLEAN {
                LitKind::Bool(as_bool_val(v))
            } else if dt == xsd::DATE_TIME || (dt == xsd::DATE_TIME_STAMP && !budget::canonical_answers()) {
                LitKind::DateTime(temporal_of_lit(l).map(|value| value.timeline))
            } else if dt == xsd::DATE {
                LitKind::Date(temporal_of_lit(l).map(|value| value.timeline))
            } else if dt.as_str().starts_with("http://www.w3.org/2001/XMLSchema#") && !budget::canonical_answers() {
                if OtherTime::covers(dt.as_str()) {
                    LitKind::OtherTime(OtherTime::of_lit(l.value(), dt.as_str()))
                } else if Binary::covers(dt.as_str()) {
                    LitKind::Binary(Binary::of_lit(l.value(), dt.as_str()))
                } else {
                    LitKind::OtherXsd(dt.as_str(), l.value())
                }
            } else {
                LitKind::Unknown
            }
        }
        _ => LitKind::NotLiteral,
    }
}

/// Whether `t` is an `xsd:double` / `xsd:float` `NaN` literal: the one RDF term that is
/// not `=` to itself (op:numeric-equal), so identical-term shortcuts must skip it.
pub(super) fn term_is_nan_literal(t: &Term) -> bool {
    matches!(t, Term::Literal(l) if l.language().is_none() && is_nan_lexical(l.value(), l.datatype().as_str()))
}

/// [`term_is_nan_literal`] for an id, without materialising the term.
#[cfg(feature = "id-filter-fastpath")]
pub(super) fn id_is_nan_literal(graph: &Graph, local: &LocalVocab, id: Id) -> bool {
    if id == NO_ID || dict::is_inline(id) {
        false
    } else if is_local(id) {
        term_is_nan_literal(local.term(id))
    } else {
        matches!(graph.dict().term_parts(id), dict::TermParts::Lit { value, datatype, lang: None } if is_nan_lexical(value, datatype))
    }
}

/// XSD's only `NaN` lexical is the exact string `NaN` (no padding, no sign).
pub(super) fn is_nan_lexical(value: &str, datatype: &str) -> bool {
    value == "NaN" && (datatype == xsd::DOUBLE.as_str() || datatype == xsd::FLOAT.as_str())
}

// Exact borrowed date/dateTime keys live in core; approximate load-time epoch
// caches remain available separately for representation consumers.

/// SPARQL `=` (and, negated, `!=`) as a three-valued result: `Some(true/false)` for a
/// decided comparison, `None` for a type error. OPEN-WORLD rules: identical terms are
/// equal regardless of datatype; non-literal terms decide by identity; within a
/// comparable literal family the VALUES decide. [`equal_across`] decides the other pairs.
pub(super) fn values_equal(x: &Value, y: &Value) -> Option<bool> {
    check_comparison_capacity(x, y);
    if matches!(x, Value::Unbound | Value::Error) || matches!(y, Value::Unbound | Value::Error) {
        return None;
    }
    if let (Value::Term(p), Value::Term(q)) = (x, y) {
        if let (Term::Triple(a), Term::Triple(b)) = (p, q) {
            return triples_equal(a, b);
        }
        if p == q {
            // sameTerm decides even for unknown datatypes, except a float/double NaN:
            // op:numeric-equal(NaN, NaN) is false in both capacity modes.
            return Some(!term_is_nan_literal(p));
        }
        if !matches!(p, Term::Literal(_)) || !matches!(q, Term::Literal(_)) {
            return Some(false); // IRI / bnode: identity decides
        }
    }
    let (ka, kb) = (lit_kind(x), lit_kind(y));
    if matches!(ka, LitKind::NotLiteral) || matches!(kb, LitKind::NotLiteral) {
        return Some(false); // computed literal vs non-literal term
    }
    if budget::canonical_answers() && recognized_family(x, &ka)? != recognized_family(y, &kb)? {
        return Some(false);
    }
    use LitKind::*;
    match (&ka, &kb) {
        (Num(Some(a)), Num(Some(b))) => Some(comparison_num_cmp(*a, *b) == Some(Ordering::Equal)),
        (Num(_), Num(_)) => exact_value_cmp(x, y).map(|o| o == Ordering::Equal),
        (Str(a), Str(b)) => Some(a == b),
        (Bool(Some(a)), Bool(Some(b))) => Some(a == b),
        (Bool(_), Bool(_)) => None,
        (DateTime(a), DateTime(b)) | (Date(a), Date(b)) => {
            compare_time(x, y, *a, *b).map(|o| o == Ordering::Equal)
        }
        // date and dateTime values are disjoint -> known different.
        // An ill-formed operand (e.g. a timezone-free dateTimeStamp) is not a value: error.
        (DateTime(Some(_)), Date(Some(_))) | (Date(Some(_)), DateTime(Some(_))) => Some(false),
        // Nor is it known different from a language-tagged literal (#3902): still an error.
        (DateTime(None) | Date(None) | OtherTime(None) | Binary(None), _)
        | (_, DateTime(None) | Date(None) | OtherTime(None) | Binary(None)) => None,
        (OtherTime(Some(a)), OtherTime(Some(b))) => a.equals(*b).or_else(|| equal_across(x, &ka, y, &kb)),
        (Binary(Some(a)), Binary(Some(b))) => match a.compare(*b) {
            Some(order) => Some(order == Ordering::Equal),
            None => equal_across(x, &ka, y, &kb),
        },
        // A language-tagged literal equals only a literal with the same (ci) tag and the same
        // direction, if any.
        (Lang(t1, v1, d1), Lang(t2, v2, d2)) => Some(t1 == t2 && v1 == v2 && d1 == d2),
        (OtherXsd(d1, l1), OtherXsd(d2, l2)) if d1 == d2 => Some(l1 == l2),
        _ => equal_across(x, &ka, y, &kb),
    }
}

/// `=` of two triple terms (RDF 1.2), as `sameValue` of SPARQL 1.2 has it: component by
/// component, with the values of the objects, so `<<( :s :p 01 )>>` equals `<<( :s :p 1 )>>`. An
/// undecided pair of components is an error, even if another pair differs.
fn triples_equal(mut a: &oxrdf::Triple, mut b: &oxrdf::Triple) -> Option<bool> {
    let mut same = true;
    loop {
        same &= a.subject == b.subject && a.predicate == b.predicate;
        match (&a.object, &b.object) {
            (Term::Triple(x), Term::Triple(y)) => (a, b) = (x, y),
            // `NaN` is the same value as itself here, but not in canonical answers.
            (x, y) if !budget::canonical_answers() && term_is_nan_literal(x) && term_is_nan_literal(y) => return Some(same),
            (x, y) => {
                let equal = values_equal(&Value::Term(x.clone()), &Value::Term(y.clone()));
                return equal.map(|o| o && same);
            }
        }
    }
}

/// `=` of two different literals that no operator compares, because of their datatypes.
/// Here the versions of SPARQL differ, see [`EqualitySemantics`](crate::EqualitySemantics).
#[cold]
fn equal_across(x: &Value, kx: &LitKind, y: &Value, ky: &LitKind) -> Option<bool> {
    let tagged = matches!(kx, LitKind::Lang(..)) || matches!(ky, LitKind::Lang(..));
    if budget::dialect().equality == crate::EqualitySemantics::Rec2013 {
        // OPEN WORLD: an error, so `"a"^^ex:dt != "b"^^ex:other` filters the row out. Only a
        // language-tagged literal is KNOWN to differ from any other.
        return tagged.then_some(false);
    }
    match (recognized_family(x, kx), recognized_family(y, ky)) {
        (Some(a), Some(b)) => (a != b).then_some(false),
        // An unknown datatype has no values with a language, as before.
        _ if tagged && (matches!(kx, LitKind::Unknown | LitKind::OtherXsd(..)) || matches!(ky, LitKind::Unknown | LitKind::OtherXsd(..))) => Some(false),
        _ => None,
    }
}

/// Strict SPARQL value comparison for relational operators: `Some(ordering)` only
/// when the operands are value-comparable (same family per [`lit_kind`]), else
/// `None` (a type error).
pub(super) fn value_compare_strict(x: &Value, y: &Value) -> Option<Ordering> {
    use LitKind::*;
    match (lit_kind(x), lit_kind(y)) {
        (Num(Some(a)), Num(Some(b))) => comparison_num_cmp(a, b),
        (Num(_), Num(_)) => exact_value_cmp(x, y),
        (Str(a), Str(b)) => Some(a.cmp(b)),
        (Bool(Some(a)), Bool(Some(b))) => Some(a.cmp(&b)),
        (DateTime(a), DateTime(b)) | (Date(a), Date(b)) => compare_time(x, y, a, b),
        // SPARQL maps no ordering operator to these kinds.
        (Lang(..), Lang(..)) | (OtherXsd(..), OtherXsd(..)) if budget::canonical_answers() => None,
        // Same language tag and direction: compare values (the suites' lenient extension).
        (Lang(t1, v1, d1), Lang(t2, v2, d2)) if t1 == t2 && d1 == d2 => Some(v1.cmp(v2)),
        (OtherTime(Some(a)), OtherTime(Some(b))) => a.compare(b),
        // Same other-XSD datatype: lexical order.
        (OtherXsd(d1, l1), OtherXsd(d2, l2)) if d1 == d2 => Some(l1.cmp(l2)),
        _ => None,
    }
}

/// Binary values by their bytes. ORDER BY keeps the order of their text, which it needs for
/// the ill-formed ones among them, so [`value_compare_strict`] leaves them out.
#[cold]
fn binary_cmp(x: &Value, y: &Value) -> Option<Ordering> {
    match (lit_kind(x), lit_kind(y)) {
        (LitKind::Binary(Some(a)), LitKind::Binary(Some(b))) => a.compare(b),
        _ => None,
    }
}

/// The value space of a well-typed literal of a recognized datatype, named after one of its
/// datatypes. The spaces are disjoint, so literals of two families are known to differ.
fn recognized_family<'a>(v: &'a Value, kind: &LitKind<'a>) -> Option<&'a str> {
    let valid_time = |time: &Option<ExactTimeline>| {
        time.is_some()
            || matches!(v, Value::Term(Term::Literal(l)) if crate::canonical::instant(l.as_ref()).is_some())
    };
    let datatype = || match v {
        Value::Term(Term::Literal(l)) => Some(l.datatype().as_str()),
        _ => None,
    };
    match kind {
        LitKind::Num(n) if n.is_some() || beyond_tower_lexical(v).is_some() => Some("decimal"),
        LitKind::Str(_) => Some("string"),
        LitKind::Bool(Some(_)) => Some("boolean"),
        LitKind::DateTime(t) if valid_time(t) => Some("dateTime"),
        LitKind::Date(t) if valid_time(t) => Some("date"),
        LitKind::Lang(..) => Some("langString"),
        // xsd:dayTimeDuration and xsd:yearMonthDuration are subtypes of xsd:duration.
        LitKind::OtherTime(Some(_)) => datatype().map(|d| if d.ends_with("Duration") { "duration" } else { d.rsplit('#').next().unwrap_or(d) }),
        LitKind::Binary(Some(_)) => datatype(),
        // Any text is a well-formed xsd:anyURI.
        LitKind::OtherXsd(d, _) if *d == xsd::ANY_URI.as_str() => Some(d),
        _ => None,
    }
}

fn compare_time(x: &Value, y: &Value, a: Option<ExactTimeline>, b: Option<ExactTimeline>) -> Option<Ordering> {
    if let Some(order) = a.zip(b).and_then(|(a, b)| a.compare(b)) {
        return Some(order);
    }
    if !budget::canonical_answers() {
        return None;
    }
    let (Value::Term(Term::Literal(x)), Value::Term(Term::Literal(y))) = (x, y) else { return None };
    Some(crate::canonical::instant(x.as_ref())?.cmp(&crate::canonical::instant(y.as_ref())?))
}

/// Classify the bounded numeric value without consuming arithmetic capacity.
/// Exact pairs can fall back to any-length lexicals; other scalar comparisons
/// separately retain their checked operand consumers.
fn comparison_numeric(v: &Value) -> Option<Num> {
    match v {
        Value::Num(n) => Some(*n),
        Value::Term(Term::Literal(l)) => Num::of_literal(l),
        _ => None,
    }
}

fn comparison_num_cmp(a: Num, b: Num) -> Option<Ordering> {
    if let (Some(x), Some(y)) = (a.to_dec(), b.to_dec()) {
        return x.cmp(y)
            .or_else(|| cmp_decimal_str(&a.lexical(), &b.lexical()));
    }
    num_compare(a, b)
}

fn exact_value_cmp(x: &Value, y: &Value) -> Option<Ordering> {
    cmp_decimal_str(&exact_decimal_lexical(x)?, &exact_decimal_lexical(y)?)
}

/// Only two valid exact operands are exempt from arithmetic representation limits.
/// Other scalar comparisons retain the existing sticky strict-capacity checks.
fn check_comparison_capacity(x: &Value, y: &Value) {
    if !budget::strict_numeric() {
        return;
    }
    let exact = |v: &Value| match comparison_numeric(v) {
        Some(n) => n.to_dec().is_some(),
        None => beyond_tower_lexical(v).is_some(),
    };
    if !(exact(x) && exact(y)) {
        let _ = (as_numeric(x), as_numeric(y));
    }
}

/// The TOTAL-order verdict for a same-family temporal pair `value_compare_strict` left
/// indeterminate (the mixed-timezone ±14h window, a month against 30 days) — `None` for
/// every other pair, which
/// keeps the caller's own fallback. Reached ONLY from the `CompareTerm` total order, never
/// from a relational operator. sq-2k5py
#[cold]
pub(super) fn temporal_total_cmp(x: &Value, y: &Value) -> Option<Ordering> {
    match (lit_kind(x), lit_kind(y)) {
        (LitKind::DateTime(Some(a)), LitKind::DateTime(Some(b)))
        | (LitKind::Date(Some(a)), LitKind::Date(Some(b))) => Some(ExactTimeline::compare_total(a, b)),
        (LitKind::OtherTime(Some(a)), LitKind::OtherTime(Some(b))) => Some(a.compare_total(b)),
        _ => None,
    }
}

pub(super) fn as_bool_val(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::Term(Term::Literal(l)) if l.datatype() == xsd::BOOLEAN => match l.value() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// Three-valued effective boolean: `None` is a SPARQL error (type error or unbound),
/// used by the logical operators to implement SPARQL's 3-valued `&&` / `||` / `!`.
pub(super) fn ebv3(v: &Value, semantics: crate::EbvSemantics) -> Option<bool> {
    ebv(v, semantics)
}

pub(super) fn and3(x: Option<bool>, y: Option<bool>) -> Value {
    match (x, y) {
        (Some(false), _) | (_, Some(false)) => Value::Bool(false),
        (Some(true), Some(true)) => Value::Bool(true),
        _ => Value::Error,
    }
}

pub(super) fn or3(x: Option<bool>, y: Option<bool>) -> Value {
    match (x, y) {
        (Some(true), _) | (_, Some(true)) => Value::Bool(true),
        (Some(false), Some(false)) => Value::Bool(false),
        _ => Value::Error,
    }
}

/// TYPED arithmetic with XPath operand promotion: the result carries the promoted
/// datatype (int+int→int, decimal involved→decimal, …, int/int→decimal) and exact
/// int/decimal value. Used for RESULT CONSTRUCTION (BIND / SELECT expressions /
/// aggregates) — the comparison operators keep their f64 fast path (`eval_numeric`),
/// where only the value matters.
pub(super) fn arith(graph: &Graph, local: &LocalVocab, b: &Bindings, row: &[Id], a: &Expression, c: &Expression, op: ArithOp) -> Result<Value, String> {
    let x = eval_expr(graph, local, b, row, a)?;
    let y = while_held(local, &x, || eval_expr(graph, local, b, row, c))?;
    binary(&x, &y, op)
}

/// The value of `+`, `-`, `*` or `/`.
pub(super) fn binary(x: &Value, y: &Value, op: ArithOp) -> Result<Value, String> {
    match (as_numeric(x), as_numeric(y)) {
        (Some(p), Some(q)) => Ok(numeric_capacity::binop(p, q, op).map_or(Value::Error, Value::Num)),
        #[cfg(feature = "sep-0002")]
        _ => date_arithmetic::binop(x, y, op),
        #[cfg(not(feature = "sep-0002"))]
        _ => Ok(Value::Error),
    }
}

/// The TYPED numeric value of an evaluated operand: a computed numeric as-is, a
/// numeric literal parsed per its datatype. `None` for non-numerics AND for
/// ill-formed numeric literals (both are SPARQL type errors in arithmetic).
pub(super) fn as_numeric(v: &Value) -> Option<Num> {
    match v {
        Value::Num(n) => Some(*n),
        Value::Term(Term::Literal(l)) => numeric_capacity::operand(l),
        _ => None,
    }
}

// XPath numeric-unary-plus returns its numeric operand unchanged.
// Validate the value space without imposing the arithmetic representation bound.
pub(super) fn unary_plus(value: Value) -> Value {
    match &value {
        Value::Num(_) => value,
        Value::Term(Term::Literal(l))
            if sparq_core::numeric_literal_valid(l.value(), l.datatype().as_str()) => value,
        _ => Value::Error,
    }
}

// SUBSTR's SPARQL signature requires integer operands, not numeric coercion.
pub(super) fn integer_argument(v: &Value) -> Option<i128> {
    match v {
        Value::Num(Num::Int(n)) => Some(i128::from(*n)),
        Value::Num(Num::Big(n)) => Some(*n),
        Value::Term(Term::Literal(l))
            if l.language().is_none()
                && sparq_core::is_integer_datatype(l.datatype().as_str())
                && sparq_core::numeric_literal_valid(l.value(), l.datatype().as_str()) =>
        {
            numeric_capacity::representable(true,
                l.value().parse().ok())
        }
        _ => None,
    }
}

/// The lexical of a well-formed `xsd:decimal`, `xsd:integer` or unbounded integer-subtype
/// literal too large for the i128 tower (`Num::of_literal` declines it). Such a value is
/// still a number: the ORDER BY total order compares it exactly by its lexical instead of
/// as an opaque string. The raw lexical is validated as is by `numeric_literal_valid`
/// (no trimming of any whitespace, ASCII or Unicode), which also checks a subtype's sign
/// facet. The bounded subtypes (`xsd:long`, ...) cannot hold such a value, so they stay `None`.
pub(super) fn beyond_tower_lexical(v: &Value) -> Option<&str> {
    let Value::Term(Term::Literal(l)) = v else { return None };
    if l.language().is_some() || Num::of_literal(l).is_some() {
        return None;
    }
    let dt = l.datatype();
    let unbounded = dt == xsd::DECIMAL
        || dt == xsd::INTEGER
        || dt == xsd::NEGATIVE_INTEGER
        || dt == xsd::NON_POSITIVE_INTEGER
        || dt == xsd::POSITIVE_INTEGER
        || dt == xsd::NON_NEGATIVE_INTEGER;
    let lex = l.value();
    (unbounded && sparq_core::numeric_literal_valid(lex, dt.as_str()) && split_decimal(lex).is_some())
        .then_some(lex)
}

/// An exact decimal lexical for a numeric `Value`: an integer/decimal (in or beyond the
/// tower). `None` for float/double, whose exact value is its `f64`.
#[cold]
pub(super) fn exact_decimal_lexical(v: &Value) -> Option<String> {
    match comparison_numeric(v) {
        Some(n) if n.to_dec().is_some() => Some(n.lexical()),
        Some(_) => None,
        None => beyond_tower_lexical(v).map(str::to_string),
    }
}

pub(super) fn as_num(v: &Value) -> Option<f64> {
    if budget::strict_numeric() && !matches!(v, Value::Bool(_)) {
        return comparison_numeric(v).map(Num::f64);
    }
    match v {
        Value::Num(n) => Some(n.f64()),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        // Total ordering still needs an image for uncached decimals and NaN.
        // CompareTerm::exact_cmp orders exact values that share an image.
        Value::Term(Term::Literal(l)) => sparq_core::numeric_literal_f64(l.value(), l.datatype().as_str()),
        _ => None,
    }
}

pub(super) fn is_numeric_dt(l: &Literal) -> bool {
    let dt = l.datatype().as_str();
    sparq_core::is_integer_datatype(dt)
        || dt == xsd::DECIMAL.as_str()
        || dt == xsd::DOUBLE.as_str()
        || dt == xsd::FLOAT.as_str()
}

/// Constants and locally interned terms use the same admission rule as stored terms.
#[inline]
pub(super) fn numeric_cache_f64(l: &Literal) -> Option<f64> {
    sparq_core::numeric_cache_value(l.value(), l.datatype().as_str())
}

// sq-vezew (epic sq-qonbz, Phase 4): the engine implements the substrate's
// `CompareTerm` trait for its `Value` — a set of ZERO-COST wrappers over the existing
// `value_str` / `as_num` / `value_compare_strict` helpers — so the shared
// `compare::compare_terms` total-order algorithm can drive the engine's `Value` with no vtable.
// The class ranks, the within-class string / numeric / strict arms, and the recursive
// triple-term order all live in the substrate now; this impl only surfaces the observations.
impl CompareTerm for Value {
    #[inline]
    fn term_class(&self) -> TermClass {
        match self {
            Value::Unbound | Value::Error => TermClass::ErrorOrUnbound,
            Value::Term(Term::BlankNode(_)) => TermClass::Blank,
            Value::Term(Term::NamedNode(_)) => TermClass::Iri,
            // SPARQL 1.2 total-order extension: triple terms sort AFTER literals.
            Value::Term(Term::Triple(_)) => TermClass::Triple,
            _ => TermClass::Literal, // literals, incl. computed numerics / booleans
        }
    }
    #[inline]
    fn literal_kind(&self) -> LiteralKind {
        // sq-wjl8i / sq-74oy4: the kind-first rank of the total order. Numeric
        // tracks the `as_num` membership (the same set the numeric arm compares), which is
        // now DATATYPE-AWARE (sq-74oy4): a lexical ill-formed FOR its datatype (e.g.
        // "1.5"^^xsd:integer) is NOT numeric here and classifies as Other (lexical order) —
        // matching `of_literal` and keeping the Numeric kind purely value-ordered (a kind
        // mixing value-ordered and type-error pairs is intransitive — the very bug this rank
        // removes; pre-sq-74oy4 the lenient `as_num` wrongly kept such a lexical Numeric).
        // A computed boolean (whose f64 view is 0.0/1.0) classifies as Boolean, keeping it in
        // one kind with boolean LITERALS (both order `false < true` via `strict_cmp`). An
        // ill-formed boolean is Other: "1" = "true" by value, but "maybe" is lexically
        // between them, so keeping it in the Boolean kind made the order cyclic.
        match lit_kind(self) {
            LitKind::Bool(Some(_)) => LiteralKind::Boolean,
            LitKind::Num(_) if as_num(self).is_some() || beyond_tower_lexical(self).is_some() => {
                LiteralKind::Numeric
            }
            LitKind::Str(_) => LiteralKind::String,
            LitKind::Lang(..) => LiteralKind::Lang,
            LitKind::DateTime(Some(_)) => LiteralKind::DateTime,
            LitKind::Date(Some(_)) => LiteralKind::Date,
            LitKind::OtherTime(Some(_)) => LiteralKind::OtherTime,
            // Ill-formed numerics/booleans/temporals, other-XSD, unknown datatypes (and the
            // unreachable non-literal case — `compare_terms` gates on the class).
            _ => LiteralKind::Other,
        }
    }
    #[inline]
    fn value_str(&self) -> Option<String> {
        value_str(self)
    }
    #[inline]
    fn as_f64(&self) -> Option<f64> {
        // A well-formed integer/decimal beyond the i128 tower has no `Num`, but it is still a
        // number: its correctly-rounded f64 (monotonic, possibly +-INF) orders it, and an f64
        // tie is rechecked exactly in `exact_cmp`.
        as_num(self).or_else(|| beyond_tower_lexical(self).and_then(parse_xsd_f64))
    }
    #[inline]
    fn exact_cmp(&self, other: &Self) -> Option<Ordering> {
        // sq-rikm7 / sq-wjl8i: f64-collapse recheck — when the
        // lenient `as_num` arm reports two numeric literals EQUAL, the pair rechecks
        // under `Num::cmp_total`, the EXACT-RATIONAL total order: exact via the decimal
        // tower for int/decimal pairs, exact against the double's exact decimal
        // expansion for the MIXED exact/inexact pair (the pre-fix `num_compare`
        // fallback kept the collapsed f64 verdict there, which made the order
        // intransitive at the 2^53 collapse — witness 1 of sq-wjl8i). The relational
        // `<`/`=` (`cmp_expr`, via `num_compare`) deliberately KEEPS its own semantics; this total
        // order refines only their ties. Beyond-tower exact values use lexicals below.
        match (comparison_numeric(self), comparison_numeric(other)) {
            (Some(a), Some(b)) => {
                // Two in-tower decimals whose scale alignment overflows i128 would fall
                // back to their (equal) f64 images; compare their exact lexicals instead,
                // the same exact order a beyond-tower lexical gets below, so the total
                // order stays transitive across the tower boundary.
                if let (Some(x), Some(y)) = (a.to_dec(), b.to_dec()) {
                    if x.cmp(y).is_none() {
                        return cmp_decimal_str(&a.lexical(), &b.lexical());
                    }
                }
                Some(a.cmp_total(b))
            }
            // At least one side is beyond the i128 tower: compare exact decimal lexicals
            // (arbitrary precision), or an exact lexical against a float/double's value.
            _ => match (exact_decimal_lexical(self), exact_decimal_lexical(other)) {
                (Some(a), Some(b)) => cmp_decimal_str(&a, &b),
                (Some(a), None) => Some(cmp_exact_lex_f64(&a, as_num(other)?)),
                (None, Some(b)) => Some(cmp_exact_lex_f64(&b, as_num(self)?).reverse()),
                (None, None) => None,
            },
        }
    }
    #[inline]
    fn strict_cmp(&self, other: &Self) -> Option<Ordering> {
        // dateTime/date by timeline, same-tag / same-other-XSD lexically — when comparable.
        // sq-2k5py: `value_compare_strict` is the RELATIONAL comparison, so it
        // leaves the mixed-timezone window indeterminate; for the TOTAL order that `None`
        // would drop the pair to `compare_terms`' lexical fallback INSIDE the DateTime kind,
        // which is intransitive (`Timeline::cmp_tl_total`'s witness). Only on that `None` —
        // so the decided path costs nothing — re-decide a same-family temporal pair under
        // the total-order extension. Relational `<`/`>`/`=` keep the type error.
        value_compare_strict(self, other).or_else(|| temporal_total_cmp(self, other))
    }
    #[inline]
    fn triple_parts(&self) -> Option<[Self; 3]> {
        let Value::Term(Term::Triple(t)) = self else {
            return None;
        };
        // The subject (named-or-blank) and predicate (always an IRI) are lifted to `Value`s so
        // the generic recursion classifies + compares them by exactly the rules `compare_values`
        // applied inline: the subject by blank/IRI string, the predicate by IRI string (== its
        // `as_str().cmp(..)`), the object under the full order.
        let subject = Value::Term(match &t.subject {
            NamedOrBlankNode::NamedNode(n) => Term::NamedNode(n.clone()),
            NamedOrBlankNode::BlankNode(b) => Term::BlankNode(b.clone()),
        });
        let predicate = Value::Term(Term::NamedNode(t.predicate.clone()));
        let object = Value::Term(t.object.clone());
        Some([subject, predicate, object])
    }
}

/// The TOTAL order for ORDER BY (and the MIN/MAX fallback): SPARQL orders
/// unbound < blank nodes < IRIs < literals (< triple terms), then literals KIND-FIRST —
/// a fixed `LiteralKind` rank between literal kinds (numeric < boolean < dateTime <
/// date < string < language-tagged < other times < other), value order only WITHIN a kind (numerics
/// by exact value with NaN first, dates, times and durations by value, else lexically).
///
/// sq-vezew: the algorithm lives in `sparq_substrate::compare::compare_terms`,
/// generic over the `CompareTerm` trait the engine implements for `Value` above — a thin
/// monomorphised call into the shared substrate. sq-wjl8i: the order is
/// deliberately NOT the pre-move lexical-fallback body — cross-kind lexical fallback,
/// collapsed mixed-tier f64 ties and NaN partiality made it intransitive (three
/// machine-checked witnesses; see the substrate module docs for what is spec-mandated
/// vs a documented extension). Relational `<` / `=` semantics are UNTOUCHED.
#[inline]
pub(super) fn compare_values(x: &Value, y: &Value) -> Option<Ordering> {
    compare_terms(x, y)
}

/// Adapts validated numeric window keys to the engine's total numeric order.
#[cfg(feature = "window-functions")]
pub(crate) fn compare_numeric_literals(a: &Literal, b: &Literal) -> Ordering {
    let a = Value::Term(Term::Literal(a.clone()));
    let b = Value::Term(Term::Literal(b.clone()));
    compare_values(&a, &b).unwrap_or(Ordering::Equal)
}

/// Evaluates the second operand of a binary operator while the first one is counted: each
/// level of a nested expression keeps one.
#[inline]
fn while_held<T>(
    local: &LocalVocab,
    first: &Value,
    second: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let held = local.strings.scoped();
    held.add_value(first)?;
    second()
}

/// SPARQL built-in function calls (`STR`, `LANG`, `CONCAT`, `SUBSTR`, type tests, numeric, …).
/// Unsupported functions return an error. SPARQL type errors map to
/// `Value::Error` (EBV false, unbound on BIND).
///
/// Inner body of SPARQL function evaluation, generic over the per-argument evaluator `ev`.
/// Called both from [`eval_function`] (with `eval_expr` as evaluator) and from [`eval_compiled`]
/// (with `eval_compiled` as evaluator). sq-7d3dj.4.
///
/// `written_pattern`: the second argument is a constant of the query text. Any other pattern
/// of REGEX and REPLACE is bounded by [`computed_strings::ComputedStrings::check_pattern`].
pub(super) fn eval_function_inner<E: Fn(usize) -> Result<Value, String>>(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    f: &spargebra::algebra::Function,
    nargs: usize,
    #[cfg_attr(not(feature = "regex"), allow(unused_variables))] written_pattern: bool,
    ev: E,
) -> Result<Value, String> {
    use spargebra::algebra::Function as F;
    let simple = |s: String| Value::Term(Term::Literal(Literal::new_simple_literal(computed_strings::compact(s))));
    // Both operands as ARGUMENT-COMPATIBLE string literals (second simple/xsd:string,
    // or same language tag as the first), else `Value::Error`.
    let str_compat2 = |a: &Value, c: &Value, g: &dyn Fn(&str, &str) -> bool| match (str_lit(a), str_lit(c)) {
        (Some((x, lx)), Some((y, ly))) if ly.is_none() || ly == lx => Value::Bool(g(&x, &y)),
        _ => Value::Error,
    };
    let result = match f {
        // (sq-qeltv) STR is defined over LITERALS and IRIs only, per SPARQL 1.1
        // §17.4.2.5 (`simple literal STR(literal ltrl)` / `simple literal STR(IRI rsrc)`).
        // A blank-node operand is a TYPE ERROR — the old `value_str` coercion leaked the
        // ENGINE-INTERNAL bnode label (not a principled §17.3.1 extension: the label is
        // dictionary-private and unstable). Unbound / errored / triple-term operands stay
        // errors as before; computed numerics/booleans are literal values, so they pass.
        // Differential (bead): Oxigraph errors here too; rdflib leniently returns ITS
        // internal label — divergent-by-engine, exactly why the label must not leak.
        F::Str => string_form(&ev(0)?).map_or(Value::Error, simple),
        // STRLEN's operand is a STRING LITERAL (simple / lang-tagged /
        // xsd:string), per SPARQL 1.1 §17.4.3.2 `xsd:integer STRLEN(string literal)`.
        // An IRI / number / boolean is a TYPE ERROR — NOT its STR() length (the old
        // `value_str` coercion wrongly returned `STRLEN(<iri>)` = the IRI's length).
        F::StrLen => str_lit(&ev(0)?).map(|(s, _)| Value::Num(Num::Int(s.chars().count() as i64))).unwrap_or(Value::Error),
        // UCASE/LCASE/SUBSTR operate on string literals and preserve the language tag
        // of the argument (simple in, simple out; "bar"@en in, "BAR"@en out).
        F::UCase => match str_lit(&ev(0)?) {
            Some((s, lang)) => {
                computed_strings::check_case(&local.strings, &s, char::to_uppercase)?;
                lit_with_lang(s.to_uppercase(), lang.as_deref())
            }
            None => Value::Error,
        },
        F::LCase => match str_lit(&ev(0)?) {
            Some((s, lang)) => {
                computed_strings::check_case(&local.strings, &s, char::to_lowercase)?;
                lit_with_lang(s.to_lowercase(), lang.as_deref())
            }
            None => Value::Error,
        },
        F::Lang => match ev(0)? {
            Value::Term(Term::Literal(l)) => simple(l.language().unwrap_or("").to_string()),
            Value::Num(_) | Value::Bool(_) => simple(String::new()),
            _ => Value::Error,
        },
        F::Datatype => match ev(0)? {
            Value::Term(Term::Literal(l)) => Value::Term(Term::NamedNode(l.datatype().into_owned())),
            // A computed numeric knows its promoted XSD type (the type-promotion suite
            // checks `datatype(?l + ?r)` across the whole tower).
            Value::Num(n) => Value::Term(Term::NamedNode(n.datatype().into_owned())),
            Value::Bool(_) => Value::Term(Term::NamedNode(xsd::BOOLEAN.into_owned())),
            _ => Value::Error,
        },
        // CONCAT: all operands must be string literals. The result carries a language
        // tag only when every operand has the SAME tag; otherwise it is simple.
        F::Concat => {
            let mut s = String::new();
            let mut lang: Option<Option<String>> = None; // common-tag accumulator
            // Evaluating a nested argument keeps the text gathered so far.
            let held = local.strings.scoped();
            for i in 0..nargs {
                match str_lit(&ev(i)?) {
                    Some((p, l)) => {
                        local.strings.check_len(s.len().saturating_add(p.len()))?;
                        if i == 0 {
                            s = p;
                        } else {
                            s.push_str(&p);
                        }
                        held.grow_to(s.len())?;
                        lang = Some(match lang {
                            None => l,
                            Some(prev) if prev == l => prev,
                            Some(_) => None,
                        });
                    }
                    None => return Ok(Value::Error),
                }
            }
            lit_with_lang(s, lang.flatten().as_deref())
        }
        F::Contains => str_compat2(&ev(0)?, &ev(1)?, &|a, c| a.contains(c)),
        F::StrStarts => str_compat2(&ev(0)?, &ev(1)?, &|a, c| a.starts_with(c)),
        F::StrEnds => str_compat2(&ev(0)?, &ev(1)?, &|a, c| a.ends_with(c)),
        // STRBEFORE/STRAFTER: arguments must be compatible (second simple/xsd:string,
        // or same language tag). On a match the result carries the FIRST argument's
        // language tag; no match gives the empty simple literal.
        F::StrBefore => match (str_lit(&ev(0)?), str_lit(&ev(1)?)) {
            (Some((a, la)), Some((c, lc))) if lc.is_none() || lc == la => match a.find(&c) {
                Some(i) => lit_with_lang(a[..i].to_string(), la.as_deref()),
                None => simple(String::new()),
            },
            _ => Value::Error,
        },
        F::StrAfter => match (str_lit(&ev(0)?), str_lit(&ev(1)?)) {
            (Some((a, la)), Some((c, lc))) if lc.is_none() || lc == la => match a.find(&c) {
                Some(i) => lit_with_lang(a[i + c.len()..].to_string(), la.as_deref()),
                None => simple(String::new()),
            },
            _ => Value::Error,
        },
        F::SubStr => {
            let (s, lang) = match str_lit(&ev(0)?) {
                Some(x) => x,
                None => return Ok(Value::Error),
            };
            let start = match integer_argument(&ev(1)?) {
                Some(n) => n,
                None => return Ok(Value::Error),
            };
            // XPath positions satisfy start <= position < start+length.
            // Clipping the start before adding length incorrectly extends slices
            // that start before position one. Widen before addition to avoid overflow.
            let end = if nargs >= 3 {
                let len = match integer_argument(&ev(2)?) {
                    Some(n) => n.max(0),
                    None => return Ok(Value::Error),
                };
                start.saturating_add(len)
            } else {
                i128::MAX
            };
            let out = s.chars().enumerate().take_while(|(i, _)| (*i as i128 + 1) < end).filter_map(|(i, ch)| {
                let position = i as i128 + 1;
                (position >= start && position < end).then_some(ch)
            }).collect();
            lit_with_lang(out, lang.as_deref())
        }
        // ENCODE_FOR_URI's operand is a STRING LITERAL, per SPARQL 1.1
        // §17.4.3.12 `simple literal ENCODE_FOR_URI(string literal)`. A number / IRI /
        // boolean is a TYPE ERROR — the old `value_str` coercion wrongly encoded e.g.
        // `ENCODE_FOR_URI(123)` to the simple literal "123".
        F::EncodeForUri => match str_lit(&ev(0)?) {
            Some((s, _)) => {
                computed_strings::check_encode_for_uri(&local.strings, &s)?;
                simple(sparq_core::percent::encode(&s))
            }
            None => Value::Error,
        },
        F::Iri => match ev(0)? {
            // An IRI argument passes through unchanged.
            Value::Term(Term::NamedNode(n)) => Value::Term(Term::NamedNode(n)),
            v => match str_lit(&v) {
                // String literal: absolute IRIs pass; relative ones resolve against BASE.
                Some((s, None)) => resolve_iri(&s).map(|n| Value::Term(Term::NamedNode(n))).unwrap_or(Value::Error),
                _ => Value::Error,
            },
        },
        // (sq-qeltv) The type-test builtins take an RDF TERM: an unbound (or
        // already-errored) operand is a TYPE ERROR per SPARQL 1.1 §17.2 — so
        // `FILTER(!isIRI(?unbound))` DROPS the row (`!error` = error), where the old
        // `false` leniency kept it. Mirrors the `IsTriple` / `HasLang` arms below;
        // differential (bead): Oxigraph AND rdflib both drop the row.
        F::IsIri => match ev(0)? {
            Value::Unbound | Value::Error => Value::Error,
            v => Value::Bool(matches!(v, Value::Term(Term::NamedNode(_)))),
        },
        F::IsBlank => match ev(0)? {
            Value::Unbound | Value::Error => Value::Error,
            v => Value::Bool(matches!(v, Value::Term(Term::BlankNode(_)))),
        },
        F::IsLiteral => match ev(0)? {
            Value::Unbound | Value::Error => Value::Error,
            v => Value::Bool(matches!(v, Value::Term(Term::Literal(_)) | Value::Num(_) | Value::Bool(_))),
        },
        F::IsNumeric => match ev(0)? {
            Value::Unbound | Value::Error => Value::Error,
            Value::Num(_) => Value::Bool(true),
            Value::Term(Term::Literal(l)) => Value::Bool(sparq_core::numeric_literal_valid(l.value(), l.datatype().as_str())),
            _ => Value::Bool(false),
        },
        // ABS/CEIL/FLOOR/ROUND preserve the argument's numeric DATATYPE
        // (CEIL("2.5"^^xsd:decimal) is "3"^^xsd:decimal, not xsd:integer).
        F::Abs => as_numeric(&ev(0)?).and_then(|n| numeric_capacity::unary(n, Num::abs)).map(Value::Num).unwrap_or(Value::Error),
        F::Ceil => as_numeric(&ev(0)?).and_then(|n| numeric_capacity::unary(n, Num::ceil)).map(Value::Num).unwrap_or(Value::Error),
        F::Floor => as_numeric(&ev(0)?).and_then(|n| numeric_capacity::unary(n, Num::floor)).map(Value::Num).unwrap_or(Value::Error),
        F::Round => as_numeric(&ev(0)?).and_then(|n| numeric_capacity::unary(n, Num::round)).map(Value::Num).unwrap_or(Value::Error),
        // STRDT(lexical, datatypeIRI) -> typed literal. The first argument must be a
        // SIMPLE literal (= xsd:string in RDF 1.1) — lang-tagged / typed input errors.
        F::StrDt => match (str_lit(&ev(0)?), ev(1)?) {
            (Some((lex, None)), Value::Term(Term::NamedNode(dt))) => {
                budget::check_temporal(&lex, dt.as_str())?;
                Value::Term(Term::Literal(Literal::new_typed_literal(lex, dt)))
            }
            _ => Value::Error,
        },
        // STRLANG(lexical, langTag) -> language-tagged literal; both arguments must be
        // simple literals.
        F::StrLang => match (str_lit(&ev(0)?), str_lit(&ev(1)?)) {
            (Some((lex, None)), Some((lang, None))) => match Literal::new_language_tagged_literal(lex, lang) {
                Ok(l) => Value::Term(Term::Literal(l)),
                Err(_) => Value::Error,
            },
            _ => Value::Error,
        },
        // LANGMATCHES(tag, range) — RFC 4647 basic filtering (`*` matches any non-empty tag).
        // Both operands are STRING LITERALS, per SPARQL 1.1 §17.4.3.15
        // `xsd:boolean langMatches(simple literal, simple literal)`. A number / IRI /
        // boolean operand is a TYPE ERROR — the old `value_str` coercion wrongly
        // stringified e.g. `LANGMATCHES(123, "en")` to "123" and returned `false`
        // (a value) instead of an error.
        F::LangMatches => match (str_lit(&ev(0)?), str_lit(&ev(1)?)) {
            (Some((tag, _)), Some((range, _))) => {
                let (tag, range) = (tag.to_ascii_lowercase(), range.to_ascii_lowercase());
                let m = if range == "*" {
                    !tag.is_empty()
                } else {
                    tag == range || tag.starts_with(&format!("{range}-"))
                };
                Value::Bool(m)
            }
            _ => Value::Error,
        },
        // Hash builtins: operand must be a simple literal / xsd:string; lowercase hex out.
        #[cfg(feature = "digest")]
        F::Md5 => digest_hex::<md5::Md5>(&ev(0)?),
        #[cfg(feature = "digest")]
        F::Sha1 => digest_hex::<sha1::Sha1>(&ev(0)?),
        #[cfg(feature = "digest")]
        F::Sha256 => digest_hex::<sha2::Sha256>(&ev(0)?),
        #[cfg(feature = "digest")]
        F::Sha384 => digest_hex::<sha2::Sha384>(&ev(0)?),
        #[cfg(feature = "digest")]
        F::Sha512 => digest_hex::<sha2::Sha512>(&ev(0)?),
        // TZ(xsd:dateTime) -> the timezone part of the lexical form as a simple
        // literal ("Z", "±hh:mm", or "" when absent).
        F::Tz => datetime_arg_tz(&ev(0)?).map(simple).unwrap_or(Value::Error),
        // TIMEZONE(xsd:dateTime) -> xsd:dayTimeDuration; no timezone is a type error.
        F::Timezone => match datetime_arg_tz(&ev(0)?).as_deref().and_then(tz_to_duration) {
            Some(d) => Value::Term(Term::Literal(Literal::new_typed_literal(d, xsd::DAY_TIME_DURATION))),
            None => Value::Error,
        },
        F::BNode => {
            use view::BNODE_PREFIX;
            let fallback;
            let occupied = match &local.blank_nodes {
                Some(nodes) => nodes,
                None => {
                    fallback = view::BlankNodes::new(local.dataset.unwrap_or(graph), view::snapshot());
                    &fallback
                }
            };
            if nargs == 0 {
                // BNODE(): a fresh blank node per call.
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                fresh_bnode(occupied, format_args!("{BNODE_PREFIX}{n}"))?
            } else {
                // Equal arguments within one solution share a blank node.
                match string_literal(&ev(0)?) {
                    Some(s) => {
                        let (scope, idx) = b.bnode_solution(ROW_INDEX.get());
                        fresh_bnode(
                            occupied,
                            format_args!("{BNODE_PREFIX}{scope:x}r{idx}h{:016x}", fx64(&s)),
                        )?
                    }
                    None => Value::Error,
                }
            }
        }
        // ---- Builtin memoisation policy (sq-98w7z.1) ----------------------
        // ALLOW (memoised, keyed on the argument VALUES — pure, so a hit is
        //   result-identical to a fresh evaluation): the REGEX()/REPLACE() compiled
        //   `(pattern, flags)` via `regex_cache`, the one per-row builtin cost worth a
        //   memo (compile is µs-scale vs ns-scale match). Compile FAILURES are memoised
        //   too — an invalid pattern stays a per-row type error.
        // PINNED (not memoised — spec-MANDATED constancy): NOW() formats the
        //   execution-scoped `query_now` instant (SPARQL 1.1 §17.4.5.1); the next
        //   execution re-samples.
        // DENY (non-deterministic — MUST re-evaluate on every call; memoising any of
        //   these would silently collapse per-row freshness): RAND(), UUID(), STRUUID(),
        //   no-arg BNODE() (fresh label per call), and every REGISTERED custom function
        //   (`FunctionRegistry` makes no purity promise). The freshness-per-row test is
        //   `nondeterministic_builtins_fresh_per_call_never_memoised`.
        // Everything else (UCASE, STR, numeric ops, …) evaluates directly: value-keyed
        // memoisation of ns-scale pure builtins costs more in key hashing than it saves.
        //
        // NOW(): the execution's pinned instant as xsd:dateTime. RAND(): xsd:double in
        // [0, 1) from a per-thread splitmix64 seeded once from the platform RNG (see
        // `rand_unit`). All four need a clock or entropy source: always present on
        // native, behind `wasm-volatile-builtins` on wasm32, absent in proof guests.
        #[cfg(all(not(target_os = "zkvm"), any(not(target_arch = "wasm32"), feature = "wasm-volatile-builtins")))]
        F::Now => Value::Term(Term::Literal(Literal::new_typed_literal(now_lexical(), xsd::DATE_TIME))),
        #[cfg(all(not(target_os = "zkvm"), any(not(target_arch = "wasm32"), feature = "wasm-volatile-builtins")))]
        F::Rand => Value::Num(Num::Double(rand_unit::next())),
        #[cfg(all(not(target_os = "zkvm"), any(not(target_arch = "wasm32"), feature = "wasm-volatile-builtins")))]
        F::Uuid => rand_unit::uuid_v4().map_or(Value::Error, |u| {
            Value::Term(Term::NamedNode(oxrdf::NamedNode::new_unchecked(format!("urn:uuid:{u}"))))
        }),
        #[cfg(all(not(target_os = "zkvm"), any(not(target_arch = "wasm32"), feature = "wasm-volatile-builtins")))]
        F::StrUuid => rand_unit::uuid_v4().map_or(Value::Error, simple),
        // xsd:dateTime accessors — parse the lexical form and return the numeric component.
        #[cfg(feature = "sep-0002")]
        F::Adjust if !budget::canonical_answers() => date_functions::adjust(&ev(0)?, &ev(1)?)?,
        F::Year => datetime_field(&ev(0)?, 0),
        F::Month => datetime_field(&ev(0)?, 1),
        F::Day => datetime_field(&ev(0)?, 2),
        F::Hours => datetime_field(&ev(0)?, 3),
        F::Minutes => datetime_field(&ev(0)?, 4),
        F::Seconds => datetime_field(&ev(0)?, 5),
        // REGEX/REPLACE: the text operand must be a string literal (an IRI or non-string
        // literal is a type error); REPLACE's result keeps the text's language tag.
        #[cfg(feature = "regex")]
        F::Regex => {
            let (text, pat) = match (str_lit(&ev(0)?), value_str(&ev(1)?)) {
                (Some((t, _)), Some(p)) => (t, p),
                _ => return Ok(Value::Error),
            };
            let flags = if nargs >= 3 { value_str(&ev(2)?).unwrap_or_default() } else { String::new() };
            if !written_pattern {
                local.strings.check_pattern(pat.len())?;
            }
            match regex_cache::get(&pat, &flags, written_pattern) {
                Some(re) => Value::Bool(re.is_match(&text)),
                None => Value::Error,
            }
        }
        #[cfg(feature = "regex")]
        F::Replace => {
            let (text, lang, pat, rep) = match (str_lit(&ev(0)?), value_str(&ev(1)?), value_str(&ev(2)?)) {
                (Some((t, lang)), Some(p), Some(r)) => (t, lang, p, r),
                _ => return Ok(Value::Error),
            };
            let flags = if nargs >= 4 { value_str(&ev(3)?).unwrap_or_default() } else { String::new() };
            if !written_pattern {
                local.strings.check_pattern(pat.len())?;
            }
            match regex_cache::get(&pat, &flags, written_pattern) {
                Some(re) => {
                    let rep = if flags.contains('q') {
                        Cow::Owned(rep.replace('$', "$$"))
                    } else {
                        match sparq_substrate::xpath_regex::replacement(&rep, re.captures_len() - 1) {
                            Some(rep) => rep,
                            None => return Ok(Value::Error),
                        }
                    };
                    let replaced = computed_strings::replace_all(&local.strings, &re, &text, &rep)?;
                    lit_with_lang(replaced, lang.as_deref())
                }
                None => Value::Error,
            }
        }
        // ---- SPARQL 1.2 triple-term builtins ------------------------------------
        // TRIPLE(s, p, o): s must be an IRI / blank node, p an IRI, o any RDF term.
        F::Triple => {
            let subject = match ev(0)? {
                Value::Term(Term::NamedNode(n)) => NamedOrBlankNode::NamedNode(n),
                Value::Term(Term::BlankNode(b)) => NamedOrBlankNode::BlankNode(b),
                _ => return Ok(Value::Error),
            };
            let predicate = match ev(1)? {
                Value::Term(Term::NamedNode(n)) => n,
                _ => return Ok(Value::Error),
            };
            let Some(object) = value_as_term(&ev(2)?) else {
                return Ok(Value::Error);
            };
            Value::Term(Term::Triple(Box::new(oxrdf::Triple::new(subject, predicate, object))))
        }
        F::IsTriple => match ev(0)? {
            Value::Term(Term::Triple(_)) => Value::Bool(true),
            Value::Unbound | Value::Error => Value::Error,
            _ => Value::Bool(false),
        },
        F::Subject => match ev(0)? {
            Value::Term(Term::Triple(t)) => Value::Term(match t.subject {
                NamedOrBlankNode::NamedNode(n) => Term::NamedNode(n),
                NamedOrBlankNode::BlankNode(b) => Term::BlankNode(b),
            }),
            _ => Value::Error,
        },
        F::Predicate => match ev(0)? {
            Value::Term(Term::Triple(t)) => Value::Term(Term::NamedNode(t.predicate)),
            _ => Value::Error,
        },
        F::Object => match ev(0)? {
            Value::Term(Term::Triple(t)) => Value::Term(t.object),
            _ => Value::Error,
        },
        // ---- SPARQL 1.2 language / base-direction builtins -----------------------
        // hasLANG / hasLANGDIR: a boolean property of any RDF TERM (an IRI is simply
        // `false`); only unbound/error operands propagate the error.
        F::HasLang => match ev(0)? {
            Value::Term(Term::Literal(l)) => Value::Bool(l.language().is_some()),
            Value::Unbound | Value::Error => Value::Error,
            _ => Value::Bool(false),
        },
        F::HasLangDir => match ev(0)? {
            Value::Term(Term::Literal(l)) => Value::Bool(l.direction().is_some()),
            Value::Unbound | Value::Error => Value::Error,
            _ => Value::Bool(false),
        },
        // LANGDIR mirrors LANG: "" for a literal without a base direction, type error
        // on non-literals.
        F::LangDir => match ev(0)? {
            Value::Term(Term::Literal(l)) => simple(l.direction().map(|d| d.to_string()).unwrap_or_default()),
            Value::Num(_) | Value::Bool(_) => simple(String::new()),
            _ => Value::Error,
        },
        // STRLANGDIR(lexical, langTag, "ltr"|"rtl") -> directional language-tagged
        // literal; all three must be simple literals, the tag non-empty and valid,
        // the direction exactly lowercase "ltr"/"rtl".
        F::StrLangDir => match (str_lit(&ev(0)?), str_lit(&ev(1)?), str_lit(&ev(2)?)) {
            (Some((lex, None)), Some((lang, None)), Some((dir, None))) => {
                let dir = match dir.as_str() {
                    "ltr" => oxrdf::BaseDirection::Ltr,
                    "rtl" => oxrdf::BaseDirection::Rtl,
                    _ => return Ok(Value::Error),
                };
                match Literal::new_directional_language_tagged_literal(lex, lang, dir) {
                    Ok(l) => Value::Term(Term::Literal(l)),
                    Err(_) => Value::Error,
                }
            }
            _ => Value::Error,
        },
        // XSD constructor casts: xsd:integer(?x), xsd:decimal(?x), … (SPARQL 17.5),
        // then the installed extension-function registry (SPARQL 17.6; see
        // `query_with_functions` / `with_functions` in lib.rs). An IRI that is
        // neither stays the same hard query error as before the registry existed.
        F::Custom(nn) => {
            // (sq-v411r, survey §B2) MULTIPLICITY(): the SPARQL 1.2 algebra's
            // `multiplicity` device, parsed as the reserved-IRI `Function::Custom` so the
            // shared enum stays byte-compatible downstream. Inside an aggregate argument it
            // is the bag cardinality (`xsd:integer`) of the current group member's solution
            // within its group multiset, so `SUM(?x * MULTIPLICITY())` is the multiset-
            // weighted sum. The evaluator installs the per-member value before each
            // `eval_expr`; OUTSIDE an aggregate the context is absent and the call is an
            // expression error (only meaningful over a multiset). Checked BEFORE the cast /
            // registry so the reserved IRI can never be shadowed. NOT a W3C-standard
            // callable builtin — see the README.
            if nargs == 0 && nn.as_str() == MULTIPLICITY_FN_IRI {
                return Ok(match multiplicity::current() {
                    Some(card) => Value::Num(Num::Int(card as i64)),
                    None => Value::Error,
                });
            }
            let mut vals = Vec::with_capacity(nargs);
            let held = local.strings.scoped();
            for i in 0..nargs {
                let v = ev(i)?;
                held.add_value(&v)?;
                vals.push(v);
            }
            if vals.len() == 1 {
                if let Value::Term(Term::Literal(literal)) = &vals[0] {
                    // Capacity applies to the constructed lexical after the
                    // string-cast preprocessing, while raw typed terms stay strict.
                    let temporal_target = nn.as_ref() == xsd::DATE_TIME || nn.as_ref() == xsd::DATE;
                    let lexical = if literal.datatype() == xsd::STRING && temporal_target {
                        literal.value().trim_matches([' ', '\t', '\r', '\n'])
                    } else { literal.value() };
                    budget::check_temporal(lexical, nn.as_str())?;
                }
                if let Some(out) = eval_cast(nn.as_ref(), &vals[0]) {
                    return Ok(out);
                }
            }
            if let Some(f) = functions::lookup(nn.as_str()) {
                // Arguments are materialised as concrete RDF terms; an unbound or
                // errored argument is an expression ERROR (row filtered / BIND
                // unbound), exactly like the builtins. The extension returning
                // `Err` (wrong arity, bad lexical, …) is the same expression
                // error — per-row, never a hard query error.
                let mut terms = Vec::with_capacity(vals.len());
                for v in &vals {
                    match value_as_term(v) {
                        Some(t) => terms.push(t),
                        None => return Ok(Value::Error),
                    }
                }
                return Ok(match f(&terms) {
                    Ok(t) => {
                        local.strings.check_len(computed_strings::term_bytes(&t))?;
                        if let Term::Literal(literal) = &t {
                            budget::check_temporal(literal.value(), literal.datatype().as_str())?;
                        }
                        Value::Term(t)
                    }
                    Err(_) => Value::Error,
                });
            }
            return Err(format!("unsupported SPARQL function: Custom({})", nn.as_str()));
        }
        // The default native build can exhaust all variants above.
        // Disabled builtins and variants enabled only in the parser
        // (e.g. ADJUST via feature unification) fail before requesting
        // any argument. Scalar programs must preserve that order.
        #[allow(unreachable_patterns)]
        other => return Err(format!("unsupported SPARQL function: {other:?}")),
    };
    budget::check_text(computed_strings::value_bytes(&result))?;
    Ok(result)
}

/// Thin wrapper — the hot inner body lives in [`eval_function_inner`]. sq-7d3dj.4.
pub(super) fn eval_function(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    row: &[Id],
    f: &spargebra::algebra::Function,
    args: &[Expression],
) -> Result<Value, String> {
    use Expression::*;
    let nested = |e: &Expression| !matches!(e, Variable(_) | Bound(_) | NamedNode(_) | Literal(_));
    let written = matches!(args.get(1), Some(Literal(_)));
    let ev = |i: usize| eval_expr(graph, local, b, row, &args[i]);
    let holds = holds_arguments(f, args, nested);
    if holds || ONE_FUNCTION_BODY {
        return eval_function_dyn(graph, local, b, f, args.len(), written, holds, &ev);
    }
    eval_function_inner(graph, local, b, f, args.len(), written, ev)
}

/// The body of [`eval_function_inner`] is large, and the browser bundle has a size limit. So
/// WebAssembly has one copy of it for both evaluators, at the cost of a dynamic call per argument.
const ONE_FUNCTION_BODY: bool = cfg!(target_arch = "wasm32");

/// [`eval_function_inner`] without a copy per evaluator. If `holds`, the evaluated arguments
/// are counted until the call ends.
#[allow(clippy::too_many_arguments)]
fn eval_function_dyn(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    f: &spargebra::algebra::Function,
    nargs: usize,
    written_pattern: bool,
    holds: bool,
    ev: &dyn Fn(usize) -> Result<Value, String>,
) -> Result<Value, String> {
    let held = holds.then(|| local.strings.scoped());
    eval_function_inner(graph, local, b, f, nargs, written_pattern, |i| match &held {
        Some(held) => held.keep(ev(i)),
        None => ev(i),
    })
}

/// Whether a call must count its arguments: a later one is itself an expression, which may
/// keep strings of its own, down to the depth the parser allows. CONCAT and extension
/// functions count what they keep in any case.
#[inline]
fn holds_arguments<E>(f: &spargebra::algebra::Function, args: &[E], nested: impl Fn(&E) -> bool) -> bool {
    use spargebra::algebra::Function as F;
    args.len() > 1 && !matches!(f, F::Concat | F::Custom(_)) && args[1..].iter().any(nested)
}

// Compiled comparisons and arithmetic use pre-resolved columns (sq-7d3dj.4).

/// Even when neither exact operand fits the arithmetic tower, the two sets of digits decide
/// the comparison. A unary sign can overflow, so leave it to the typed evaluator here.
#[cfg(not(target_arch = "wasm32"))]
fn exact_pair(
    graph: &Graph,
    local: &LocalVocab,
    row: &[Id],
    a: &CompiledExpr,
    b: &CompiledExpr,
) -> Option<Ordering> {
    let direct = |e: &CompiledExpr| matches!(e, CompiledExpr::Var(_) | CompiledExpr::Literal(..) | CompiledExpr::Captured(_));
    if !direct(a) || !direct(b) || !borrowed::enabled() {
        return None;
    }
    let x = eval_compiled_exact_lexical(graph, local, row, a)?;
    let y = eval_compiled_exact_lexical(graph, local, row, b)?;
    cmp_decimal_str(&x, &y)
}

/// A valid numeric operand keeps its promotion tier. Invalid literals still need their
/// original terms because equality can hold by term identity alone.
#[inline]
fn comparison_operand(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    row: &[Id],
    e: &CompiledExpr,
    skip_call: bool,
    numeric: bool,
) -> Result<Value, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if numeric {
        if let Some(Some(number)) = stored_number(graph, row, e) {
            return Ok(Value::Num(number));
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = numeric;
    eval_compiled_inner(graph, local, b, row, e, skip_call)
}

pub(super) fn cmp_compiled(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    row: &[Id],
    a: &CompiledExpr,
    c: &CompiledExpr,
    f: impl Fn(Ordering) -> bool,
) -> Result<Value, String> {
    if budget::full_comparison() {
        let x = eval_compiled(graph, local, b, row, a)?;
        let y = while_held(local, &x, || eval_compiled(graph, local, b, row, c))?;
        return Ok(relational_value(&x, &y, false, f));
    }
    let arith = compiled_expr_has_arith(a) || compiled_expr_has_arith(c);
    if arith {
        if let (Some(da), Some(db)) =
            (eval_compiled_dec(graph, local, row, a), eval_compiled_dec(graph, local, row, c))
        {
            if let Some(o) = da.cmp(db) {
                return Ok(Value::Bool(f(o)));
            }
        }
    }
    let fast = if arith {
        None
    } else {
        eval_compiled_numeric(graph, local, row, a).zip(eval_compiled_numeric(graph, local, row, c))
    };
    if let Some((x, y)) = fast {
        if x == y && tie_needs_exact_recheck(x) {
            if let (Some(la), Some(lb)) = (
                eval_compiled_exact_lexical(graph, local, row, a),
                eval_compiled_exact_lexical(graph, local, row, c),
            ) {
                if let Some(ord) = cmp_decimal_str(&la, &lb) {
                    return Ok(Value::Bool(f(ord)));
                }
            }
        }
        // An unequal pair that `xs:float` promotion could tie takes the typed path below.
        if x == y || !f32_promotion_may_tie(x, y) {
            return Ok(Value::Bool(x.partial_cmp(&y).map(&f).unwrap_or(false)));
        }
    }
    // Mirrors `cmp_expr`: cached instants decide far-apart same-family pairs.
    if let (Some(va), Some(vb)) =
        (eval_compiled_approx_temporal(graph, row, a), eval_compiled_approx_temporal(graph, row, c))
    {
        if va.kind == vb.kind {
            if let Some(o) = approx_temporal_order(va, vb) {
                return Ok(Value::Bool(f(o)));
            }
        }
    }
    if let (Some(ta), Some(tb)) =
        (eval_compiled_temporal(graph, local, row, a), eval_compiled_temporal(graph, local, row, c))
    {
        return Ok(match ExactTemporal::compare(ta, tb) {
            Some(o) => Value::Bool(f(o)),
            None => Value::Error,
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    let (skip_left, numeric) = match borrowed::plain_strings(graph, row, a, c) {
        Ok((left, right)) => return Ok(Value::Bool(f(left.cmp(right)))),
        Err(borrowed::Declined::NonLiteral) => (false, false),
        Err(_) => match borrowed::strings(graph, row, a, c) {
            Ok((left, right)) => return Ok(Value::Bool(f(left.cmp(&right)))),
            Err(reason) => (reason == borrowed::Declined::LeftRead, true),
        },
    };
    #[cfg(target_arch = "wasm32")]
    let (skip_left, numeric) = (false, false);
    #[cfg(not(target_arch = "wasm32"))]
    if numeric {
        if let Some(order) = exact_pair(graph, local, row, a, c) {
            return Ok(Value::Bool(f(order)));
        }
    }
    let x = comparison_operand(graph, local, b, row, a, skip_left, numeric)?;
    let y = while_held(local, &x, || comparison_operand(graph, local, b, row, c, false, numeric))?;
    Ok(relational_value(&x, &y, arith, f))
}

/// (sq-7d3dj.30.11) The single RAW ID an operand resolves to, if it is a bound column
/// or a constant IRI — else `None` (arithmetic, function call, literal cast, unbound column).
/// A constant IRI absent from the dictionary yields `NO_ID`, which never equals a bound id.
#[cfg(feature = "id-filter-fastpath")]
#[inline]
pub(super) fn operand_single_id(graph: &Graph, row: &[Id], e: &CompiledExpr) -> Option<Id> {
    match e {
        CompiledExpr::Var(Some(c)) => Some(row[*c]),
        CompiledExpr::NamedNode(n) => Some(graph.id_of(&Term::NamedNode(n.clone())).unwrap_or(NO_ID)),
        _ => None,
    }
}

/// For proven non-literals, dictionary identity decides equality (sq-7d3dj.30.11).
/// A missing column is unbound and causes a type error. An absent IRI constant
/// is still bound and differs from every bound stored term.
#[cfg(feature = "id-filter-fastpath")]
#[inline]
pub(super) fn equal_idfast(graph: &Graph, row: &[Id], a: &IdOperand, c: &IdOperand) -> Value {
    let resolve = |op: &IdOperand| -> (Id, bool) {
        match op {
            // A column can be unbound (NO_ID); that is a type error in `=`.
            IdOperand::Col(col) => (row[*col], true),
            // A constant IRI is always "bound"; NO_ID here means the IRI is not in the dict.
            IdOperand::ConstIri(n) => (graph.id_of(&Term::NamedNode(n.clone())).unwrap_or(NO_ID), false),
        }
    };
    let (ida, from_col_a) = resolve(a);
    let (idc, from_col_c) = resolve(c);
    if (from_col_a && ida == NO_ID) || (from_col_c && idc == NO_ID) {
        return Value::Error; // unbound operand -> type error (matches the exact path)
    }
    Value::Bool(ida == idc)
}

#[cfg_attr(not(target_arch = "wasm32"), inline(always))]
pub(super) fn equal_compiled(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    row: &[Id],
    a: &CompiledExpr,
    c: &CompiledExpr,
) -> Result<Value, String> {
    if budget::full_comparison() {
        let x = eval_compiled(graph, local, b, row, a)?;
        let y = while_held(local, &x, || eval_compiled(graph, local, b, row, c))?;
        return Ok(values_equal(&x, &y).map(Value::Bool).unwrap_or(Value::Error));
    }
    // Equal bound IDs pass value equality unless the literal is NaN.
    // Unequal IDs still need value comparison (e.g. integer vs decimal).
    // Temporal bounds require checking both operands even for identical IDs.
    // sq-7d3dj.30.11
    #[cfg(feature = "id-filter-fastpath")]
    if !budget::temporal_capacity_active() {
        if let (Some(ida), Some(idc)) = (operand_single_id(graph, row, a), operand_single_id(graph, row, c)) {
            // Canonical answers look into a triple term, where `NaN` differs from itself.
            if ida != NO_ID && ida == idc && !budget::canonical_answers() && !id_is_nan_literal(graph, local, ida) {
                return Ok(Value::Bool(true));
            }
        }
    }
    let arith = compiled_expr_has_arith(a) || compiled_expr_has_arith(c);
    if arith {
        if let (Some(da), Some(db)) =
            (eval_compiled_dec(graph, local, row, a), eval_compiled_dec(graph, local, row, c))
        {
            if let Some(o) = da.cmp(db) {
                return Ok(Value::Bool(o == Ordering::Equal));
            }
        }
    }
    let fast = if arith {
        None
    } else {
        eval_compiled_numeric(graph, local, row, a).zip(eval_compiled_numeric(graph, local, row, c))
    };
    if let Some((x, y)) = fast {
        if x == y && tie_needs_exact_recheck(x) {
            if let (Some(la), Some(lb)) = (
                eval_compiled_exact_lexical(graph, local, row, a),
                eval_compiled_exact_lexical(graph, local, row, c),
            ) {
                if let Some(ord) = cmp_decimal_str(&la, &lb) {
                    return Ok(Value::Bool(ord == Ordering::Equal));
                }
            }
        }
        // An unequal pair that `xs:float` promotion could tie takes the typed path below.
        if x == y || !f32_promotion_may_tie(x, y) {
            return Ok(Value::Bool(x == y));
        }
    }
    if let (Some(ta), Some(tb)) =
        (eval_compiled_temporal(graph, local, row, a), eval_compiled_temporal(graph, local, row, c))
    {
        if ta.kind != tb.kind {
            return Ok(Value::Bool(false));
        }
        return Ok(match ExactTemporal::compare(ta, tb) {
            Some(o) => Value::Bool(o == Ordering::Equal),
            None => Value::Error,
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    let (skip_left, numeric) = match borrowed::equal(graph, row, a, c) {
        Ok(eq) => return Ok(Value::Bool(eq)),
        Err(borrowed::Declined::NonLiteral) => (false, false),
        Err(reason) => (reason == borrowed::Declined::LeftRead, true),
    };
    #[cfg(target_arch = "wasm32")]
    let (skip_left, numeric) = (false, false);
    #[cfg(not(target_arch = "wasm32"))]
    if numeric {
        if let Some(order) = exact_pair(graph, local, row, a, c) {
            return Ok(Value::Bool(order == Ordering::Equal));
        }
    }
    let x = comparison_operand(graph, local, b, row, a, skip_left, numeric)?;
    let y = while_held(local, &x, || comparison_operand(graph, local, b, row, c, false, numeric))?;
    Ok(match values_equal(&x, &y) {
        Some(eq) => Value::Bool(eq),
        None => Value::Error,
    })
}

/// The number that a stored term or a constant stands for, read without building the term.
/// The outer `None` is another kind of operand, the inner one not a number.
#[cfg(not(target_arch = "wasm32"))]
fn stored_number(graph: &Graph, row: &[Id], e: &CompiledExpr) -> Option<Option<Num>> {
    if !borrowed::enabled() {
        return None;
    }
    match e {
        CompiledExpr::Var(Some(c)) if dict::is_inline(row[*c]) => {
            Some(Some(Num::Int((row[*c] - dict::INLINE_BASE).into())))
        }
        CompiledExpr::Var(_) => {
            let id = stored_operand(row, e)?;
            #[cfg(test)]
            borrowed_tests::NUMBER_READS.set(borrowed_tests::NUMBER_READS.get() + 1);
            Some(match graph.dict().term_parts(id) {
                dict::TermParts::Lit {
                    value,
                    datatype,
                    lang: None,
                } => {
                    if budget::stop_after_text(value.len()) {
                        return None;
                    }
                    // The cache holds the exact floating value, including the single rounding
                    // of xsd:float. Its missing sentinel also represents NaN.
                    if datatype == xsd::DOUBLE.as_str() || datatype == xsd::FLOAT.as_str() {
                        if let Some(n) = graph.numeric_value(id) {
                            #[cfg(test)]
                            borrowed_tests::FLOAT_HITS.set(borrowed_tests::FLOAT_HITS.get() + 1);
                            return Some(Some(if datatype == xsd::DOUBLE.as_str() {
                                Num::Double(n)
                            } else {
                                Num::Float(n as f32)
                            }));
                        }
                    }
                    numeric_capacity::stored(value, datatype)
                }
                dict::TermParts::Triple(_) => return None,
                _ => None,
            })
        }
        CompiledExpr::Literal(l, _) => Some(numeric_capacity::operand(l)),
        CompiledExpr::Captured(term) => Some(captured_literal(term).and_then(numeric_capacity::operand)),
        _ => None,
    }
}

/// An operand of an arithmetic operator.
fn number_compiled(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    row: &[Id],
    e: &CompiledExpr,
) -> Result<Option<Num>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(number) = stored_number(graph, row, e) {
        return Ok(number);
    }
    Ok(as_numeric(&eval_compiled(graph, local, b, row, e)?))
}

/// An operand of an operator that also takes times. A number leaves `other` empty, and so does
/// a stored term that is neither.
#[cfg(feature = "sep-0002")]
fn number_or_time(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    row: &[Id],
    e: &CompiledExpr,
    other: &mut Option<Value>,
) -> Result<Option<Num>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(number) = stored_number(graph, row, e) {
        if number.is_some() || !stored_time(graph, row, e) {
            return Ok(number);
        }
    }
    let value = eval_compiled(graph, local, b, row, e)?;
    let number = as_numeric(&value);
    if number.is_none() {
        *other = Some(value);
    }
    Ok(number)
}

/// Whether a stored term or a constant that is no number has a datatype of times.
#[cfg(all(feature = "sep-0002", not(target_arch = "wasm32")))]
#[cold]
fn stored_time(graph: &Graph, row: &[Id], e: &CompiledExpr) -> bool {
    match e {
        CompiledExpr::Literal(l, _) => date_arithmetic::covers(l.datatype().as_str()),
        CompiledExpr::Captured(term) => captured_literal(term).is_some_and(|l| date_arithmetic::covers(l.datatype().as_str())),
        _ => stored_operand(row, e).is_some_and(|id| match graph.dict().term_parts(id) {
            dict::TermParts::Lit { datatype, lang: None, .. } => date_arithmetic::covers(datatype),
            _ => false,
        }),
    }
}

/// For casts, only inline integers justify a shortcut. Check the ID before looking up
/// the cast name, which the general evaluator will also do.
#[cfg(not(target_arch = "wasm32"))]
fn takes_a_number(f: &spargebra::algebra::Function, row: &[Id], args: &[CompiledExpr]) -> bool {
    use spargebra::algebra::Function as F;
    match f {
        F::Abs | F::Ceil | F::Floor | F::Round => true,
        F::Custom(name) => matches!(args, [arg] if borrowed::inline(row, arg).is_some())
            && XsdCast::from_iri(name.as_ref()).is_some(),
        _ => false,
    }
}

pub(super) fn arith_compiled(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    row: &[Id],
    a: &CompiledExpr,
    c: &CompiledExpr,
    op: ArithOp,
) -> Result<Value, String> {
    // Under capacity limits, evaluate both operands before converting either.
    // A failure on the right must precede a conversion failure on the left.
    if budget::evaluation_capacity_active() {
        let x = eval_compiled(graph, local, b, row, a)?;
        let y = while_held(local, &x, || eval_compiled(graph, local, b, row, c))?;
        return binary(&x, &y, op);
    }
    #[cfg(feature = "sep-0002")]
    {
        let (mut left, mut right) = (None, None);
        let x = number_or_time(graph, local, b, row, a, &mut left)?;
        let mut second = || number_or_time(graph, local, b, row, c, &mut right);
        let y = match &left {
            None => second()?,
            Some(value) => while_held(local, value, second)?,
        };
        let value = |number: Option<Num>, other| number.map(Value::Num).or(other).unwrap_or(Value::Error);
        match (x, y) {
            (Some(p), Some(q)) => Ok(numeric_capacity::binop(p, q, op).map_or(Value::Error, Value::Num)),
            _ => date_arithmetic::binop(&value(x, left), &value(y, right), op),
        }
    }
    #[cfg(not(feature = "sep-0002"))]
    Ok(match (number_compiled(graph, local, b, row, a)?, number_compiled(graph, local, b, row, c)?) {
        (Some(p), Some(q)) => numeric_capacity::binop(p, q, op).map_or(Value::Error, Value::Num),
        _ => Value::Error,
    })
}

/// Per-row expression evaluator with all `Variable`/`Bound` nodes pre-resolved to column
/// indices. Call [`compile_expr`] once before the row loop; `b` is passed only for the
/// `EXISTS` arm (rare). sq-7d3dj.4.
pub(super) fn eval_compiled(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    row: &[Id],
    e: &CompiledExpr,
) -> Result<Value, String> {
    eval_compiled_inner(graph, local, b, row, e, false)
}

/// Keep a borrowed result when the consumer only needs its value. After a declined read the
/// compiled evaluator resumes at the same call without walking the text chain a second time.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn eval_computed<'a>(
    graph: &'a Graph,
    local: &LocalVocab,
    b: &Bindings,
    row: &[Id],
    e: &'a CompiledExpr,
) -> Result<borrowed::Computed<'a>, String> {
    if let CompiledExpr::FunctionCall(f, args) = e {
        if let Some(value) = borrowed::call(graph, row, f, args) {
            return Ok(value);
        }
    }
    eval_compiled_inner(graph, local, b, row, e, true).map(borrowed::Computed::Value)
}

/// Only adjacent calls that walk their arguments propagate a failed text attempt.
/// All other expression nodes recurse through `eval_compiled` and start fresh.
fn eval_compiled_inner(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    row: &[Id],
    e: &CompiledExpr,
    skip_call: bool,
) -> Result<Value, String> {
    #[cfg(target_arch = "wasm32")]
    let _ = skip_call;
    use CompiledExpr::*;
    #[cfg(test)]
    compiled_expr_tests::record_operand(e);
    match e {
        Var(col) => match col {
            Some(c) if row[*c] != NO_ID => checked_term_value(term_of(graph, local, row[*c]).unwrap()),
            _ => Ok(Value::Unbound),
        },
        Captured(term) => checked_term_value(Term::clone(term)),
        CapturedBound => Ok(Value::Bool(true)),
        BoundCol(col) => Ok(Value::Bool(col.map(|c| row[c] != NO_ID).unwrap_or(false))),
        NamedNode(n) => Ok(Value::Term(Term::NamedNode(n.clone()))),
        Literal(l, _) => {
            budget::check_temporal(l.value(), l.datatype().as_str())?;
            budget::check_text(l.value().len())?;
            Ok(Value::Term(Term::Literal(l.clone())))
        },
        And(a, c) => {
            let x = ebv3(&eval_compiled(graph, local, b, row, a)?, local.ebv_semantics);
            if x == Some(false) {
                return Ok(Value::Bool(false));
            }
            let y = ebv3(&eval_compiled(graph, local, b, row, c)?, local.ebv_semantics);
            Ok(and3(x, y))
        }
        Or(a, c) => {
            let x = ebv3(&eval_compiled(graph, local, b, row, a)?, local.ebv_semantics);
            if x == Some(true) {
                return Ok(Value::Bool(true));
            }
            let y = ebv3(&eval_compiled(graph, local, b, row, c)?, local.ebv_semantics);
            Ok(or3(x, y))
        }
        Not(a) => Ok(match ebv3(&eval_compiled(graph, local, b, row, a)?, local.ebv_semantics) {
            Some(v) => Value::Bool(!v),
            None => Value::Error,
        }),
        Equal(a, c) => equal_compiled(graph, local, b, row, a, c),
        #[cfg(feature = "id-filter-fastpath")]
        IdEqNonLit(a, c) => Ok(equal_idfast(graph, row, a, c)),
        SameTerm(a, c) => {
            let x = eval_compiled(graph, local, b, row, a)?;
            let y = while_held(local, &x, || eval_compiled(graph, local, b, row, c))?;
            Ok(same_term_value(&x, &y))
        }
        Greater(a, c) => cmp_compiled(graph, local, b, row, a, c, |o| o == Ordering::Greater),
        GreaterOrEqual(a, c) => cmp_compiled(graph, local, b, row, a, c, |o| o != Ordering::Less),
        Less(a, c) => cmp_compiled(graph, local, b, row, a, c, |o| o == Ordering::Less),
        LessOrEqual(a, c) => cmp_compiled(graph, local, b, row, a, c, |o| o != Ordering::Greater),
        Add(a, c) => arith_compiled(graph, local, b, row, a, c, ArithOp::Add),
        Subtract(a, c) => arith_compiled(graph, local, b, row, a, c, ArithOp::Sub),
        Multiply(a, c) => arith_compiled(graph, local, b, row, a, c, ArithOp::Mul),
        Divide(a, c) => arith_compiled(graph, local, b, row, a, c, ArithOp::Div),
        UnaryPlus(a) => Ok(unary_plus(eval_compiled(graph, local, b, row, a)?)),
        UnaryMinus(a) => {
            let v = number_compiled(graph, local, b, row, a)?;
            Ok(v.and_then(|n| numeric_capacity::unary(n, Num::neg)).map(Value::Num).unwrap_or(Value::Error))
        }
        If(cond, t, f) => match ebv3(&eval_compiled(graph, local, b, row, cond)?, local.ebv_semantics) {
            Some(true) => eval_compiled(graph, local, b, row, t),
            Some(false) => eval_compiled(graph, local, b, row, f),
            None => Ok(Value::Error),
        },
        Coalesce(es) => {
            for ce in es {
                let v = eval_compiled(graph, local, b, row, ce)?;
                if !matches!(v, Value::Unbound | Value::Error) {
                    return Ok(v);
                }
            }
            Ok(Value::Error)
        }
        In(a, list) => {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(found) = borrowed::any_equal(graph, row, a, list) {
                return Ok(Value::Bool(found));
            }
            let x = eval_compiled(graph, local, b, row, a)?;
            let held = local.strings.scoped();
            held.add_value(&x)?;
            let bytes = computed_strings::value_bytes(&x);
            let mut errored = false;
            for c in list {
                budget::check_text(bytes)?;
                let y = eval_compiled(graph, local, b, row, c)?;
                match values_equal(&x, &y) {
                    Some(true) => return Ok(Value::Bool(true)),
                    Some(false) => {}
                    None => errored = true,
                }
            }
            Ok(if errored { Value::Error } else { Value::Bool(false) })
        }
        FunctionCall(f, args) => {
            #[cfg(not(target_arch = "wasm32"))]
            if !skip_call {
                if let Some(v) = borrowed::call(graph, row, f, args) {
                    return Ok(v);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            let skip_args = borrowed::walks(f);
            #[cfg(target_arch = "wasm32")]
            let skip_args = false;
            #[cfg(not(target_arch = "wasm32"))]
            let as_number = takes_a_number(f, row, args);
            let nested = |e: &CompiledExpr| {
                !matches!(e, Var(_) | Captured(_) | CapturedBound | BoundCol(_) | NamedNode(_) | Literal(..))
            };
            let written = matches!(args.get(1), Some(Literal(..)));
            let ev = |i: usize| {
                #[cfg(not(target_arch = "wasm32"))]
                if as_number {
                    if let Some(Some(n)) = stored_number(graph, row, &args[i]) {
                        return Ok(Value::Num(n));
                    }
                }
                eval_compiled_inner(graph, local, b, row, &args[i], skip_args)
            };
            let holds = holds_arguments(f, args, nested);
            if holds || ONE_FUNCTION_BODY {
                return eval_function_dyn(graph, local, b, f, args.len(), written, holds, &ev);
            }
            eval_function_inner(graph, local, b, f, args.len(), written, ev)
        }
        Exists(inner) => Ok(Value::Bool(eval_exists(graph, local, b, row, inner)?)),
    }
}

/// Plain decimal form of an f64 with at least one fraction digit ("0.0", "1.0",
/// "1.25") — the form the W3C cast expected-results use for float/double sources.
pub(super) fn plain_min1(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{:.1}", f)
    } else {
        format!("{f}")
    }
}

/// [`plain_min1`] with the shortest digits that identify the `f32`.
fn plain_min1_f32(f: f32) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{f}.0")
    } else {
        format!("{f}")
    }
}

/// Trim computed decimal fractional zeros beyond the first fractional digit.
/// Spellings without a fractional part stay unchanged, following the approved
/// W3C SPARQL results. Cast results retain their separate source-type conventions.
fn trim_decimal_fraction(mut lexical: String) -> String {
    if let Some(point) = lexical.find('.') {
        let end = lexical.trim_end_matches('0').len().max(point + 2);
        lexical.truncate(end);
    }
    lexical
}

#[cfg(test)]
mod decimal_fraction_tests {
    use super::trim_decimal_fraction;

    #[test]
    fn trim_only_fractional_zeros_beyond_the_first_digit() {
        for (lexical, expected) in [
            ("6.561680", "6.56168"),
            ("2.50", "2.5"),
            ("2.0", "2.0"),
            ("0.000", "0.0"),
            ("6", "6"),
            ("-3", "-3"),
            ("0", "0"),
            ("-2.2500", "-2.25"),
            ("-0.00", "-0.0"),
            ("+001.5000", "+001.5"),
            (
                "100000000000000000000000000000.000",
                "100000000000000000000000000000.0",
            ),
            (
                "0.0000000000000000000000000000010",
                "0.000000000000000000000000000001",
            ),
        ] {
            assert_eq!(
                trim_decimal_fraction(lexical.to_string()),
                expected,
                "{lexical}"
            );
            assert_eq!(
                trim_decimal_fraction(expected.to_string()),
                expected,
                "idempotence"
            );
        }
    }
}

/// Numeric result spelling: trim decimal fractions while preserving scale-zero
/// and floating-tier spellings from the approved W3C SPARQL results.
pub(super) fn numeric_lexical(n: Num) -> String {
    match n {
        Num::Dec(d) => trim_decimal_fraction(d.lexical()),
        _ => n.lexical(),
    }
}

/// String-to-decimal casts keep at least one fractional digit, as the approved
/// W3C SPARQL results require.
pub(super) fn dec_trim_min1(d: Dec) -> String {
    let mut lexical = d.lexical();
    if d.scale == 0 {
        lexical.push_str(".0");
    }
    trim_decimal_fraction(lexical)
}

/// Trim ALL trailing fraction zeros ("0.0" -> "0", "2.50" -> "2.5") — the xsd:string
/// cast convention for decimal sources.
pub(super) fn dec_trim(d: Dec) -> String {
    let mut d = d;
    while d.scale > 0 && d.mant % 10 == 0 {
        d.mant /= 10;
        d.scale -= 1;
    }
    d.lexical()
}

/// Unary constructors take precedence over registered extensions. The theta
/// anti-join uses the same set to distinguish casts from opaque callbacks.
#[derive(PartialEq, Eq)]
pub(super) enum XsdCast {
    String,
    Boolean,
    DateTime,
    Date,
    Integer,
    Decimal,
    Float,
    Double,
    /// `xsd:time` or a datatype for durations.
    #[cfg(feature = "sep-0002")]
    Sep0002(oxrdf::NamedNodeRef<'static>),
}

impl XsdCast {
    pub(super) fn from_iri(iri: oxrdf::NamedNodeRef<'_>) -> Option<Self> {
        #[cfg(all(test, not(target_arch = "wasm32")))]
        borrowed_tests::CAST_LOOKUPS.set(borrowed_tests::CAST_LOOKUPS.get() + 1);
        Some(match iri {
            xsd::STRING => Self::String,
            xsd::BOOLEAN => Self::Boolean,
            xsd::DATE_TIME => Self::DateTime,
            xsd::DATE => Self::Date,
            xsd::INTEGER => Self::Integer,
            xsd::DECIMAL => Self::Decimal,
            xsd::FLOAT => Self::Float,
            xsd::DOUBLE => Self::Double,
            #[cfg(feature = "sep-0002")]
            _ if !budget::canonical_answers() => {
                Self::Sep0002(date_functions::CASTS.into_iter().find(|target| *target == iri)?)
            }
            _ => return None,
        })
    }
}

/// The XSD constructor-cast table. `None` leaves the IRI for extension lookup.
/// A failed cast (invalid lexical, wrong source type or NaN/INF to an exact
/// type) returns `Some(Value::Error)`.
/// The result LEXICAL forms follow the conventions of the W3C cast test expected
/// results (which track the reference implementations), varying by source type.
fn eval_cast(iri: oxrdf::NamedNodeRef<'_>, v: &Value) -> Option<Value> {
    let target = XsdCast::from_iri(iri)?;
    // The source as a STRING lexical only when it is a simple/xsd:string literal
    // (language-tagged literals and non-string types are NOT castable as strings).
    let src_str = || match v {
        Value::Term(Term::Literal(l)) if l.language().is_none() && l.datatype() == xsd::STRING => {
            // XSD whitespace collapse excludes Unicode spaces such as NBSP.
            Some(l.value().trim_matches([' ', '\t', '\r', '\n']).to_string())
        }
        _ => None,
    };
    let typed = |lex: String, dt: oxrdf::NamedNodeRef<'_>| Value::Term(Term::Literal(Literal::new_typed_literal(lex, dt)));
    // Classify a numeric SOURCE by its tower type (computed value or literal).
    let src_num = || as_numeric(v).filter(|_| !matches!(v, Value::Bool(_)));
    if target == XsdCast::String {
        // STR semantics with VALUE canonicalisation for typed sources: booleans print
        // true/false, decimals trim trailing zeros ("0.0" -> "0"), float/double print
        // plain digits unless they are large or small ("0E1" -> "0", "1e6" -> "1.0E6") —
        // everything else keeps its lexical.
        if let Some(b) = as_bool_val(v) {
            return Some(typed(b.to_string(), xsd::STRING));
        }
        if let Some(n) = src_num() {
            let s = match n {
                Num::Dec(d) => dec_trim(d),
                // XPath F&O §19.1.2.2: plain digits if 0.000001 <= |x| < 1000000 or zero,
                // else the canonical form.
                Num::Float(f) if f == 0.0 || (1e-6..1e6).contains(&f.abs()) => format!("{f}"),
                Num::Double(f) if f == 0.0 || (1e-6..1e6).contains(&f.abs()) => format!("{f}"),
                other => other.canonical_lexical(),
            };
            return Some(typed(s, xsd::STRING));
        }
        return Some(match v {
            Value::Term(Term::BlankNode(_)) | Value::Term(Term::Triple(_)) | Value::Unbound | Value::Error => Value::Error,
            other => value_str(other).map(|s| typed(s, xsd::STRING)).unwrap_or(Value::Error),
        });
    }
    if target == XsdCast::Boolean {
        if let Some(b) = as_bool_val(v) {
            return Some(Value::Bool(b));
        }
        if let Some(n) = as_numeric(v) {
            return Some(Value::Bool(!n.is_zero() && !n.is_nan()));
        }
        return Some(match src_str().as_deref() {
            Some("true") | Some("1") => Value::Bool(true),
            Some("false") | Some("0") => Value::Bool(false),
            _ => Value::Error,
        });
    }
    #[cfg(feature = "sep-0002")]
    if let XsdCast::Sep0002(datatype) = target {
        return Some(date_functions::cast(datatype, v, src_str()));
    }
    if target == XsdCast::DateTime {
        return Some(match v {
            Value::Term(Term::Literal(l))
                if (l.datatype() == xsd::DATE_TIME || l.datatype() == xsd::DATE_TIME_STAMP)
                    && temporal_of_lit(l).is_some() =>
            {
                typed(l.value().to_string(), xsd::DATE_TIME)
            }
            // XPath F&O §19.1.6: a date becomes its midnight, in its timezone.
            Value::Term(Term::Literal(l)) if l.datatype() == xsd::DATE && temporal_of_lit(l).is_some() => {
                // `Z` or `+hh:mm`; the date itself has no colon.
                let date = l.value();
                let end = if date.ends_with('Z') { 1 } else if date.contains(':') { 6 } else { 0 };
                let (date, tz) = date.split_at(date.len() - end);
                typed(format!("{date}T00:00:00{tz}"), xsd::DATE_TIME)
            }
            _ => match src_str() {
                Some(s) if parse_datetime(&s).is_some() => typed(s, xsd::DATE_TIME),
                _ => Value::Error,
            },
        });
    }
    if target == XsdCast::Date {
        // XPath F&O §19.1.6: a date keeps its value, a dateTime keeps its local date
        // and timezone (24:00:00 is the next day's midnight), a string must be a valid
        // xsd:date lexical.
        return Some(match v {
            Value::Term(Term::Literal(l)) if l.datatype() == xsd::DATE && temporal_of_lit(l).is_some() => {
                typed(l.value().to_string(), xsd::DATE)
            }
            Value::Term(Term::Literal(l))
                if (l.datatype() == xsd::DATE_TIME || l.datatype() == xsd::DATE_TIME_STAMP)
                    && temporal_of_lit(l).is_some() =>
            {
                date_of_datetime(l.value()).map_or(Value::Error, |s| typed(s, xsd::DATE))
            }
            _ => match src_str() {
                Some(s) if sparq_core::temporal::Timeline::parse_date(&s).is_some() => typed(s, xsd::DATE),
                _ => Value::Error,
            },
        });
    }
    if target == XsdCast::Integer {
        // Truncate toward zero; strings must be valid xsd:integer lexicals.
        let integer = |i: Option<i128>| numeric_capacity::integer(i).map_or(Value::Error, Value::Num);
        if let Some(b) = as_bool_val(v) {
            return Some(Value::Num(Num::Int(b as i64)));
        }
        if let Some(n) = src_num() {
            return Some(match n {
                Num::Int(_) | Num::Big(_) => integer(n.to_dec().map(|d| d.mant)),
                // An unrepresentable power means |value| < 1, so truncation is zero.
                Num::Dec(d) => integer(Some(10i128.checked_pow(d.scale).map_or(0, |p| d.mant / p))),
                Num::Float(_) | Num::Double(_) => {
                    let f = n.f64();
                    // i128::MAX rounds up to 2^127 in f64: use an exclusive positive bound
                    // and an inclusive negative bound.
                    let lower = i128::MIN as f64;
                    if f.is_finite() {
                        integer((lower..-lower).contains(&f).then_some(f as i128))
                    } else {
                        Value::Error
                    }
                }
            });
        }
        return Some(match src_str() {
            Some(s) if sparq_core::numeric_literal_valid(&s, xsd::INTEGER.as_str()) => integer(s.parse().ok()),
            _ => Value::Error,
        });
    }
    if target == XsdCast::Decimal {
        if let Some(b) = as_bool_val(v) {
            return Some(typed(if b { "1.0" } else { "0.0" }.to_string(), xsd::DECIMAL));
        }
        if let Some(n) = src_num() {
            return Some(match n {
                // integer -> N.0 (zero prints bare, per the reference results)
                Num::Int(0) => typed("0".to_string(), xsd::DECIMAL),
                Num::Int(_) | Num::Big(_) => typed(format!("{}.0", n.lexical()), xsd::DECIMAL),
                // decimal -> decimal keeps its lexical
                Num::Dec(d) => typed(d.lexical(), xsd::DECIMAL),
                Num::Float(_) | Num::Double(_) => {
                    let f = n.f64();
                    if f.is_finite() {
                        typed(plain_min1(f), xsd::DECIMAL)
                    } else {
                        Value::Error
                    }
                }
            });
        }
        // string -> parse (no exponent allowed), trim trailing zeros, keep >= 1
        // fraction digit ("+33.3300" -> "33.33", "0" -> "0.0").
        return Some(
            src_str()
                .and_then(|s| numeric_capacity::decimal_cast(&s))
                .map(|d| typed(dec_trim_min1(d), xsd::DECIMAL))
                .unwrap_or(Value::Error),
        );
    }
    // float / double
    let is_flt = target == XsdCast::Float;
    let dt = if is_flt { xsd::FLOAT } else { xsd::DOUBLE };
    if let Some(b) = as_bool_val(v) {
        return Some(typed(if b { "1.0E0" } else { "0E0" }.to_string(), dt));
    }
    if let Some(n) = src_num() {
        return Some(match n {
            // integer -> N.0 (zero prints bare)
            Num::Int(0) => typed("0".to_string(), dt),
            Num::Int(_) | Num::Big(_) => typed(format!("{}.0", n.lexical()), dt),
            // decimal -> keeps its lexical
            Num::Dec(d) => typed(d.lexical(), dt),
            // float/double -> plain decimal form with >= 1 fraction digit. Round to the target
            // type first: the text of a double would be rounded a second time when it is read
            // back as a float. INF and NaN keep their XSD names.
            Num::Float(_) | Num::Double(_) => {
                let n = if is_flt { Num::Float(n.f32()) } else { Num::Double(n.f64()) };
                let lexical = match n {
                    Num::Float(f) if f.is_finite() => plain_min1_f32(f),
                    Num::Double(f) if f.is_finite() => plain_min1(f),
                    _ => n.lexical(),
                };
                typed(lexical, dt)
            }
        });
    }
    Some(match src_str() {
        Some(s) => {
            // A valid integer lexical keeps its form verbatim ("13" -> "13"^^xsd:double);
            // anything else parses and serialises in canonical scientific form.
            if s.parse::<i64>().is_ok() {
                typed(s, dt)
            } else if is_flt {
                match parse_xsd_f32(&s) {
                    Some(f) if !f.is_nan() || s == "NaN" => typed(if f.is_finite() { format!("{f:E}") } else { Num::Float(f).lexical() }, dt),
                    _ => Value::Error,
                }
            } else {
                match parse_xsd_f64(&s) {
                    Some(f) if !f.is_nan() || s == "NaN" => typed(if f.is_finite() { format!("{f:E}") } else { Num::Double(f).lexical() }, dt),
                    _ => Value::Error,
                }
            }
        }
        None => Value::Error,
    })
}

/// The `xsd:date` lexical of a valid `xsd:dateTime` lexical: its local date (so
/// `T24:00:00` rolls to the next day) followed by its timezone, if any.
fn date_of_datetime(lexical: &str) -> Option<String> {
    let local_secs = sparq_core::temporal::Timeline::parse_datetime(lexical)?.secs;
    let (year, month, day) = sparq_core::civil::civil_from_days(local_secs.div_euclid(86_400));
    let time = lexical.split_once('T')?.1;
    let tz = time.find(['Z', '+', '-']).map_or("", |i| &time[i..]);
    let sign = if year < 0 { "-" } else { "" };
    let year = year.unsigned_abs();
    Some(format!("{sign}{year:04}-{month:02}-{day:02}{tz}"))
}

thread_local! {
    /// The query's BASE IRI (when declared), used by IRI()/URI() to resolve relative
    /// references. Set by the `lib.rs` query entry points after parsing.
    pub(super) static QUERY_BASE: std::cell::RefCell<Option<oxiri::Iri<String>>> = const { std::cell::RefCell::new(None) };
}

/// Installs the active query's base IRI for expression evaluation (IRI()/URI()
/// relative-reference resolution). Called by the query entry points; `None` clears it.
///
/// The returned guard restores the previous base when dropped (including on unwind), so
/// a query run re-entrantly on the same thread — e.g. from an extension function — cannot
/// leak its BASE (or its lack of one) into the enclosing query (#6479). Bind it to a named
/// variable for the duration of evaluation.
pub(crate) fn set_query_base(base: Option<&str>) -> QueryBaseGuard {
    let new = base.and_then(|s| oxiri::Iri::parse(s.to_string()).ok());
    QueryBaseGuard { previous: Some(QUERY_BASE.with(|b| b.replace(new))) }
}

/// The calling thread's query base, for re-installing on rayon workers with
/// [`query_base_worker_install`] (a worker thread has its own, empty, `QUERY_BASE`).
#[cfg_attr(not(feature = "parallel"), allow(dead_code))]
pub(crate) fn query_base_snapshot() -> Option<oxiri::Iri<String>> {
    QUERY_BASE.with(|b| b.borrow().clone())
}

/// Installs a [`query_base_snapshot`] on the current (worker) thread until the guard drops.
/// Free when the query declares no BASE and the worker has none installed.
#[cfg_attr(not(feature = "parallel"), allow(dead_code))]
pub(crate) fn query_base_worker_install(base: &Option<oxiri::Iri<String>>) -> QueryBaseGuard {
    if base.is_none() && QUERY_BASE.with(|b| b.borrow().is_none()) {
        return QueryBaseGuard { previous: None };
    }
    QueryBaseGuard { previous: Some(QUERY_BASE.with(|b| b.replace(base.clone()))) }
}

/// Restores the enclosing query's base IRI on drop; see [`set_query_base`].
#[must_use = "the query base is restored when the guard drops; bind it to a named variable"]
pub(crate) struct QueryBaseGuard {
    pub(super) previous: Option<Option<oxiri::Iri<String>>>,
}

impl Drop for QueryBaseGuard {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            QUERY_BASE.with(|b| *b.borrow_mut() = previous);
        }
    }
}

/// `IRI(str)`: absolute IRIs pass through; relative references resolve against the
/// query's BASE (a relative reference without a base is a type error).
pub(super) fn resolve_iri(s: &str) -> Option<oxrdf::NamedNode> {
    QUERY_BASE.with(|b| {
        let iri = match b.borrow().as_ref() {
            Some(base) => sparq_core::resolve_iri_reference(base, s)?,
            None => oxiri::Iri::parse(s.to_owned()).ok()?,
        };
        Some(oxrdf::NamedNode::new_unchecked(iri.into_inner()))
    })
}

thread_local! {
    static ROW_INDEX: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The row within the current bindings. Nested expressions (e.g. EXISTS)
/// and work stolen by a Rayon worker must restore the enclosing row.
pub(super) struct RowIndex(usize);

impl RowIndex {
    pub(super) fn enter(index: usize) -> Self {
        Self(ROW_INDEX.replace(index))
    }
}

impl Drop for RowIndex {
    fn drop(&mut self) {
        ROW_INDEX.set(self.0);
    }
}

/// The query execution's `NOW()` instant as an `xsd:dateTime` lexical (civil-from-days
/// conversion, no time-crate dependency). The instant comes from the `query_now`
/// scope pinned in `eval_modified`, so every `NOW()` in one execution — across rows,
/// rayon workers and `EXISTS` re-entry — formats the SAME value (SPARQL 1.1
/// §17.4.5.1); an un-scoped call falls back to a fresh sample. sq-98w7z.1
#[cfg(all(not(target_os = "zkvm"), any(not(target_arch = "wasm32"), feature = "wasm-volatile-builtins")))]
pub(super) fn now_lexical() -> String {
    sparq_core::civil::format_utc(query_now::epoch_secs())
}

/// SPARQL 1.1 §17.4.2.9 requires freshness before either term comparison or
/// ID lookup. Neither base format contains '_', so retries for different
/// bases stay disjoint. Identical BNODE(str) calls repeat the same search.
fn fresh_bnode(
    occupied: &view::BlankNodes,
    base: std::fmt::Arguments<'_>,
) -> Result<Value, String> {
    let mut term = Term::BlankNode(BlankNode::new_unchecked(base.to_string()));
    let mut suffix = 0u64;
    while occupied.contains(&term)? {
        term = Term::BlankNode(BlankNode::new_unchecked(format!("{base}_{suffix}")));
        suffix += 1;
    }
    Ok(Value::Term(term))
}

/// 64-bit FxHash of a string (label material for BNODE(str)).
pub(super) fn fx64(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    s.hash(&mut h);
    h.finish()
}

/// The string value of a simple literal / xsd:string argument — the only operand type
/// the hash builtins and BNODE(str) accept; anything else is a type error (`None`).
pub(super) fn string_literal(v: &Value) -> Option<String> {
    match v {
        Value::Term(Term::Literal(l)) if l.language().is_none() && l.datatype() == xsd::STRING => {
            Some(l.value().to_string())
        }
        _ => None,
    }
}

/// A STRING-LITERAL operand (simple/xsd:string or language-tagged): `(value, language)`.
/// IRIs, blank nodes, non-string literals and computed numerics/booleans are type
/// errors (`None`) — per the SPARQL string-function operand rules.
///
/// An RDF 1.2 base direction rides COMBINED into the language slot as `lang--dir`
/// (`--` cannot occur in a BCP47 tag): the string functions then preserve language AND
/// direction together, equality of the slot means "same language and same direction"
/// (exactly the SPARQL 1.2 CONCAT/compatibility rule), and [`lit_with_lang`] splits the
/// pair back out.
pub(super) fn str_lit(v: &Value) -> Option<(String, Option<String>)> {
    match v {
        Value::Term(Term::Literal(l)) => {
            if let Some(lang) = l.language() {
                let tag = match l.direction() {
                    Some(d) => format!("{lang}--{d}"),
                    None => lang.to_string(),
                };
                Some((l.value().to_string(), Some(tag)))
            } else if l.datatype() == xsd::STRING {
                Some((l.value().to_string(), None))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// A simple or language-tagged literal value, per the (possibly `lang--dir` combined,
/// see [`str_lit`]) tag the operand carried.
pub(super) fn lit_with_lang(s: String, lang: Option<&str>) -> Value {
    let s = computed_strings::compact(s);
    Value::Term(Term::Literal(match lang {
        Some(slot) => {
            let (tag, dir) = dict::split_lang_dir(slot);
            match dir.and_then(dict::parse_base_direction) {
                Some(dir) => Literal::new_directional_language_tagged_literal_unchecked(s, tag, dir),
                None => Literal::new_language_tagged_literal_unchecked(s, tag),
            }
        }
        None => Literal::new_simple_literal(s),
    }))
}

/// Lowercase-hex digest of a string-literal argument, or a type error.
#[cfg(feature = "digest")]
pub(super) fn digest_hex<D: md5::Digest>(v: &Value) -> Value {
    match string_literal(v) {
        Some(s) => Value::Term(Term::Literal(Literal::new_simple_literal(
            sparq_core::hex::encode(&D::digest(s.as_bytes())),
        ))),
        None => Value::Error,
    }
}

/// The timezone part of an xsd:dateTime argument's lexical form: `"Z"`, `"±hh:mm"`, or
/// `""` when absent. `None` (type error) when the argument is not a valid xsd:dateTime.
pub(super) fn datetime_arg_tz(v: &Value) -> Option<String> {
    let l = match v {
        Value::Term(Term::Literal(l))
            if l.datatype() == xsd::DATE_TIME || l.datatype() == xsd::DATE_TIME_STAMP =>
        {
            l
        }
        #[cfg(feature = "sep-0002")]
        _ => {
            let date = date_functions::as_datetime(v, xsd::DATE);
            return datetime_arg_tz(&date.or_else(|| date_functions::as_datetime(v, xsd::TIME))?);
        }
        #[cfg(not(feature = "sep-0002"))]
        _ => return None,
    };
    temporal_of_lit(l)?; // Shared datatype validation includes dateTimeStamp's required timezone.
    let s = l.value();
    parse_datetime(s)?; // lexical shape check
    let (_, time) = s.split_once('T')?;
    Some(match time.find(['Z', '+', '-']) {
        Some(i) => time[i..].to_string(),
        None => String::new(),
    })
}

/// XSD-canonical `xsd:dayTimeDuration` for a timezone string (`Z` / `±hh:mm`); an empty
/// timezone is a type error (`None`).
pub(super) fn tz_to_duration(tz: &str) -> Option<String> {
    if tz.is_empty() {
        return None;
    }
    if tz == "Z" {
        return Some("PT0S".to_string());
    }
    let (sign, hm) = tz.split_at(1);
    let (h, m) = hm.split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    if h == 0 && m == 0 {
        return Some("PT0S".to_string());
    }
    let mut out = String::new();
    if sign == "-" {
        out.push('-');
    }
    out.push_str("PT");
    if h > 0 {
        out.push_str(&format!("{h}H"));
    }
    if m > 0 {
        out.push_str(&format!("{m}M"));
    }
    Some(out)
}


/// Build a regex from an XPath pattern (see [`sparq_substrate::xpath_regex`]), honouring the
/// SPARQL flag string (`i` case-insensitive, `s` dot-all, `m` multi-line, `x` without the white
/// space of the pattern, `q` literal-pattern mode per XPath F&O — every pattern character is
/// matched literally, combinable with `i`).
/// `size_limit` bounds the compiled program.
/// Fails on an invalid pattern or an unknown flag (→ type error), and with `true` when only
/// the size limit was exceeded.
/// Compile-per-call — go through [`regex_cache::get`] on any per-row path.
#[cfg(feature = "regex")]
pub(super) fn build_regex(pattern: &str, flags: &str, size_limit: usize) -> Result<regex::Regex, bool> {
    if !flags.chars().all(|c| matches!(c, 'i' | 's' | 'm' | 'x' | 'q')) {
        return Err(false);
    }
    let literal = flags.contains('q');
    let pattern = if literal {
        Cow::Owned(regex::escape(pattern))
    } else {
        sparq_substrate::xpath_regex::pattern(pattern, flags).map_err(|_| false)?
    };
    let mut builder = regex::RegexBuilder::new(&pattern);
    builder
        .size_limit(size_limit)
        .case_insensitive(flags.contains('i'))
        // `q` suppresses the meaning of the OTHER flags' metacharacters too (per
        // XPath, only `i` keeps its effect alongside `q`).
        .dot_matches_new_line(!literal && flags.contains('s'))
        .multi_line(!literal && flags.contains('m'))
        .build()
        .map_err(|e| matches!(e, regex::Error::CompiledTooBig(_)))
}

/// Extract a numeric `xsd:dateTime` component (0=year…5=seconds) from a value's lexical
/// form. YEAR…MINUTES return xsd:integer; SECONDS returns xsd:decimal (per SPARQL),
/// parsed from the lexical so fractional seconds stay exact.
pub(super) fn datetime_field(v: &Value, idx: usize) -> Value {
    // Date accessors accept typed dateTime values, not strings or IRIs
    // whose text happens to look like a timestamp.
    let s = match v {
        Value::Term(Term::Literal(l))
            if l.datatype() == xsd::DATE_TIME || l.datatype() == xsd::DATE_TIME_STAMP => {
                // `parse_datetime` below validates the lexical; this adds only the checks
                // `temporal_of_lit` makes beyond it, without a second full parse.
                if budget::check_temporal(l.value(), l.datatype().as_str()).is_err()
                    || (l.datatype() == xsd::DATE_TIME_STAMP
                        && !l.value().split_once('T').is_some_and(|(_, time)| time.contains(['Z', '+', '-'])))
                {
                    return Value::Error;
                }
                l.value()
            },
        _ => {
            #[cfg(feature = "sep-0002")]
            if let Some(v) = date_functions::as_datetime(v, if idx < 3 { xsd::DATE } else { xsd::TIME }) {
                return datetime_field(&v, idx);
            }
            return Value::Error;
        }
    };
    let fields = match parse_datetime(s) {
        Some(f) => f,
        None => return Value::Error,
    };
    if idx == 5 {
        // Re-extract the seconds lexical (timezone stripped) for an exact decimal.
        let lex = s
            .split_once('T')
            .map(|(_, t)| if let Some(i) = t.find(['Z', '+', '-']) { &t[..i] } else { t })
            .and_then(|t| t.rsplit_once(':').map(|(_, sec)| sec));
        return match lex {
            Some(lex) => match Dec::parse_lexical(lex) {
                Some(d) => Value::Num(Num::Dec(d)),
                None => {
                    // Accessor output is lexical, not bounded-decimal arithmetic.
                    // Preserve every validated fractional digit without f64/i128 rounding.
                    let (whole, fraction) = lex.split_once('.').unwrap_or((lex, ""));
                    let whole = whole.trim_start_matches('0');
                    Value::Term(Term::Literal(Literal::new_typed_literal(
                        trim_decimal_fraction(format!("{}.{}", if whole.is_empty() { "0" } else { whole },
                            if fraction.is_empty() { "0" } else { fraction })),
                        xsd::DECIMAL,
                    )))
                }
            },
            None => Value::Error,
        };
    }
    Value::Num(Num::Int(fields[idx] as i64))
}

/// Parse an `xsd:dateTime` lexical (`[-]YYYY-MM-DDThh:mm:ss[.frac][TZ]`) into
/// `[year, month, day, hours, minutes, seconds]`. Timezone is stripped (component accessors are on
/// the local time per SPARQL); seconds keeps any fractional part.
pub(super) fn parse_datetime(s: &str) -> Option<[f64; 6]> {
    // One validation boundary also serves the graph's temporal cache and
    // comparison fast paths. Component extraction below preserves local time
    // and reads fixed-width digits the validator has already checked.
    ExactTimeline::parse_datetime(s)?;
    let (date, time) = s.split_once('T')?;
    let neg = date.starts_with('-');
    let date = date.strip_prefix('-').unwrap_or(date);
    let (year_lex, month_day) = date.split_at(date.len().checked_sub(6)?);
    let two = |b: &[u8]| i64::from(b[0] - b'0') * 10 + i64::from(b[1] - b'0');
    let (md, tb) = (month_day.as_bytes(), time.as_bytes());
    let mut year: i64 = year_lex.parse().ok()?;
    if neg {
        year = -year;
    }
    let (mut month, mut day) = (two(&md[1..3]), two(&md[4..6]));
    let (mut hours, minutes) = (two(&tb[0..2]), two(&tb[3..5]));
    // Strip the timezone (Z, or +hh:mm / -hh:mm after the seconds — the time part itself has no '-').
    let seconds_lex = &time[6..time.find(['Z', '+', '-']).unwrap_or(time.len())];
    let seconds: f64 = seconds_lex.parse().ok()?;
    // XPath component extraction uses the value: 24:00 is next-day midnight.
    // Reuse the shared calendar validator for month length and leap years.
    if hours == 24 {
        hours = 0;
        day += 1;
        let next_date = format!("{}{}-{:02}-{:02}", if neg { "-" } else { "" }, year_lex, month, day);
        if sparq_core::temporal::parse_civil_date(&next_date).is_none() {
            day = 1;
            month += 1;
            if month == 13 {
                month = 1;
                year += 1; // XSD 1.1 counts through year zero.
            }
        }
    }
    Some([year as f64, month as f64, day as f64, hours as f64, minutes as f64, seconds])
}

/// STR and GROUP_CONCAT accept IRIs and literals, including computed values.
pub(super) fn string_form(v: &Value) -> Option<String> {
    match v {
        Value::Term(Term::BlankNode(_)) => None,
        _ => value_str(v),
    }
}

pub(super) fn value_str(v: &Value) -> Option<String> {
    value_text(v).map(Cow::into_owned)
}

/// [`value_str`] without copying the text of a term.
pub(super) fn value_text(v: &Value) -> Option<Cow<'_, str>> {
    match v {
        Value::Term(Term::Literal(l)) => Some(l.value().into()),
        Value::Term(Term::NamedNode(n)) => Some(n.as_str().into()),
        Value::Term(Term::BlankNode(b)) => Some(b.as_str().into()),
        Value::Bool(b) => Some(b.to_string().into()),
        Value::Num(n) => Some(numeric_lexical(*n).into()),
        Value::Unbound | Value::Error => None,
        Value::Term(_) => None,
    }
}

/// Resolves a computed NUMERIC value to an id without constructing a Term when
/// possible: an inline-range integer encodes straight into its id (no allocation at
/// all); any other numeric probes the dictionary by (lexical, datatype) parts.
/// `Ok(id)` on a hit; `Err(lexical)` carries the (already formatted) lexical form for
/// the caller's local-vocab miss path.
#[inline]
pub(super) fn num_to_id(graph: &Graph, n: Num) -> Result<Id, String> {
    if let Num::Int(i) = n {
        if let Some(id) = dict::inline_id_of_int(i) {
            return Ok(id);
        }
    }
    let lex = numeric_lexical(n);
    match graph.dict().lookup_lit(&lex, n.datatype().as_str(), None) {
        NO_ID => Err(lex),
        id => Ok(id),
    }
}

/// Converts an evaluated value into an id. Computed terms are resolved against
/// the graph dictionary first (so they join and deduplicate against the data);
/// terms not already present get a per-query local id. Computed numerics skip
/// Term construction entirely when they resolve to an inline id or a dictionary
/// term (the BIND fast path).
pub(super) fn value_to_id(graph: &Graph, local: &mut LocalVocab, v: &Value) -> Id {
    let term = match v {
        Value::Unbound | Value::Error => return NO_ID,
        Value::Num(n) => match num_to_id(graph, *n) {
            Ok(id) => return id,
            Err(lex) => Term::Literal(Literal::new_typed_literal(lex, n.datatype())),
        },
        Value::Bool(b) => {
            let lex = if *b { "true" } else { "false" };
            match graph.dict().lookup_lit(lex, xsd::BOOLEAN.as_str(), None) {
                NO_ID => Term::Literal(Literal::new_typed_literal(lex, xsd::BOOLEAN)),
                id => return id,
            }
        }
        Value::Term(t) => {
            if let Some(id) = graph.id_of(t) {
                return id;
            }
            t.clone()
        }
    };
    local.intern(term)
}

/// `sameTerm` over evaluated operands. Computed numerics and booleans compare as the
/// literal a BIND of them would produce, so `sameTerm(1 + 0, 1)` is true; an unbound
/// or error operand is a type error rather than `false`.
pub(super) fn same_term_value(x: &Value, y: &Value) -> Value {
    if let (Value::Term(p), Value::Term(q)) = (x, y) {
        return Value::Bool(p == q);
    }
    match (value_as_term(x), value_as_term(y)) {
        (Some(p), Some(q)) => Value::Bool(p == q),
        _ => Value::Error,
    }
}

/// A computed value as a concrete RDF term (`None` for unbound / type error).
pub(super) fn value_as_term(v: &Value) -> Option<Term> {
    Some(match v {
        Value::Unbound | Value::Error => return None,
        Value::Bool(b) => Term::Literal(Literal::new_typed_literal(b.to_string(), xsd::BOOLEAN)),
        Value::Num(n) => Term::Literal(Literal::new_typed_literal(numeric_lexical(*n), n.datatype())),
        Value::Term(t) => t.clone(),
    })
}

/// Read-only half of [`value_to_id`], for the parallel resolve pass (T1.0b). Most computed values
/// resolve WITHOUT touching the mutable vocab: small integers inline into the id, and terms
/// already in the graph dictionary (or already interned locally) are read-only lookups. Only a
/// genuinely new term returns `Err(term)` — carrying the constructed `Term` so the serial
/// intern-the-misses pass does no re-construction. Splitting this way removes the bulk of the B1
/// serialization point (research/parallelism-scaling.md) without sharded-vocab complexity, and
/// stays byte-identical: misses are interned in row order, exactly as the serial path would.
pub(super) fn value_to_id_readonly(graph: &Graph, local: &LocalVocab, v: &Value) -> Result<Id, Term> {
    let term = match v {
        Value::Unbound | Value::Error => return Ok(NO_ID),
        // Computed numerics/booleans skip Term construction when they resolve to an
        // inline id or a dictionary term — the constructed-Term path only runs for
        // values that genuinely head to the local vocab (the BIND fast path).
        Value::Num(n) => match num_to_id(graph, *n) {
            Ok(id) => return Ok(id),
            Err(lex) => Term::Literal(Literal::new_typed_literal(lex, n.datatype())),
        },
        Value::Bool(b) => {
            let lex = if *b { "true" } else { "false" };
            match graph.dict().lookup_lit(lex, xsd::BOOLEAN.as_str(), None) {
                NO_ID => Term::Literal(Literal::new_typed_literal(lex, xsd::BOOLEAN)),
                id => return Ok(id),
            }
        }
        Value::Term(t) => {
            if let Some(id) = graph.id_of(t) {
                return Ok(id);
            }
            t.clone()
        }
    };
    if let Some(&id) = local.ids.get(&term) {
        return Ok(id);
    }
    Err(term)
}

/// Only the dictionary range can be decoded as borrowed record parts.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn stored_operand(row: &[Id], expr: &CompiledExpr) -> Option<Id> {
    let CompiledExpr::Var(Some(col)) = expr else {
        return None;
    };
    let id = row[*col];
    (id != NO_ID && !dict::is_inline(id) && !is_local(id)).then_some(id)
}
