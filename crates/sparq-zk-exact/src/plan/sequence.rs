//! Evidence for the encounter order within one primary ORDER BY rank.
//! A transparent projection can hide an endpoint but cannot reorder a scan.
use super::*;

/// Which parts of a subquery can affect its consumer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Demand {
    Rows,
    // DISTINCT compares terms, even if only its cardinality escapes.
    Membership,
    Cardinality,
}

struct Scan<'a> {
    input: &'a Node,
    scan: &'a Node,
    subject: Option<Var>,
    object: Var,
    keys: &'a [(Expr, bool)],
}

impl Scan<'_> {
    fn source(&self, v: Var) -> Option<Var> {
        self.input.scan_source(v).map(|(_, id)| id)
    }

    fn fixed_subject(&self) -> bool {
        self.subject.is_none_or(|s| {
            self.keys.iter().any(
                |(key, _)| matches!(key, Expr::Term(Atom::Var(v)) if self.source(*v) == Some(s)),
            )
        })
    }
}

impl Node {
    // Only direct copies of an exported binding survive a scope change.
    // Never resolve a newly bound variable by looking through its definition.
    fn scan_source(&self, mut v: Var) -> Option<(&Self, Var)> {
        let mut a = self;
        loop {
            if !a.schema.contains(&v) {
                return None;
            }
            match &a.op {
                Op::Filter(_, inner) | Op::Project(inner) => a = inner,
                Op::Extend(to, expression, inner) => {
                    if *to == v {
                        let Expr::Term(Atom::Var(from)) = expression else {
                            return None;
                        };
                        v = *from;
                    }
                    a = inner;
                }
                Op::Scan(..) if a.graph.is_none() => return Some((a, v)),
                _ => return None,
            }
        }
    }

    pub(super) fn subject_page(&self, e: &Expr) -> Option<usize> {
        let Expr::Term(Atom::Var(v)) = e else {
            return None;
        };
        let (source, origin) = self.scan_source(*v)?;
        match &source.op {
            Op::Scan(page, [Atom::Var(s), _, _]) if *s == origin => Some(*page),
            _ => None,
        }
    }

    // An inherited rank still refers to its old operand if a subquery
    // hides the key and a later BIND reuses its name.
    pub(super) fn projects_order_key(&self, v: Var) -> bool {
        match &self.op {
            Op::Order(keys, input) => keys.iter().any(|(e, _)| {
                let Expr::Term(Atom::Var(k)) = e else {
                    return false;
                };
                *k == v
                    || input.scan_source(*k).is_some_and(|(_, key)| {
                        input
                            .scan_source(v)
                            .is_some_and(|(_, source)| key == source)
                    })
            }),
            Op::Extend(k, _, a) => *k != v && a.projects_order_key(v),
            Op::Project(a) => self.schema.contains(&v) && a.projects_order_key(v),
            Op::Filter(_, a) | Op::Slice(_, _, _, a) | Op::Distinct(_, a) => {
                a.projects_order_key(v)
            }
            _ => false,
        }
    }

