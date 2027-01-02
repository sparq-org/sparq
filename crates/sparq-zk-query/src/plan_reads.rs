//! Column provenance and public dimensions of lexical reads.

use crate::{
    capacity::OpeningLimits,
    credential::VERIFIED_ISSUER,
    interp::Lexical,
    interp_closed_group::AggregateKind,
    plan::{Compare, Expr, NodeId, Operator, Parameter, ParameterId, Plan, Slot, Var},
    plan_closed::{ClosedOperator as C, PathQuantifier, Predicate},
    Error,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Default)]
struct Source {
    widths: [usize; 3],
    synthetic: bool,
    oversized: bool,
    // A column may be bound by either side of a UNION or a shared join.
    // Only an exclusively GROUP_CONCAT source guarantees a plain string.
    concat: bool,
    other: bool,
}

impl Source {
    fn include(&mut self, other: Self) {
        for (size, n) in self.widths.iter_mut().zip(other.widths) {
            *size = (*size).max(n);
        }
        self.synthetic |= other.synthetic;
        self.oversized |= other.oversized;
        self.concat |= other.concat;
        self.other |= other.other;
    }

    fn concat_only(&self) -> bool {
        self.concat && !self.other
    }

    fn orderable(&self) -> Result<(), Error> {
        if self.synthetic {
            return Err(Error::Unsupported("graph name as lexical operand".into()));
        }
        Ok(())
    }

    fn limits(self, mut profile: OpeningLimits) -> OpeningLimits {
        let [l, d, g] = self.widths.map(|x| u32::try_from(x).unwrap_or(u32::MAX));
        profile.object = profile.object.max(l);
        profile.datatype = profile.datatype.max(d);
        profile.language = profile.language.max(g);
        profile
    }

    fn computed(size: OpeningLimits) -> Result<Self, Error> {
        let widths = [size.object, size.datatype, size.language];
        if widths
            .iter()
            .any(|&n| n > crate::lexical::MAX_DERIVED_BYTES)
        {
            return Err(Error::Capacity("derived term width".into()));
        }
        Ok(Self {
            widths: widths.map(|n| n as usize),
            ..Self::default()
        })
    }
}

// Operator scans can supply any supported XSD subtype or language literal.
// Every read of a scanned column has these widths, and a credential is
// admitted up to them.
pub(crate) fn operand_limits(mut limits: OpeningLimits) -> OpeningLimits {
    limits.object = limits.object.max(limits.resource);
    limits.datatype = limits.datatype.max(64);
    limits.language = limits.language.max(16);
    limits
}

type Columns = BTreeMap<Var, Source>;

fn mark_graph(columns: &mut Columns, slot: &Slot) {
    if let Slot::Variable(v) = slot {
        columns.entry(*v).or_default().synthetic = true;
    }
}

impl Plan {
    pub(crate) fn iri_parameter(&self, id: ParameterId, iri: &str) -> bool {
        matches!(&self.parameters[id as usize], Parameter::Term(oxrdf::Term::NamedNode(n)) if n.as_str() == iri)
    }

    pub(crate) fn admits_issuer(&self, predicate: &Slot) -> bool {
        match predicate {
            Slot::Variable(_) => true,
            Slot::Parameter(p) => self.iri_parameter(*p, VERIFIED_ISSUER),
        }
    }

    fn issuer_slot(&self, slot: Option<u32>) -> bool {
        slot == Some(self.capacity.credentials)
    }

    fn constant_source(&self, id: ParameterId) -> Source {
        let Parameter::Term(term) = &self.parameters[id as usize] else {
            unreachable!("term parameter")
        };
        Source {
            widths: Lexical::spellings(term).map(str::len),
            oversized: !Lexical::fits(term),
            ..Source::default()
        }
    }

    // Check also the projected order columns before split_disclosure peels
    // aliases. Final capacities are determined after installing table buckets.
    pub(crate) fn check_lexical_sources(&self) -> Result<(), Error> {
        self.lexical_layout(true).map(|_| ())
    }

    pub(crate) fn read_capacities(&self) -> Result<Vec<ReadShape>, Error> {
        self.lexical_layout(false)
    }

