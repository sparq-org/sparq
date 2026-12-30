//! Flat FILTER/BIND programs. Lower after column resolution and the optional
//! id rewrite, once per operator. The program borrows its constants from that
//! resolution, so neither ids nor captured EXISTS terms outlive their scope.

use super::*;
use spargebra::algebra::Function;
use CompiledExpr as C;

// Each subexpression writes its first slot and may clobber higher slots.
// Siblings therefore reuse registers. Decline wide expressions at compile
// time to keep the per-row scratch bounded and local to each worker.
const SLOTS: usize = 8;

pub(super) enum Scalar<'a> {
    Tree(&'a C),
    Flat(Program<'a>),
}

pub(super) struct Program<'a> {
    code: Vec<(usize, Op<'a>)>,
}

enum Op<'a> {
    Column(usize),
    Bound(usize),
    Unbound,
    Error,
    Bool(bool),
    Captured(&'a Term),
    Iri(&'a oxrdf::NamedNode),
    Literal(&'a Literal),
    Exists(&'a GraphPattern),
    /// The flag: the second argument, the pattern of REGEX and REPLACE, is a constant.
    Call(&'a Function, usize, bool),
    SameTerm,
    Compare(CmpOp),
    // Only two leaves. Reuse the numeric cache, exact decimal tie check
    // and temporal comparison without walking any operand subtree.
    CachedCompare(CmpOp, &'a C, &'a C),
    #[cfg(feature = "id-filter-fastpath")]
    IdEq(&'a IdOperand, &'a IdOperand),
    Binary(ArithOp),
    Plus,
    Minus,
    Not,
    ShortCircuit {
        decisive: bool,
        end: usize,
    },
    Logical {
        or: bool,
    },
    Branch {
        otherwise: usize,
        end: usize,
    },
    Jump(usize),
    Coalesce(usize),
    InItem(usize),
    IriIn {
        col: usize,
        iris: Vec<(Id, &'a oxrdf::NamedNode)>,
    },
    /// A long list decides most values without the operations up to `end`.
    Listed {
        col: usize,
        items: &'a ConstantList,
        end: usize,
    },
    PlainTest {
        col: usize,
        function: &'a Function,
        pattern: &'a str,
        end: usize,
    },
}

pub(super) fn compile<'a>(graph: &Graph, expr: &'a C, rows: usize) -> Scalar<'a> {
    // A singleton cannot amortize lowering. Capacity modes must observe
    // exactly the tree evaluator's validation order, even for constants.
    if rows < 2 || budget::evaluation_capacity_active() {
        return Scalar::Tree(expr);
    }
    #[cfg(test)]
    if tests::DISABLED.get() {
        return Scalar::Tree(expr);
    }
    let mut program = Program { code: Vec::new() };
    if program.emit(graph, expr, 0).is_some() {
        #[cfg(test)]
        tests::COMPILES.set(tests::COMPILES.get() + 1);
        Scalar::Flat(program)
    } else {
        Scalar::Tree(expr)
    }
}

impl<'a> Program<'a> {
    fn push(&mut self, dst: usize, op: Op<'a>) -> usize {
        let pos = self.code.len();
        self.code.push((dst, op));
        pos
    }

    fn emit(&mut self, graph: &Graph, expr: &'a C, dst: usize) -> Option<()> {
        if dst >= SLOTS {
            return None;
        }
        use C::*;
        let op = match expr {
            Var(Some(c)) => Op::Column(*c),
            Var(None) => Op::Unbound,
            BoundCol(Some(c)) => Op::Bound(*c),
            BoundCol(None) => Op::Bool(false),
            CapturedBound => Op::Bool(true),
            Captured(t) => Op::Captured(t),
            NamedNode(n) => Op::Iri(n),
            Literal(l, _) => Op::Literal(l),
            Exists(pattern) => Op::Exists(pattern),
            #[cfg(feature = "id-filter-fastpath")]
            IdEqNonLit(a, b) => Op::IdEq(a, b),
            Not(a) | UnaryPlus(a) | UnaryMinus(a) => {
                self.emit(graph, a, dst)?;
                match expr {
                    Not(_) => Op::Not,
                    UnaryPlus(_) => Op::Plus,
                    _ => Op::Minus,
                }
            }
            SameTerm(a, b) | Add(a, b) | Subtract(a, b) | Multiply(a, b) | Divide(a, b) => {
                self.emit(graph, a, dst)?;
                self.emit(graph, b, dst + 1)?;
                match expr {
                    SameTerm(..) => Op::SameTerm,
                    Add(..) => Op::Binary(ArithOp::Add),
                    Subtract(..) => Op::Binary(ArithOp::Sub),
                    Multiply(..) => Op::Binary(ArithOp::Mul),
                    _ => Op::Binary(ArithOp::Div),
                }
            }
            Equal(a, b) | Greater(a, b) | GreaterOrEqual(a, b) | Less(a, b) | LessOrEqual(a, b) => {
                let cmp = match expr {
                    Equal(..) => CmpOp::Eq,
                    Greater(..) => CmpOp::Gt,
                    GreaterOrEqual(..) => CmpOp::Ge,
                    Less(..) => CmpOp::Lt,
                    _ => CmpOp::Le,
                };
                let cached = |e: &C| matches!(e, Var(_) | Literal(..) | Captured(_));
                // Arithmetic comparisons have an additional pre-evaluation
                // decimal path (also through unary signs). Keep that path intact.
                let arithmetic =
                    |e: &C| matches!(e, UnaryPlus(_) | UnaryMinus(_)) || compiled_expr_has_arith(e);
                if arithmetic(a) || arithmetic(b) {
                    return None;
                }
                if cached(a) && cached(b) {
                    Op::CachedCompare(cmp, a, b)
                } else {
                    self.emit(graph, a, dst)?;
                    self.emit(graph, b, dst + 1)?;
                    Op::Compare(cmp)
                }
            }
            And(a, b) | Or(a, b) => {
                let or = matches!(expr, Or(..));
                self.emit(graph, a, dst)?;
                let branch = self.push(dst, Op::Jump(0));
                self.emit(graph, b, dst + 1)?;
                self.push(dst, Op::Logical { or });
                self.code[branch].1 = Op::ShortCircuit {
                    decisive: or,
                    end: self.code.len(),
                };
                return Some(());
            }
            If(cond, yes, no) => {
                self.emit(graph, cond, dst)?;
                let branch = self.push(dst, Op::Jump(0));
                self.emit(graph, yes, dst)?;
                let jump = self.push(dst, Op::Jump(0));
                self.emit(graph, no, dst)?;
                let end = self.code.len();
                self.code[branch].1 = Op::Branch {
                    otherwise: jump + 1,
                    end,
                };
                self.code[jump].1 = Op::Jump(end);
                return Some(());
            }
            Coalesce(args) => {
                let mut jumps = SmallVec::<[usize; 4]>::new();
                for arg in args {
                    self.emit(graph, arg, dst)?;
                    jumps.push(self.push(dst, Op::Jump(0)));
                }
                self.push(dst, Op::Error);
                for jump in jumps {
                    self.code[jump].1 = Op::Coalesce(self.code.len());
                }
                return Some(());
            }
            In(needle, items) => {
                // A non-empty list of constant IRIs compares by identity even
                // for literal needles. Keep the names too for query-local ids.
                let mut indexed = None;
                if let Var(Some(col)) = needle.as_ref() {
                    if items.is_indexed() {
                        indexed = Some((self.push(dst, Op::Jump(0)), *col));
                    } else if !items.is_empty() && items.iter().all(|e| matches!(e, NamedNode(_))) {
                        let iris = items
                            .iter()
                            .map(|e| {
                                let NamedNode(n) = e else { unreachable!() };
                                (graph.id_of(&Term::NamedNode(n.clone())).unwrap_or(NO_ID), n)
                            })
                            .collect();
                        self.push(dst, Op::IriIn { col: *col, iris });
                        return Some(());
                    }
                }
                self.emit(graph, needle, dst + 1)?;
                self.push(dst, Op::Bool(false));
                let mut jumps = SmallVec::<[usize; 4]>::new();
                for item in items.iter() {
                    self.emit(graph, item, dst + 2)?;
                    jumps.push(self.push(dst, Op::Jump(0)));
                }
                let end = self.code.len();
                for jump in jumps {
                    self.code[jump].1 = Op::InItem(end);
                }
                if let Some((jump, col)) = indexed {
                    self.code[jump].1 = Op::Listed { col, items, end };
                }
                return Some(());
            }
            FunctionCall(f, args) => return self.emit_call(graph, f, args, dst),
        };
        self.push(dst, op);
        Some(())
    }

    fn emit_call(
        &mut self,
        graph: &Graph,
        f: &'a Function,
        args: &'a [C],
        dst: usize,
    ) -> Option<()> {
        if !eager_args_safe(f, args) {
            return None;
        }
        let probe = match args {
            [C::Var(Some(col)), C::Literal(l, _)]
                if l.datatype() == xsd::STRING
                    && (matches!(
                        f,
                        Function::Contains | Function::StrStarts | Function::StrEnds
                    ) || cfg!(feature = "regex") && matches!(f, Function::Regex)) =>
            {
                Some((self.push(dst, Op::Jump(0)), *col, l.value()))
            }
            _ => None,
        };
        for (i, arg) in args.iter().enumerate() {
            self.emit(graph, arg, dst + i)?;
        }
        self.push(dst, Op::Call(f, args.len(), matches!(args.get(1), Some(C::Literal(..)))));
        if let Some((jump, col, pattern)) = probe {
            self.code[jump].1 = Op::PlainTest {
                col,
                function: f,
                pattern,
                end: self.code.len(),
            };
        }
        Some(())
    }
}

// Keep this in sync with eval_function_inner. The first `strict` arguments
// are always requested. Only leaf loads can be moved ahead of a lazy call,
// and only because compilation already declined capacity checks.
fn eager_args_safe(f: &Function, args: &[C]) -> bool {
    use Function as F;
    use C::*;
    let strict = match f {
        F::Custom(_) => args.len(),
        #[cfg(all(not(target_os = "zkvm"), any(not(target_arch = "wasm32"), feature = "wasm-volatile-builtins")))]
        F::Now | F::Rand | F::Uuid | F::StrUuid => 0,
        F::Md5 | F::Sha1 | F::Sha256 | F::Sha384 | F::Sha512 if cfg!(feature = "digest") => 1,
        F::Str | F::Lang | F::Datatype | F::Iri | F::BNode => 1,
        F::Abs | F::Ceil | F::Floor | F::Round => 1,
        F::Concat | F::SubStr | F::StrLen | F::UCase | F::LCase | F::EncodeForUri => 1,
        F::Year | F::Month | F::Day | F::Hours | F::Minutes | F::Seconds | F::Timezone | F::Tz => 1,
        F::IsIri | F::IsBlank | F::IsLiteral | F::IsNumeric => 1,
        F::Triple | F::Subject | F::Predicate | F::Object | F::IsTriple => 1,
        F::LangDir | F::HasLang | F::HasLangDir => 1,
        F::Regex if cfg!(feature = "regex") => 2,
        F::Contains | F::StrStarts | F::StrEnds | F::StrBefore | F::StrAfter => 2,
        F::StrDt | F::StrLang | F::LangMatches => 2,
        F::Replace if cfg!(feature = "regex") => 3,
        F::StrLangDir => 3,
        // Parser features can add variants (e.g. ADJUST) that the tree
        // evaluator rejects before requesting even the first argument.
        _ => return false,
    };
    args.iter().skip(strict).all(|arg| {
        matches!(
            arg,
            Var(_) | BoundCol(_) | Captured(_) | CapturedBound | NamedNode(_) | Literal(..)
        )
    })
}

/// A stored or constant term, whose text counts as rows if it is long.
fn term_value(term: Term) -> Result<Value, String> {
    budget::check_text(computed_strings::term_bytes(&term))?;
    Ok(Value::Term(term))
}

pub(super) fn eval_scalar(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    row: &[Id],
    scalar: &Scalar<'_>,
) -> Result<Value, String> {
    let program = match scalar {
        Scalar::Tree(expr) => return eval_compiled(graph, local, b, row, expr),
        Scalar::Flat(program) => program,
    };
    #[cfg(test)]
    tests::RUNS.set(tests::RUNS.get() + 1);

    let mut values = [const { Value::Unbound }; SLOTS];
    let mut pc = 0;
    let ebv = |v: &Value| ebv3(v, local.ebv_semantics);
    while let Some(&(dst, ref op)) = program.code.get(pc) {
        pc += 1;
        values[dst] = match *op {
            Op::Column(col) => match term_of(graph, local, row[col]) {
                Some(term) => term_value(term)?,
                None => Value::Unbound,
            },
            Op::Bound(col) => Value::Bool(row[col] != NO_ID),
            Op::Unbound => Value::Unbound,
            Op::Error => Value::Error,
            Op::Bool(b) => Value::Bool(b),
            Op::Captured(t) => term_value(t.clone())?,
            Op::Iri(n) => Value::Term(Term::NamedNode(n.clone())),
            Op::Literal(l) => term_value(Term::Literal(l.clone()))?,
            Op::Exists(pattern) => Value::Bool(eval_exists(graph, local, b, row, pattern)?),
            Op::Call(f, n, written) => {
                // Builtins request each argument at most once. Move it out
                // through the existing shared evaluator's Fn callback.
                let args = std::cell::Cell::from_mut(&mut values[dst..dst + n]).as_slice_of_cells();
                eval_function_inner(graph, local, b, f, n, written, |i| Ok(args[i].replace(Value::Unbound)))?
            }
            Op::SameTerm => same_term_value(&values[dst], &values[dst + 1]),
            Op::Compare(CmpOp::Eq) => {
                values_equal(&values[dst], &values[dst + 1]).map_or(Value::Error, Value::Bool)
            }
            Op::Compare(cmp) => {
                relational_value(&values[dst], &values[dst + 1], false, |o| cmp.eval(o))
            }
            Op::CachedCompare(CmpOp::Eq, a, c) => equal_compiled(graph, local, b, row, a, c)?,
            Op::CachedCompare(cmp, a, c) => {
                cmp_compiled(graph, local, b, row, a, c, |o| cmp.eval(o))?
            }
            #[cfg(feature = "id-filter-fastpath")]
            Op::IdEq(a, c) => equal_idfast(graph, row, a, c),
            Op::Binary(op) => as_numeric(&values[dst])
                .zip(as_numeric(&values[dst + 1]))
                .and_then(|(a, b)| numeric_capacity::binop(a, b, op))
                .map_or(Value::Error, Value::Num),
            Op::Plus => unary_plus(std::mem::replace(&mut values[dst], Value::Unbound)),
            Op::Minus => as_numeric(&values[dst])
                .and_then(|n| numeric_capacity::unary(n, Num::neg))
                .map_or(Value::Error, Value::Num),
            Op::Not => ebv(&values[dst]).map_or(Value::Error, |v| Value::Bool(!v)),
            Op::ShortCircuit { decisive, end } => {
                let left = ebv(&values[dst]);
                if left == Some(decisive) {
                    pc = end;
                }
                left.map_or(Value::Error, Value::Bool)
            }
            Op::Logical { or } => {
                let (left, right) = (ebv(&values[dst]), ebv(&values[dst + 1]));
                if or {
                    or3(left, right)
                } else {
                    and3(left, right)
                }
            }
            Op::Branch { otherwise, end } => match ebv(&values[dst]) {
                Some(true) => continue,
                Some(false) => {
                    pc = otherwise;
                    continue;
                }
                None => {
                    pc = end;
                    Value::Error
                }
            },
            Op::Jump(end) => {
                pc = end;
                continue;
            }
            Op::Coalesce(end) => {
                if !matches!(values[dst], Value::Error | Value::Unbound) {
                    pc = end;
                }
                continue;
            }
            // Remember errors until a match overrides them. Evaluate the
            // needle only once, even if it's a volatile expression.
            Op::InItem(end) => {
                budget::check_text(computed_strings::value_bytes(&values[dst + 1]))?;
                match values_equal(&values[dst + 1], &values[dst + 2]) {
                    Some(true) => {
                        pc = end;
                        Value::Bool(true)
                    }
                    Some(false) => continue,
                    None => Value::Error,
                }
            }
            Op::Listed { col, items, end } => match items.find(graph, local, row[col]) {
                Some(found) => {
                    pc = end;
                    found
                }
                None => continue,
            },
            Op::IriIn { col, ref iris } => {
                let id = row[col];
                if id == NO_ID {
                    Value::Error
                } else if is_local(id) {
                    Value::Bool(
                        matches!(local.term(id), Term::NamedNode(n) if iris.iter().any(|(_, iri)| *iri == n)),
                    )
                } else {
                    #[cfg(test)]
                    tests::record_dictionary_probe();
                    Value::Bool(iris.iter().any(|(key, _)| *key == id))
                }
            }
            Op::PlainTest {
                col,
                function,
                pattern,
                end,
            } => {
                let id = row[col];
                if id == NO_ID || is_local(id) {
                    continue;
                }
                let Some(text) = graph.dict().plain_string_value(id) else {
                    continue;
                };
                // Once the query must stop, the operations that follow fail.
                if budget::stop_after_text(text.len()) {
                    continue;
                }
                #[cfg(test)]
                tests::record_dictionary_probe();
                pc = end;
                match function {
                    Function::Contains => Value::Bool(text.contains(pattern)),
                    Function::StrStarts => Value::Bool(text.starts_with(pattern)),
                    Function::StrEnds => Value::Bool(text.ends_with(pattern)),
                    #[cfg(feature = "regex")]
                    Function::Regex => regex_cache::get(pattern, "", true)
                        .map_or(Value::Error, |re| Value::Bool(re.is_match(text))),
                    _ => unreachable!(),
                }
            }
        };
    }
    let [result, ..] = values;
    Ok(result)
}

#[cfg(test)]
mod tests;