    fn direct(&self) -> Option<Scan<'_>> {
        let mut a = self;
        if let Op::Distinct(None, inner) = &a.op {
            a = inner;
        }
        if let Op::Project(inner) = &a.op {
            a = inner;
        }
        let (input, keys) = match &a.op {
            Op::Order(keys, child) => (child.as_ref(), keys.as_slice()),
            _ => (a, &[][..]),
        };
        let mut scan = input;
        while let Op::Filter(_, child) | Op::Extend(_, _, child) | Op::Project(child) = &scan.op {
            scan = child;
        }
        let Op::Scan(_, [s, Atom::Param(_), Atom::Var(v)]) = &scan.op else {
            return None;
        };
        (scan.graph.is_none() && s.variable() != Some(*v)).then_some(Scan {
            input,
            scan,
            subject: s.variable(),
            object: *v,
            keys,
        })
    }

    // An equal object must determine the rest of the tuple within a
    // primary tie. Read its value from the actual projected position.
    pub(super) fn object_column(&self) -> Option<usize> {
        let scan = self.direct()?;
        let fixed = scan.fixed_subject();
        let mut column = None;
        for (i, v) in self.projection.iter().enumerate() {
            let source = scan.source(*v)?;
            if source == scan.object {
                column.get_or_insert(i);
            } else if !fixed || Some(source) != scan.subject {
                return None;
            }
        }
        column
    }

    pub(super) fn scan_order(&self, profile: u64, template: Option<&Scope>) -> Option<ScanOrder> {
        let scan = self.direct()?;
        let page = scan.scan.quantity_column(scan.object, profile)?;
        let object_only = |v: &Var| scan.source(*v) == Some(scan.object);
        if !self.projection.is_empty() && self.projection.iter().all(object_only) {
            return Some(ScanOrder {
                page,
                subject: false,
                refine: false,
            });
        }
        // After collapsing duplicates a physical index alone cannot
        // identify the first input. Rank before DISTINCT instead.
        if matches!(self.op, Op::Distinct(..)) {
            return None;
        }
        let fixed = scan.fixed_subject();
        if fixed
            && scan.subject.is_some()
            && self
                .projection
                .iter()
                .all(|v| scan.source(*v) == scan.subject)
        {
            return None;
        }
        let subject = !fixed && !template.is_some_and(|vars| vars.iter().all(object_only));
        (!subject || table::ordered_subject(page, profile)).then_some(ScanOrder {
            page,
            subject,
            refine: true,
        })
    }
}

// This is a mistake guard on operands, not a claim that keys are
// unique. Use the same lowered IF and boolean branches as evaluation.
struct Operands<'a> {
    params: &'a [Term],
    varying: Scope,
    required: Scope,
    constants: BTreeMap<Var, usize>,
    // A zero product or self-subtraction only varies when numeric
    // success can change. Uniformly nonnumeric inputs always error.
    uniform_numeric: Scope,
    profile: u64,
}

