//! Arithmetic and comparisons on small integers, a block of rows at a time.
//!
//! The ID of a small `xsd:integer` holds its value (`dict::is_inline`), so an expression over
//! such columns needs no terms: each operator runs over a block of values before the next one
//! starts. The program takes columns, integer constants, `+ - *`, comparisons, `&& || !` and
//! `IF`. Any other part makes the whole expression decline.
//!
//! A row stays undecided if any column that the expression reads holds something else there. The
//! caller evaluates those rows in the ordinary way, which knows about other numbers, errors and
//! unbound cells.
//!
//! No operator can overflow: a column's values have fixed bounds, so the bounds of every
//! result are known before the first row, and an expression that could leave `i64` declines.
use super::*;

/// A few blocks fit the first level cache together.
const BLOCK: usize = 256;

/// Preparing a program costs about as much as a few rows.
const MIN_ROWS: usize = 16;

/// It keeps the recursion shallow. Few expressions are longer.
const MAX_NODES: usize = 64;

const INLINE_MASK: Id = (1 << 30) - 1;

type Block = [i64; BLOCK];

#[derive(Clone, Copy)]
enum Op {
    Add,
    Subtract,
    Multiply,
    Less,
    LessOrEqual,
    Equal,
    And,
    Or,
}

/// Truth values are 0 and 1.
enum Node {
    Column(usize),
    Constant(i64),
    Binary(Op, Box<[Node; 2]>),
    If(Box<[Node; 3]>),
}

/// The least and the greatest value of a node, or that it is a truth value.
#[derive(Clone, Copy)]
enum Kind {
    Integer(i128, i128),
    Truth,
}

pub(super) struct Program {
    root: Node,
    /// How many finished operands wait at once while others are computed.
    waiting: usize,
}

struct Builder {
    nodes: usize,
    waiting: usize,
}

impl Builder {
    fn node(&mut self, e: &CompiledExpr, waiting: usize) -> Option<(Node, Kind)> {
        use CompiledExpr as C;
        self.nodes += 1;
        self.waiting = self.waiting.max(waiting);
        if self.nodes > MAX_NODES {
            return None;
        }
        let zero = || (Node::Constant(0), Kind::Integer(0, 0));
        Some(match e {
            C::Var(Some(col)) => (Node::Column(*col), Kind::Integer(0, INLINE_MASK.into())),
            C::Literal(l, _) => match numeric_capacity::operand(l)? {
                Num::Int(n) => (Node::Constant(n), Kind::Integer(n.into(), n.into())),
                _ => return None,
            },
            C::Add(a, b) => self.binary(Op::Add, a, b, waiting)?,
            C::Subtract(a, b) => self.binary(Op::Subtract, a, b, waiting)?,
            C::Multiply(a, b) => self.binary(Op::Multiply, a, b, waiting)?,
            C::Less(a, b) => self.binary(Op::Less, a, b, waiting)?,
            C::LessOrEqual(a, b) => self.binary(Op::LessOrEqual, a, b, waiting)?,
            C::Greater(a, b) => self.binary(Op::Less, b, a, waiting)?,
            C::GreaterOrEqual(a, b) => self.binary(Op::LessOrEqual, b, a, waiting)?,
            C::Equal(a, b) => self.binary(Op::Equal, a, b, waiting)?,
            C::And(a, b) => self.binary(Op::And, a, b, waiting)?,
            C::Or(a, b) => self.binary(Op::Or, a, b, waiting)?,
            C::UnaryPlus(a) => {
                let (a, kind) = self.node(a, waiting)?;
                let Kind::Integer(..) = kind else { return None };
                (a, kind)
            }
            C::UnaryMinus(a) => {
                let a = self.node(a, waiting + 1)?;
                combine(Op::Subtract, zero(), a)?
            }
            C::Not(a) => {
                let (a, Kind::Truth) = self.node(a, waiting)? else { return None };
                (Node::Binary(Op::Equal, Box::new([a, zero().0])), Kind::Truth)
            }
            C::If(test, then, other) => {
                let (test, Kind::Truth) = self.node(test, waiting)? else { return None };
                let (then, a) = self.node(then, waiting + 2)?;
                let (other, b) = self.node(other, waiting + 2)?;
                let kind = match (a, b) {
                    (Kind::Truth, Kind::Truth) => Kind::Truth,
                    (Kind::Integer(a, b), Kind::Integer(c, d)) => Kind::Integer(a.min(c), b.max(d)),
                    _ => return None,
                };
                (Node::If(Box::new([test, then, other])), kind)
            }
            _ => return None,
        })
    }

