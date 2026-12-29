//! Decompose the pattern once, then try complete fact and register assignments.
use super::*;
use spargebra::algebra::GraphPattern as G;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Input,
    Minus,
    Exists(Weight),
}

struct Block {
    pattern: G,
    /// Only these variables are visible outside a subquery.
    variables: Vec<Variable>,
    certain: HashSet<Variable>,
    distinct: bool,
    role: Role,
}

#[derive(Default)]
pub(super) struct Pattern {
    blocks: Vec<Block>,
    filters: Vec<(Expression, HashSet<Variable>)>,
    graphs: HashMap<Variable, Role>,
    used: HashSet<Variable>,
}

impl Pattern {
    pub(super) fn read(body: &G, text: &str, projected: &[Variable]) -> Result<Self, MpcError> {
        let mut result = Self::default();
        if let G::Filter { expr, inner } = body {
            result.split(inner, true)?;
            let at = result.blocks.len();
            result.conjunct(expr)?;
            if at < result.blocks.len() && at > 1 {
                result.source_order(text, at)?;
            }
        } else {
            result.split(body, true)?;
        }
        // Only a subquery's projection shares scope with an ordinary input.
        // EXISTS and MINUS graph names must be fresh throughout the query.
        if result.graphs.iter().any(|(v, role)| {
            (*role != Role::Input && (projected.contains(v) || result.used.contains(v)))
                || result.blocks.iter().any(|b| b.variables.contains(v))
                || result.filters.iter().any(|(_, vars)| vars.contains(v))
        }) {
            return refuse("a graph variable is used a second time");
        }
        Ok(result)
    }

    /// The parser lifts FILTERs and preserves the order within each of the
    /// two lists. Interleave them at their group openings in the source.
    fn source_order(&mut self, text: &str, at: usize) -> Result<(), MpcError> {
        let mut exists = self.blocks.split_off(at).into_iter();
        let mut inputs = std::mem::take(&mut self.blocks).into_iter();
        let bad = || MpcError::Protocol("cannot determine the source order of registers".into());
        for filter in openings(text) {
            let block = if filter { exists.next() } else { inputs.next() };
            self.blocks.push(block.ok_or_else(bad)?);
        }
        if inputs.next().is_some() || exists.next().is_some() {
            return Err(bad());
        }
        Ok(())
    }

    fn split(&mut self, pattern: &G, spine: bool) -> Result<(), MpcError> {
        match pattern {
            G::Join { left, right } => {
                self.split(left, spine)?;
                self.split(right, false)
            }
            G::Minus { left, right } if spine => {
                self.split(left, true)?;
                self.block(right, Role::Minus)
            }
            G::Minus { .. } => refuse("MINUS must be on the left spine of the joins"),
            G::Bgp { patterns } if patterns.is_empty() => Ok(()),
            _ => self.block(pattern, Role::Input),
        }
    }

    fn conjunct(&mut self, expr: &Expression) -> Result<(), MpcError> {
        use Expression as E;
        match expr {
            E::And(a, b) => {
                self.conjunct(a)?;
                return self.conjunct(b);
            }
            E::Exists(p) => return self.block(p, Role::Exists(Weight::Once)),
            E::Not(e) => {
                if let E::Exists(p) = &**e {
                    return self.block(p, Role::Exists(Weight::Absent));
                }
            }
            _ => {}
        }
        let mut variables = HashSet::new();
        inspect(expr, &mut variables, false)?;
        self.filters.push((expr.clone(), variables));
        Ok(())
    }

