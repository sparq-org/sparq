use super::*;

// ---- OPTIONAL / UNION / MINUS / VALUES / BIND --------------------------------

pub(super) fn left_outer_join(graph: &Graph, local: &mut LocalVocab, left: Bindings, right: Bindings, expr: Option<&Expression>) -> Result<Bindings, String> {
    left_outer_join_capped(graph, local, left, right, expr, usize::MAX)
}

pub(super) fn left_outer_join_capped(
    graph: &Graph,
    local: &LocalVocab,
    left: Bindings,
    right: Bindings,
    expr: Option<&Expression>,
    cap: usize,
) -> Result<Bindings, String> {
    let (out_vars, shared, right_only) = join_layout(&left, &right);
    let mut join = LeftJoin {
        graph,
        local,
        expr,
        shared: &shared,
        right_only: &right_only,
        cap,
        rejected: 0,
        output: Bindings::unsorted(out_vars, Vec::new()),
    };
    if cap == 0 {
        return Ok(join.output);
    }

    // Sort-merge left outer join for the common case — exactly one shared variable,
    // fully bound on both sides (the typical `?s p ?o OPTIONAL { ?s q ?r }`). It
    // avoids building a hash table over the entire right side (which dominates on
    // large OPTIONALs); QLever uses the same sorted-merge strategy here.
    if shared.len() == 1 {
        let (lk, rk) = shared[0];
        if !any_unbound(&left.rows, &[lk]) && !any_unbound(&right.rows, &[rk]) {
            return left_outer_merge(left, right, lk, rk, join);
        }
    }

    // Hash the right side by its shared-variable key when those columns are fully
    // bound; otherwise fall back to a compatibility scan (shared vars may be
    // unbound, in which case they act as wildcards).
    let lcols: Vec<usize> = shared.iter().map(|&(lc, _)| lc).collect();
    let rcols: Vec<usize> = shared.iter().map(|&(_, rc)| rc).collect();
    let table: Option<FxHashMap<Key, Posting>> =
        if !shared.is_empty() && !any_unbound(&left.rows, &lcols) && !any_unbound(&right.rows, &rcols) {
            let mut t: FxHashMap<Key, Posting> = FxHashMap::default();
            for (ri, row) in right.rows.iter().enumerate() {
                t.entry(rcols.iter().map(|&c| row[c]).collect()).or_default().push(ri);
            }
            Some(t)
        } else {
            None
        };

    for lrow in &left.rows {
        // Coarse budget check once per left row.
        if budget::exhausted(join.output.rows.len()) {
            break;
        }
        let full = if let Some(t) = &table {
            let key: Key = lcols.iter().map(|&c| lrow[c]).collect();
            let matches = t.get(&key).into_iter().flatten().map(|&ri| &right.rows[ri]);
            join.emit(lrow, matches)?
        } else {
            let matches = right
                .rows
                .iter()
                .filter(|rrow| compatible(lrow, rrow, &shared));
            join.emit(lrow, matches)?
        };
        if full {
            break;
        }
    }
    Ok(join.output)
}

struct LeftJoin<'a> {
    graph: &'a Graph,
    local: &'a LocalVocab<'a>,
    expr: Option<&'a Expression>,
    shared: &'a [(usize, usize)],
    right_only: &'a [usize],
    cap: usize,
    rejected: u64,
    output: Bindings,
}

impl LeftJoin<'_> {
    /// Rejections reuse the next output slot. Once BNODE(str) has been
    /// evaluated, give each attempt its own identity in that slot.
    fn prepare_candidate(&mut self) -> usize {
        let i = self.output.rows.len();
        if let Some(scope) = self.output.bnode_scope.get_mut() {
            scope.set_row(i, i as u64 + self.rejected);
        }
        i
    }

    /// Emit solutions for one left row, stopping only on a full output.
    /// An unmatched row requires exhausting every compatible candidate.
    fn emit<'r>(
        &mut self,
        lrow: &Row,
        candidates: impl Iterator<Item = &'r Row>,
    ) -> Result<bool, String> {
        let before = self.output.rows.len();
        for rrow in candidates {
            let combined = merge_rows(lrow, rrow, self.shared, self.right_only);
            if let Some(expr) = self.expr {
                // Even rejected candidates can expose BNODE(str) to callbacks.
                let _row = RowIndex::enter(self.prepare_candidate());
                let value = eval_expr(self.graph, self.local, &self.output, &combined, expr)?;
                if !effective_boolean(&value, self.local.ebv_semantics) {
                    self.rejected += 1;
                    continue;
                }
            }
            self.output.rows.push(combined);
            if self.output.rows.len() == self.cap {
                return Ok(true);
            }
        }
        if self.output.rows.len() == before {
            let mut combined = lrow.clone();
            combined.extend(std::iter::repeat_n(NO_ID, self.right_only.len()));
            self.prepare_candidate();
            self.output.rows.push(combined);
        }
        Ok(self.output.rows.len() == self.cap)
    }
}

/// Sort-merge left outer join on a single shared variable (`lk`/`rk` columns).
fn left_outer_merge(
    mut left: Bindings,
    mut right: Bindings,
    lk: usize,
    rk: usize,
    mut join: LeftJoin<'_>,
) -> Result<Bindings, String> {
    // Both sides come from index scans that are usually already key-sorted, so
    // these sorts are near-linear (pattern-defeating quicksort detects sortedness).
    left.rows.sort_unstable_by_key(|r| r[lk]);
    right.rows.sort_unstable_by_key(|r| r[rk]);
    let (l, r) = (&left.rows, &right.rows);
    join.output.rows.reserve(l.len().min(join.cap));
    let mut j = 0usize;
    let mut i = 0usize;
    'groups: while i < l.len() {
        // Coarse budget check once per key group.
        if budget::exhausted(join.output.rows.len()) {
            break;
        }
        let key = l[i][lk];
        let mut i2 = i + 1;
        while i2 < l.len() && l[i2][lk] == key {
            i2 += 1;
        }
        while j < r.len() && r[j][rk] < key {
            j += 1;
        }
        let mut j2 = j;
        while j2 < r.len() && r[j2][rk] == key {
            j2 += 1;
        }
        for lrow in &l[i..i2] {
            if join.emit(lrow, r[j..j2].iter())? {
                break 'groups;
            }
        }
        i = i2;
        j = j2;
    }
    // Output is ordered by the join variable (at column lk of out_vars).
    join.output.sorted_by = join.output.vars.get(lk).cloned();
    Ok(join.output)
}
