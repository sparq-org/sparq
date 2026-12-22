//! Parse once, expose every BGP binding to trace the contributing facts,
//! then apply FILTER and the requested projection. On the verifier
//! side a hidden FILTER is a lookup in the verified range relation.
use crate::filters::{filters, satisfies};
use crate::patterns::Patterns;
use crate::range::Bounds;
use crate::{Answer, Error, Fact, Result, Selection, View};
use oxrdf::{BlankNode, Term, Variable};
use spargebra::algebra::GraphPattern as Pattern;
use spargebra::term::TermPattern;
use spargebra::{Query, SparqlParser};
use sparq_core::Graph;
use sparq_engine::{query_prepared_with_budget, PreparedQuery, QueryBudget};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub(crate) type Row = HashMap<Variable, Term>;
pub(crate) type Claims = HashSet<(BlankNode, Variable, usize)>;

#[derive(PartialEq)]
enum Evaluation {
    StrictWallet,
    AvailableWallet,
    SignedView,
}

enum Form {
    Ask,
    Construct {
        variables: Vec<Variable>,
        template: Vec<[TermPattern; 3]>,
    },
    Select {
        variables: Vec<Variable>,
        distinct: bool,
    },
}

impl Form {
    fn projection(&self) -> &[Variable] {
        match self {
            Self::Ask => &[],
            Self::Select { variables, .. } | Self::Construct { variables, .. } => variables,
        }
    }
}

pub(crate) struct Plan {
    v1: bool,
    form: Form,
    group: Vec<Variable>,
    limit: Option<usize>,
    prepared: PreparedQuery,
    plaintext: Option<PreparedQuery>,
    patterns: Patterns,
}

impl Plan {
    pub fn is_ask(&self) -> bool {
        matches!(self.form, Form::Ask)
    }

    // A failed strict evaluation can involve facts absent from every
    // positive row. Keep all possible inputs to every arm, including
    // OPTIONAL, without counting unrelated padding as another choice.
    pub fn may_use(&self, fact: &Fact) -> bool {
        self.patterns.scopes.iter().any(|scope| {
            scope.patterns.iter().any(|pattern| {
                pattern
                    .iter()
                    .zip(fact)
                    .enumerate()
                    .all(|(i, (part, term))| match (part, term) {
                        (TermPattern::Variable(_), _) => {
                            (0..i).all(|j| pattern[j] != *part || fact[j] == *term)
                        }
                        (TermPattern::NamedNode(a), Term::NamedNode(b)) => a == b,
                        (TermPattern::Literal(a), Term::Literal(b)) => a == b,
                        _ => false,
                    })
            })
        })
    }

    pub fn parse(text: &str, v1: bool) -> Result<Self> {
        let (query, versions) = SparqlParser::new()
            .parse_query_with_versions(text)
            .map_err(|_| Error::UnsupportedQuery)?;
        let (pattern, template, ask) = match query {
            Query::Ask {
                dataset: None,
                pattern,
                ..
            } => (pattern, None, true),
            Query::Select {
                dataset: None,
                pattern,
                ..
            } if !v1 => (pattern, None, false),
            Query::Construct {
                dataset: None,
                pattern,
                template,
                ..
            } if !v1 && !template.is_empty() => (pattern, Some(template), false),
            _ => return Err(Error::UnsupportedQuery),
        };
        // Check the legacy contract on the original algebra. Once the
        // modifiers or join structure have been removed it is too late.
        let mut legacy = BTreeMap::new();
        let pattern = if ask {
            let Pattern::Project {
                variables,
                mut inner,
            } = pattern
            else {
                return Err(Error::UnsupportedQuery);
            };
            while let Pattern::Filter { expr, inner: next } = *inner {
                filters(&expr, true, &mut legacy)?;
                inner = next;
            }
            let triples = match inner.as_ref() {
                Pattern::Bgp { patterns } if !patterns.is_empty() => patterns,
                Pattern::Minus { .. } => return Err(Error::AbsenceDependent),
                Pattern::Group { .. } => return Err(Error::Aggregate),
                Pattern::Extend { inner, .. } if v1 => {
                    let mut input = inner.as_ref();
                    while let Pattern::Extend { inner, .. } = input {
                        input = inner;
                    }
                    return Err(if matches!(input, Pattern::Group { .. }) {
                        Error::Aggregate
                    } else {
                        Error::UnsupportedQuery
                    });
                }
                _ => return Err(Error::UnsupportedQuery),
            };
            for part in triples.iter().flat_map(|p| [&p.subject, &p.object]) {
                match part {
                    TermPattern::Variable(_) | TermPattern::NamedNode(_) => {}
                    TermPattern::Literal(lit) if v1 || lit.direction().is_none() => {}
                    _ => return Err(Error::UnsupportedQuery),
                }
            }
            Pattern::Project { variables, inner }
        } else {
            pattern
        };
        let (limit, pattern) = match pattern {
            Pattern::Slice {
                inner,
                start: 0,
                length: Some(n),
            } if n != 0 => (Some(n), *inner),
            Pattern::Slice { .. } => return Err(Error::UnsupportedQuery),
            other => (None, other),
        };
        let (distinct, pattern) = match pattern {
            Pattern::Distinct { inner } => (true, *inner),
            other => (false, other),
        };
        // Remove only the outer projection, including the implicit star for
        // CONSTRUCT and ASK. Nested projections have their own scope.
        let Pattern::Project { variables, inner } = pattern else {
            return Err(Error::UnsupportedQuery);
        };
        let form = if ask {
            Form::Ask
        } else if let Some(template) = template {
            let mut parts = Vec::new();
            for triple in template {
                let fact = [triple.subject, triple.predicate.into(), triple.object];
                if fact.iter().any(|p| {
                    !matches!(
                        p,
                        TermPattern::NamedNode(_)
                            | TermPattern::Literal(_)
                            | TermPattern::Variable(_)
                            | TermPattern::BlankNode(_)
                    )
                }) {
                    return Err(Error::UnsupportedQuery);
                }
                parts.push(fact);
            }
            Form::Construct {
                variables,
                template: parts,
            }
        } else {
            Form::Select {
                variables,
                distinct,
            }
        };
        let (group, pattern) = match *inner {
            Pattern::Group {
                variables,
                aggregates,
                inner,
            } => {
                if !aggregates.is_empty() || variables.is_empty() {
                    return Err(Error::Aggregate);
                }
                (variables, *inner)
            }
            other => (Vec::new(), other),
        };
        if !group.is_empty() && form.projection().iter().any(|v| !group.contains(v)) {
            return Err(Error::UnsupportedQuery);
        }
        let mut required = form.projection().to_vec();
        required.extend_from_slice(&group);
        required.extend(legacy.keys().cloned());
        let (mut patterns, deferred) = Patterns::prepare(pattern.clone(), &required, false)?;
        if ask {
            patterns.scopes[0].ranges = legacy;
        }
        let prepare = |pattern| {
            PreparedQuery::from_query_with_versions(
                Query::Select {
                    dataset: None,
                    base_iri: None,
                    pattern,
                },
                versions.clone(),
            )
            .map_err(|_| Error::UnsupportedQuery)
        };
        // On plaintext, retain the exact LeftJoin and FILTER scopes for
        // deciding whether a surviving solution needs absence evidence.
        let plaintext = if patterns.optional
            || (!ask && patterns.scopes.iter().any(|s| !s.ranges.is_empty()))
        {
            Some(prepare(Patterns::prepare(pattern, &required, true)?.1)?)
        } else {
            None
        };
        let prepared = prepare(deferred)?;
        Ok(Self {
            form,
            group,
            limit,
            prepared,
            v1,
            plaintext,
            patterns,
        })
    }