impl Operands<'_> {
    fn constant(&self, expr: &Expr) -> Option<usize> {
        match expr {
            Expr::Term(Atom::Param(i)) => Some(*i),
            Expr::Term(Atom::Var(v)) => self.constants.get(v).copied(),
            _ => None,
        }
    }

    fn boolean(&self, test: &Test) -> Option<bool> {
        let Test::Ebv(expr) = test else { return None };
        let Term::Literal(l) = &self.params[self.constant(expr)?] else {
            return None;
        };
        boolean_value(l)
    }

    fn numeric(term: &Term) -> bool {
        table::encode(term).is_ok_and(|[_, kind, _]| {
            [table::INT, table::DEC, table::DEC_ZERO]
                .into_iter()
                .any(|k| kind == k.into())
        })
    }

    fn numeric_success_varies(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Term(Atom::Var(v)) => {
                self.varying.contains(v) && !self.uniform_numeric.contains(v)
            }
            Expr::Plus(a) => self.numeric_success_varies(a),
            _ => self.uses(expr),
        }
    }

    fn zero(&self, expr: &Expr) -> bool {
        let Some(index) = self.constant(expr) else {
            return false;
        };
        let t = &self.params[index];
        Self::numeric(t) && table::encode(t).is_ok_and(|[_, _, value]| value == 0u64.into())
    }

    fn uses(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Term(Atom::Var(v)) => self.varying.contains(v),
            Expr::Term(Atom::Param(_)) => false,
            Expr::Truth(test) => self.test(test),
            Expr::If(test, a, b) => match self.boolean(test) {
                Some(true) => self.uses(a),
                Some(false) => self.uses(b),
                None => self.test(test) || self.uses(a) || self.uses(b),
            },
            Expr::Plus(a) => self.uses(a),
            Expr::Call(_, args) => args.iter().any(|e| self.uses(e)),
            Expr::Coalesce(args) => {
                for arg in args {
                    if self.uses(arg) {
                        return true;
                    }
                    if self.required(arg) {
                        break;
                    }
                }
                false
            }
            Expr::Math('*', a, b, _) if self.zero(a) => self.numeric_success_varies(b),
            Expr::Math('*', a, b, _) if self.zero(b) => self.numeric_success_varies(a),
            Expr::Math('-', a, b, _) if a == b => self.numeric_success_varies(a),
            Expr::Math(_, a, b, _) => self.uses(a) || self.uses(b),
        }
    }

    fn test(&self, test: &Test) -> bool {
        match test {
            Test::Exists(g) => !g.correlation.is_disjoint(&self.varying),
            Test::Bound(v) => self.varying.contains(v) && !self.required.contains(v),
            Test::Compare(_, a, b) if a == b => self.uses(a) && !self.required(a),
            Test::Compare(_, a, b) => self.uses(a) || self.uses(b),
            Test::In(a, items) => self.uses(a) || items.iter().any(|e| self.uses(e)),
            Test::And(a, b) => self.test(a) || (self.boolean(a) != Some(false) && self.test(b)),
            Test::Or(a, b) => self.test(a) || (self.boolean(a) != Some(true) && self.test(b)),
            Test::Not(x) => self.test(x),
            Test::Ebv(e) => self.uses(e),
        }
    }

    fn required(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Term(Atom::Param(_)) => true,
            Expr::Term(Atom::Var(v)) => self.required.contains(v),
            Expr::Truth(t) => matches!(**t, Test::Exists(_) | Test::Bound(_)),
            Expr::Coalesce(args) => args.iter().any(|e| self.required(e)),
            _ => false,
        }
    }

    fn collect(&mut self, node: &Node) {
        match &node.op {
            Op::Extend(to, expr, child) => {
                self.collect(child);
                if self.uses(expr) {
                    self.varying.insert(*to);
                }
                if let Some(i) = self.constant(expr) {
                    self.constants.insert(*to, i);
                }
                if !self.numeric_success_varies(expr) {
                    self.uniform_numeric.insert(*to);
                }
                if self.required(expr) {
                    self.required.insert(*to);
                }
            }
            Op::Project(child) => {
                self.collect(child);
                self.varying.retain(|v| node.schema.contains(v));
                self.required.retain(|v| node.schema.contains(v));
                self.constants.retain(|v, _| node.schema.contains(v));
                self.uniform_numeric.retain(|v| node.schema.contains(v));
            }
            Op::Filter(_, child)
            | Op::Distinct(_, child)
            | Op::Order(_, child)
            | Op::Slice(_, _, _, child) => self.collect(child),
            Op::Values(rows) => {
                for &v in &node.schema {
                    let mut cells = rows.iter().map(|row| {
                        row.iter().find_map(|(id, atom)| match atom {
                            Atom::Param(i) if *id == v => Some(&self.params[*i]),
                            _ => None,
                        })
                    });
                    if cells.clone().all(|x| x.is_some()) {
                        self.required.insert(v);
                    }
                    if let Some(first) = cells.next() {
                        if cells.clone().all(|x| {
                            x.is_some_and(Self::numeric) == first.is_some_and(Self::numeric)
                        }) {
                            self.uniform_numeric.insert(v);
                        }
                        if cells.any(|x| x != first) {
                            self.varying.insert(v);
                        } else if let Some(t) = first {
                            if let Some(i) = self.params.iter().position(|p| p == t) {
                                self.constants.insert(v, i);
                            }
                        }
                    }
                }
            }
            Op::Scan(_, [s, p, o]) => {
                self.varying.clone_from(&node.schema);
                self.required.clone_from(&node.schema);
                self.uniform_numeric.extend(s.variable());
                self.uniform_numeric.extend(p.variable());
                if let Some(v) = o.variable() {
                    if node.quantity_column(v, self.profile).is_some() {
                        self.uniform_numeric.insert(v);
                    }
                }
            }
            _ => self.varying.clone_from(&node.schema),
        }
    }
}

impl Node {
    pub(super) fn row_order(&self, params: &[Term], profile: u64) -> bool {
        let mut a = self;
        if let Op::Distinct(_, inner) = &a.op {
            a = inner;
        }
        if let Op::Project(inner) = &a.op {
            a = inner;
        }
        let Op::Order(keys, input) = &a.op else {
            return false;
        };
        let mut operands = Operands {
            params,
            varying: Scope::new(),
            required: Scope::new(),
            constants: BTreeMap::new(),
            uniform_numeric: Scope::new(),
            profile,
        };
        operands.collect(input);
        keys.iter().any(|(key, _)| operands.uses(key))
    }
}
