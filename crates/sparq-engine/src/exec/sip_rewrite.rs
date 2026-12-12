use super::*;

/// Maximum size of the already-evaluated (small) join side for which correlated
/// evaluation of the other child is attempted; above it the cold path is used.
pub(super) const SIP_MAX_SMALL_ROWS: usize = 64;

/// Certain (always-bound) REAL variables of a graph pattern — a sound
/// UNDER-approximation of the SPARQL bound set: it never adds a variable that some
/// solution may leave unbound. These are substitution candidates; `subst_pattern`
/// separately checks the algebra and expression scopes. Blank-node slots are excluded.
pub(super) fn certain_vars(p: &GraphPattern, out: &mut FxHashSet<Variable>) {
    use GraphPattern as G;
    // A directly-positioned (non-quoted, non-blank) query variable of a term slot.
    fn real(t: &TermPattern) -> Option<&Variable> {
        if let TermPattern::Variable(v) = t {
            Some(v)
        } else {
            None
        }
    }
    match p {
        G::Bgp { patterns } => {
            for tp in patterns {
                for v in [real(&tp.subject), nnp_var_ref(&tp.predicate), real(&tp.object)]
                    .into_iter()
                    .flatten()
                {
                    out.insert(v.clone());
                }
            }
        }
        G::Path { subject, object, .. } => {
            for v in [real(subject), real(object)].into_iter().flatten() {
                out.insert(v.clone());
            }
        }
        G::Join { left, right } => {
            certain_vars(left, out);
            certain_vars(right, out);
        }
        // Only the mandatory (left) side of an OPTIONAL / MINUS is certainly bound.
        G::LeftJoin { left, .. } | G::Minus { left, .. } => certain_vars(left, out),
        G::Filter { inner, .. }
        | G::OrderBy { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::Slice { inner, .. } => certain_vars(inner, out),
        // A variable is certain in a UNION only if certain in BOTH branches.
        G::Union { left, right } => {
            let mut l = FxHashSet::default();
            let mut r = FxHashSet::default();
            certain_vars(left, &mut l);
            certain_vars(right, &mut r);
            out.extend(l.intersection(&r).cloned());
        }
        G::Graph { name, inner } => {
            if let NamedNodePattern::Variable(v) = name {
                out.insert(v.clone());
            }
            certain_vars(inner, out);
        }
        // BIND may evaluate to an error (leaving its target UNBOUND), so the extended
        // variable is NOT certain; only the inner pattern's certain vars are.
        G::Extend { inner, .. } => certain_vars(inner, out),
        G::Values { variables, bindings } => {
            for (i, v) in variables.iter().enumerate() {
                if bindings.iter().all(|row| row.get(i).is_some_and(Option::is_some)) {
                    out.insert(v.clone());
                }
            }
        }
        // Projection / grouping drop non-listed variables; keep the listed ones that
        // are certain in the inner pattern.
        G::Project { inner, variables } | G::Group { inner, variables, .. } => {
            let mut inner_c = FxHashSet::default();
            certain_vars(inner, &mut inner_c);
            for v in variables {
                if inner_c.contains(v) {
                    out.insert(v.clone());
                }
            }
        }
        // Service (and anything else): conservatively bind nothing certain.
        _ => {}
    }
}

/// (sq-7d3dj.30.11) Static term-kind analysis for the id-level FILTER fast path:
/// the REAL variables a graph pattern proves can never bind to a LITERAL — i.e. every place
/// the variable is (or could be) bound is a subject or predicate slot of a triple/path pattern.
/// Subjects are IRIs / blank nodes (or RDF 1.2 quoted triples) and predicates are always IRIs;
/// none of those is a literal. A variable is EXCLUDED the moment it appears anywhere it could
/// take a literal: an OBJECT slot, a `BIND` target, a `VALUES` column, or under any construct we
/// do not analyse (`SERVICE`, a sub-`SELECT` projecting it, …). Sound UNDER-approximation: it
/// only reports a variable when literal-binding is provably impossible, so a `=`/`!=` over two
/// reported variables (or a reported variable and a constant IRI) is exactly id (in)equality.
///
/// Implementation: collect `nonlit_positioned` (appears in a subject/predicate slot at least
/// once) and `lit_possible` (appears in a literal-capable position, or is produced by an
/// unanalysable construct), then return `nonlit_positioned \ lit_possible`.
///
/// (sq-1ivw7) The `obj_may_be_literal` classifier extends the reach to OBJECT-position
/// variables: a BGP object slot with a CONSTANT predicate whose object column is provably
/// literal-free in the CURRENT store snapshot is treated as a non-literal slot (like a subject),
/// rather than poisoned to literal-risk. `obj_may_be_literal(p)` returns `true` when predicate `p`
/// MIGHT have a literal object (the conservative default), so the object stays literal-risk. It is
/// snapshot-scoped: the caller must build it against the same `&Graph` the query executes on, and
/// the whole analysis is re-run per evaluation (see `predicate_has_literal_object`).
#[cfg(feature = "id-filter-fastpath")]
pub(super) fn nonliteral_vars(p: &GraphPattern, obj_may_be_literal: &dyn Fn(&oxrdf::NamedNode) -> bool) -> FxHashSet<Variable> {
    let mut nonlit_positioned = FxHashSet::default();
    let mut lit_possible = FxHashSet::default();
    collect_kind_positions(p, &mut nonlit_positioned, &mut lit_possible, obj_may_be_literal);
    nonlit_positioned.retain(|v| !lit_possible.contains(v));
    nonlit_positioned
}

/// Walks `p`, recording each REAL variable into `nonlit` if it appears in a subject/predicate
/// slot (or a literal-free constant-predicate object slot) and into `maybe_lit` if it appears
/// anywhere it could be bound to a literal (a literal-capable object slot, a `BIND`/`VALUES`
/// binding, or any un-analysed construct that could bind it).
#[cfg(feature = "id-filter-fastpath")]
pub(super) fn collect_kind_positions(
    p: &GraphPattern,
    nonlit: &mut FxHashSet<Variable>,
    maybe_lit: &mut FxHashSet<Variable>,
    obj_may_be_literal: &dyn Fn(&oxrdf::NamedNode) -> bool,
) {
    use GraphPattern as G;
    // A quoted-triple slot (`TermPattern::Triple`) recurses: its INNER object can itself be a
    // literal, so a variable appearing anywhere inside a quoted triple is treated as literal-risk.
    // Poison EVERY variable syntactically inside a term slot into `maybe_lit` — used for slots
    // that can bind a literal (object slots, path endpoints) and for quoted-triple slots whose
    // inner object can be a literal. Conservative: only ever ADDS literal-risk, never non-literal.
    fn poison_slot(t: &TermPattern, maybe_lit: &mut FxHashSet<Variable>) {
        match t {
            TermPattern::Variable(v) => {
                maybe_lit.insert(v.clone());
            }
            TermPattern::Triple(tp) => {
                poison_slot(&tp.subject, maybe_lit);
                if let NamedNodePattern::Variable(v) = &tp.predicate {
                    maybe_lit.insert(v.clone());
                }
                poison_slot(&tp.object, maybe_lit);
            }
            _ => {}
        }
    }
    // Poison every IN-SCOPE variable of an un-analysed sub-pattern (SERVICE, Lateral, …): we
    // cannot prove ANY of them non-literal, and — crucially — a variable one of these binds must
    // NOT be claimed non-literal on the strength of a subject occurrence in a sibling UNION branch.
    fn poison_all(p: &GraphPattern, maybe_lit: &mut FxHashSet<Variable>) {
        p.on_in_scope_variable(|v| {
            maybe_lit.insert(v.clone());
        });
    }
    match p {
        G::Bgp { patterns } => {
            for tp in patterns {
                // Subject / predicate slots are IRI / bnode — never a literal. A quoted-triple
                // subject can carry an inner literal, so poison it instead of crediting it.
                match &tp.subject {
                    TermPattern::Variable(v) => {
                        nonlit.insert(v.clone());
                    }
                    other => poison_slot(other, maybe_lit),
                }
                if let Some(v) = nnp_var_ref(&tp.predicate) {
                    nonlit.insert(v.clone());
                }
                // The object slot can bind a literal (directly or inside a quoted triple) — UNLESS
                // the predicate is a CONSTANT IRI proven literal-free in this snapshot, in which
                // case a plain object VARIABLE is non-literal (an IRI or bnode), like a subject.
                // (sq-1ivw7) A quoted-triple object still poisons (its inner object can be
                // a literal regardless of the outer predicate), so the credit applies only to the
                // bare `TermPattern::Variable` object form.
                match (&tp.predicate, &tp.object) {
                    (NamedNodePattern::NamedNode(pred), TermPattern::Variable(ov))
                        if !obj_may_be_literal(pred) =>
                    {
                        nonlit.insert(ov.clone());
                    }
                    _ => poison_slot(&tp.object, maybe_lit),
                }
            }
        }
        // A property-path binds subject and object, but the OBJECT end can be a literal (the final
        // step of a sequence/alternative is an ordinary object slot), and under `Reverse` or a
        // zero-length `ZeroOrMore`/`ZeroOrOne` match the SUBJECT end can equal a literal object.
        // So NEITHER endpoint is credited non-literal here — both are literal-risk. A path variable
        // is still proven non-literal if it appears in a subject/predicate slot of some BGP.
        G::Path { subject, object, .. } => {
            poison_slot(subject, maybe_lit);
            poison_slot(object, maybe_lit);
        }
        G::Join { left, right } | G::Union { left, right } => {
            collect_kind_positions(left, nonlit, maybe_lit, obj_may_be_literal);
            collect_kind_positions(right, nonlit, maybe_lit, obj_may_be_literal);
        }
        // LATERAL binds its right side correlated on the left; the right can be any construct
        // (incl. a sub-SELECT projecting a computed literal), so poison the right's in-scope vars
        // and analyse the left normally.
        G::Lateral { left, right } => {
            collect_kind_positions(left, nonlit, maybe_lit, obj_may_be_literal);
            poison_all(right, maybe_lit);
        }
        // OPTIONAL / MINUS: the right side still POSITIONS its variables, so its subject/predicate
        // occurrences remain non-literal evidence and its object occurrences remain literal-risk.
        G::LeftJoin { left, right, .. } => {
            collect_kind_positions(left, nonlit, maybe_lit, obj_may_be_literal);
            collect_kind_positions(right, nonlit, maybe_lit, obj_may_be_literal);
        }
        G::Minus { left, right } => {
            collect_kind_positions(left, nonlit, maybe_lit, obj_may_be_literal);
            collect_kind_positions(right, nonlit, maybe_lit, obj_may_be_literal);
        }
        G::Filter { inner, .. }
        | G::OrderBy { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::Slice { inner, .. } => collect_kind_positions(inner, nonlit, maybe_lit, obj_may_be_literal),
        G::Graph { name, inner } => {
            // A GRAPH-name variable binds a graph IRI — non-literal.
            if let NamedNodePattern::Variable(v) = name {
                nonlit.insert(v.clone());
            }
            // (sq-1ivw7) Recurse with the ALWAYS-CONSERVATIVE classifier (`&|_| true`),
            // NOT the caller's `obj_may_be_literal`. The predicate-range object credit is scoped to
            // ONE graph's object column: `obj_may_be_literal` is built by `nonliteral_filter_cols`
            // against the graph the OUTER dispatch executes on (default graph for a FILTER sitting
            // OUTSIDE the GRAPH block), but a plain object variable inside `GRAPH <g>`/`GRAPH ?g`
            // is bound from a DIFFERENT store (the named sub-graph). Crediting it off the outer
            // graph's column would be unsound (a named-graph literal object gets id-compared for
            // `=`/`!=`). So object slots under ANY GRAPH block stay literal-risk at an outer
            // dispatch. The INSIDE-GRAPH dispatch is already correct and needs no widening here:
            // when the FILTER sits inside the block, `eval_translated` evaluates `inner` with
            // `graph = sub`, so its own `nonliteral_filter_cols` scans the right (named) store.
            collect_kind_positions(inner, nonlit, maybe_lit, &|_| true);
        }
        // A BIND target can evaluate to a literal — literal-risk.
        G::Extend { inner, variable, .. } => {
            maybe_lit.insert(variable.clone());
            collect_kind_positions(inner, nonlit, maybe_lit, obj_may_be_literal);
        }
        // Every VALUES column can carry a literal — literal-risk for all of them.
        G::Values { variables, .. } => {
            for v in variables {
                maybe_lit.insert(v.clone());
            }
        }
        // PROJECT (a sub-SELECT) only exposes its projected variables; its inner variables are NOT
        // visible to the surrounding query, so inner-only vars must contribute NEITHER non-literal
        // evidence NOR literal-risk to the outer scope. Analyse the inner into local sets and merge
        // back only the classifications for the PROJECTED variables.
        G::Project { inner, variables } => {
            let mut inner_nl = FxHashSet::default();
            let mut inner_ml = FxHashSet::default();
            collect_kind_positions(inner, &mut inner_nl, &mut inner_ml, obj_may_be_literal);
            let proj: FxHashSet<&Variable> = variables.iter().collect();
            for v in inner_nl.into_iter().filter(|v| proj.contains(v)) {
                nonlit.insert(v);
            }
            for v in inner_ml.into_iter().filter(|v| proj.contains(v)) {
                maybe_lit.insert(v);
            }
        }
        // GROUP: a grouped-by variable keeps the inner verdict; an aggregate result variable
        // (SUM/COUNT/… AS ?v) is a computed literal. Like PROJECT, only the OUTPUT columns
        // (group keys + aggregate targets) are visible, so analyse the inner locally and merge only
        // the group-key variables' verdicts; the aggregate targets are added as literal-risk.
        G::Group { inner, variables, aggregates } => {
            let mut inner_nl = FxHashSet::default();
            let mut inner_ml = FxHashSet::default();
            collect_kind_positions(inner, &mut inner_nl, &mut inner_ml, obj_may_be_literal);
            let keys: FxHashSet<&Variable> = variables.iter().collect();
            for v in inner_nl.into_iter().filter(|v| keys.contains(v)) {
                nonlit.insert(v);
            }
            for v in inner_ml.into_iter().filter(|v| keys.contains(v)) {
                maybe_lit.insert(v);
            }
            for (v, _) in aggregates {
                maybe_lit.insert(v.clone());
            }
        }
        // SERVICE and anything else un-analysed: we cannot prove ANY of its variables non-literal,
        // and — since a sibling UNION branch might position one of them as a subject — we must
        // POISON all of its in-scope variables into `maybe_lit` so no such false non-literal claim
        // survives the `nonlit \ maybe_lit` difference in `nonliteral_vars`.
        other => poison_all(other, maybe_lit),
    }
}

/// A borrow of a predicate-slot variable (predicates are never blank/quoted).
pub(super) fn nnp_var_ref(p: &NamedNodePattern) -> Option<&Variable> {
    match p {
        NamedNodePattern::Variable(v) => Some(v),
        NamedNodePattern::NamedNode(_) => None,
    }
}

/// Restricts positive patterns by IRI bindings without crossing scopes.
/// Both ordinary SIP and the theta anti-join seed path use this admission rule.
/// Other algebra uses ordinary evaluation: constant replacement is not selection
/// through binding, negative, nullable-domain, or solution-modifier boundaries.
pub(super) fn subst_pattern(p: &GraphPattern, sub: &FxHashMap<Variable, oxrdf::NamedNode>) -> Option<GraphPattern> {
    use GraphPattern as G;
    Some(match p {
        G::Bgp { patterns } => G::Bgp {
            patterns: patterns.iter().map(|tp| subst_triple(tp, sub)).collect::<Option<Vec<_>>>()?,
        },
        G::Path { subject, path, object } => {
            // Variable-bearing triple terms are decomposed only in
            // BGPs. Grounding one here would erase the ordinary path error.
            if matches!(subject, TermPattern::Triple(_)) || matches!(object, TermPattern::Triple(_)) {
                return None;
            }
            let substituted = |term: &TermPattern| {
                matches!(term, TermPattern::Variable(v) if sub.contains_key(v))
            };
            if path_nullable(path) && (substituted(subject) || substituted(object)) {
                return None;
            }
            G::Path {
                subject: subst_term(subject, sub)?,
                path: path.clone(),
                object: subst_term(object, sub)?,
            }
        },
        G::Join { left, right } => G::Join {
            left: Box::new(subst_pattern(left, sub)?),
            right: Box::new(subst_pattern(right, sub)?),
        },
        G::Union { left, right } => G::Union {
            left: Box::new(subst_pattern(left, sub)?),
            right: Box::new(subst_pattern(right, sub)?),
        },
        G::Filter { expr, inner } => {
            // A binding supplied by a sibling is not in this FILTER's input.
            // Rewriting it would turn an unbound/error expression into a value.
            let mut bound = FxHashSet::default();
            certain_vars(inner, &mut bound);
            if !sub.keys().all(|v| bound.contains(v)) {
                return None;
            }
            G::Filter {
                expr: subst_expr(expr, sub)?,
                inner: Box::new(subst_pattern(inner, sub)?),
            }
        },
        // MINUS depends on domains and its full right relation; OPTIONAL and
        // binders introduce scopes; projection/modifiers can change which rows
        // exist. Graph/service boundaries also stay outside this positive shape.
        _ => return None,
    })
}

pub(super) fn subst_triple(tp: &TriplePattern, sub: &FxHashMap<Variable, oxrdf::NamedNode>) -> Option<TriplePattern> {
    Some(TriplePattern {
        subject: subst_term(&tp.subject, sub)?,
        predicate: subst_nnp(&tp.predicate, sub),
        object: subst_term(&tp.object, sub)?,
    })
}

pub(super) fn subst_term(t: &TermPattern, sub: &FxHashMap<Variable, oxrdf::NamedNode>) -> Option<TermPattern> {
    Some(match t {
        TermPattern::Variable(v) => match sub.get(v) {
            Some(nn) => TermPattern::NamedNode(nn.clone()),
            None => TermPattern::Variable(v.clone()),
        },
        // A quoted triple term (RDF 1.2) can embed a substituted variable — recurse.
        TermPattern::Triple(inner) => TermPattern::Triple(Box::new(subst_triple(inner, sub)?)),
        other => other.clone(),
    })
}

pub(super) fn subst_nnp(p: &NamedNodePattern, sub: &FxHashMap<Variable, oxrdf::NamedNode>) -> NamedNodePattern {
    match p {
        NamedNodePattern::Variable(v) => match sub.get(v) {
            Some(nn) => NamedNodePattern::NamedNode(nn.clone()),
            None => NamedNodePattern::Variable(v.clone()),
        },
        NamedNodePattern::NamedNode(_) => p.clone(),
    }
}

/// Restricting a scan or stopping a join can skip calls. Exclude extensions,
/// volatile functions and builtins that eval_function_inner cannot execute.
fn can_skip_call(f: &spargebra::algebra::Function) -> bool {
    use spargebra::algebra::Function as F;
    match f {
        F::Regex | F::Replace => cfg!(feature = "regex"),
        F::Md5 | F::Sha1 | F::Sha256 | F::Sha384 | F::Sha512 => cfg!(feature = "digest"),
        _ => matches!(
            f,
            F::Str | F::Lang | F::LangMatches | F::Datatype | F::Iri | F::Abs | F::Ceil
            | F::Floor | F::Round | F::Concat | F::SubStr | F::StrLen | F::UCase | F::LCase
            | F::EncodeForUri | F::Contains | F::StrStarts | F::StrEnds | F::StrBefore
            | F::StrAfter | F::Year | F::Month | F::Day | F::Hours | F::Minutes | F::Seconds
            | F::Timezone | F::Tz | F::StrLang | F::StrDt | F::IsIri | F::IsBlank
            | F::IsLiteral | F::IsNumeric | F::Triple | F::Subject | F::Predicate | F::Object
            | F::IsTriple | F::LangDir | F::HasLang | F::HasLangDir | F::StrLangDir
        ),
    }
}

/// EXISTS can re-enter arbitrary graph evaluation, including a failing SERVICE.
/// Inspect even short-circuit arms, since later solutions can reach them.
pub(super) fn can_skip_expression(expr: &Expression) -> bool {
    struct Skippable;
    impl crate::algebra_walk::Visitor for Skippable {
        fn expression(&mut self, e: &Expression) -> bool {
            match e {
                Expression::Exists(_) => false,
                Expression::FunctionCall(f, _) => can_skip_call(f),
                _ => true,
            }
        }
    }
    crate::algebra_walk::all_expr(expr, &mut Skippable)
}

pub(super) fn subst_expr(e: &Expression, sub: &FxHashMap<Variable, oxrdf::NamedNode>) -> Option<Expression> {
    use Expression as E;
    let bx = |x: Option<Expression>| x.map(Box::new);
    Some(match e {
        E::NamedNode(_) | E::Literal(_) => e.clone(),
        E::Variable(v) => match sub.get(v) {
            Some(nn) => E::NamedNode(nn.clone()),
            None => E::Variable(v.clone()),
        },
        E::Or(a, b) => E::Or(bx(subst_expr(a, sub))?, bx(subst_expr(b, sub))?),
        E::And(a, b) => E::And(bx(subst_expr(a, sub))?, bx(subst_expr(b, sub))?),
        E::Equal(a, b) => E::Equal(bx(subst_expr(a, sub))?, bx(subst_expr(b, sub))?),
        E::SameTerm(a, b) => E::SameTerm(bx(subst_expr(a, sub))?, bx(subst_expr(b, sub))?),
        E::Greater(a, b) => E::Greater(bx(subst_expr(a, sub))?, bx(subst_expr(b, sub))?),
        E::GreaterOrEqual(a, b) => E::GreaterOrEqual(bx(subst_expr(a, sub))?, bx(subst_expr(b, sub))?),
        E::Less(a, b) => E::Less(bx(subst_expr(a, sub))?, bx(subst_expr(b, sub))?),
        E::LessOrEqual(a, b) => E::LessOrEqual(bx(subst_expr(a, sub))?, bx(subst_expr(b, sub))?),
        E::In(a, list) => E::In(
            bx(subst_expr(a, sub))?,
            list.iter().map(|x| subst_expr(x, sub)).collect::<Option<Vec<_>>>()?,
        ),
        E::Add(a, b) => E::Add(bx(subst_expr(a, sub))?, bx(subst_expr(b, sub))?),
        E::Subtract(a, b) => E::Subtract(bx(subst_expr(a, sub))?, bx(subst_expr(b, sub))?),
        E::Multiply(a, b) => E::Multiply(bx(subst_expr(a, sub))?, bx(subst_expr(b, sub))?),
        E::Divide(a, b) => E::Divide(bx(subst_expr(a, sub))?, bx(subst_expr(b, sub))?),
        E::UnaryPlus(a) => E::UnaryPlus(bx(subst_expr(a, sub))?),
        E::UnaryMinus(a) => E::UnaryMinus(bx(subst_expr(a, sub))?),
        E::Not(a) => E::Not(bx(subst_expr(a, sub))?),
        E::If(c, t, f) => E::If(
            bx(subst_expr(c, sub))?,
            bx(subst_expr(t, sub))?,
            bx(subst_expr(f, sub))?,
        ),
        E::Coalesce(list) => E::Coalesce(list.iter().map(|x| subst_expr(x, sub)).collect::<Option<Vec<_>>>()?),
        E::FunctionCall(f, args) => {
            if !can_skip_call(f) {
                return None;
            }
            E::FunctionCall(f.clone(), args.iter().map(|x| subst_expr(x, sub)).collect::<Option<Vec<_>>>()?)
        },
        E::Exists(_) => return None,
        // `BOUND(?v)` on a substituted (certainly-bound) variable is always true, but
        // rewriting it changes nothing measurable here — bail conservatively rather
        // than synthesise a boolean literal.
        E::Bound(v) if sub.contains_key(v) => return None,
        E::Bound(v) => E::Bound(v.clone()),
    })
}

/// Check the same limit before commuting VALUES and after materializing a
/// driver. Substituted EXISTS domains and recorded scan inputs need the
/// original operator boundaries.
fn can_drive_sip(local: &LocalVocab, rows: usize) -> bool {
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return false;
    }
    sip::enabled() && !local.substitute_exists_domains && (1..=SIP_MAX_SMALL_ROWS).contains(&rows)
}

/// Only flat patterns can use dictionary ids directly. Nested triple terms need
/// decomposition and cycles use the trie planner.
pub(super) fn seedable_bgp(p: &GraphPattern) -> Option<&[TriplePattern]> {
    let GraphPattern::Bgp { patterns } = p else {
        return None;
    };
    if patterns.iter().any(has_quoted_triple_term) || !bgp_uses_binary(patterns) {
        return None;
    }
    Some(patterns)
}

/// A local vocabulary id cannot address the store. Resolve it like a pattern
/// constant, using NO_ID for a known miss (distinct from an unbound column).
fn store_id(graph: &Graph, local: &LocalVocab, id: Id) -> Id {
    if is_local(id) {
        graph.id_of(local.term(id)).unwrap_or(NO_ID)
    } else {
        id
    }
}

pub(super) fn eval_seeded_bgp<'a>(
    graph: &Graph,
    local: &LocalVocab,
    p: &GraphPattern,
    patterns: &[TriplePattern],
    keys: impl Iterator<Item = (&'a Variable, Id)>,
) -> Result<Bindings, String> {
    let seeds: SmallVec<[_; 2]> = keys.map(|(var, id)| (var, store_id(graph, local, id))).collect();
    eval_operator(graph, p, &seeds, || {
        budget::check(0)?;
        eval_bgp_binary_seeded(graph, patterns, &[], &seeds)
    })
}

/// Identify scans that could expand an intermediate before a selective
/// pattern runs. With just two patterns the only join is the final BGP
/// result. Three expansions suffice to rule out the final-join shortcut.
fn expanding_scans(
    graph: &Graph,
    patterns: &[TriplePattern],
    push: &[&Variable],
) -> Option<SmallVec<[usize; 3]>> {
    let mut expanding = SmallVec::new();
    if patterns.len() <= 2 {
        return Some(expanding);
    }
    // Count free slots before resolving constants or cloning variables.
    // A single free slot is unique on that slot, even across an overlay.
    let free = |term: &TermPattern| match term {
        TermPattern::Variable(v) => !push.contains(&v),
        TermPattern::BlankNode(_) => true,
        _ => false,
    };
    for (i, tp) in patterns.iter().enumerate() {
        let predicate = nnp_var_ref(&tp.predicate).is_some_and(|v| !push.contains(&v));
        if (free(&tp.subject) as u8 + predicate as u8 + free(&tp.object) as u8) < 2 {
            continue;
        }
        let (ids, vars, _) = prepare_pattern(graph, tp).ok()?;
        let stat = ids[1].and_then(|p| graph.store().pred_stat(p));
        for (pos, var) in vars.iter().enumerate() {
            let Some(v) = var else { continue };
            if push.contains(&v) {
                continue;
            }
            if !is_witness_variable(v)
                && !patterns
                    .iter()
                    .enumerate()
                    .any(|(j, t)| j != i && pattern_var_pos(t, v).is_some())
            {
                continue;
            }
            // Base statistics need not describe pending updates.
            if !graph.store().has_overlay()
                && stat
                    .is_some_and(|s| (pos == 0 && s.count == s.ndv_subj) || (pos == 2 && s.count == s.ndv_obj))
            {
                continue;
            }
            expanding.push(i);
            if expanding.len() == 3 {
                return Some(expanding);
            }
            break;
        }
    }
    Some(expanding)
}

fn star_properties(prepared: &[Prepared], first: usize) -> impl Iterator<Item = &Prepared> {
    prepared[..first].iter().chain(&prepared[first + 1..])
}

/// A bounded lookup in either direction can identify the subjects of a
/// star. Once the required properties are present, distinct object
/// variables ensure that no later join can shrink their product.
pub(super) fn star_subject_slot(prepared: &[Prepared], first: usize) -> Option<usize> {
    let lookup = &prepared[first];
    if prepared.len() < 3 || lookup.est > SIP_MAX_SMALL_ROWS {
        return None;
    }
    let (subject, slot) = match &lookup.pos_vars {
        [None, None, Some(s)] => (s, 2),
        [Some(s), None, None] => (s, 0),
        _ => return None,
    };
    let mut objects = FxHashSet::default();
    for p in star_properties(prepared, first) {
        match &p.pos_vars {
            [Some(s), None, Some(o)] if s == subject && o != subject && objects.insert(o) => {}
            [Some(s), None, None] if s == subject => {}
            _ => return None,
        }
    }
    Some(slot)
}

/// Reject a missing leaf before multiplying any of the others. The store
/// counts the matching index range, including pending updates.
pub(super) fn has_star_properties(graph: &Graph, prepared: &[Prepared], first: usize, subject: Id) -> bool {
    star_properties(prepared, first)
        .all(|p| graph.store().estimate(&[Some(subject), p.id_pat[1], p.id_pat[2]]) != 0)
}

enum SeedUse<'a> {
    Materialized(&'a LocalVocab<'a>),
    Trailing,
    Capped { leading: bool },
}