    pub fn bounds(&self, scope: usize, var: &Variable) -> Result<Bounds> {
        self.patterns
            .scopes
            .get(scope)
            .and_then(|s| s.ranges.get(var))
            .copied()
            .ok_or(Error::InvalidProof)
    }

    pub fn wallet_rows(&self, facts: Vec<Fact>, policy: Selection) -> Result<Vec<Row>> {
        // Only single-witness ASK can skip an unprovable candidate in
        // both the wallet and signed view. The original ASK checks all.
        let omit = (self.is_ask() && !self.v1) || policy != Selection::Strict;
        let mode = if omit {
            Evaluation::AvailableWallet
        } else {
            Evaluation::StrictWallet
        };
        let mut rows = self.evaluate(facts, &Claims::new(), mode)?;
        if policy == Selection::SeparateMasks {
            self.retain_compatible(&mut rows)?;
        }
        Ok(rows)
    }

    // Reverse the input before the stable projection sort to explore
    // the opposite order within ties. With no discarded row all these
    // alternatives are already available to the ordinary witness search.
    pub fn alternate_masks(&self, facts: Vec<Fact>, shuffle: bool) -> Option<Witnesses> {
        let mut rows = self.wallet_rows(facts, Selection::Available).ok()?;
        let count = rows.len();
        if shuffle {
            for i in (1..count).rev() {
                rows.swap(i, draw_index(i + 1));
            }
        } else {
            rows.reverse();
        }
        self.retain_compatible(&mut rows).ok()?;
        (rows.len() < count).then(|| self.witnesses(rows))
    }

    // Price alternatives with the same per-position visibility used for
    // mask compatibility. Repeated patterns may use one signed position.
    fn row_disclosure(&self, row: &Row) -> Result<(Vec<Fact>, Disclosure)> {
        let single = std::slice::from_ref(row);
        let facts: Vec<_> = self.origins(single).into_iter().collect();
        let origins = facts.iter().enumerate().map(|(i, f)| (f, 3 * i)).collect();
        let mut roots = HashMap::new();
        let mut links = vec![];
        for (i, fact) in facts.iter().enumerate() {
            if crate::rdf::required(fact) {
                if let Some(other) = roots.insert(&fact[0], i) {
                    links.push((other, i));
                }
            }
        }
        let local = self.disclosure(single, &facts.iter().collect::<Vec<_>>(), &origins, &links)?;
        Ok((facts, local))
    }

    // A signed slot has one visibility in a view. Compare the visibility
    // needed by each match alone, before combining their join equalities.
    // Ignoring a conflicting row must not reserve any of its other slots.
    fn retain_compatible(&self, rows: &mut Vec<Row>) -> Result<()> {
        self.sort_rows(rows, |row| row);
        let mut masks = HashMap::new();
        let mut kept = Vec::new();
        for row in rows.drain(..) {
            let (facts, local) = self.row_disclosure(&row)?;
            let required = facts.iter().enumerate().map(|(i, fact)| {
                // Both mandatory statements share the root subject, and their
                // predicates and objects are always public.
                let key = if crate::rdf::required(fact) {
                    &fact[..1]
                } else {
                    &fact[..]
                };
                let mask: [bool; 3] = std::array::from_fn(|j| local.classes[3 * i + j].is_some());
                (key, mask)
            });
            if required
                .clone()
                .any(|(key, mask)| masks.get(key).is_some_and(|m| *m != mask))
            {
                continue;
            }
            for (key, mask) in required {
                masks.entry(key.to_vec()).or_insert(mask);
            }
            kept.push(row);
        }
        *rows = kept;
        Ok(())
    }