    fn block(&mut self, pattern: &G, role: Role) -> Result<(), MpcError> {
        let correlated = matches!(role, Role::Exists(_));
        let (pattern, projection) = match pattern {
            G::Distinct { inner } if !correlated => {
                let G::Project { inner, variables } = &**inner else {
                    return refuse("a subquery has a solution modifier other than DISTINCT");
                };
                (&**inner, Some(variables))
            }
            _ => (pattern, None),
        };
        let (name, inner) = match pattern {
            G::Graph {
                name: NamedNodePattern::Variable(name),
                inner,
            } => (name.clone(), &**inner),
            G::Graph { .. } => {
                return refuse("GRAPH needs a variable, because the graphs have no public names")
            }
            G::Bgp { patterns }
                if patterns.len() == 1 && (projection.is_some() || role != Role::Input) =>
            {
                // A triple occurs in the merge iff one graph contains it.
                let variables = in_scope(pattern);
                let name = (0..)
                    .map(|i| Variable::new_unchecked(format!("graph{i}")))
                    .find(|v| !variables.contains(v))
                    .expect("finitely many variables");
                (name, pattern)
            }
            _ if role == Role::Input && projection.is_none() => {
                return refuse("expected a GRAPH block or a SELECT DISTINCT subquery")
            }
            _ => {
                return refuse(
                    "a register or DISTINCT subquery needs one GRAPH block or one triple pattern",
                )
            }
        };
        let mut used = HashSet::new();
        let certain = local(inner, &mut used, correlated)?;
        if matches!(pattern, G::Graph { .. })
            && (used.contains(&name) || self.graphs.insert(name.clone(), role).is_some())
        {
            return refuse("a graph variable is used a second time");
        }
        self.used.extend(used);
        let mut variables = in_scope(inner);
        if let Some(returned) = projection {
            if !returned.iter().all(|v| variables.contains(v)) {
                return refuse("SELECT DISTINCT returns a variable that its pattern does not bind");
            }
            variables.clone_from(returned);
        }
        self.blocks.push(Block {
            pattern: G::Graph {
                name: NamedNodePattern::Variable(name),
                inner: Box::new(inner.clone()),
            },
            variables,
            certain,
            distinct: projection.is_some(),
            role,
        });
        Ok(())
    }

    pub(super) fn identity(&self, at: usize) -> Option<Vec<Variable>> {
        let b = &self.blocks[at];
        b.distinct.then(|| b.variables.clone())
    }

