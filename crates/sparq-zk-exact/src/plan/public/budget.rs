//! Bound the native evaluation of a closed SELECT before preparing it.
//! Each unary operator has at most its input cardinality, except a
//! keyless group. Keep at least one evaluation for constant expressions.
use super::*;
use spargebra::term::GroundTerm;

// Numeric canonicalization can print a finite double in plain decimal.
const NUMBER: usize = 384;

#[derive(Clone, Copy, Default)]
struct Size {
    lexical: usize,
    annotation: usize,
}

fn bytes(lexical: usize) -> Size {
    Size {
        lexical,
        annotation: 0,
    }
}

fn literal(value: &oxrdf::Literal) -> Size {
    Size {
        lexical: value.value().len(),
        annotation: value
            .language()
            .map_or_else(|| value.datatype().as_str().len(), str::len),
    }
}

impl Size {
    fn widest(self, other: Self) -> Self {
        Self {
            lexical: self.lexical.max(other.lexical),
            annotation: self.annotation.max(other.annotation),
        }
    }
}

#[derive(Default)]
pub(in crate::plan) struct Budget {
    pub(in crate::plan) legacy: bool,
    selection: bool,
    base: usize,
    peak: usize,
    work: usize,
    vars: BTreeMap<Variable, Size>,
}

impl Budget {
    pub(super) fn measure(pattern: &G, base: usize) -> Self {
        let mut b = Self {
            base,
            ..Self::default()
        };
        b.node(pattern);
        b
    }

    pub(super) fn check(self, compiler: &mut Compiler) -> Result<()> {
        compiler.requires_selection |= self.selection;
        compiler
            .report
            .check("public intermediate bytes", self.peak, MAX_QUERY_BYTES)?;
        compiler.charge(self.work)
    }

    fn charge(&mut self, size: Size, rows: usize) -> Size {
        // Built-in datatype IRIs have fixed storage. Charge variable
        // annotations too, including a computed language tag or datatype.
        let n = size
            .lexical
            .saturating_add(size.annotation.saturating_sub(64));
        self.peak = self.peak.max(size.lexical).max(size.annotation);
        self.work = self.work.saturating_add(n.max(1).saturating_mul(rows));
        size
    }

    // Called only on the grammar accepted by closed and pure.
    fn node(&mut self, g: &G) -> usize {
        match g {
            G::Bgp { .. } => 1,
            G::Values {
                variables,
                bindings,
            } => {
                for row in bindings {
                    for (v, t) in variables.iter().zip(row) {
                        let size = match t {
                            Some(GroundTerm::Literal(l)) => literal(l),
                            Some(GroundTerm::NamedNode(n)) => bytes(n.as_str().len()),
                            Some(t @ GroundTerm::Triple(_)) => bytes(t.to_string().len()),
                            None => bytes(0),
                        };
                        self.charge(size, 1);
                        let slot = self.vars.entry(v.clone()).or_default();
                        *slot = slot.widest(size);
                    }
                }
                bindings.len().max(1)
            }
            G::Project { inner, variables } => {
                let rows = self.node(inner);
                self.vars.retain(|v, _| variables.contains(v));
                rows
            }
            G::Extend {
                inner,
                variable,
                expression,
            } => {
                let rows = self.node(inner);
                let size = self.expr(expression, rows);
                self.vars.insert(variable.clone(), size);
                rows
            }
            G::Filter { inner, expr } => {
                let rows = self.node(inner);
                self.expr(expr, rows);
                rows
            }
            G::Distinct { inner } => self.node(inner),
            G::Group {
                inner,
                variables,
                aggregates,
            } => {
                self.selection = true;
                let rows = self.node(inner);
                let groups = if variables.is_empty() { 1 } else { rows };
                let mut outputs = BTreeMap::new();
                for (v, a) in aggregates {
                    let size = match a {
                        A::CountSolutions { .. } => bytes(3),
                        A::FunctionCall { name, expr, .. } => {
                            let input = self.expr(expr, rows);
                            match name {
                                F::Count => bytes(3),
                                F::Min | F::Max => input,
                                F::Sum | F::Avg => bytes(NUMBER),
                                _ => bytes(usize::MAX),
                            }
                        }
                    };
                    outputs.insert(v.clone(), self.charge(size, groups));
                }
                self.vars.retain(|v, _| variables.contains(v));
                self.vars.extend(outputs);
                groups
            }
            _ => {
                self.peak = usize::MAX;
                1
            }
        }
    }