/// Decide whether to commute a trailing table before interning any VALUES
/// terms. Even an unused local id consumes the query's byte budget.
pub(super) fn try_values_bgp(
    graph: &Graph,
    local: &mut LocalVocab,
    left: &GraphPattern,
    right: &GraphPattern,
    cap: Option<usize>,
) -> Result<Option<Bindings>, String> {
    // Uncapped leading tables already go through try_sip_join.
    let leading = cap.is_some() && matches!(left, GraphPattern::Values { .. });
    let (bgp, values) = if leading { (right, left) } else { (left, right) };
    let GraphPattern::Values { variables, bindings } = values else {
        return Ok(None);
    };
    if !can_drive_sip(local, bindings.len()) {
        return Ok(None);
    }
    let Some(patterns) = seedable_bgp(bgp) else {
        return Ok(None);
    };
    let Some(cols) = seed_columns(
        graph,
        patterns,
        variables,
        bindings,
        if cap.is_some() {
            SeedUse::Capped { leading }
        } else {
            SeedUse::Trailing
        },
        |row, col| row.get(col).is_some_and(Option::is_some),
        |row, col| {
            row[col]
                .as_ref()
                .and_then(|t| graph.id_of(&ground_to_term(t)))
                .unwrap_or(NO_ID)
        },
    ) else {
        return Ok(None);
    };
    let table = if cap == Some(0) {
        // The ordinary plan checks local dates only if it reaches VALUES.
        // An empty left probe can skip a trailing table entirely.
        if budget::temporal_capacity_active()
            && bindings.iter().flatten().flatten().any(|term| {
                matches!(term, GroundTerm::Literal(l)
                    if !budget::temporal_fits(l.value(), l.datatype().as_str())
                        && graph.id_of(&ground_to_term(term)).is_none())
            })
        {
            return Ok(None);
        }
        // LIMIT 0 needs only the schema, even under a zero-row budget.
        Bindings::unsorted(variables.clone(), vec![])
    } else {
        if !leading
            && !budget::can_materialize_early(bindings.len(), variables.len(), || {
                bindings.iter().flatten().flatten().any(|term| {
                    let term = ground_to_term(term);
                    graph.id_of(&term).is_none() && !local.ids.contains_key(&term)
                })
            })
        {
            return Ok(None);
        }
        eval_graph_pattern(graph, local, values)?
    };
    if let Some(cap) = cap {
        return capped_values_join(graph, patterns, &table, &cols, cap).map(Some);
    }
    eval_sip_groups(graph, local, &table, bgp, Some(patterns), &cols, SipJoin::Inner)
}

