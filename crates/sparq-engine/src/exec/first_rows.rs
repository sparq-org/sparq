//! `ORDER BY ?key LIMIT n` before the parts of a group that only add columns.
//!
//! Every solution of the left side of an `OPTIONAL` is in the result, once or more often, and
//! a `BIND` keeps the number of solutions. If the left side has the keys, only its first `n`
//! solutions, and those that tie with the last of them, can be in the answer. The `OPTIONAL`
//! and the `BIND` then run for these alone.
//!
//! With the ties, and joins that keep the order of equal keys, solutions that tie come in the
//! same order whatever `n` is, as long as the left side is read in the same way. Pages made
//! with `OFFSET` then fit together.

use super::*;

#[cfg(test)]
thread_local! {
    /// The solutions that the operators after the selection did not get.
    pub(super) static LEFT_OUT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The first `most` solutions of `p`, or `None` if nothing in it can wait for them.
pub(super) fn try_first(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    order: &[OrderExpression],
    most: usize,
) -> Result<Option<Bindings>, String> {
    let mut keys = Vec::new();
    for OrderExpression::Asc(e) | OrderExpression::Desc(e) in order {
        let Expression::Variable(v) = e else {
            return Ok(None);
        };
        keys.push(v);
    }
    let first = First {
        base: base(p, &keys),
        keys,
        order,
        most,
    };
    if std::ptr::eq(first.base, p) || most == 0 || !restrict::allowed(local) {
        return Ok(None);
    }
    let mut b = first.eval(graph, local, p)?;
    let most = (b.rows.len() > most).then_some(most);
    order_bindings(graph, local, &mut b, order, most)?;
    Ok(Some(b))
}

/// The part of `p` that has to run for all solutions.
fn base<'a>(mut p: &'a GraphPattern, keys: &[&Variable]) -> &'a GraphPattern {
    loop {
        p = match p {
            GraphPattern::Extend {
                inner, variable, ..
            } if !keys.contains(&variable) => inner,
            // The right side can bind a key that has no value on the left. Whether each
            // solution has one is known later.
            GraphPattern::LeftJoin { left, right, .. }
                if !keys
                    .iter()
                    .any(|v| in_scope(right, v) && !in_scope(left, v)) =>
            {
                left
            }
            _ => return p,
        }
    }
}

fn in_scope(p: &GraphPattern, v: &Variable) -> bool {
    let mut found = false;
    p.on_in_scope_variable(|w| found |= w == v);
    found
}

struct First<'a> {
    base: &'a GraphPattern,
    keys: Vec<&'a Variable>,
    order: &'a [OrderExpression],
    most: usize,
}