    fn binary(&mut self, op: Op, a: &CompiledExpr, b: &CompiledExpr, waiting: usize) -> Option<(Node, Kind)> {
        let a = self.node(a, waiting)?;
        let b = self.node(b, waiting + 1)?;
        combine(op, a, b)
    }
}

/// `None` if the operands don't fit the operator, or its result may not fit `i64`.
fn combine(op: Op, (a, left): (Node, Kind), (b, right): (Node, Kind)) -> Option<(Node, Kind)> {
    let kind = match (op, left, right) {
        (Op::And | Op::Or, Kind::Truth, Kind::Truth) => Kind::Truth,
        (Op::Less | Op::LessOrEqual | Op::Equal, Kind::Integer(..), Kind::Integer(..)) => Kind::Truth,
        (Op::Add | Op::Subtract | Op::Multiply, Kind::Integer(a, b), Kind::Integer(c, d)) => {
            let (least, greatest) = match op {
                Op::Add => (a + c, b + d),
                Op::Subtract => (a - d, b - c),
                _ => {
                    let corners = [a * c, a * d, b * c, b * d];
                    (corners.into_iter().min()?, corners.into_iter().max()?)
                }
            };
            i64::try_from(least).ok()?;
            i64::try_from(greatest).ok()?;
            Kind::Integer(least, greatest)
        }
        _ => return None,
    };
    Some((Node::Binary(op, Box::new([a, b])), kind))
}

fn program(e: &CompiledExpr, rows: usize) -> Option<(Program, Kind)> {
    // These modes look at every operand's term.
    if rows < MIN_ROWS || budget::full_comparison() || budget::evaluation_capacity_active() {
        return None;
    }
    // A lone column or constant has nothing to compute.
    if matches!(e, CompiledExpr::Var(_) | CompiledExpr::Literal(..)) {
        return None;
    }
    let mut builder = Builder { nodes: 0, waiting: 0 };
    let (root, kind) = builder.node(e, 0)?;
    Some((Program { root, waiting: builder.waiting }, kind))
}

/// Whether each row passes the filter `e`. `None` leaves the row to the ordinary evaluation,
/// and an empty list all of them.
pub(super) fn verdicts(e: &CompiledExpr, rows: &[Row], cost: usize) -> Result<Vec<Option<bool>>, String> {
    match program(e, rows.len()) {
        Some((program, Kind::Truth)) => program.column(rows, cost, None, |n| Some(n != 0)),
        _ => Ok(Vec::new()),
    }
}

/// The IDs of the values of `e`. `NO_ID` leaves the row to the ordinary evaluation, and an empty
/// list all of them.
pub(super) fn ids(e: &CompiledExpr, rows: &[Row], cost: usize) -> Result<Vec<Id>, String> {
    let id = |n| dict::inline_id_of_int(n).unwrap_or(NO_ID);
    match program(e, rows.len()) {
        Some((program, Kind::Integer(..))) => program.column(rows, cost, NO_ID, id),
        _ => Ok(Vec::new()),
    }
}

/// A program for an expression whose values are integers.
#[cfg(not(feature = "vectorized"))]
pub(super) fn numbers(e: &CompiledExpr, rows: usize) -> Option<Program> {
    program(e, rows).filter(|(_, kind)| matches!(kind, Kind::Integer(..))).map(|(program, _)| program)
}

impl Program {
    /// Gives `visit` the values of the next rows, in order, and which of these rows are
    /// undecided. An undecided row's value means nothing. Each row counts as `cost` rows.
    pub(super) fn run(
        &self,
        rows: &[Row],
        cost: usize,
        mut visit: impl FnMut(&[i64], &[bool]),
    ) -> Result<(), String> {
        let mut out: Block = [0; BLOCK];
        let mut waiting = vec![[0; BLOCK]; self.waiting];
        let mut undecided = [false; BLOCK];
        for rows in rows.chunks(BLOCK) {
            budget::check_rows(cost * rows.len())?;
            let (out, undecided) = (&mut out[..rows.len()], &mut undecided[..rows.len()]);
            undecided.fill(false);
            self.root.fill(rows, out, &mut waiting, undecided);
            visit(out, undecided);
        }
        Ok(())
    }