fn seed_columns<R>(
    graph: &Graph,
    patterns: &[TriplePattern],
    vars: &[Variable],
    rows: &[R],
    usage: SeedUse<'_>,
    bound: impl Fn(&R, usize) -> bool,
    id: impl Fn(&R, usize) -> Id,
) -> Option<SmallVec<[Option<usize>; 2]>> {
    let mut cols = SmallVec::new();
    let mut partial = SmallVec::<[usize; 2]>::new();
    let mut push = SmallVec::<[_; 2]>::new();
    for (col, v) in vars.iter().enumerate() {
        if !patterns.iter().any(|tp| pattern_var_pos(tp, v).is_some()) {
            continue;
        }
        if rows.iter().all(|r| bound(r, col)) {
            cols.push(Some(col));
            push.push(v);
        } else if matches!(usage, SeedUse::Capped { .. }) && patterns.len() > 1 {
            partial.push(col);
        }
    }
    if push.is_empty() {
        return None;
    }
    let expanding = expanding_scans(graph, patterns, &push)?;
    if expanding.is_empty() {
        return Some(cols);
    }
    // Only all-IRI columns were already substituted in the materialized
    // plan. A new key can move even a single expansion ahead of a selective
    // scan. Depth-first probes don't buffer that prefix.
    let protect_prefix = expanding.len() <= 2
        && budget::working_set_limited()
        && match usage {
            SeedUse::Trailing => true,
            SeedUse::Capped { .. } => false,
            SeedUse::Materialized(local) => cols.iter().flatten().any(|&col| {
                rows.iter().any(|row| {
                    !matches!(term_of(graph, local, id(row, col)), Some(Term::NamedNode(_)))
                })
            }),
        };
    if expanding.len() >= 2 || protect_prefix {
        let leading = matches!(
            usage,
            SeedUse::Materialized(_) | SeedUse::Capped { leading: true }
        );
        let mut ordinary = Vec::new();
        // Different keys can lead to different greedy orders.
        for row in rows {
            // Mirror capped_values_join's refinement before interning VALUES.
            // Extra bindings can only remove possible expansions, so the
            // common key's expansion set is a conservative upper bound.
            let seeds: SmallVec<[_; 2]> = cols
                .iter()
                .flatten()
                .chain(partial.iter().filter(|&&c| bound(row, c)))
                .map(|&c| {
                    let key = id(row, c);
                    let key = match usage {
                        SeedUse::Materialized(local) => store_id(graph, local, key),
                        _ => key,
                    };
                    (&vars[c], key)
                })
                .collect();
            let prepared = prepare_bgp_seeded(graph, patterns, &seeds).ok()?;
            if prepared.iter().any(|p| p.unsatisfiable) {
                continue;
            }
            let mut order = SmallVec::<[usize; 8]>::new();
            let mut connected = true;
            visit_goo_order(graph, &prepared, |i, joins| {
                connected &= order.is_empty() || joins;
                order.push(i);
            });
            // A product at the last step cannot be reduced later. Under
            // working-set caps keep both expansions after selective checks.
            let tail = if protect_prefix { expanding.len() } else { 1 };
            let final_join = expanding.len() <= 2
                && order.iter().rev().take(tail).all(|i| expanding.contains(i));
            if final_join || (leading && star_subject_slot(&prepared, order[0]).is_some()) {
                continue;
            }
            // Fixing the entire key in the first scan partitions every
            // prefix of an unchanged, connected plan. No selective check
            // moves behind a product, even on a long expanding chain.
            if !connected
                || !seeds
                    .iter()
                    .all(|(v, _)| pattern_var_pos(&patterns[order[0]], v).is_some())
            {
                return None;
            }
            if ordinary.is_empty() {
                let unseeded = prepare_bgp(graph, patterns).ok()?;
                // A different first scan already disproves prefix equality.
                // Avoid replaying the plan we're about to execute on fallback.
                if goo_seed(&unseeded) != order[0] {
                    return None;
                }
                visit_goo_order(graph, &unseeded, |i, _| ordinary.push(i));
            }
            if order.as_slice() != ordinary {
                return None;
            }
        }
    }
    Some(cols)
}