    // For a column unique to one input of an indexed join, open the
    // smaller source once. The checked inverse map preserves multiplicity.
    // A shared column may be bound on either side, so read it after joining.
    pub(crate) fn lexical_source(
        &self,
        input: NodeId,
        column: usize,
    ) -> (NodeId, usize, Option<usize>) {
        let node = &self.nodes[input as usize];
        if let Operator::Join(left, right) = node.operator {
            let v = node.output.variables[column];
            let sources = [left, right].map(|id| {
                let out = &self.nodes[id as usize].output;
                out.variables
                    .iter()
                    .position(|&x| x == v)
                    .map(|c| (id, c, out.capacity))
            });
            match sources {
                [Some((id, c, n)), None] if n < node.output.capacity => return (id, c, Some(0)),
                [None, Some((id, c, n))] if n < node.output.capacity => return (id, c, Some(1)),
                _ => {}
            }
        }
        (input, column, None)
    }

    fn lexical_layout(&self, disclosed: bool) -> Result<Vec<ReadShape>, Error> {
        let limits = self.opening_profile.limits();
        let operand = operand_limits(limits);
        let base = Source {
            widths: [operand.object, operand.datatype, operand.language].map(|n| n as usize),
            ..Source::default()
        };
        let mut sources: Vec<Columns> = Vec::with_capacity(self.nodes.len());
        let mut reads = Vec::with_capacity(self.nodes.len());
        for (i, node) in self.nodes.iter().enumerate() {
            let mut output = Columns::new();
            // Do not import columns from a predicate body or a subtracted
            // table. Only solution-producing edges can supply a lexical value.
            for input in crate::lexical::binding_inputs(&node.operator) {
                for (&v, &src) in &sources[input as usize] {
                    output.entry(v).or_default().include(src);
                }
            }
            let get =
                |id: NodeId, v: Var| sources[id as usize].get(&v).copied().unwrap_or_default();
            let column =
                |id: NodeId, col: usize| get(id, self.nodes[id as usize].output.variables[col]);
            let mut read = Source::default();

            match &node.operator {
                Operator::Values(rows) => {
                    for (c, &v) in node.output.variables.iter().enumerate() {
                        for p in rows.iter().filter_map(|row| row[c]) {
                            output
                                .entry(v)
                                .or_default()
                                .include(self.constant_source(p));
                        }
                    }
                }
                Operator::Closed(C::Extend {
                    variable,
                    value,
                    input,
                    context,
                }) => {
                    let src = match value {
                        Slot::Variable(v) => {
                            let mut src = get(*input, *v);
                            if let Some(outer) = context {
                                src.include(get(*outer, *v));
                            }
                            src
                        }
                        Slot::Parameter(p) => self.constant_source(*p),
                    };
                    output.insert(*variable, src);
                }
                Operator::Closed(C::BindBoolean { variable, .. }) => {
                    output.insert(*variable, Source::computed(limits)?);
                }
                Operator::Closed(C::GraphScan {
                    selector, pattern, ..
                }) => {
                    // The reserved graph projects real issuer IRIs, but each
                    // assertion subject is the request-derived credential name.
                    mark_graph(&mut output, selector);
                    if (matches!(selector, Slot::Variable(_)) || self.issuer_graph(selector))
                        && self.admits_issuer(&pattern[1])
                    {
                        mark_graph(&mut output, &pattern[0]);
                    }
                }
                Operator::Closed(C::Graph { selector, name, .. })
                    if !self.issuer_slot(Some(*name)) =>
                {
                    mark_graph(&mut output, selector);
                }
                Operator::Closed(C::Scan {
                    pattern,
                    credential,
                    ..
                }) if self.issuer_slot(*credential) && self.admits_issuer(&pattern[1]) => {
                    mark_graph(&mut output, &pattern[0]);
                }
                Operator::Closed(C::PathNegated {
                    ends,
                    excluded,
                    scope,
                }) => {
                    if self.issuer_slot(scope.map(|(_, slot)| slot))
                        && !excluded
                            .iter()
                            .any(|&p| self.iri_parameter(p, VERIFIED_ISSUER))
                    {
                        mark_graph(&mut output, &ends[0]);
                    }
                }
                Operator::Closed(C::PathReach {
                    edges,
                    seed,
                    origins,
                    quantifier,
                    scope,
                }) => {
                    let vars = &node.output.variables;
                    let mut start = get(*edges, vars[0]);
                    let mut end = get(*edges, vars[1]);
                    if *quantifier != PathQuantifier::OneOrMore {
                        // Zero steps copy the seed or midpoint into both
                        // columns, or range over all subject/object nodes.
                        let identity = if let Some(p) = seed {
                            self.constant_source(*p)
                        } else if let Some((id, c)) = origins {
                            column(*id, *c as usize)
                        } else {
                            Source {
                                synthetic: self.issuer_slot(scope.map(|(_, slot)| slot)),
                                ..Source::default()
                            }
                        };
                        start.include(identity);
                        end.include(identity);
                    }
                    output.insert(vars[0], start);
                    output.insert(vars[1], end);
                }
                Operator::Closed(C::PathMatch { input, ends }) => {
                    for (c, slot) in ends.iter().enumerate() {
                        if let Slot::Variable(v) = slot {
                            output.entry(*v).or_default().include(column(*input, c));
                        }
                    }
                }
                Operator::Closed(C::Compute { input, bindings }) => {
                    let source = &sources[*input as usize];
                    let sizes = source
                        .iter()
                        .map(|(&v, s)| (v, s.limits(operand)))
                        .collect();
                    for (v, e) in bindings {
                        let mut src =
                            Source::computed(crate::lexical::derived(e, self, &sizes, operand)?)?;
                        e.visit_variables(&mut |v| src.synthetic |= get(*input, v).synthetic);
                        if e.lexical().is_some() {
                            src.orderable()?;
                        }
                        output.insert(*v, src);
                    }
                }
                Operator::Closed(C::Group {
                    input, aggregates, ..
                }) => {
                    for a in aggregates {
                        let operand = a.operand.map(|v| get(*input, v)).unwrap_or_default();
                        if a.lexical {
                            operand.orderable()?;
                        }
                        if a.total() {
                            // Totals have a fresh numeric datatype, never the
                            // operand's language or subtype. Exact sums retain
                            // at most the input scale.
                            let mut size = limits;
                            if a.lexical {
                                let input = operand.limits(limits).object;
                                size.object = crate::lexical::numeric_width(input);
                            }
                            output.insert(a.variable, Source::computed(size)?);
                        } else if matches!(
                            a.kind,
                            AggregateKind::Min | AggregateKind::Max | AggregateKind::Sample
                        ) {
                            output.insert(a.variable, operand);
                        } else {
                            output.insert(a.variable, Source::computed(limits)?);
                        }
                    }
                }
                Operator::Ordered { input, keys, .. } => {
                    read = base;
                    for col in keys.iter().filter_map(|k| k.column) {
                        read.include(column(*input, col));
                    }
                    read.orderable()?;
                    // The schema settles ties. No order reads a graph name.
                    for &v in &node.output.variables {
                        read.include(get(*input, v));
                    }
                }
                Operator::Concat {
                    input,
                    column: c,
                    separator,
                    ..
                } => {
                    read = base;
                    read.include(column(*input, *c));
                    let n = self.nodes[*input as usize].concat_capacity();
                    let [l, d, g] = read.widths;
                    // The circuit allocates n strides. The literal omits
                    // the last separator. Allow framing and word padding.
                    let framing = d + g + 13 + 30;
                    let size = l
                        .checked_add(separator.len())
                        .and_then(|stride| stride.checked_mul(n))
                        .filter(|&size| size <= u32::MAX as usize - framing)
                        .ok_or_else(|| Error::Capacity("GROUP_CONCAT lexical bytes".into()))?;
                    let result = *node.output.variables.last().expect("concat output");
                    output.insert(
                        result,
                        Source {
                            widths: [size - separator.len(), 0, 0],
                            concat: true,
                            ..Source::default()
                        },
                    );
                }
                _ => {}
            }
            let text = TextFilter::new(self, &node.operator, &sources);
            if let Some(site) = &text {
                read = base;
                for &operand in &site.operands {
                    match operand {
                        TextOperand::Column(c) => {
                            if c < self.nodes[site.input as usize].output.variables.len() {
                                read.include(column(site.input, c));
                            }
                        }
                        TextOperand::Parameter(p) => read.include(self.constant_source(p)),
                    }
                }
            }
            let sites = crate::reads_closed::sites(self, i, text.as_ref());
            if read.oversized {
                return Err(Error::Capacity("public lexical operand".into()));
            }
            output.retain(|var, _| node.output.variables.contains(var));
            // Include ordinary scan columns even when they need no wider
            // opening. A later UNION must still see that possible source.
            for &v in &node.output.variables {
                let src = output.entry(v).or_insert(base);
                src.other |= !src.concat;
            }
            let columns = node
                .output
                .variables
                .iter()
                .map(|v| output.get(v).copied().unwrap_or_default().limits(limits))
                .collect();
            let concatenated = output
                .iter()
                .filter_map(|(&v, source)| source.concat_only().then_some(v))
                .collect();
            let mixed_concat = output
                .iter()
                .filter_map(|(&v, source)| (source.concat && source.other).then_some(v))
                .collect();
            sources.push(output);
            reads.push(ReadShape {
                columns,
                concatenated,
                mixed_concat,
                widths: read.widths,
                text,
                sites,
            });
        }
        if disclosed {
            for key in &self.disclosure.order {
                let var = self.result_schema().variables[key.column];
                if let Some(src) = sources[self.result as usize].get(&var) {
                    src.orderable()?;
                }
            }
        }
        Ok(reads)
    }
}