impl First<'_> {
    fn eval(
        &self,
        graph: &Graph,
        local: &mut LocalVocab,
        p: &GraphPattern,
    ) -> Result<Bindings, String> {
        if std::ptr::eq(self.base, p) {
            let few = self.most <= TOP_K_ORDER_BY_THRESHOLD;
            let indexed =
                few.then(|| try_topk_orderby_indexed(graph, local, p, self.order, self.most));
            let mut b = match indexed.transpose()?.flatten() {
                Some(b) => b,
                None => eval_modified(graph, local, p)?,
            };
            self.select(graph, local, &mut b)?;
            return Ok(b);
        }
        eval_operator(graph, p, &[], || match p {
            GraphPattern::Extend {
                inner,
                variable,
                expression,
            } => {
                let b = self.eval(graph, local, inner)?;
                extend_bindings(graph, local, b, variable, expression)
            }
            GraphPattern::LeftJoin {
                left,
                right,
                expression,
            } => {
                let mut l = self.eval(graph, local, left)?;
                let mut r = optional_right(graph, local, &l, right)?;
                sort_operands(&mut l, &mut r);
                left_outer_join(graph, local, l, r, expression.as_ref())
            }
            _ => unreachable!("only these are above the base"),
        })
    }

    /// Keeps the first solutions and their ties, in the order in which they are.
    fn select(
        &self,
        graph: &Graph,
        local: &mut LocalVocab,
        b: &mut Bindings,
    ) -> Result<(), String> {
        // To leave out only a few costs more than it saves.
        if b.rows.len() / 2 < self.most {
            return Ok(());
        }
        let columns: Vec<_> = self.keys.iter().map(|v| b.col(v)).collect();
        let mut found = columns.iter().flatten().peekable();
        if found.peek().is_none() || found.any(|&c| any_unbound(&b.rows, &[c])) {
            return Ok(());
        }
        // The keys, and the position in place of another column.
        let mut vars: Vec<Variable> = self.keys.iter().map(|&v| v.clone()).collect();
        vars.push(Variable::new_unchecked("position"));
        let mut rows = Vec::with_capacity(b.rows.len());
        for (i, row) in b.rows.iter().enumerate() {
            if i.is_multiple_of(1024) {
                budget::check(0)?;
            }
            let keys = columns.iter().map(|c| c.map_or(NO_ID, |c| row[c]));
            rows.push(keys.chain([i as Id]).collect());
        }
        let mut first = Bindings::unsorted(vars, rows);
        order_bindings(graph, local, &mut first, self.order, Some(self.most))?;

        let last = first.rows.last().expect("as many as asked for");
        let last: Vec<Key> = last[..columns.len()]
            .iter()
            .map(|&id| Key::new(graph, local, id))
            .collect();
        let mut positions: Vec<usize> = first
            .rows
            .iter()
            .map(|row| row[columns.len()] as usize)
            .collect();
        positions.sort_unstable();
        let mut positions = positions.into_iter().peekable();
        let mut kept = Vec::new();
        for (i, row) in b.rows.iter().enumerate() {
            if i.is_multiple_of(1024) {
                budget::check(0)?;
            }
            let ties = || {
                let mut keys = columns.iter().zip(&last);
                keys.all(|(c, key)| c.is_none_or(|c| key.ties(graph, local, row[c])))
            };
            if positions.next_if_eq(&i).is_some() || ties() {
                kept.push(((), i));
            }
        }
        #[cfg(test)]
        LEFT_OUT.set(LEFT_OUT.get() + b.rows.len() - kept.len());
        reorder_rows(b, kept);
        Ok(())
    }
}

/// Gives solutions with the same shared values an order that depends neither on the plan of the
/// right side nor on the number of solutions. The join sorts by a single shared column, which
/// then changes nothing.
fn sort_operands(l: &mut Bindings, r: &mut Bindings) {
    let mut cols: Vec<usize> = (0..r.vars.len()).collect();
    cols.sort_unstable_by_key(|&c| r.vars[c].as_str());
    if let [(lc, rc)] = join_layout(l, r).1[..] {
        l.rows.sort_by_key(|row| row[lc]);
        cols.sort_by_key(|&c| c != rc);
    }
    r.rows
        .sort_unstable_by(|a, b| cols.iter().map(|&c| a[c]).cmp(cols.iter().map(|&c| b[c])));
}

/// A key of the last solution.
struct Key<'g> {
    id: Id,
    /// Not for a term that ties with no other one.
    cell: Option<SortCell<'g>>,
}

impl<'g> Key<'g> {
    fn new(graph: &'g Graph, local: &LocalVocab, id: Id) -> Self {
        let alone = id != NO_ID
            && !is_local(id)
            && (graph.dict().plain_string_value(id).is_some()
                || matches!(term_of(graph, local, id), Some(Term::NamedNode(_))));
        let cell = (id != NO_ID && !alone).then(|| id_sort_cell(graph, local, id));
        Self { id, cell }
    }

    fn ties(&self, graph: &Graph, local: &LocalVocab, id: Id) -> bool {
        id == self.id
            || self.cell.as_ref().is_some_and(|cell| {
                let other = id_sort_cell(graph, local, id);
                cmp_sort_cells(graph, local, &other, cell) == Ordering::Equal
            })
    }
}