    fn expr(&mut self, e: &E, rows: usize) -> Size {
        use E::*;
        self.selection |= matches!(e, Not(_) | If(..) | And(..) | Or(..));
        let size = match e {
            Variable(v) => self.vars.get(v).copied().unwrap_or_default(),
            NamedNode(n) => bytes(n.as_str().len()),
            Literal(l) => literal(l),
            Bound(_) => bytes(5),
            Not(a) => {
                self.expr(a, rows);
                bytes(5)
            }
            And(a, b)
            | Or(a, b)
            | Equal(a, b)
            | SameTerm(a, b)
            | Greater(a, b)
            | GreaterOrEqual(a, b)
            | Less(a, b)
            | LessOrEqual(a, b) => {
                self.expr(a, rows);
                self.expr(b, rows);
                bytes(5)
            }
            In(a, xs) => {
                self.expr(a, rows);
                for x in xs {
                    self.expr(x, rows);
                }
                bytes(5)
            }
            Add(a, b) | Subtract(a, b) | Multiply(a, b) | Divide(a, b) => {
                self.expr(a, rows);
                self.expr(b, rows);
                bytes(NUMBER)
            }
            UnaryPlus(a) | UnaryMinus(a) => self.expr(a, rows).widest(bytes(NUMBER)),
            If(a, b, c) => {
                self.expr(a, rows);
                self.expr(b, rows).widest(self.expr(c, rows))
            }
            Coalesce(xs) => xs
                .iter()
                .map(|x| self.expr(x, rows))
                .fold(Size::default(), Size::widest),
            FunctionCall(f, args) => self.call(f, args, rows),
            Exists(_) => bytes(usize::MAX),
        };
        self.charge(size, rows)
    }

    fn call(&mut self, f: &Function, args: &[E], rows: usize) -> Size {
        use Function::*;
        let sizes = args.iter().map(|x| self.expr(x, rows)).collect::<Vec<_>>();
        let first = sizes.first().copied().unwrap_or_default();
        let expand = |factor| Size {
            lexical: first.lexical.saturating_mul(factor),
            ..first
        };
        match f {
            Replace => {
                // Before general patterns were supported only alphanumeric
                // substitutions could fold. Keep ordinary templates for the
                // remaining literal byte substitutions wherever they fit.
                self.legacy |= args.len() == 3
                    && matches!(text::plain(&args[1]), Some(" " | "-" | "_"))
                    && sizes[2].lexical == 1;
                // Each match consumes at least one byte. The grammar
                // excludes backreferences and all replacement escapes.
                expand(sizes[2].lexical.max(1))
            }
            Regex | LangMatches | Contains | StrStarts | StrEnds | IsIri | IsBlank | IsLiteral
            | IsNumeric => bytes(5),
            Str | StrBefore | StrAfter | SubStr => first,
            StrLen => bytes(5),
            Lang | Datatype => bytes(first.annotation.max(64)),
            StrLang | StrDt => Size {
                lexical: first.lexical,
                annotation: sizes[1].lexical,
            },
            Concat => sizes.into_iter().fold(Size::default(), |a, b| Size {
                lexical: a.lexical.saturating_add(b.lexical),
                annotation: a.annotation.max(b.annotation),
            }),
            // At most three Unicode scalars per input scalar, each up to
            // four bytes. Percent encoding uses three bytes per input byte.
            UCase | LCase => expand(12),
            EncodeForUri => expand(3),
            Iri => bytes(first.lexical.saturating_add(self.base).saturating_add(1)),
            Sha256 => bytes(64),
            Sha384 => bytes(96),
            Sha512 => bytes(128),
            Abs | Ceil | Floor | Round | Year | Month | Day | Hours | Minutes | Seconds
            | Timezone | Tz | Custom(_) => first.widest(bytes(NUMBER)),
            _ => bytes(usize::MAX),
        }
    }
}