/// The opening ABI and all consumers of a single operator's input columns.
pub(crate) struct ReadShape {
    pub widths: [usize; 3],
    pub text: Option<TextFilter>,
    pub columns: Vec<OpeningLimits>,
    pub concatenated: Vec<Var>,
    pub mixed_concat: Vec<Var>,
    pub sites: Vec<crate::reads_closed::ReadSite>,
}

impl ReadShape {
    pub(crate) fn operand(&self, column: usize) -> OpeningLimits {
        operand_limits(self.columns[column])
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum TextOperand {
    Column(usize),
    Parameter(ParameterId),
}

impl TextOperand {
    pub fn name(self, node: usize, index: usize) -> String {
        let prefix = match self {
            Self::Column(_) => "texts",
            Self::Parameter(_) => "reference",
        };
        format!("{prefix}_{node}_{index}")
    }
}

// Boolean results carry the expression error bit up to the FILTER boundary.
// Keep unrelated leaves in the ordinary expression VM with its own reads.
pub(crate) enum TextStep {
    Compare(Compare, usize, usize),
    Ordinary(Box<Predicate>),
    Not(usize),
    And(usize, usize),
    Or(usize, usize),
}

pub(crate) struct TextFilter {
    pub input: NodeId,
    pub operands: Vec<TextOperand>,
    pub steps: Vec<TextStep>,
}

impl TextFilter {
    fn new(plan: &Plan, op: &Operator, columns: &[Columns]) -> Option<Self> {
        let (input, predicate) = match op {
            Operator::Filter(input, expr) => (*input, Predicate::Expression(expr.clone())),
            Operator::Closed(C::Filter {
                input,
                predicate,
                context: None,
            }) => (*input, predicate.clone()),
            _ => return None,
        };
        let source = &columns[input as usize];
        if !source.values().any(Source::concat_only) {
            return None;
        }
        let mut filter = Self {
            input,
            operands: Vec::new(),
            steps: Vec::new(),
        };
        filter.visit(
            predicate,
            source,
            &plan.nodes[input as usize].output.variables,
        );
        (!filter.operands.is_empty()).then_some(filter)
    }

    fn operand(&mut self, slot: &Slot, vars: &[Var]) -> usize {
        let operand = match slot {
            Slot::Variable(v) => TextOperand::Column(
                vars.iter()
                    .position(|x| v == x)
                    .unwrap_or(vars.len().max(1)),
            ),
            Slot::Parameter(id) => TextOperand::Parameter(*id),
        };
        if let Some(id) = self.operands.iter().position(|x| *x == operand) {
            return id;
        }
        self.operands.push(operand);
        self.operands.len() - 1
    }

    fn visit(&mut self, p: Predicate, source: &Columns, vars: &[Var]) -> usize {
        use Predicate as P;
        use TextStep as S;
        let child = |expr| Box::new(P::Expression(expr));
        let p = match p {
            P::Expression(Expr::Not(a)) => P::Not(child(*a)),
            P::Expression(Expr::And(a, b)) => P::And(child(*a), child(*b)),
            P::Expression(Expr::Or(a, b)) => P::Or(child(*a), child(*b)),
            p => p,
        };
        let step = match p {
            P::Not(a) => S::Not(self.visit(*a, source, vars)),
            P::And(a, b) => S::And(self.visit(*a, source, vars), self.visit(*b, source, vars)),
            P::Or(a, b) => S::Or(self.visit(*a, source, vars), self.visit(*b, source, vars)),
            p => {
                let derived = |slot: &Slot| matches!(slot, Slot::Variable(v) if source.get(v).is_some_and(Source::concat_only));
                let comparison = match &p {
                    P::Expression(Expr::Compare(cmp, a, b)) if *cmp != Compare::Equal => {
                        match (&**a, &**b) {
                            (Expr::Term(x), Expr::Term(y)) if derived(x) || derived(y) => Some(
                                S::Compare(*cmp, self.operand(x, vars), self.operand(y, vars)),
                            ),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                comparison.unwrap_or_else(|| S::Ordinary(Box::new(p)))
            }
        };
        self.steps.push(step);
        self.steps.len() - 1
    }
}