pub(super) enum SipJoin<'a> {
    Inner,
    CappedOptional {
        expression: Option<&'a Expression>,
        cap: usize,
    },
}

/// Replacing a shared variable by a constant can disconnect a BGP. The
/// greedy planner may then cross an unrelated scan with the first scan
/// of another component before a selective join reduces that component.
/// Even a connected chain can expand before a selective join if binding
/// changes its cheapest starting scan. With a working-set limit, keep the
/// original plan for these chains too. Independent scans have no join left
/// that could reduce a partial product.
fn optional_seed_may_expand_early(
    p: &GraphPattern,
    seeded: impl Fn(&Variable) -> bool + Copy,
) -> bool {
    use GraphPattern as G;
    let risky_order = |patterns: &[TriplePattern]| {
        if patterns.len() < 3 {
            return false;
        }
        let (_, count) = pattern_components(patterns, seeded);
        count < patterns.len() && (count > 1 || budget::snapshot().working_set_limited())
    };

    match p {
        G::Bgp { patterns } => risky_order(patterns),
        G::Filter { inner, .. } => optional_seed_may_expand_early(inner, seeded),
        G::Join { .. } if is_conjunctive(p) => {
            // The evaluator plans adjacent conjunctive groups together.
            let mut patterns = Vec::new();
            flatten_conjunction(p, &mut patterns, &mut Vec::new());
            risky_order(&patterns)
        }
        G::Join { left, right } | G::Union { left, right } => {
            optional_seed_may_expand_early(left, seeded)
                || optional_seed_may_expand_early(right, seeded)
        }
        _ => false,
    }
}

