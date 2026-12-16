use super::*;
use crate::plan::VERTICES;

// Insert each live endpoint once, in first occurrence order. If no slot
// remains, fail the relation instead of silently dropping an edge.
fn intern(nodes: &mut [Cell], x: &Cell, live: &Bit) -> Result<Vec<Bit>> {
    let mut remaining = live.clone();
    let mut bits = vec![];
    for node in nodes {
        let hit = &remaining & (!node.bound()? | node.id.is_eq(&x.id)?);
        *node = Cell::choose(&hit, x, node)?;
        remaining &= !&hit;
        bits.push(hit);
    }
    remaining.enforce_equal(&Bit::FALSE)?;
    Ok(bits)
}
impl Database {
    pub(super) fn closure(&self, n: &Node, outer: &Row, graph: Option<usize>) -> Result<Vec<Row>> {
        let Op::Closure(s, o, x, y, zero, star, edge) = &n.op else {
            unreachable!()
        };
        let mut nodes = vec![Cell::empty(); VERTICES];
        let mut reach = vec![vec![Bit::FALSE; VERTICES]; VERTICES];
        let mut local = Row::unit();
        local.live = outer.live.clone();
        for r in self.eval(edge, &local, graph)? {
            let from = intern(&mut nodes, &r.get(*x), &r.live)?;
            let to = intern(&mut nodes, &r.get(*y), &r.live)?;
            for (line, a) in reach.iter_mut().zip(from) {
                for (v, b) in line.iter_mut().zip(&to) {
                    *v |= &a & b;
                }
            }
        }
        if *star {
            // Warshall invariant after k steps: paths with internal
            // vertices in the first k slots, including nonempty cycles.
            for k in 0..VERTICES {
                let pivot = reach[k].clone();
                for line in &mut reach {
                    let via = line[k].clone();
                    for (v, b) in line.iter_mut().zip(&pivot) {
                        *v |= &via & b;
                    }
                }
            }
        }
        let emit = |a: &Cell, b: &Cell, live: Bit| -> Result<Row> {
            let mut row = Row::unit();
            row.live = live;
            self.match_atom(&mut row, s, a, outer)?;
            self.match_atom(&mut row, o, b, outer)?;
            Ok(row)
        };
        let mut out = vec![];
        for (i, line) in reach.into_iter().enumerate() {
            for (j, live) in line.into_iter().enumerate() {
                if i != j || !zero {
                    out.push(emit(&nodes[i], &nodes[j], live)?);
                }
            }
        }
        if *zero {
            // A substituted endpoint is fixed even if absent from the graph.
            // Otherwise the identity domain includes every subject and object,
            // including nodes outside the repeated edge predicate.
            let left = self.atom(s, outer);
            let right = self.atom(o, outer);
            let fixed = Cell::choose(&left.bound()?, &left, &right)?;
            let bound = fixed.bound()?;
            out.push(emit(&fixed, &fixed, bound.clone())?);
            let mut seen = vec![];
            for (t, on) in self.triples(0, graph) {
                for x in [&t.cells[0], &t.cells[2]] {
                    let mut first = on & !&bound;
                    for id in &seen {
                        first &= x.id.is_neq(id)?;
                    }
                    seen.push(on.select(&x.id, &constant(0))?);
                    out.push(emit(x, x, first)?);
                }
            }
        }
        Ok(out)
    }
}