    fn evaluate(&self, facts: Vec<Fact>, claims: &Claims, mode: Evaluation) -> Result<Vec<Row>> {
        let mut graph = Graph::new();
        graph
            .apply_delta(&facts, &[])
            .map_err(|_| Error::Evaluation)?;
        let signed: HashSet<_> = facts.into_iter().collect();
        let budget = QueryBudget {
            max_rows: Some(100_000),
            ..QueryBudget::unlimited()
        };
        // Keep the plaintext engine's original scope for a strict holder.
        // A subsequent VALUES cannot revive a mapping already filtered out.
        // For signed views evaluate bounds using the authenticated claims.
        let query = self
            .plaintext
            .as_ref()
            .filter(|_| mode == Evaluation::StrictWallet)
            .unwrap_or(&self.prepared);
        let result =
            query_prepared_with_budget(&graph, query, &budget).map_err(|_| Error::Evaluation)?;
        let mut rows = vec![];
        let mut unsupported = false;
        'solution: for terms in result.rows {
            let row: Row = result
                .vars
                .iter()
                .cloned()
                .zip(terms)
                .filter_map(|(var, term)| term.map(|v| (var, v)))
                .collect();
            // Recombining positive witnesses may create additional
            // left-only rows. They can never substantiate an answer.
            if self.patterns.left_only(&row) {
                if mode == Evaluation::StrictWallet {
                    return Err(Error::ResultNotProvable);
                }
                continue;
            }
            let mut matches = true;
            for (index, scope) in self.patterns.active(&row) {
                for (var, bounds) in &scope.ranges {
                    let test = match row.get(var) {
                        Some(Term::BlankNode(node)) => {
                            Ok(claims.contains(&(node.clone(), var.clone(), index)))
                        }
                        Some(Term::Literal(lit)) if self.v1 => {
                            let (kind, x) =
                                crate::filters::number(lit).ok_or(Error::UnsupportedComparison)?;
                            if !matches!(
                                (bounds.kind, kind),
                                (
                                    crate::range::Kind::LegacyInteger,
                                    crate::range::Kind::Integer
                                ) | (crate::range::Kind::Date, crate::range::Kind::Date)
                            ) {
                                return Err(Error::UnsupportedComparison);
                            }
                            Ok((bounds.lo..=bounds.hi).contains(&x))
                        }
                        Some(Term::Literal(lit)) => satisfies(lit, *bounds),
                        _ if self.v1 => return Err(Error::UnsupportedComparison),
                        _ => Ok(false),
                    };
                    matches &= match test {
                        Err(Error::UnsupportedComparison)
                            if !self.v1 && mode != Evaluation::StrictWallet =>
                        {
                            unsupported = true;
                            continue 'solution;
                        }
                        outcome => outcome?,
                    };
                }
            }
            if matches {
                self.patterns.inputs(&row)?;
                if self
                    .form
                    .projection()
                    .iter()
                    .chain(&self.group)
                    .any(|v| !row.contains_key(v))
                    || self.patterns.triples(&row).next().is_none()
                {
                    return Err(Error::ResultNotProvable);
                }
                for p in self.patterns.triples(&row) {
                    if p.iter()
                        .any(|part| matches!(part,TermPattern::Variable(v) if !row.contains_key(v)))
                        || !signed.contains(&substitute(p, &row))
                    {
                        return Err(Error::Evaluation);
                    }
                }
                rows.push(row);
            }
        }
        if rows.is_empty() && unsupported {
            return Err(Error::UnsupportedComparison);
        }
        Ok(rows)
    }

    // Keep the alternatives for each output row until the masked view
    // verifies. DISTINCT after grouping needs only one witness per visible
    // tuple since every projected variable must be a key.
    pub fn witnesses(&self, rows: Vec<Row>) -> Witnesses {
        self.ranked_witnesses(rows, || 0)
    }

    pub(crate) fn ranked_witnesses(&self, rows: Vec<Row>, tie: impl FnMut() -> u64) -> Witnesses {
        self.by_keys(rows, self.witness_keys(), |r| self.witness_cost(r), tie)
    }

    fn witness_keys(&self) -> Option<&[Variable]> {
        match &self.form {
            Form::Ask => Some(&[][..]),
            // Equal named bindings produce the same graph triples. Retain
            // multiplicity if each solution can allocate fresh template
            // nodes, or if the verifier needs evidence of a filled slice.
            Form::Construct {
                variables,
                template,
            } if self.limit.is_none()
                && !template
                    .iter()
                    .flatten()
                    .any(|t| matches!(t, TermPattern::BlankNode(_))) =>
            {
                Some(variables.as_slice())
            }
            Form::Select {
                variables,
                distinct: true,
            } => Some(variables.as_slice()),
            _ if !self.group.is_empty() => Some(self.group.as_slice()),
            _ => None,
        }
    }

    // The holder may omit indistinguishable duplicates from an unsliced
    // SELECT bag. The verifier always uses the original query unchanged.
    pub fn bag_representatives(&self, choices: Witnesses) -> Option<Witnesses> {
        let Form::Select {
            variables,
            distinct: false,
        } = &self.form
        else {
            return None;
        };
        if self.limit.is_some() || !self.group.is_empty() {
            return None;
        }
        Some(self.by_keys(
            choices.take_first(),
            Some(variables),
            |r| self.witness_cost(r),
            || 0,
        ))
    }

    // Estimate the change from leaving each statement omitted in this
    // credential. Only the complete frame can account for cross-row reuse,
    // mandatory roots and the eventual choice of providers.
    fn witness_cost(&self, row: &Row) -> (i128, usize) {
        self.estimate(row, &Reuse::default())
    }

    fn estimate(&self, row: &Row, reuse: &Reuse<'_>) -> (i128, usize) {
        let Ok((mut facts, local)) = self.row_disclosure(row) else {
            return (i128::MAX, usize::MAX);
        };
        let mut bytes = 0;
        let mut count = 0;
        for (fact, classes) in facts.iter_mut().zip(local.classes.chunks_exact(3)) {
            if crate::rdf::required(fact) {
                continue;
            }
            let previous = reuse.statements.get(fact);
            let uses = reuse
                .frequency
                .get(fact)
                .map_or(1, |uses| uses.count(reuse.seats));
            if let Some(masked) = previous {
                bytes -= crate::rdf::statement_delta(masked);
            } else {
                count += 1;
            }
            for (i, (term, class)) in fact.iter_mut().zip(classes).enumerate() {
                if class.is_some() && previous.is_none_or(|old| old[i].is_blank_node()) {
                    *term = Term::BlankNode(crate::placeholder(0));
                }
            }
            let delta = crate::rdf::statement_delta(fact);
            // A costly shared statement can pay for itself over several
            // rows. A saving is credited once when we first reveal it.
            bytes += if previous.is_none() && uses > 1 && delta > 0 {
                (delta as usize).div_ceil(uses) as i128
            } else {
                delta
            };
        }
        for (_, var, scope) in local.ranges {
            let bounds = self.patterns.scopes[scope].ranges[&var];
            // The variable and optional scope are part of the wire key.
            // Count a separator per entry. The complete frame handles the
            // first entry and claims shared across rows.
            let key = crate::RangeKey {
                node: crate::placeholder(0),
                variable: var.as_str().to_owned(),
                scope,
            };
            let header = crate::encode_presentation(&key.size_sample())
                .expect("serializable range entry")
                .len();
            let uses = reuse
                .ranges
                .get(&(scope, &var, &row[&var]))
                .map_or(1, |uses| uses.count(reuse.seats));
            if uses != 0 {
                bytes += (header + 1 + bounds.bit_bytes()).div_ceil(uses) as i128;
            }
        }
        (bytes, count)
    }

    // Retain the original signed-view order. A holder estimate must
    // never change which occurrences a verifier uses to check a bag.
    fn view_rank(&self, row: &Row) -> usize {
        let mut cost = 0usize;
        for pattern in self.patterns.triples(row) {
            let fact = substitute(pattern, row);
            if crate::rdf::required(&fact) {
                continue;
            }
            for (slot, part) in pattern.iter().enumerate() {
                let visible = slot == 1
                    || match part {
                        TermPattern::Variable(v) => self.form.projection().contains(v),
                        _ => true,
                    };
                let bytes = if visible {
                    fact[slot].to_string().len()
                } else {
                    32
                };
                cost = cost.saturating_add(bytes);
            }
        }
        for (_, scope) in self.patterns.active(row) {
            for (var, bounds) in &scope.ranges {
                if !self.form.projection().contains(var) {
                    cost = cost.saturating_add(bounds.bit_bytes());
                }
            }
        }
        cost
    }

    fn sort_rows<T>(&self, rows: &mut [T], first: impl Fn(&T) -> &Row) {
        rows.sort_by_cached_key(|item| {
            self.form
                .projection()
                .iter()
                .map(|v| first(item)[v].to_string())
                .collect::<Vec<_>>()
        });
    }

    fn by_keys<K: Ord>(
        &self,
        rows: Vec<Row>,
        keys: Option<&[Variable]>,
        price: impl Fn(&Row) -> K,
        mut tie: impl FnMut() -> u64,
    ) -> Witnesses {
        let mut groups: Vec<Vec<Row>> = Vec::new();
        if let Some(keys) = keys {
            let mut positions = HashMap::new();
            for row in rows {
                let key = keys.iter().map(|v| row[v].clone()).collect::<Vec<_>>();
                let index = *positions.entry(key).or_insert_with(|| {
                    groups.push(Vec::new());
                    groups.len() - 1
                });
                groups[index].push(row);
            }
            // Try the inexpensive combination first across all keys,
            // before the bounded search starts enumerating alternatives.
            // Final cost and random ties use the exact candidate frame.
            for group in groups.iter_mut().filter(|g| g.len() > 1) {
                group.sort_by_cached_key(|row| (price(row), tie()));
            }
        } else {
            groups = rows.into_iter().map(|row| vec![row]).collect();
        }
        let count = self.limit.unwrap_or(groups.len()).min(groups.len());
        let mut tied_from = count;
        if self.limit.is_some() {
            // Keep the entire run straddling the slice. Each of its
            // occurrences can be used at most once in a filled LIMIT.
            self.sort_rows(&mut groups, |group| &group[0]);
            if count > 0 && count < groups.len() {
                let same = |g: &Vec<Row>| {
                    self.form
                        .projection()
                        .iter()
                        .all(|v| g[0][v] == groups[count - 1][0][v])
                };
                let extra = groups[count..].iter().take_while(|g| same(g)).count();
                if extra > 0 {
                    tied_from -= groups[..count].iter().rev().take_while(|g| same(g)).count();
                }
                groups.truncate(count + extra);
                if extra > 0 {
                    groups[tied_from..].sort_by_cached_key(|g| price(&g[0]));
                }
            }
        }
        Witnesses {
            groups,
            count,
            tied_from,
        }
    }

    pub fn check_result(&self, result: &Answer, max_size: usize) -> Result<()> {
        match (&self.form, result) {
            (Form::Ask, Answer::Ask(true)) => Ok(()),
            (Form::Construct { .. }, Answer::Construct { nquads }) => {
                if nquads.lines().count() > max_size {
                    return Err(Error::Capacity);
                }
                Ok(())
            }
            (
                Form::Select { variables, .. },
                Answer::Select {
                    variables: names,
                    rows,
                },
            ) if variables
                .iter()
                .map(Variable::as_str)
                .eq(names.iter().map(String::as_str)) =>
            {
                if rows.len() > max_size {
                    return Err(Error::Capacity);
                }
                Ok(())
            }
            _ => Err(Error::WrongAnswer),
        }
    }

    pub fn view_answer(
        &self,
        view: &[View],
        claims: &Claims,
        max_size: usize,
        expected: &Answer,
    ) -> Result<Answer> {
        let facts = view
            .iter()
            .flat_map(|g| g.statements.iter().flatten().cloned())
            .collect();
        let as_verification_error = |err| match err {
            Error::ResultNotProvable => Error::WrongAnswer,
            other => other,
        };
        let rows = self
            .by_keys(
                self.evaluate(facts, claims, Evaluation::SignedView)
                    .map_err(as_verification_error)?,
                self.witness_keys(),
                |row| self.view_rank(row),
                || 0,
            )
            .take_first();
        if let Answer::Select { rows: claimed, .. } = expected {
            if rows.len() != claimed.len() {
                return Err(Error::WrongAnswer);
            }
        }
        self.answer(&rows, Some(view), max_size)
            .map_err(as_verification_error)
    }

    pub fn answer(&self, rows: &[Row], view: Option<&[View]>, max_size: usize) -> Result<Answer> {
        if matches!(self.form, Form::Ask) {
            return if rows.is_empty() {
                Err(Error::FalseAsk)
            } else {
                Ok(Answer::Ask(true))
            };
        }
        if rows.is_empty() {
            return Err(Error::NoSolutions);
        }
        if self.limit.is_some_and(|limit| rows.len() != limit) {
            return Err(Error::ResultNotProvable);
        }
        if matches!(self.form, Form::Select { .. }) && rows.len() > max_size {
            return Err(Error::Capacity);
        }
        let variables = self.form.projection();
        let mut projected = Vec::with_capacity(rows.len());
        for row in rows {
            let mut cells = Vec::with_capacity(variables.len());
            for var in variables {
                let value = row.get(var).ok_or(Error::WrongAnswer)?;
                if !matches!(value, Term::NamedNode(_) | Term::Literal(_)) {
                    return Err(Error::WrongAnswer);
                }
                cells.push(value.clone());
            }
            projected.push(cells);
        }
        // The two graphs can enumerate solutions in different orders.
        projected.sort_by_cached_key(|r| r.iter().map(ToString::to_string).collect::<Vec<_>>());
        // Check the actual graph size before comparing duplicate witnesses.
        // The claimed graph alone does not bound a join over the signed view.
        let graph = if let Form::Construct { template, .. } = &self.form {
            Some(construct(template, variables, &projected, max_size)?)
        } else {
            None
        };
        if let Some(view) = view {
            if !matches!(self.form, Form::Select { distinct: true, .. })
                && projected.windows(2).any(|p| p[0] == p[1])
            {
                self.check_multiplicity(rows, view, variables, max_size)?;
            }
        }
        Ok(graph.unwrap_or_else(|| Answer::Select {
            variables: variables.iter().map(|v| v.as_str().to_owned()).collect(),
            rows: projected,
        }))
    }

    // A duplicate projected tuple needs a distinction for each pair of
    // solutions. Different pairs can have different distinguishing patterns.
    // Cache the signed positions and the comparisons of repeated facts.
    fn check_multiplicity(
        &self,
        rows: &[Row],
        view: &[View],
        projected: &[Variable],
        max_size: usize,
    ) -> Result<()> {
        // UNION arms and VALUES rows are public sources of multiplicity,
        // but never evidence that two grouping keys are different.
        let mut groups = HashMap::<Vec<Option<&Term>>, Vec<&Row>>::new();
        // Public grouping terms distinguish keys directly, even if they
        // come entirely from inline data. A placeholder may alias any
        // public value, so never split a bucket on a partially hidden key.
        let public: Vec<_> = self
            .group
            .iter()
            .filter(|v| {
                rows.iter()
                    .all(|row| !matches!(row.get(*v), None | Some(Term::BlankNode(_))))
            })
            .collect();
        for row in rows {
            let mut key: Vec<_> = projected.iter().map(|v| row.get(v)).collect();
            if self.group.is_empty() {
                key.extend(self.patterns.choices.iter().map(|v| row.get(v)));
            } else {
                key.extend(public.iter().map(|v| row.get(*v)));
            }
            groups.entry(key).or_default().push(row);
        }
        let mut ids = HashMap::new();
        let mut facts = Vec::new();
        let mut sources = Vec::<u8>::new();
        for (index, graph) in view.iter().enumerate() {
            for fact in graph.statements.iter().flatten() {
                let id = *ids.entry(fact).or_insert_with(|| {
                    facts.push(fact);
                    sources.push(0);
                    facts.len() - 1
                });
                sources[id] |= 1 << index;
            }
        }
        let mut unresolved = Vec::new();
        let mut repeated = false;
        // A filled LIMIT can collapse to one triple. Invalid template triples
        // can also omit fresh nodes. Bound the total pairwise work across all
        // groups even when the graph cannot bound the number of witnesses.
        let pairs = |n: usize| (n as u128) * (n.saturating_sub(1) as u128) / 2;
        let mut remaining = pairs(max_size);
        for group in groups.values().filter(|g| g.len() > 1) {
            let mut witnesses = vec![Vec::new(); group.len()];
            for (index, scope) in self.patterns.active(group[0]) {
                if !group
                    .iter()
                    .all(|row| self.patterns.active(row).any(|(i, _)| i == index))
                {
                    continue;
                }
                for pattern in &scope.patterns {
                    // Non-key columns may differ even within the same group.
                    if !self.group.is_empty()
                        && pattern.iter().any(
                            |p| matches!(p, TermPattern::Variable(v) if !self.group.contains(v)),
                        )
                    {
                        continue;
                    }
                    for (key, row) in witnesses.iter_mut().zip(group) {
                        key.push(
                            *ids.get(&substitute(pattern, row))
                                .ok_or(Error::Evaluation)?,
                        );
                    }
                }
            }
            let mut unique = HashSet::new();
            let all_distinct = witnesses.iter().all(|key| unique.insert(key));
            if !all_distinct && public.len() == self.group.len() {
                repeated = true;
                continue;
            }
            // Each differing fact ID must establish a distinction. A column
            // can rely on a common deduplicated source or on fully disclosed
            // triples, even when those triples come from different issuers.
            if all_distinct
                && (0..witnesses[0].len()).all(|i| {
                    witnesses
                        .iter()
                        .fold(u8::MAX, |mask, key| mask & sources[key[i]])
                        != 0
                        || witnesses
                            .iter()
                            .all(|key| facts[key[i]].iter().all(|t| !t.is_blank_node()))
                })
            {
                continue;
            }
            remaining = remaining
                .checked_sub(pairs(group.len()))
                .ok_or(Error::Capacity)?;
            unresolved.push((group, witnesses));
        }
        // Reserve the entire view first so hash iteration order cannot
        // decide between a capacity refusal and a failed distinction.
        if repeated {
            return Err(Error::ResultNotProvable);
        }
        let mut cache = HashMap::new();
        for (group, witnesses) in unresolved {
            for (i, a) in witnesses.iter().enumerate() {
                for (j, b) in witnesses[..i].iter().enumerate() {
                    #[cfg(test)]
                    crate::tests::PAIR_COMPARISONS.with(|n| n.set(n.get() + 1));
                    if self
                        .group
                        .iter()
                        .any(|v| visible_difference(&group[i][v], &group[j][v]))
                    {
                        continue;
                    }
                    if !a.iter().zip(b).any(|(&x, &y)| {
                        x != y
                            && *cache.entry((x.min(y), x.max(y))).or_insert_with(|| {
                                sources[x] & sources[y] != 0
                                    || facts[x]
                                        .iter()
                                        .zip(facts[y])
                                        .any(|(u, v)| visible_difference(u, v))
                            })
                    }) {
                        return Err(Error::ResultNotProvable);
                    }
                }
            }
        }
        Ok(())
    }

    // A duplicate projected tuple is easiest to authenticate when its
    // supporting triples come from the same deduplicated credential.
    pub fn origin_groups(&self, rows: &[Row]) -> Vec<HashSet<Fact>> {
        let mut groups = HashMap::new();
        for row in rows {
            let key: Vec<_> = self.form.projection().iter().map(|v| &row[v]).collect();
            groups
                .entry(key)
                .or_insert_with(HashSet::new)
                .extend(self.patterns.triples(row).map(|p| substitute(p, row)));
        }
        groups.into_values().collect()
    }

    pub fn original_ranges(&self) -> &BTreeMap<Variable, Bounds> {
        &self.patterns.scopes[0].ranges
    }

    // In the original ASK method visibility propagates to every occurrence
    // of a query constant or a disclosed predicate.
    pub fn original_visible(&self, rows: &[Row]) -> HashSet<Term> {
        let mut visible = HashSet::new();
        for row in rows {
            for pattern in self.patterns.triples(row) {
                for (slot, part) in pattern.iter().enumerate() {
                    if slot == 1 || !matches!(part, TermPattern::Variable(_)) {
                        visible.insert(substitute(pattern, row)[slot].clone());
                    }
                }
            }
        }
        visible
    }

    pub fn origins(&self, rows: &[Row]) -> HashSet<Fact> {
        rows.iter()
            .flat_map(|row| self.patterns.triples(row).map(move |p| substitute(p, row)))
            .collect()
    }

    // A signed position can occur in several matches. Propagate visibility
    // only along equalities required by those matches or by the issuer root.
    pub fn disclosure(
        &self,
        rows: &[Row],
        facts: &[&Fact],
        origins: &HashMap<&Fact, usize>,
        roots: &[(usize, usize)],
    ) -> Result<Disclosure> {
        let mut links = Positions::new(facts.len() * 3);
        let mut show = Vec::new();
        for (i, &fact) in facts.iter().enumerate() {
            show.push(3 * i + 1);
            if crate::rdf::show_object(fact) {
                show.push(3 * i + 2);
            }
        }
        for &(a, b) in roots {
            links.join(3 * a, 3 * b);
        }
        let mut filters = BTreeSet::new();
        for row in rows {
            let mut bound = HashMap::new();
            let inputs = self.patterns.inputs(row)?;
            for pattern in self.patterns.triples(row) {
                let start = *origins
                    .get(&substitute(pattern, row))
                    .ok_or(Error::Evaluation)?;
                for (i, part) in pattern.iter().enumerate() {
                    let slot = start + i;
                    if let TermPattern::Variable(v) = part {
                        if let Some(prev) = bound.insert(v, slot) {
                            links.join(prev, slot);
                        }
                        if self.form.projection().contains(v) || inputs.contains(v) {
                            show.push(slot);
                        }
                        for (index, scope) in self.patterns.active(row) {
                            if scope.ranges.contains_key(v) {
                                filters.insert((slot, v, index));
                            }
                        }
                    } else {
                        show.push(slot);
                    }
                }
            }
        }
        let visible: HashSet<_> = show.into_iter().map(|slot| links.root(slot)).collect();
        let classes = (0..facts.len() * 3)
            .map(|slot| {
                let class = links.root(slot);
                (!visible.contains(&class)).then_some(class)
            })
            .collect::<Vec<_>>();
        let ranges = filters
            .into_iter()
            .filter_map(|(slot, var, index)| classes[slot].map(|class| (class, var.clone(), index)))
            .collect();
        Ok(Disclosure { classes, ranges })
    }
}