/// Evaluate the right child once per distinct group of shared keys.
/// Inner joins return the full bag. OPTIONAL stops once enough complete
/// solutions have been emitted. Return `None` to use the ordinary join.
pub(super) fn try_sip_join(
    graph: &Graph,
    local: &mut LocalVocab,
    left: &Bindings,
    right: &GraphPattern,
    join: SipJoin<'_>,
) -> Result<Option<Bindings>, String> {
    if !can_drive_sip(local, left.rows.len()) || matches!(right, GraphPattern::Values { .. }) {
        return Ok(None);
    }
    // Direct term-ID probes are for inner joins. OPTIONAL needs the
    // substitution checks and must preserve unmatched left rows.
    let patterns = match join {
        SipJoin::Inner => seedable_bgp(right),
        SipJoin::CappedOptional { .. } => None,
    };
    if let Some(patterns) = patterns {
        let Some(cols) = seed_columns(
            graph,
            patterns,
            &left.vars,
            &left.rows,
            SeedUse::Materialized(local),
            |row, col| row[col] != NO_ID,
            |row, col| row[col],
        ) else {
            return Ok(None);
        };
        return eval_sip_groups(graph, local, left, right, Some(patterns), &cols, join);
    }
    // Keep the original scope-checked IRI substitution for wider algebra.
    let mut cert = FxHashSet::default();
    certain_vars(right, &mut cert);
    let mut cols = SmallVec::<[_; 2]>::new();
    for (col, v) in left.vars.iter().enumerate() {
        if cert.contains(v)
            && left
                .rows
                .iter()
                .all(|row| matches!(term_of(graph, local, row[col]), Some(Term::NamedNode(_))))
        {
            cols.push(Some(col));
        }
    }
    if cols.is_empty() {
        return Ok(None);
    }
    if matches!(join, SipJoin::CappedOptional { .. })
        && optional_seed_may_expand_early(right, |v| cols.iter().flatten().any(|&c| &left.vars[c] == v))
    {
        return Ok(None);
    }
    eval_sip_groups(graph, local, left, right, None, &cols, join)
}