    /// One cell for each row: `value` of its number, or `missing` if it is undecided. There are
    /// none at all if the first rows show that the columns hold something else than integers.
    fn column<T: Copy + Send + Sync>(
        &self,
        rows: &[Row],
        cost: usize,
        missing: T,
        value: impl Fn(i64) -> T + Sync,
    ) -> Result<Vec<T>, String> {
        let mut integers = false;
        self.run(&rows[..MIN_ROWS], cost, |_, undecided| integers = undecided.contains(&false))?;
        if !integers {
            return Ok(Vec::new());
        }
        let write = |rows: &[Row], cells: &mut [T]| {
            let mut cells = cells.iter_mut();
            self.run(rows, cost, |values, undecided| {
                for ((&n, &undecided), cell) in values.iter().zip(undecided).zip(cells.by_ref()) {
                    *cell = if undecided { missing } else { value(n) };
                }
            })
        };
        let mut cells = vec![missing; rows.len()];
        #[cfg(feature = "parallel")]
        if rows.len() >= PAR_THRESHOLD {
            use rayon::prelude::*;
            const PIECE: usize = 16 * BLOCK;
            let state = WorkerState::capture();
            let done = rows
                .par_chunks(PIECE)
                .zip(cells.par_chunks_mut(PIECE))
                .map_init(|| state.enter(), |_, (rows, cells)| write(rows, cells))
                .collect();
            return state.finish(done).map(|()| cells);
        }
        write(rows, &mut cells).map(|()| cells)
    }
}

impl Node {
    fn fill(&self, rows: &[Row], out: &mut [i64], waiting: &mut [Block], undecided: &mut [bool]) {
        match self {
            Node::Column(col) => {
                for ((out, undecided), row) in out.iter_mut().zip(undecided).zip(rows) {
                    let id = row[*col];
                    *undecided |= !dict::is_inline(id);
                    // The mask keeps the bounds that the program was built for.
                    *out = (id & INLINE_MASK).into();
                }
            }
            Node::Constant(n) => out.fill(*n),
            Node::Binary(op, operands) => {
                let [a, b] = &**operands;
                a.fill(rows, out, waiting, undecided);
                if let Node::Constant(n) = b {
                    return op.apply(out, std::iter::repeat(*n));
                }
                let [right, waiting @ ..] = waiting else { unreachable!("the builder counted the blocks") };
                let right = &mut right[..rows.len()];
                b.fill(rows, right, waiting, undecided);
                op.apply(out, right.iter().copied());
            }
            Node::If(parts) => {
                let [test, then, other] = &**parts;
                test.fill(rows, out, waiting, undecided);
                let [a, b, waiting @ ..] = waiting else { unreachable!("the builder counted the blocks") };
                let (a, b) = (&mut a[..rows.len()], &mut b[..rows.len()]);
                then.fill(rows, a, waiting, undecided);
                other.fill(rows, b, waiting, undecided);
                for ((out, a), b) in out.iter_mut().zip(a).zip(b) {
                    *out = if *out != 0 { *a } else { *b };
                }
            }
        }
    }
}

impl Op {
    #[inline]
    fn apply(self, left: &mut [i64], right: impl Iterator<Item = i64>) {
        #[inline]
        fn each(left: &mut [i64], right: impl Iterator<Item = i64>, f: impl Fn(i64, i64) -> i64) {
            for (left, right) in left.iter_mut().zip(right) {
                *left = f(*left, right);
            }
        }
        match self {
            Op::Add => each(left, right, |a, b| a + b),
            Op::Subtract => each(left, right, |a, b| a - b),
            Op::Multiply => each(left, right, |a, b| a * b),
            Op::Less => each(left, right, |a, b| (a < b).into()),
            Op::LessOrEqual => each(left, right, |a, b| (a <= b).into()),
            Op::Equal => each(left, right, |a, b| (a == b).into()),
            Op::And => each(left, right, |a, b| a & b),
            Op::Or => each(left, right, |a, b| a | b),
        }
    }
}