pub(crate) struct Disclosure {
    // Only positions in the same class must share visibility.
    pub classes: Vec<Option<usize>>,
    pub ranges: BTreeSet<(usize, Variable, usize)>,
}

struct Positions(Vec<usize>);

impl Positions {
    fn new(len: usize) -> Self {
        Self((0..len).collect())
    }
    fn root(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }
    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        self.0[a.max(b)] = a.min(b);
    }
}

fn visible_difference(a: &Term, b: &Term) -> bool {
    a != b && !matches!(a, Term::BlankNode(_)) && !matches!(b, Term::BlankNode(_))
}

fn substitute(pattern: &[TermPattern; 3], row: &Row) -> Fact {
    pattern.each_ref().map(|part| match part {
        TermPattern::Variable(v) => row[v].clone(),
        _ => Term::try_from(part.clone()).expect("admitted constant"),
    })
}

// Alternatives for one group compete for a single output occurrence.
// At a LIMIT boundary only the unfilled seats can share a charge.
#[derive(Default)]
struct Uses {
    last: Option<usize>,
    fixed: usize,
    tied: Vec<usize>,
    retired: usize,
}

impl Uses {
    fn observe(&mut self, group: usize, choices: &Witnesses) {
        if self.last == Some(group) {
            return;
        }
        self.last = Some(group);
        if group < choices.tied_from {
            self.fixed += 1;
        } else {
            self.tied.push(group);
        }
    }