fn seed_bindings<'a>(
    table: &'a Bindings,
    cols: &'a [Option<usize>],
    key: &'a [Id],
    members: &[usize],
    patterns: Option<&'a [TriplePattern]>,
) -> impl Iterator<Item = (&'a Variable, Id)> {
    // For a single scan there is no join order to disturb. A singleton
    // group can check its remaining bound cells directly in the index.
    // Larger groups may disagree or contain UNDEF in those columns.
    let residual = match (patterns, members) {
        (Some([tp]), [i]) if cols.len() < table.vars.len() => Some((tp, &table.rows[*i])),
        _ => None,
    };
    cols.iter()
        .flatten()
        .map(|&c| &table.vars[c])
        .zip(key.iter().copied())
        .chain(residual.into_iter().flat_map(move |(tp, row)| {
            table
                .vars
                .iter()
                .zip(row)
                .enumerate()
                .filter_map(move |(c, (v, &id))| {
                    (id != NO_ID && !cols.contains(&Some(c)) && pattern_var_pos(tp, v).is_some())
                        .then_some((v, id))
                })
        }))
}

fn eval_sip_groups(
    graph: &Graph,
    local: &mut LocalVocab,
    left: &Bindings,
    right: &GraphPattern,
    patterns: Option<&[TriplePattern]>,
    cols: &[Option<usize>],
    join: SipJoin<'_>,
) -> Result<Option<Bindings>, String> {
    // Evaluate each distinct tuple once, then reattach every member of its bag.
    let (keys, groups) = build_groups(left, cols);
    let mut result: Option<Bindings> = None;
    let mut total_child_rows = 0usize;
    for (index, (key, members)) in keys.iter().zip(groups).enumerate() {
        let remaining = match join {
            SipJoin::Inner => usize::MAX,
            SipJoin::CappedOptional { cap, .. } => {
                cap - result.as_ref().map_or(0, |b| b.rows.len())
            }
        };

        let bindings = seed_bindings(left, cols, key, &members, patterns);
        let b_prime = if let Some(patterns) = patterns {
            eval_seeded_bgp(graph, local, right, patterns, bindings)?
        } else {
            let mut smap = FxHashMap::default();
            for (v, id) in bindings {
                let Some(Term::NamedNode(iri)) = term_of(graph, local, id) else {
                    return Ok(None);
                };
                smap.insert(v.clone(), iri);
            }
            let Some(subst) = subst_pattern(right, &smap) else {
                return Ok(None);
            };
            // Without a condition or remaining shared variable every right
            // solution matches every member. Otherwise, a late match could
            // invalidate an apparent unmatched row.
            let capped = match (&join, &subst) {
                (
                    SipJoin::CappedOptional {
                        expression: None, ..
                    },
                    GraphPattern::Bgp { patterns },
                ) if patterns.len() == 1
                    && collect_vars(patterns).iter().all(|v| left.col(v).is_none()) =>
                {
                    try_single_scan(graph, &patterns[0], None, Some(remaining), None)?
                }
                _ => None,
            };
            match capped {
                Some(b) => {
                    budget::check_with_width(b.rows.len(), b.vars.len())?;
                    b
                }
                None => eval_graph_pattern(graph, local, &subst)?,
            }
        };
        total_child_rows += b_prime.rows.len();
        // `A_C`: the left rows whose pushed values equal this C (multiplicity intact).
        let a_c = Bindings::unsorted(
            left.vars.clone(),
            members.iter().map(|&ri| left.rows[ri].clone()).collect(),
        );
        // The pushed variables are certain on the right, so no row
        // outside this partition could match a member. The original left
        // rows supply the substituted columns to the OPTIONAL condition.
        let joined = match join {
            SipJoin::Inner => join_bindings(a_c, b_prime),
            SipJoin::CappedOptional { expression, .. } => {
                left_outer_join_capped(graph, local, a_c, b_prime, expression, remaining)?
            }
        };
        let merged = match result {
            None => joined,
            // Avoid repeatedly copying the prefix when the layouts agree.
            // Different constants can change the planner's column order.
            Some(mut acc) if acc.vars == joined.vars => {
                acc.rows.extend(joined.rows);
                acc.sorted_by = None;
                acc
            }
            Some(acc) => union_bindings(acc, joined),
        };
        // The accumulated prefix counts against the working set even if
        // a subsequent projection or OFFSET discards most of it.
        budget::check_with_width(merged.rows.len(), merged.vars.len())?;
        if let SipJoin::CappedOptional { cap, .. } = join {
            if merged.rows.len() >= cap {
                sip::record(total_child_rows, index + 1);
                return Ok(Some(merged));
            }
        }
        result = Some(merged);
    }
    sip::record(total_child_rows, keys.len());
    Ok(result)
}