    pub(super) fn tables<'a>(
        &self,
        whole: &Sparql,
        required: impl Iterator<Item = &'a Variable>,
    ) -> Result<(usize, Sparql, Vec<Register>), MpcError> {
        let required: Vec<_> = required.collect();
        let mut reason = None;
        for distinct in [false, true] {
            for (i, b) in self.blocks.iter().enumerate() {
                if b.role != Role::Input
                    || b.distinct != distinct
                    || !required.iter().all(|v| b.variables.contains(v))
                {
                    continue;
                }
                match self.assign(whole, i, &required) {
                    Ok((fact, registers)) => return Ok((i, fact, registers)),
                    Err(e) => {
                        reason.get_or_insert(e);
                    }
                }
            }
        }
        Err(reason.unwrap_or_else(|| {
            MpcError::Protocol("no fact block binds the aggregate and group variables".into())
        }))
    }

    fn assign(
        &self,
        whole: &Sparql,
        at: usize,
        required: &[&Variable],
    ) -> Result<(Sparql, Vec<Register>), MpcError> {
        let fact = &self.blocks[at];
        let mut patterns: Vec<_> = self.blocks.iter().map(|b| b.pattern.clone()).collect();
        for (expr, vars) in &self.filters {
            let fits = |&i: &usize| {
                let block = &self.blocks[i];
                block.role == Role::Input && vars.iter().all(|v| block.variables.contains(v))
            };
            let Some(i) = std::iter::once(at).chain(0..self.blocks.len()).find(fits) else {
                return refuse("no single input block exposes every variable of a FILTER");
            };
            // A shared variable may acquire a value in another block. Keep an
            // unbound key for the holder to reject before a filter can hide it.
            let mut expr = expr.clone();
            for v in &self.blocks[i].variables {
                if vars.contains(v)
                    && !self.blocks[i].certain.contains(v)
                    && self
                        .blocks
                        .iter()
                        .enumerate()
                        .any(|(j, b)| j != i && b.variables.contains(v))
                {
                    expr = Expression::Or(
                        Box::new(Expression::Not(Box::new(Expression::Bound(v.clone())))),
                        Box::new(expr),
                    );
                }
            }
            patterns[i] = G::Filter {
                expr,
                inner: Box::new(std::mem::take(&mut patterns[i])),
            };
        }

        let mut seen = HashSet::new();
        let mut registers = vec![];
        for (i, block) in self.blocks.iter().enumerate() {
            if i == at {
                continue;
            }
            let (keys, other): (Vec<_>, Vec<_>) = block
                .variables
                .iter()
                .cloned()
                .partition(|v| fact.variables.contains(v));
            if block.distinct && !other.is_empty() && !keys.is_empty() {
                return refuse("SELECT DISTINCT has a variable that is not a join key");
            }
            let weight = match block.role {
                Role::Input => {
                    if !other.into_iter().all(|v| seen.insert(v)) {
                        return refuse(
                            "two register tables share a variable that the fact table lacks",
                        );
                    }
                    if block.distinct {
                        Weight::Once
                    } else {
                        Weight::Pairs { max_amount: 1 }
                    }
                }
                Role::Minus => {
                    if at > i {
                        return refuse("the fact table must be on the left of MINUS");
                    }
                    let shares = |blocks: &[Block]| {
                        blocks.iter().any(|b| {
                            b.role == Role::Input && other.iter().any(|v| b.variables.contains(v))
                        })
                    };
                    if shares(&self.blocks[..i]) {
                        return refuse(
                            "MINUS shares a variable with the left side outside the fact table",
                        );
                    }
                    if shares(&self.blocks[i + 1..]) {
                        return refuse("MINUS shares a variable only with a later block");
                    }
                    if keys.is_empty() {
                        return refuse("MINUS without a shared variable removes nothing");
                    }
                    Weight::Absent
                }
                Role::Exists(weight) => {
                    if self.blocks.iter().enumerate().any(|(j, b)| {
                        j != at && j != i && block.variables.iter().any(|v| b.variables.contains(v))
                    }) {
                        return refuse(
                            "EXISTS shares a variable with another table besides the fact table",
                        );
                    }
                    if !keys.iter().all(|v| block.certain.contains(v)) {
                        return refuse("EXISTS must bind every shared variable in every branch");
                    }
                    if keys
                        .iter()
                        .any(|v| endpoint(&block.pattern, v) == Endpoint::Unanchored)
                    {
                        return refuse("a zero-length path in EXISTS needs a graph node for the substituted endpoint");
                    }
                    weight
                }
            };
            if keys.is_empty() {
                return refuse("every register needs a shared variable with the fact table");
            }
            registers.push(Register {
                query: select(whole, &patterns[i], &keys, block.distinct),
                weight,
                keys,
            });
        }
        if registers.is_empty() && !fact.distinct {
            return refuse("the query has no join");
        }
        let columns: Vec<_> = fact
            .variables
            .iter()
            .filter(|v| {
                fact.distinct
                    || registers.iter().any(|r| r.keys.contains(v))
                    || required.contains(v)
            })
            .cloned()
            .collect();
        Ok((
            select(whole, &patterns[at], &columns, fact.distinct),
            registers,
        ))
    }
}

fn in_scope(pattern: &GraphPattern) -> Vec<Variable> {
    let mut out: Vec<Variable> = vec![];
    pattern.on_in_scope_variable(|v| {
        if !out.contains(v) {
            out.push(v.clone());
        }
    });
    out
}