    fn count(&self, seats: usize) -> usize {
        self.fixed + (self.tied.len() - self.retired).min(seats)
    }

    fn retire(&mut self, tied: bool) {
        if tied {
            self.retired += 1;
        } else {
            self.fixed -= 1;
        }
    }
}

// Marginal estimates are local to one trial. The full view still
// determines all transitive visibility links and provider assignments.
#[derive(Default)]
struct Reuse<'a> {
    seats: usize,
    statements: HashMap<Fact, Fact>,
    frequency: HashMap<Fact, Uses>,
    // Zero once the range has been included.
    ranges: HashMap<(usize, &'a Variable, &'a Term), Uses>,
}

impl<'a> Reuse<'a> {
    // Each discarded alternative loses its share of any unpaid cost.
    // With a single alternative all its costs are already paid.
    fn retire(&mut self, plan: &Plan, group: &'a [Row], tied: bool) -> Result<()> {
        if group.len() > 1 {
            for fact in plan.origins(group) {
                self.frequency
                    .get_mut(&fact)
                    .expect("indexed fact")
                    .retire(tied);
            }
            if !self.ranges.is_empty() {
                let mut seen = HashSet::new();
                for row in group {
                    for (_, var, scope) in plan.row_disclosure(row)?.1.ranges {
                        let (var, value) = row.get_key_value(&var).ok_or(Error::Evaluation)?;
                        let key = (scope, var, value);
                        if seen.insert(key) {
                            if let Some(uses) = self.ranges.get_mut(&key) {
                                if uses.count(self.seats) != 0 {
                                    uses.retire(tied);
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn record(
        &mut self,
        plan: &Plan,
        row: &'a Row,
        mut changed: Option<&mut BTreeSet<usize>>,
    ) -> Result<()> {
        let (facts, local) = plan.row_disclosure(row)?;
        for (fact, slots) in facts.into_iter().zip(local.classes.chunks_exact(3)) {
            let mut update = false;
            let masked = self.statements.entry(fact.clone()).or_insert_with(|| {
                update = true;
                std::array::from_fn(|_| Term::BlankNode(crate::placeholder(0)))
            });
            for (i, slot) in slots.iter().enumerate() {
                if slot.is_none() && masked[i].is_blank_node() {
                    masked[i] = fact[i].clone();
                    update = true;
                }
            }
            if update {
                if let Some(indices) = &mut changed {
                    indices.extend(&self.frequency[&fact].tied);
                }
            }
        }
        for (_, var, scope) in local.ranges {
            let (var, term) = row.get_key_value(&var).ok_or(Error::Evaluation)?;
            if let Some(uses) = self.ranges.get_mut(&(scope, var, term)) {
                if let Some(indices) = &mut changed {
                    indices.extend(&uses.tied);
                }
                *uses = Uses::default();
            }
        }
        Ok(())
    }
}

pub(crate) struct Witnesses {
    pub groups: Vec<Vec<Row>>,
    pub count: usize,
    tied_from: usize,
}

// Uniform independent choices without modulo bias.
pub(crate) fn draw_index(len: usize) -> usize {
    use rand_core::{OsRng, RngCore};
    #[cfg(test)]
    if let Some(i) = crate::tests::scripted_index(len) {
        return i;
    }
    if len == 1 {
        return 0;
    }
    let n = len as u64;
    let threshold = n.wrapping_neg() % n;
    loop {
        let r = OsRng.next_u64();
        if r >= threshold {
            return (r % n) as usize;
        }
    }
}

impl Witnesses {
    fn take_first(self) -> Vec<Row> {
        self.groups
            .into_iter()
            .take(self.count)
            .map(|mut group| group.swap_remove(0))
            .collect()
    }

    pub fn first(&self) -> Vec<Row> {
        self.groups[..self.count]
            .iter()
            .map(|group| group[0].clone())
            .collect()
    }

    // Price a combination across the answer. A short ground fact
    // saves hidden responses only the first time it is disclosed.
    // A range can be cheaper across many groups than in any one row.
    pub fn marginal(&self, plan: &Plan, policy: Selection) -> Option<Vec<Row>> {
        if self.count < 2 {
            return None;
        }
        let mut reuse = Reuse {
            seats: self.count - self.tied_from,
            ..Reuse::default()
        };
        let share_ranges = policy != Selection::SeparateMasks
            && plan.patterns.scopes.iter().any(|s| !s.ranges.is_empty());
        for (i, group) in self.groups.iter().enumerate() {
            for row in group {
                for pattern in plan.patterns.triples(row) {
                    let fact = substitute(pattern, row);
                    reuse.frequency.entry(fact).or_default().observe(i, self);
                }
                if share_ranges {
                    let (_, disclosure) = plan.row_disclosure(row).ok()?;
                    for (_, var, scope) in disclosure.ranges {
                        let (var, value) = row.get_key_value(&var)?;
                        reuse
                            .ranges
                            .entry((scope, var, value))
                            .or_default()
                            .observe(i, self);
                    }
                }
            }
        }
        let mut rows = Vec::with_capacity(self.count);
        for group in &self.groups[..self.tied_from] {
            let row = group.iter().min_by_key(|r| plan.estimate(r, &reuse))?;
            reuse.record(plan, row, None).ok()?;
            reuse.retire(plan, group, false).ok()?;
            rows.push(row);
        }
        // Keep one best alternative per boundary group. Paying a shared
        // statement or range can lower a price, so revisit its dependents
        // immediately. Losing seats can only increase an unpaid cost.
        // Refresh those optimistic prices lazily at the front of the queue.
        if reuse.seats > 0 {
            let price = |i: usize, reuse: &Reuse<'_>| {
                self.groups[i]
                    .iter()
                    .enumerate()
                    .map(|(j, r)| (plan.estimate(r, reuse), i, j))
                    .min()
            };
            let mut prices = vec![None; self.groups.len()];
            let mut queue = BTreeSet::new();
            for (i, slot) in prices.iter_mut().enumerate().skip(self.tied_from) {
                *slot = price(i, &reuse);
                queue.insert((*slot)?);
            }
            let mut changed = BTreeSet::new();
            while reuse.seats > 0 {
                let entry @ (_, i, _) = queue.pop_first()?;
                let current @ (_, _, j) = price(i, &reuse)?;
                if entry != current {
                    prices[i] = Some(current);
                    queue.insert(current);
                    continue;
                }
                prices[i] = None;
                let group = &self.groups[i];
                let row = &group[j];
                rows.push(row);
                if reuse.seats == 1 {
                    break;
                }
                changed.clear();
                reuse.record(plan, row, Some(&mut changed)).ok()?;
                reuse.retire(plan, group, true).ok()?;
                reuse.seats -= 1;
                for &index in &changed {
                    if let Some(old) = prices[index] {
                        queue.remove(&old);
                        let new = price(index, &reuse)?;
                        prices[index] = Some(new);
                        queue.insert(new);
                    }
                }
            }
        }
        rows.iter()
            .zip(&self.groups)
            .any(|(row, group)| *row != &group[0])
            .then(|| rows.into_iter().cloned().collect())
    }

    fn rows(&self, (seats, indices): Picks) -> Vec<Row> {
        seats
            .into_iter()
            .zip(indices)
            .map(|(seat, i)| self.groups[seat][i].clone())
            .collect()
    }

    fn combinations(&self) -> Combinations {
        Combinations {
            widths: self.groups.iter().map(Vec::len).collect(),
            count: self.count,
            fixed: self.tied_from,
        }
    }

    pub fn exceeds(&self, allowance: usize) -> bool {
        self.combinations().size() > allowance as u64
    }

    pub fn selections(&self) -> impl Iterator<Item = Vec<Row>> + '_ {
        self.combinations().picks().map(|pick| self.rows(pick))
    }

    // Sample the unvisited part of the tied group. Each represented
    // assignment uses the first provider for each fact. Other provider
    // assignments already have their own entries in the reservoir.
    pub fn draw(
        &self,
        plan: &Plan,
        tried: usize,
        mut choose: impl FnMut(usize) -> usize,
    ) -> Option<(Vec<Row>, u64)> {
        let mut ties = self.combinations();
        if self.tied_from < self.count {
            let price = |i: usize| plan.witness_cost(&self.groups[i][0]);
            let boundary = price(self.count - 1);
            let tied = &self.groups[self.tied_from..];
            ties.fixed += tied.partition_point(|g| plan.witness_cost(&g[0]) < boundary);
            let end =
                self.tied_from + tied.partition_point(|g| plan.witness_cost(&g[0]) <= boundary);
            ties.widths.truncate(end);
        }
        for (width, group) in ties.widths.iter_mut().zip(&self.groups) {
            if *width > 1 {
                let first = plan.witness_cost(&group[0]);
                *width = group.partition_point(|row| plan.witness_cost(row) == first);
            }
        }
        // Give every subset of interchangeable LIMIT seats the same
        // number of combinations. Further alternatives still compete
        // individually in the deterministic search.
        let boundary = &mut ties.widths[ties.fixed..];
        if let Some(&width) = boundary.iter().min() {
            boundary.fill(width);
        }
        let mut visited = 0;
        let mut last = None;
        for pick in self.combinations().picks().take(tried) {
            if ties.contains(&pick) {
                visited += 1;
                last = Some(pick);
            }
        }
        let size = ties.size();
        let remaining = size.checked_sub(visited).filter(|&n| n > 0)?;
        // Both iterators use the same lexicographic order. An exhausted
        // prefix in the full search is also a prefix among the ties.
        if remaining <= visited {
            let at = visited as usize + choose(remaining as usize);
            return Some((self.rows(ties.picks().nth(at)?), remaining));
        }
        // More than half of all draws qualify. Bound rejection sampling
        // even for a broken source of randomness.
        for _ in 0..128 {
            let pick = ties.sample(&mut choose);
            if last.as_ref().is_none_or(|prefix| &pick > prefix) {
                return Some((self.rows(pick), remaining));
            }
        }
        None
    }
}

// First choose the output occurrences, then a witness for each of them.
type Picks = (Vec<usize>, Vec<usize>);

struct Combinations {
    widths: Vec<usize>,
    count: usize,
    fixed: usize,
}

impl Combinations {
    // Exact for equal-width boundary groups. For mixed widths this
    // estimates only whether a marginal trial could be worthwhile.
    fn size(&self) -> u64 {
        let mut n = 1;
        let available = self.widths.len() - self.fixed;
        let needed = self.count - self.fixed;
        for i in 0..needed.min(available - needed) {
            n = (n * (available - i) as u128 / (i + 1) as u128).min(u64::MAX as u128);
        }
        self.widths[..self.count]
            .iter()
            .fold(n as u64, |a, &b| a.saturating_mul(b as u64))
    }

    fn contains(&self, (seats, indices): &Picks) -> bool {
        seats[..self.fixed].iter().copied().eq(0..self.fixed)
            && seats
                .iter()
                .zip(indices)
                .all(|(&seat, &i)| self.widths.get(seat).is_some_and(|&n| i < n))
    }

    fn sample(&self, choose: &mut impl FnMut(usize) -> usize) -> Picks {
        let mut seats: Vec<_> = (0..self.widths.len()).collect();
        for i in self.fixed..self.count {
            let j = i + choose(seats.len() - i);
            seats.swap(i, j);
        }
        seats.truncate(self.count);
        seats[self.fixed..].sort_unstable();
        let indices = seats
            .iter()
            .map(|&i| match self.widths[i] {
                1 => 0,
                n => choose(n),
            })
            .collect();
        (seats, indices)
    }

    fn picks(self) -> impl Iterator<Item = Picks> {
        let mut seats: Vec<_> = (0..self.count).collect();
        let mut indices = vec![0; self.count];
        let mut done = false;
        std::iter::from_fn(move || {
            if done {
                return None;
            }
            let pick = (seats.clone(), indices.clone());
            for (&seat, index) in seats.iter().zip(&mut indices).rev() {
                *index += 1;
                if *index < self.widths[seat] {
                    return Some(pick);
                }
                *index = 0;
            }
            done = !next_combination(&mut seats[self.fixed..], self.widths.len());
            Some(pick)
        })
    }
}

// Advance a sorted subset without replacement. A fixed prefix of smaller
// indices may have been omitted by the caller.
pub(crate) fn next_combination(indices: &mut [usize], end: usize) -> bool {
    let Some(i) = (0..indices.len())
        .rev()
        .find(|&i| indices[i] < end - indices.len() + i)
    else {
        return false;
    };
    indices[i] += 1;
    for j in i + 1..indices.len() {
        indices[j] = indices[j - 1] + 1;
    }
    true
}

// CONSTRUCT uses the complete named projection. Assign template blank nodes
// by first occurrence within each solution, independently of parser labels.
fn construct(
    template: &[[TermPattern; 3]],
    variables: &[Variable],
    rows: &[Vec<Term>],
    max_size: usize,
) -> Result<Answer> {
    let mut graph = BTreeSet::new();
    for (index, cells) in rows.iter().enumerate() {
        let bindings: HashMap<_, _> = variables.iter().zip(cells).collect();
        let mut labels = HashMap::new();
        for triple in template {
            let [Some(s), Some(p), Some(o)] = triple.each_ref().map(|part| match part {
                TermPattern::Variable(v) => bindings.get(v).copied().cloned(),
                TermPattern::BlankNode(b) => {
                    let next = labels.len();
                    let node = labels
                        .entry(b)
                        .or_insert_with(|| BlankNode::new_unchecked(format!("c{index}t{next}")));
                    Some(Term::BlankNode(node.clone()))
                }
                _ => Term::try_from(part.clone()).ok(),
            }) else {
                continue;
            };
            // SPARQL omits unbound or invalid RDF triples from the template.
            if !matches!(s, Term::Literal(_)) && matches!(p, Term::NamedNode(_)) {
                graph.insert(format!("{s} {p} {o} .\n"));
                if graph.len() > max_size {
                    return Err(Error::Capacity);
                }
            }
        }
    }
    if graph.is_empty() {
        return Err(Error::NoSolutions);
    }
    Ok(Answer::Construct {
        nquads: graph.into_iter().collect(),
    })
}

#[test]
fn shared_charges_count_distinct_groups_and_only_available_limit_seats() {
    let choices = Witnesses {
        groups: vec![vec![Row::new()]; 6],
        count: 4,
        tied_from: 2,
    };
    let mut uses = Uses::default();
    // One fixed group and four interchangeable ones. Only two of the
    // latter can contribute. The other fixed group never uses the fact.
    for (group, total) in [(0, 1), (0, 1), (2, 2), (2, 2), (3, 3), (4, 3), (5, 3)] {
        uses.observe(group, &choices);
        assert_eq!(uses.count(2), total);
    }
    uses.retire(false);
    assert_eq!(uses.count(2), 2);
    uses.retire(true);
    assert_eq!(uses.count(1), 1);
    assert_eq!(uses.count(4), 3);
    assert_eq!(uses.count(0), 0);
}