/// ASK and LIMIT need only a prefix of the *compatible* solutions. Probe
/// successive indexes depth first so even a single hot key need not build a
/// whole block. The stack holds the scan and input row at each join depth.
fn capped_values_join(
    graph: &Graph,
    patterns: &[TriplePattern],
    table: &Bindings,
    cols: &[Option<usize>],
    cap: usize,
) -> Result<Bindings, String> {
    let bgp = Bindings::unsorted(collect_vars(patterns), vec![]);
    let (vars, shared, right_only) = join_layout(table, &bgp);
    let mut output = CappedValues {
        table,
        shared: &shared,
        right_only: &right_only,
        result: Bindings::unsorted(vars, vec![]),
        cap,
    };
    // A multi-pattern probe can reuse a suffix only if all members
    // accept the same matches. Refine each key by its partial columns,
    // treating UNDEF as a wildcard when probing that subgroup.
    let partial = patterns.len() > 1 && shared.len() > cols.len();
    let compare = |&a: &usize, &b: &usize| {
        shared
            .iter()
            .map(|&(c, _)| table.rows[a][c])
            .cmp(shared.iter().map(|&(c, _)| table.rows[b][c]))
    };
    let (keys, groups) = build_groups(table, cols);
    for (key, mut members) in keys.iter().zip(groups) {
        if partial {
            members.sort_unstable_by(compare);
        }
        let mut matched = 0;
        for group in members.chunk_by(|a, b| !partial || compare(a, b).is_eq()) {
            let seeds: SmallVec<[_; 2]> = if partial {
                let row = &table.rows[group[0]];
                shared
                    .iter()
                    .filter_map(|&(c, _)| (row[c] != NO_ID).then_some((&table.vars[c], row[c])))
                    .collect()
            } else {
                seed_bindings(table, cols, key, group, Some(patterns)).collect()
            };
            matched += output.probe(graph, patterns, &bgp, &seeds, group)?;
            if output.result.rows.len() == cap {
                sip::record(matched, 1);
                return Ok(output.result);
            }
        }
        sip::record(matched, 1);
    }
    Ok(output.result)
}

