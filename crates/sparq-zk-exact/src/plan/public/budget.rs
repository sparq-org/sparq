//! Bound native evaluation of a closed SELECT or public suffix before preparing it.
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
    non_ascii: bool,
    // A decimal can have a small mantissa and arbitrarily many fractional
    // digits. Keep the scale independent of the floating-point width.
    scale: usize,
}

fn bytes(lexical: usize) -> Size {
    Size {
        lexical,
        non_ascii: lexical != 0,
        ..Size::default()
    }
}

fn number(scale: usize) -> Size {
    // A signed i128 mantissa fits NUMBER including punctuation. When the
    // fraction is longer than the mantissa, allow "-0." and all its zeros.
    Size {
        scale,
        ..bytes(NUMBER.max(scale.saturating_add(3)))
    }
}

fn literal(value: &oxrdf::Literal) -> Size {
    Size {
        lexical: value.value().len(),
        non_ascii: !value.value().is_ascii(),
        scale: if value.datatype() == oxrdf::vocab::xsd::DECIMAL {
            value.value().split_once('.').map_or(0, |(_, f)| f.len())
        } else {
            0
        },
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
            non_ascii: self.non_ascii || other.non_ascii,
            scale: self.scale.max(other.scale),
        }
    }
}

#[derive(Default)]
pub(in crate::plan) struct Budget {
    pub(super) ordinary: bool,
    pub(super) keyed: bool,
    pub(super) selection: bool,
    // Some development templates folded the whole FILTER while others
    // lowered the live arm. Do not reuse either shape in that case.
    pub(super) skipped_pattern: bool,
    expanded_patterns: usize,
    base: usize,
    peak: usize,
    work: usize,
    vars: BTreeMap<Variable, Size>,
    input_rows: Option<usize>,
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

    // Before wallet access the VALUES leaf stands for every possible
    // released input. Use the same expression accounting as for real rows.
    pub(super) fn tail(
        template: &Query,
        rows: usize,
        inputs: impl Iterator<Item = (Variable, bounds::Column)>,
    ) -> Self {
        let Query::Select {
            pattern, base_iri, ..
        } = template
        else {
            unreachable!()
        };
        let rows = rows.max(1);
        let mut b = Self {
            base: base_iri.as_ref().map_or(0, |iri| iri.as_str().len()),
            input_rows: Some(rows),
            ..Self::default()
        };
        b.charge(bytes(3), rows); // ordinal
        for (v, input) in inputs {
            let size = b.charge(
                Size {
                    lexical: input.bytes,
                    annotation: input.annotation,
                    non_ascii: input.unicode,
                    scale: input.scale,
                },
                rows,
            );
            b.vars.insert(v, size);
        }
        b.node(pattern);
        b
    }

    pub(super) fn encoded_cell(&self, v: &Variable) -> usize {
        let size = self.vars[v];
        128 + 6 * (size.lexical + size.annotation)
    }

    pub(super) fn check(&self, report: &mut ResourceReport) -> Result<()> {
        report.check("public intermediate bytes", self.peak, MAX_QUERY_BYTES)?;
        report.work = report.work.saturating_add(self.work);
        report.check("work", report.work, 100_000)?;
        Ok(())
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
                if let Some(rows) = self.input_rows {
                    return rows;
                }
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
                self.test(expr, rows);
                rows
            }
            G::OrderBy { inner, expression } => {
                let rows = self.node(inner);
                for key in expression {
                    let (OrderExpression::Asc(e) | OrderExpression::Desc(e)) = key;
                    self.expr(e, rows);
                }
                rows
            }
            G::Distinct { inner } => self.node(inner),
            G::Group {
                inner,
                variables,
                aggregates,
            } => {
                self.keyed |= !variables.is_empty();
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
                                F::Sum => number(input.scale),
                                F::Avg => number(input.scale.max(18)),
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

    // FILTER uses tests. In a value position AND/OR themselves require
    // selection. Inspect even skipped branches for cost and compatibility.
    fn test(&mut self, e: &E, rows: usize) {
        if let E::And(a, b) | E::Or(a, b) = e {
            self.test(a, rows);
            let before = self.selection;
            let patterns = self.expanded_patterns;
            self.test(b, rows);
            if boolean_literal(a) == Some(matches!(e, E::Or(..))) {
                self.selection = before;
                self.skipped_pattern |= patterns != self.expanded_patterns;
            }
            self.charge(bytes(5), rows);
        } else {
            self.expr(e, rows);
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
                let left = self.expr(a, rows).scale;
                let right = self.expr(b, rows).scale;
                number(match e {
                    Multiply(..) => left.saturating_add(right),
                    Divide(..) => 18, // Dec::checked_div
                    _ => left.max(right),
                })
            }
            UnaryPlus(a) | UnaryMinus(a) => {
                let input = self.expr(a, rows);
                input.widest(number(input.scale))
            }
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
        if matches!(f, Regex | Replace) && !text::original_fold(f, args) {
            self.expanded_patterns += 1;
            self.ordinary = true;
        }
        let expand = |factor| Size {
            lexical: first.lexical.saturating_mul(factor),
            ..first
        };
        match f {
            Replace => {
                // Each match consumes at least one byte. The grammar
                // excludes backreferences and all replacement escapes.
                Size {
                    non_ascii: first.non_ascii || sizes[2].non_ascii,
                    ..expand(sizes[2].lexical.max(1))
                }
            }
            Regex | LangMatches | Contains | StrStarts | StrEnds | IsIri | IsBlank | IsLiteral
            | IsNumeric => bytes(5),
            Str | StrBefore | StrAfter | SubStr => first,
            StrLen => bytes(5),
            Lang | Datatype => bytes(first.annotation.max(64)),
            StrLang | StrDt => Size {
                lexical: first.lexical,
                non_ascii: first.non_ascii,
                annotation: sizes[1].lexical,
                scale: if *f == StrDt { first.lexical } else { 0 },
            },
            Concat => sizes.into_iter().fold(Size::default(), |a, b| Size {
                lexical: a.lexical.saturating_add(b.lexical),
                non_ascii: a.non_ascii || b.non_ascii,
                annotation: a.annotation.max(b.annotation),
                scale: 0,
            }),
            // ASCII maps to one byte. Each other input scalar takes at least
            // two bytes and maps to at most three four-byte scalars.
            UCase | LCase => expand(if first.non_ascii { 6 } else { 1 }),
            EncodeForUri => expand(3),
            Iri => bytes(first.lexical.saturating_add(self.base).saturating_add(1)),
            Sha256 => bytes(64),
            Sha384 => bytes(96),
            Sha512 => bytes(128),
            Abs => first.widest(number(first.scale)),
            Seconds => number(first.lexical),
            // String casts can preserve every fractional digit. A float
            // converted to decimal can expand even a short exponent.
            Custom(dt) if dt.as_str() == oxrdf::vocab::xsd::DECIMAL.as_str() => {
                number(first.lexical.max(NUMBER))
            }
            Ceil | Floor | Round | Year | Month | Day | Hours | Minutes | Timezone | Tz
            | Custom(_) => first.widest(bytes(NUMBER)),
            _ => bytes(usize::MAX),
        }
    }
}