/// Validate the local algebra and collect the variables bound in every solution.
/// EXISTS uses substitution, so a filter there may depend only on its own input.
fn local(
    pattern: &G,
    used: &mut HashSet<Variable>,
    correlated: bool,
) -> Result<HashSet<Variable>, MpcError> {
    match pattern {
        G::Bgp { .. } | G::Path { .. } => {
            let vars = in_scope(pattern);
            used.extend(vars.iter().cloned());
            Ok(vars.into_iter().collect())
        }
        G::Join { left, right } | G::Union { left, right } => {
            let mut bound = local(left, used, correlated)?;
            let other = local(right, used, correlated)?;
            if matches!(pattern, G::Union { .. }) {
                bound.retain(|v| other.contains(v));
            } else {
                bound.extend(other);
            }
            Ok(bound)
        }
        G::Filter { expr, inner } => {
            let bound = local(inner, used, correlated)?;
            let mut vars = HashSet::new();
            inspect(expr, &mut vars, !correlated)?;
            if correlated && !vars.is_subset(&bound) {
                return refuse(
                    "a FILTER inside EXISTS uses a variable its input does not certainly bind",
                );
            }
            used.extend(vars);
            Ok(bound)
        }
        _ if correlated => {
            refuse("EXISTS allows only triples, paths, joins, unions and local filters")
        }
        G::Values { variables, .. } => {
            used.extend(variables.iter().cloned());
            Ok(HashSet::new())
        }
        G::LeftJoin { left, right, .. } | G::Minus { left, right } => {
            let bound = local(left, used, false)?;
            local(right, used, false)?;
            if let G::LeftJoin {
                expression: Some(expr),
                ..
            } = pattern
            {
                inspect(expr, used, true)?;
            }
            Ok(bound)
        }
        G::Extend {
            inner,
            variable,
            expression,
        } => {
            used.insert(variable.clone());
            inspect(expression, used, true)?;
            local(inner, used, false)
        }
        _ => refuse("a GRAPH block has a pattern that is not supported, such as a subquery"),
    }
}

/// Substitution can produce (x, x) for a zero-length path even when x
/// does not occur in the graph. A stand-alone register cannot list such x.
#[derive(PartialEq)]
enum Endpoint {
    Unanchored,
    Ordinary,
    GraphNode,
}

fn endpoint(pattern: &G, key: &Variable) -> Endpoint {
    use spargebra::algebra::PropertyPathExpression as P;
    use spargebra::term::TermPattern as T;
    use Endpoint::*;

    fn nullable(path: &P) -> bool {
        match path {
            P::ZeroOrMore(_) | P::ZeroOrOne(_) => true,
            P::OneOrMore(q) | P::Reverse(q) => nullable(q),
            P::Alternative(a, b) => nullable(a) || nullable(b),
            P::Sequence(a, b) => nullable(a) && nullable(b),
            _ => false,
        }
    }
    let here = |t: &T| matches!(t, T::Variable(v) if v == key);
    match pattern {
        G::Graph { inner, .. } | G::Filter { inner, .. } => endpoint(inner, key),
        G::Bgp { patterns } if patterns.iter().any(|t| here(&t.subject) || here(&t.object)) => {
            GraphNode
        }
        G::Path {
            subject,
            path,
            object,
        } if here(subject) || here(object) => {
            if !nullable(path) {
                GraphNode
            } else if matches!(subject, T::NamedNode(_) | T::Literal(_))
                || matches!(object, T::NamedNode(_) | T::Literal(_))
            {
                Ordinary
            } else {
                Unanchored
            }
        }
        G::Join { left, right } | G::Union { left, right } => {
            match (endpoint(left, key), endpoint(right, key)) {
                (GraphNode, GraphNode) => GraphNode,
                (GraphNode, _) | (_, GraphNode) if matches!(pattern, G::Join { .. }) => GraphNode,
                (Unanchored, _) | (_, Unanchored) => Unanchored,
                _ => Ordinary,
            }
        }
        _ => Ordinary,
    }
}