struct CappedValues<'a> {
    table: &'a Bindings,
    shared: &'a [(usize, usize)],
    right_only: &'a [usize],
    result: Bindings,
    cap: usize,
}

struct CappedStep {
    pattern: IdPattern,
    slots: [Option<usize>; 3],
    connected: bool,
    suffix_end: Option<usize>,
}

impl CappedValues<'_> {
    fn push(&mut self, row: Row) -> Result<bool, String> {
        self.result.rows.push(row);
        budget::check_with_width(self.result.rows.len(), self.result.vars.len())?;
        Ok(self.result.rows.len() == self.cap)
    }

    // Each output row in this range pairs the first prefix with one
    // suffix and one VALUES member. Replacing the prefix preserves both
    // the member's payload and its multiplicity, without a second buffer.
    fn replay(&mut self, start: usize, end: usize, prefix: &Row) -> Result<(), String> {
        let right = (self.table.vars.len()..).zip(self.right_only.iter().copied());
        let columns = self.shared.iter().copied().chain(right);
        for i in start..end {
            let mut joined = self.result.rows[i].clone();
            for (out, col) in columns.clone() {
                if prefix[col] != NO_ID {
                    joined[out] = prefix[col];
                }
            }
            if self.push(joined)? {
                break;
            }
        }
        Ok(())
    }

    fn probe(
        &mut self,
        graph: &Graph,
        patterns: &[TriplePattern],
        bgp: &Bindings,
        seeds: &[(&Variable, Id)],
        members: &[usize],
    ) -> Result<usize, String> {
        budget::check(0)?;
        // VALUES already looked up every cell in this graph. Local terms
        // in a required column cannot match any stored triple.
        if seeds.iter().any(|&(_, id)| is_local(id)) {
            return Ok(0);
        }
        let prepared = prepare_bgp_seeded(graph, patterns, seeds)?;
        if prepared.iter().any(|p| p.unsatisfiable) {
            return Ok(0);
        }
        let mut order = Vec::with_capacity(patterns.len());
        let mut star = None;
        visit_goo_order(graph, &prepared, |i, connected| {
            if order.is_empty() {
                star = star_subject_slot(&prepared, i).map(|slot| (i, slot));
            }
            let p = &prepared[i];
            let slots = p.pos_vars.each_ref().map(|v| v.as_ref().and_then(|v| bgp.col(v)));
            order.push(CappedStep {
                pattern: p.id_pat,
                slots,
                connected,
                suffix_end: None,
            });
        });
        let mut initial: Row = smallvec::smallvec![NO_ID; bgp.vars.len()];
        for &(v, id) in seeds {
            initial[bgp.col(v).unwrap()] = id;
        }
        let mut stack = Vec::with_capacity(order.len());
        stack.push((graph.store().scan(&order[0].pattern), 0usize, initial));
        let mut matched = 0;
        let start = self.result.rows.len();
        // Reuse the row buffer across failed probes, including rows too
        // wide for inline storage. Only a live child scan needs to own it.
        let mut row = Row::new();
        while let Some((scan, next, input)) = stack.last_mut() {
            let Some(triple) = scan.rows.get(*next) else {
                stack.pop();
                // GOO finishes each component before starting the next.
                // The first prefix therefore produces the complete suffix
                // product, or proves that this key has no solutions.
                let step = &mut order[stack.len()];
                if !step.connected {
                    if matched == 0 {
                        break;
                    }
                    step.suffix_end = Some(self.result.rows.len());
                }
                continue;
            };
            if *next & 4095 == 0 {
                budget::check(0)?;
            }
            *next += 1;
            let spo = scan.to_spo(triple);
            row.clone_from(input);
            let depth = stack.len();
            if depth == 1
                && star.is_some_and(|(i, slot)| !has_star_properties(graph, &prepared, i, spo[slot]))
            {
                continue;
            }
            // Repeated occurrences of a variable must agree within a triple.
            if !order[depth - 1].slots.iter().zip(spo).all(|(&slot, id)| {
                let Some(col) = slot else { return true };
                if row[col] == NO_ID {
                    row[col] = id;
                }
                row[col] == id
            }) {
                continue;
            }
            if let Some(step) = order.get(depth) {
                if let Some(end) = step.suffix_end {
                    let before = self.result.rows.len();
                    self.replay(start, end, &row)?;
                    matched += (self.result.rows.len() - before).div_ceil(members.len());
                    if self.result.rows.len() == self.cap {
                        break;
                    }
                    continue;
                }
                let mut pat = step.pattern;
                for (slot, col) in pat.iter_mut().zip(step.slots) {
                    if let Some(c) = col.filter(|&c| row[c] != NO_ID) {
                        *slot = Some(row[c]);
                    }
                }
                let child = graph.store().scan(&pat);
                #[cfg(test)]
                bind_join_run_grouping::observe_scan(child.perm);
                if !child.rows.is_empty() {
                    stack.push((child, 0, std::mem::take(&mut row)));
                } else if !step.connected {
                    break;
                }
                continue;
            }
            matched += 1;
            for &ri in members {
                let left = &self.table.rows[ri];
                if compatible(left, &row, self.shared)
                    && self.push(merge_rows(left, &row, self.shared, self.right_only))?
                {
                    return Ok(matched);
                }
            }
        }
        Ok(matched)
    }
}
