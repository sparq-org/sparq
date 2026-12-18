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

/// Columns whose possible bindings all compare by identity. Subjects and
/// predicates qualify, as do objects of constant predicates whose range in
/// this snapshot contains only IRIs and blank nodes. A literal or triple
/// term in any branch requires value comparison. Unanalysed producers
/// conservatively exclude their variables from the ID shortcut.
#[cfg(feature = "id-filter-fastpath")]
pub(super) fn nonliteral_vars(p: &GraphPattern, needs_value_comparison: &dyn Fn(&oxrdf::NamedNode) -> bool) -> FxHashSet<Variable> {
    let mut nonlit_positioned = FxHashSet::default();
    let mut lit_possible = FxHashSet::default();
    collect_kind_positions(p, &mut nonlit_positioned, &mut lit_possible, needs_value_comparison);
    nonlit_positioned.retain(|v| !lit_possible.contains(v));
    nonlit_positioned
}

/// Track identity-comparable positions and possible value comparisons
/// separately so an occurrence in a sibling branch can veto the shortcut.
#[cfg(feature = "id-filter-fastpath")]
pub(super) fn collect_kind_positions(
    p: &GraphPattern,
    nonlit: &mut FxHashSet<Variable>,
    maybe_lit: &mut FxHashSet<Variable>,
    needs_value_comparison: &dyn Fn(&oxrdf::NamedNode) -> bool,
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
                // Only a plain variable can inherit the predicate's range.
                // An inner slot of a triple term may still contain a literal.
                match (&tp.predicate, &tp.object) {
                    (NamedNodePattern::NamedNode(pred), TermPattern::Variable(ov))
                        if !needs_value_comparison(pred) =>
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
            collect_kind_positions(left, nonlit, maybe_lit, needs_value_comparison);
            collect_kind_positions(right, nonlit, maybe_lit, needs_value_comparison);
        }
        // LATERAL binds its right side correlated on the left; the right can be any construct
        // (incl. a sub-SELECT projecting a computed literal), so poison the right's in-scope vars
        // and analyse the left normally.
        G::Lateral { left, right } => {
            collect_kind_positions(left, nonlit, maybe_lit, needs_value_comparison);
            poison_all(right, maybe_lit);
        }
        // OPTIONAL / MINUS: the right side still POSITIONS its variables, so its subject/predicate
        // occurrences remain non-literal evidence and its object occurrences remain literal-risk.
        G::LeftJoin { left, right, .. } => {
            collect_kind_positions(left, nonlit, maybe_lit, needs_value_comparison);
            collect_kind_positions(right, nonlit, maybe_lit, needs_value_comparison);
        }
        G::Minus { left, right } => {
            collect_kind_positions(left, nonlit, maybe_lit, needs_value_comparison);
            collect_kind_positions(right, nonlit, maybe_lit, needs_value_comparison);
        }
        G::Filter { inner, .. }
        | G::OrderBy { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::Slice { inner, .. } => collect_kind_positions(inner, nonlit, maybe_lit, needs_value_comparison),
        G::Graph { name, inner } => {
            // A GRAPH-name variable binds a graph IRI — non-literal.
            if let NamedNodePattern::Variable(v) = name {
                nonlit.insert(v.clone());
            }
            // (sq-1ivw7) Recurse with the ALWAYS-CONSERVATIVE classifier (`&|_| true`),
            // NOT the caller's `needs_value_comparison`. The predicate-range object credit is scoped to
            // ONE graph's object column: `needs_value_comparison` is built by `nonliteral_filter_cols`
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
            collect_kind_positions(inner, nonlit, maybe_lit, needs_value_comparison);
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
            collect_kind_positions(inner, &mut inner_nl, &mut inner_ml, needs_value_comparison);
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
            collect_kind_positions(inner, &mut inner_nl, &mut inner_ml, needs_value_comparison);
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

pub(super) enum SipJoin<'a> {
    Inner,
    #[cfg(feature = "value-join")]
    FilteredRoot { ask: bool, mixed_first: Option<Id> },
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

/// Evaluate the right child once per distinct group of certain IRI keys.
/// Inner joins return the full bag. OPTIONAL stops once enough complete
/// solutions have been emitted. Return `None` to use the ordinary join.
pub(super) fn try_sip_join(
    graph: &Graph,
    local: &mut LocalVocab,
    left: &Bindings,
    right: &GraphPattern,
    join: SipJoin<'_>,
) -> Result<Option<Bindings>, String> {
    if !sip::enabled()
        || local.substitute_exists_domains
        || left.rows.is_empty()
        || left.rows.len() > SIP_MAX_SMALL_ROWS
    {
        return Ok(None);
    }
    // Variables that are certain in `right` — the only ones safe to substitute.
    let mut cert = FxHashSet::default();
    certain_vars(right, &mut cert);
    if cert.is_empty() {
        return Ok(None);
    }
    // Candidate push columns: a left variable that is certain in `right` AND bound to a
    // NamedNode (IRI) in EVERY left row (term identity keeps substitution exact).
    let mut push: Vec<(Variable, usize, Vec<oxrdf::NamedNode>)> = Vec::new();
    for (col, v) in left.vars.iter().enumerate() {
        if !cert.contains(v) {
            continue;
        }
        let mut iris: Vec<oxrdf::NamedNode> = Vec::with_capacity(left.rows.len());
        let mut ok = true;
        for row in &left.rows {
            match term_of(graph, local, row[col]) {
                Some(Term::NamedNode(n)) => iris.push(n),
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            push.push((v.clone(), col, iris));
        }
    }
    if push.is_empty() {
        return Ok(None);
    }
    // Every group substitutes the same variables. Decline before building
    // groups if reordering the right side risks a large intermediate.
    if matches!(join, SipJoin::CappedOptional { .. })
        && optional_seed_may_expand_early(right, |v| push.iter().any(|(key, ..)| key == v))
    {
        return Ok(None);
    }
    // Group left rows by their pushed-value combination `C` (dedup for EVALUATION,
    // never for the join result). `key_of` builds the ordered IRI-string key.
    let key_of = |ri: usize| -> Vec<String> {
        push.iter().map(|(_, _, iris)| iris[ri].as_str().to_string()).collect()
    };
    let mut order: Vec<Vec<String>> = Vec::new();
    let mut groups: FxHashMap<Vec<String>, Vec<usize>> = FxHashMap::default();
    for ri in 0..left.rows.len() {
        let k = key_of(ri);
        match groups.entry(k.clone()) {
            std::collections::hash_map::Entry::Occupied(mut e) => e.get_mut().push(ri),
            std::collections::hash_map::Entry::Vacant(e) => {
                order.push(k);
                e.insert(vec![ri]);
            }
        }
    }

    let mut result: Option<Bindings> = None;
    let mut total_child_rows = 0usize;
    for (index, key) in order.iter().enumerate() {
        let members = &groups[key];
        // Build the var -> IRI substitution for this C from the first member row.
        let ri0 = members[0];
        let mut smap: FxHashMap<Variable, oxrdf::NamedNode> = FxHashMap::default();
        for (v, _, iris) in &push {
            smap.insert(v.clone(), iris[ri0].clone());
        }
        // Substitute into `right`; a non-substitutable construct aborts SIP entirely
        // (fall back to the cold join for the whole operator, bit-for-bit).
        let Some(subst) = subst_pattern(right, &smap) else {
            return Ok(None);
        };
        let remaining = match join {
            #[cfg(feature = "value-join")]
            SipJoin::FilteredRoot { .. } => usize::MAX,
            SipJoin::Inner => usize::MAX,
            SipJoin::CappedOptional { cap, .. } => {
                cap - result.as_ref().map_or(0, |b| b.rows.len())
            }
        };
        // Without a condition or remaining shared variable every right
        // solution matches every member. Otherwise, a late match could
        // invalidate an apparent unmatched row.
        let capped = match (&join, &subst) {
            #[cfg(feature = "value-join")]
            (SipJoin::FilteredRoot { ask, mixed_first }, _) => {
                // A partial right side is sound only when every solution
                // matches the left group.
                if *ask && in_scope_vars(&subst).iter().any(|v| left.col(v).is_some()) {
                    return Ok(None);
                }
                // Keep ordinary SIP for the key capped ASK would try first.
                // Substituting later IRIs can disconnect joins.
                let probes_only = mixed_first.is_some_and(|first| left.rows[ri0][0] != first);
                let probe = filter_probe::try_union(graph, local, &subst, *ask, probes_only)?;
                if probes_only && probe.is_none() {
                    return Ok(None);
                }
                probe
            }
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
        let b_prime = match capped {
            Some(b) => {
                budget::check_with_width(b.rows.len(), b.vars.len())?;
                b
            }
            None => eval_graph_pattern(graph, local, &subst)?,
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
            #[cfg(feature = "value-join")]
            SipJoin::FilteredRoot { ask: true, .. } => {
                // An empty UNION rules out only this group of prefix bindings.
                if b_prime.rows.is_empty() && index + 1 < order.len() {
                    continue;
                }
                sip::record(total_child_rows, index + 1);
                return Ok(Some(join_bindings(a_c, b_prime)));
            }
            #[cfg(feature = "value-join")]
            SipJoin::FilteredRoot { ask: false, .. } => join_bindings(a_c, b_prime),
            SipJoin::Inner => join_bindings(a_c, b_prime),
            SipJoin::CappedOptional { expression, .. } => {
                left_outer_join_capped(graph, local, a_c, b_prime, expression, remaining)?
            }
        };
        let merged = match result {
            None => joined,
            // Avoid repeatedly copying the prefix when the layouts agree.
            // Different constants can change the planner's column order.
            Some(mut acc)
                if !matches!(join, SipJoin::Inner) && acc.vars == joined.vars =>
            {
                acc.rows.extend(joined.rows);
                acc.sorted_by = None;
                acc
            }
            Some(acc) => union_bindings(acc, joined),
        };
        if let SipJoin::CappedOptional { cap, .. } = join {
            // The accumulated prefix is itself a materialized intermediate,
            // even when projection or OFFSET later discards most of it.
            budget::check_with_width(merged.rows.len(), merged.vars.len())?;
            if merged.rows.len() >= cap {
                sip::record(total_child_rows, index + 1);
                return Ok(Some(merged));
            }
        }
        result = Some(merged);
    }
    sip::record(total_child_rows, order.len());
    Ok(result)
}