/// Collect all references, including BOUND, and check determinism.
fn inspect(
    expression: &Expression,
    used: &mut HashSet<Variable>,
    nested: bool,
) -> Result<(), MpcError> {
    use Expression as E;
    let mut visit = |e: &Expression| inspect(e, used, nested);
    match expression {
        E::NamedNode(_) | E::Literal(_) => Ok(()),
        E::Variable(v) | E::Bound(v) => {
            used.insert(v.clone());
            Ok(())
        }
        E::Exists(pattern) if nested => local(pattern, used, false).map(|_| ()),
        E::Exists(_) => refuse("EXISTS and NOT EXISTS must be separate top-level conjuncts"),
        E::Or(a, b)
        | E::And(a, b)
        | E::Equal(a, b)
        | E::SameTerm(a, b)
        | E::Greater(a, b)
        | E::GreaterOrEqual(a, b)
        | E::Less(a, b)
        | E::LessOrEqual(a, b)
        | E::Add(a, b)
        | E::Subtract(a, b)
        | E::Multiply(a, b)
        | E::Divide(a, b) => {
            visit(a)?;
            visit(b)
        }
        E::UnaryPlus(a) | E::UnaryMinus(a) | E::Not(a) => visit(a),
        E::If(a, b, c) => [a, b, c].into_iter().try_for_each(|e| visit(e)),
        E::In(a, list) => std::iter::once(&**a).chain(list).try_for_each(visit),
        E::Coalesce(list) => list.iter().try_for_each(visit),
        E::FunctionCall(
            Function::Rand | Function::Now | Function::Uuid | Function::StrUuid | Function::BNode,
            _,
        ) => refuse("the query calls a function that gives another value each time"),
        E::FunctionCall(Function::Custom(name), _)
            if !sparq_engine::is_builtin_cast(name.as_str()) =>
        {
            refuse("the query calls a function that SPARQL does not define")
        }
        E::FunctionCall(_, list) => list.iter().try_for_each(visit),
    }
}

/// Only the order of already validated blocks matters here. Ignore comments,
/// strings and IRIs. Ignore everything inside a block, including local EXISTS.
fn openings(text: &str) -> Vec<bool> {
    let mut order = vec![];
    let mut depth = 0usize;
    let mut skip = None;
    let mut prefix = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match c {
            '#' => rest = rest.trim_start_matches(|c| !matches!(c, '\n' | '\r')),
            '\\' => {
                if let Some(c) = rest.chars().next() {
                    rest = &rest[c.len_utf8()..];
                }
            }
            '"' | '\'' => {
                let long = if c == '"' { "\"\"" } else { "''" };
                let end = if let Some(after) = rest.strip_prefix(long) {
                    rest = after;
                    long
                } else {
                    ""
                };
                while let Some(at) = rest.find([c, '\\']) {
                    let escape = rest.as_bytes()[at] == b'\\';
                    rest = &rest[at + 1..];
                    if escape {
                        if let Some(c) = rest.chars().next() {
                            rest = &rest[c.len_utf8()..];
                        }
                    } else if let Some(after) = rest.strip_prefix(end) {
                        rest = after;
                        break;
                    }
                }
            }
            '<' => {
                // A comparison has no matching IRI delimiter.
                if let Some(i) = rest.find(|c: char| c <= ' ' || "<>\"{}|^".contains(c)) {
                    if rest.as_bytes()[i] == b'>' {
                        rest = &rest[i + 1..];
                    }
                }
            }
            '{' => {
                depth += 1;
                if depth > 1 && skip.is_none() {
                    let p = prefix.trim();
                    // A wrapper around a join has no keyword of its own.
                    let graph = p.rsplit_once(['?', '$']).is_some_and(|(before, name)| {
                        before.trim_end().ends_with("GRAPH") && !name.contains(['(', ')'])
                    });
                    let subquery = p.starts_with("SELECT");
                    if graph || subquery || p.ends_with("MINUS") || p.ends_with("EXISTS") {
                        order.push(!graph && !subquery && p.ends_with("EXISTS"));
                        skip = Some(depth);
                    }
                }
                prefix.clear();
            }
            '}' => {
                if skip == Some(depth) {
                    skip = None;
                }
                depth = depth.saturating_sub(1);
                prefix.clear();
            }
            _ if skip.is_none() => prefix.push(c.to_ascii_uppercase()),
            _ => {}
        }
    }
    order
}
