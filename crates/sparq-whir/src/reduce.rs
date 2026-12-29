//! Deterministic, equivalence-preserving rewriting of the caller's R1CS into the
//! smaller system that is actually committed and proved.
//!
//! The proved row identity is `a·b − c + d⁵ + q(e) = 0` with `q(e) = e(e−1)(e−2)(e−3)`
//! and `a, b, c, d, e` the rows of five sparse matrices applied to the assignment
//! (a caller row is the special case `d = e = 0`). Four passes rewrite the caller's
//! rows; each one removes rows and columns and keeps the removed rows as *side
//! checks* that the prover evaluates natively on the caller's full assignment:
//!
//! - **Repeated and idle rows** ([`System::prune`]). Two rows `A·B = c·v` and
//!   `A·B = c·v'` force `v = v'`, so `v'` is replaced by `v` and its row removed. The
//!   same holds for two *zero tests* `d·m = b`, `d·(1 − b) = 0` of proportional
//!   `d`, where `m` occurs nowhere else: they force `b = [d ≠ 0]`. Next, rows that
//!   any values of the other columns can satisfy are removed with the private column
//!   that does so: a row whose `C` side alone holds that column, the boolean rows of
//!   a column without other uses, and a zero test whose result has no other use.
//! - **Fifth powers** ([`System::triples`]). Rows `p·(λp) = μ·x2`, `(k·x2)(k'·x2) = ν·x4`
//!   and `(s·x4)(τp) = c3`, where `x2` and `x4` are private columns that occur in
//!   no other entry, become the one row `−c3/K + p⁵ = 0` with
//!   `K = sτkk'λ²/(νμ²)`. Given the first two rows (which define `x2` and then `x4`
//!   uniquely from `p`, since `μ, ν ≠ 0`), the third holds iff the new row does.
//! - **Linear rows** ([`System::linear`]). A row with a constant `A` or `B` side is a
//!   linear equation `L(z) = 0`; a private column `v` of `L` with few other
//!   occurrences is replaced everywhere by `−(L − ℓ_v·v)/ℓ_v`. Given `L(z) = 0` the
//!   substitution leaves every other row's value unchanged, and any assignment of
//!   the remaining columns extends uniquely to `v`.
//! - **Two-bit digits** ([`System::digits`]). Two private columns `b0`, `b1` whose
//!   own rows force `b(b−1) = 0`, and which occur everywhere else only together with
//!   coefficients `c` and `2c`, become one column `e = b0 + 2b1` with the row
//!   `q(e) = 0`. `(b0, b1) ↦ b0 + 2b1` is a bijection from `{0,1}²` onto the roots
//!   `{0,1,2,3}` of `q`, and every other row only sees `c·(b0 + 2b1)`.
//!
//! So a caller assignment `z` satisfies the caller's rows iff it satisfies the side
//! checks and its projection (kept columns, then `b0 + 2b1` per digit) satisfies the
//! rewritten rows; and every satisfying assignment of the rewritten rows is the
//! projection of a satisfying caller assignment with the same public inputs (column 0
//! and the public columns are never removed). Hence proving the rewritten system
//! proves the caller's statement.

use std::collections::{HashMap, HashSet};

use ark_ff::{AdditiveGroup, Field, One, Zero};

use crate::Fr;

/// A fast hasher for the rewrite's and the interner's maps (SipHash dominates
/// circuit construction otherwise), seeded once per process so that crafted coefficients
/// cannot be made to collide. Interning order, and so the circuit, does not depend
/// on the hash.
#[derive(Clone, Copy)]
pub(crate) struct FieldHasher(u64);

impl Default for FieldHasher {
    fn default() -> Self {
        static SEED: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        Self(*SEED.get_or_init(|| {
            use std::hash::{BuildHasher, Hasher};
            std::collections::hash_map::RandomState::new()
                .build_hasher()
                .finish()
        }))
    }
}

impl std::hash::Hasher for FieldHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(word));
        }
    }

    fn write_u8(&mut self, x: u8) {
        self.write_u64(u64::from(x));
    }

    fn write_u32(&mut self, x: u32) {
        self.write_u64(u64::from(x));
    }

    fn write_usize(&mut self, x: usize) {
        self.write_u64(x as u64);
    }

    fn write_u64(&mut self, x: u64) {
        self.0 = (self.0.rotate_left(5) ^ x).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

pub(crate) type FastMap<K, V> = HashMap<K, V, std::hash::BuildHasherDefault<FieldHasher>>;
type FastSet<K> = HashSet<K, std::hash::BuildHasherDefault<FieldHasher>>;

/// A sparse row: `(column, coefficient)`, sorted by column, no zeros, no repeats.
pub(crate) type Terms = Vec<(u32, Fr)>;

pub(crate) const MA: usize = 0;
pub(crate) const MB: usize = 1;
pub(crate) const MC: usize = 2;
pub(crate) const MD: usize = 3;
pub(crate) const ME: usize = 4;

/// A linear row's variable is only eliminated when it has at most this many other
/// entries, which bounds the growth in non-zeros.
const MAX_LINEAR_USES: usize = 4;

/// Which passes to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Passes {
    pub(crate) prune: bool,
    pub(crate) triples: bool,
    pub(crate) linear: bool,
    pub(crate) digits: bool,
}

/// The system being rewritten. Columns `< num_cols` are the caller's; column
/// `num_cols + k` is digit `k`.
#[derive(Clone)]
pub(crate) struct System {
    pub(crate) num_cols: usize,
    pub(crate) num_public: usize,
    pub(crate) rows: Vec<[Terms; 5]>,
    pub(crate) row_alive: Vec<bool>,
    pub(crate) col_alive: Vec<bool>,
    /// Removed rows `(A, B, C)` over caller columns, checked natively on `z`.
    pub(crate) side: Vec<[Terms; 3]>,
    /// Digit `k` is `b0 + 2·b1` for `digits[k] = (b0, b1)`.
    pub(crate) digits: Vec<(u32, u32)>,
    pub(crate) num_triples: usize,
    pub(crate) num_linear: usize,
}

fn single(t: &Terms) -> Option<(u32, Fr)> {
    match t.as_slice() {
        [x] => Some(*x),
        _ => None,
    }
}

/// Whether `p` is non-empty and `q = λ·p` for some `λ` (non-zero, as `q` has no
/// zero coefficients). Cross-multiplied, so no inversion.
fn proportional(p: &Terms, q: &Terms) -> bool {
    if p == q {
        return !p.is_empty();
    }
    !p.is_empty()
        && p.len() == q.len()
        && p.iter()
            .zip(q)
            .all(|(&(cp, vp), &(cq, vq))| cp == cq && vq * p[0].1 == q[0].1 * vp)
}

fn coeff(t: &Terms, col: u32) -> Fr {
    t.binary_search_by_key(&col, |&(c, _)| c)
        .map_or(Fr::zero(), |i| t[i].1)
}

fn contains(t: &Terms, col: u32) -> bool {
    t.binary_search_by_key(&col, |&(c, _)| c).is_ok()
}

/// `x·s + y·t`, both sorted; zeros dropped.
fn combine(x: Fr, s: &Terms, y: Fr, t: &Terms) -> Terms {
    let mut out = Vec::with_capacity(s.len() + t.len());
    let (mut i, mut j) = (0, 0);
    while i < s.len() || j < t.len() {
        let (col, v) = match (s.get(i), t.get(j)) {
            (Some(&(cs, vs)), Some(&(ct, _))) if cs < ct => {
                i += 1;
                (cs, x * vs)
            }
            (Some(&(cs, _)), Some(&(ct, vt))) if ct < cs => {
                j += 1;
                (ct, y * vt)
            }
            (Some(&(cs, vs)), Some(&(_, vt))) => {
                i += 1;
                j += 1;
                (cs, x * vs + y * vt)
            }
            (Some(&(cs, vs)), None) => {
                i += 1;
                (cs, x * vs)
            }
            (None, Some(&(ct, vt))) => {
                j += 1;
                (ct, y * vt)
            }
            (None, None) => unreachable!(),
        };
        if !v.is_zero() {
            out.push((col, v));
        }
    }
    out
}

/// Replace column `v` in `t` (if present) by the linear combination `expr`.
fn substitute(t: &mut Terms, v: u32, expr: &Terms) -> bool {
    let Ok(i) = t.binary_search_by_key(&v, |&(c, _)| c) else {
        return false;
    };
    let cv = t.remove(i).1;
    *t = combine(Fr::one(), t, cv, expr);
    true
}

/// If the row only involves column 0 and one column `b`, and its identity is a
/// non-zero multiple of `b² − b`, return `b`.
fn boolean_column(row: &[Terms; 5]) -> Option<u32> {
    if !row[MD].is_empty() || !row[ME].is_empty() {
        return None;
    }
    let mut b = None;
    for t in &row[..3] {
        for &(col, _) in t {
            if col == 0 {
                continue;
            }
            match b {
                None => b = Some(col),
                Some(x) if x == col => {}
                Some(_) => return None,
            }
        }
    }
    let b = b?;
    let [a1, a0, b1, b0, c1, c0] = [
        coeff(&row[MA], b),
        coeff(&row[MA], 0),
        coeff(&row[MB], b),
        coeff(&row[MB], 0),
        coeff(&row[MC], b),
        coeff(&row[MC], 0),
    ];
    // (a1 b + a0)(b1 b + b0) − (c1 b + c0) = κ(b² − b) with κ = a1·b1 ≠ 0.
    let kappa = a1 * b1;
    (!kappa.is_zero() && a1 * b0 + a0 * b1 - c1 == -kappa && a0 * b0 == c0).then_some(b)
}

/// Detected digit pairs and the boolean rows they remove.
pub(crate) struct DigitPlan {
    pairs: Vec<(u32, u32)>,
    /// Per caller column: its boolean rows.
    bool_rows: FastMap<u32, Vec<u32>>,
    /// Per boolean column: `(row, matrix)` of its other entries.
    uses: FastMap<u32, Vec<(u32, u8)>>,
    pub(crate) removed_rows: usize,
}

impl DigitPlan {
    pub(crate) fn num_pairs(&self) -> usize {
        self.pairs.len()
    }
}

impl System {
    pub(crate) fn new(rows: Vec<[Terms; 3]>, num_cols: usize, num_public: usize) -> Self {
        let n = rows.len();
        Self {
            num_cols,
            num_public,
            rows: rows
                .into_iter()
                .map(|[a, b, c]| [a, b, c, Vec::new(), Vec::new()])
                .collect(),
            row_alive: vec![true; n],
            col_alive: vec![true; num_cols],
            side: Vec::new(),
            digits: Vec::new(),
            num_triples: 0,
            num_linear: 0,
        }
    }

    /// Run `passes` in the order pruning, fifth powers, linear rows, digits.
    pub(crate) fn run(&mut self, passes: Passes) {
        if passes.prune {
            self.prune();
        }
        if passes.triples {
            self.triples();
        }
        if passes.linear {
            self.linear();
        }
        if passes.digits {
            let plan = self.plan_digits();
            self.apply_digits(plan);
        }
    }

    pub(crate) fn num_rows(&self) -> usize {
        self.row_alive.iter().filter(|&&a| a).count()
    }

    pub(crate) fn num_vars(&self) -> usize {
        self.col_alive.iter().filter(|&&a| a).count() + self.digits.len()
    }

    pub(crate) fn uses_d(&self) -> bool {
        self.num_triples > 0
    }

    pub(crate) fn uses_e(&self) -> bool {
        !self.digits.is_empty()
    }

    fn private(&self, col: u32) -> bool {
        let c = col as usize;
        c > self.num_public && c < self.num_cols && self.col_alive[c]
    }

    fn remove_row(&mut self, r: usize) {
        let [a, b, c, d, e] = std::mem::take(&mut self.rows[r]);
        debug_assert!(d.is_empty() && e.is_empty());
        self.side.push([a, b, c]);
        self.row_alive[r] = false;
    }

    /// Merge columns that equal rows force to be equal, then drop rows that some
    /// otherwise unused private column always satisfies.
    pub(crate) fn prune(&mut self) {
        self.merge_repeated();
        self.drop_idle();
    }

    /// `(m, b)` when rows `r` and `r + 1` are a zero test `d·m = b`, `d·(1 − b) = 0`
    /// with private `m` and `b` and no other use of `m`.
    fn zero_test(&self, r: usize, uses: &[u32]) -> Option<(u32, u32)> {
        let next = self.rows.get(r + 1)?;
        if !self.row_alive[r] || !self.row_alive[r + 1] {
            return None;
        }
        let row = &self.rows[r];
        if ![row, next]
            .iter()
            .all(|x| x[MD].is_empty() && x[ME].is_empty())
        {
            return None;
        }
        let (m, _) = single(&row[MB])?;
        let (b, one) = single(&row[MC])?;
        let inverted = [(0, Fr::one()), (b, -Fr::one())];
        (one.is_one()
            && m != b
            && self.private(m)
            && self.private(b)
            && uses[m as usize] == 1
            && !row[MA].is_empty()
            && !contains(&row[MA], b)
            && row[MA] == next[MA]
            && next[MB][..] == inverted
            && next[MC].is_empty())
        .then_some((m, b))
    }

    fn uses(&self) -> Vec<u32> {
        let mut uses = vec![0u32; self.num_cols];
        for t in self.rows.iter().flatten() {
            for &(col, _) in t {
                uses[col as usize] += 1;
            }
        }
        uses
    }

    fn merge_repeated(&mut self) {
        // Follow the merges made so far. A column is only ever pointed at the end
        // of another chain, so the chains have no cycle.
        fn end(to: &[u32], mut c: u32) -> u32 {
            while to[c as usize] != c {
                c = to[c as usize];
            }
            c
        }
        fn rename(t: &mut Terms, to: &[u32]) {
            if t.iter().all(|&(c, _)| to[c as usize] == c) {
                return;
            }
            for (c, _) in t.iter_mut() {
                *c = end(to, *c);
            }
            t.sort_unstable_by_key(|&(c, _)| c);
            t.dedup_by(|x, kept| {
                let same = x.0 == kept.0;
                if same {
                    kept.1 += x.1;
                }
                same
            });
            t.retain(|(_, v)| !v.is_zero());
        }
        fn hash(x: impl std::hash::Hash) -> u64 {
            use std::hash::{BuildHasher, BuildHasherDefault};
            BuildHasherDefault::<FieldHasher>::default().hash_one(x)
        }
        let uses = self.uses();
        let mut to: Vec<u32> = (0..self.num_cols as u32).collect();
        // Rows by the hash of their product, and zero tests by that of the tested
        // columns. A missed match only leaves a row in place.
        let mut products: FastMap<u64, u32> = FastMap::default();
        let mut tests: FastMap<u64, Vec<u32>> = FastMap::default();
        let mut r = 0;
        while r < self.rows.len() {
            let test = self.zero_test(r, &uses).is_some();
            for t in self.rows[r..=r + usize::from(test)].iter_mut().flatten() {
                rename(t, &to);
            }
            // Renaming can change the form, so look again before relying on it.
            if let Some((m, b)) = test.then(|| self.zero_test(r, &uses)).flatten() {
                let d = &self.rows[r][MA];
                let seen = tests
                    .entry(hash(d.iter().map(|x| x.0).collect::<Vec<_>>()))
                    .or_default();
                let first = seen
                    .iter()
                    .find(|&&i| proportional(&self.rows[i as usize][MA], d))
                    .map(|&i| end(&to, self.rows[i as usize][MC][0].0));
                match first {
                    None => seen.push(r as u32),
                    Some(first) if first != b => {
                        to[b as usize] = first;
                        self.remove_row(r);
                        self.remove_row(r + 1);
                        self.col_alive[b as usize] = false;
                        self.col_alive[m as usize] = false;
                    }
                    Some(_) => {}
                }
                r += 2;
                continue;
            }
            let [a, b, c, ..] = &self.rows[r];
            if self.row_alive[r] && !a.is_empty() && !b.is_empty() {
                let i = *products.entry(hash((a, b))).or_insert(r as u32) as usize;
                if i != r && self.rows[i][MA] == *a && self.rows[i][MB] == *b {
                    let mut first = self.rows[i][MC].clone();
                    rename(&mut first, &to);
                    match (single(&first), single(c)) {
                        _ if first == *c => self.remove_row(r),
                        (Some((v, x)), Some((w, y))) if x == y && self.private(w) => {
                            to[w as usize] = v;
                            self.remove_row(r);
                            self.col_alive[w as usize] = false;
                        }
                        _ => {}
                    }
                }
            }
            r += 1;
        }
        for t in self.rows.iter_mut().flatten() {
            rename(t, &to);
        }
    }

    fn drop_idle(&mut self) {
        let mut uses = self.uses();
        let mut at: Vec<Vec<u32>> = vec![Vec::new(); self.num_cols];
        for (r, row) in self.rows.iter().enumerate() {
            for &(col, _) in row.iter().flatten() {
                let list = &mut at[col as usize];
                if list.last() != Some(&(r as u32)) {
                    list.push(r as u32);
                }
            }
        }
        let mut queue: Vec<u32> = (0..self.num_cols as u32).rev().collect();
        while let Some(v) = queue.pop() {
            if !self.private(v) {
                continue;
            }
            let rows: Vec<usize> = at[v as usize]
                .iter()
                .map(|&r| r as usize)
                .filter(|&r| self.row_alive[r] && self.rows[r].iter().any(|t| contains(t, v)))
                .collect();
            let only_c =
                |r: usize| !contains(&self.rows[r][MA], v) && !contains(&self.rows[r][MB], v);
            let (drop, extra) = match rows.as_slice() {
                [] => (vec![], None),
                // `C` alone holds `v` with a non-zero coefficient: solve for it.
                &[r] if only_c(r) => (vec![r], None),
                &[r, s] if s == r + 1 && uses[v as usize] == 2 => match self.zero_test(r, &uses) {
                    Some((m, b)) if b == v => (vec![r, s], Some(m)),
                    _ => continue,
                },
                all if all
                    .iter()
                    .all(|&r| boolean_column(&self.rows[r]) == Some(v)) =>
                {
                    (all.to_vec(), None)
                }
                _ => continue,
            };
            for r in drop {
                for &(c, _) in self.rows[r].iter().flatten() {
                    uses[c as usize] -= 1;
                    if c != v {
                        queue.push(c);
                    }
                }
                self.remove_row(r);
            }
            for c in extra.into_iter().chain([v]) {
                self.col_alive[c as usize] = false;
            }
        }
    }

    /// Fifth-power gates; returns the number rewritten.
    pub(crate) fn triples(&mut self) -> usize {
        // Entry count and up to three positions per column.
        let mut count = vec![0u32; self.num_cols];
        let mut pos = vec![[(u32::MAX, 0u8); 3]; self.num_cols];
        for (r, row) in self.rows.iter().enumerate() {
            if !self.row_alive[r] {
                continue;
            }
            for (m, t) in row.iter().enumerate() {
                for &(col, _) in t {
                    let c = col as usize;
                    if (count[c] as usize) < 3 {
                        pos[c][count[c] as usize] = (r as u32, m as u8);
                    }
                    count[c] = count[c].saturating_add(1);
                }
            }
        }
        // Rows consumed or rewritten by an earlier triple are never reused; counts
        // are from before any rewrite, so a stale count can only reject.
        let mut touched = vec![false; self.rows.len()];
        let mut pending = Vec::new();
        for r1 in 0..self.rows.len() {
            if let Some(t) = self.match_triple(r1, &count, &pos, &touched) {
                let Triple {
                    r2,
                    r3,
                    x2,
                    x4,
                    k_num,
                    k_den,
                } = t;
                let p = self.rows[r1][MA].clone();
                let c3 = std::mem::take(&mut self.rows[r3][MC]);
                self.rows[r3] = [Vec::new(), Vec::new(), c3, p, Vec::new()];
                pending.push((r3, k_num, k_den));
                self.remove_row(r1);
                self.remove_row(r2);
                self.col_alive[x2 as usize] = false;
                self.col_alive[x4 as usize] = false;
                for r in [r1, r2, r3] {
                    touched[r] = true;
                }
            }
        }
        // Scale each rewritten C row by 1/K, inverting all K at once.
        let mut prefix = Vec::with_capacity(pending.len());
        let mut acc = Fr::one();
        for &(_, num, _) in &pending {
            prefix.push(acc);
            acc *= num;
        }
        let mut inv = acc.inverse().unwrap_or_default();
        for (i, &(r3, num, den)) in pending.iter().enumerate().rev() {
            let k_inv = inv * prefix[i];
            inv *= num;
            let scale = k_inv * den;
            for (_, v) in self.rows[r3][MC].iter_mut() {
                *v *= scale;
            }
        }
        self.num_triples += pending.len();
        pending.len()
    }

    fn match_triple(
        &self,
        r1: usize,
        count: &[u32],
        pos: &[[(u32, u8); 3]],
        touched: &[bool],
    ) -> Option<Triple> {
        let fresh = |r: usize| self.row_alive[r] && !touched[r];
        let plain = |r: usize| self.rows[r][MD].is_empty() && self.rows[r][ME].is_empty();
        if !fresh(r1) || !plain(r1) {
            return None;
        }
        let row1 = &self.rows[r1];
        let (x2, mu) = single(&row1[MC])?;
        if !self.private(x2) || count[x2 as usize] != 3 || contains(&row1[MA], x2) {
            return None;
        }
        // x2 occurs exactly at (r1, C), (r2, A), (r2, B).
        let mut p2 = pos[x2 as usize];
        p2.sort_unstable();
        let others: Vec<(u32, u8)> = p2
            .into_iter()
            .filter(|&e| e != (r1 as u32, MC as u8))
            .collect();
        let [(ra, ma), (rb, mb)] = others.as_slice() else {
            return None;
        };
        if ra != rb || *ma != MA as u8 || *mb != MB as u8 {
            return None;
        }
        let r2 = *ra as usize;
        if r2 == r1 || !fresh(r2) || !plain(r2) {
            return None;
        }
        let row2 = &self.rows[r2];
        let (ca, k) = single(&row2[MA])?;
        let (cb, k2) = single(&row2[MB])?;
        let (x4, nu) = single(&row2[MC])?;
        if ca != x2 || cb != x2 || x4 == x2 || !self.private(x4) || count[x4 as usize] != 2 {
            return None;
        }
        // x4 occurs exactly at (r2, C) and once on the A or B side of r3.
        let p4 = pos[x4 as usize];
        let (r3, m3) = [p4[0], p4[1]]
            .into_iter()
            .find(|&e| e != (r2 as u32, MC as u8))?;
        let (r3, m3) = (r3 as usize, m3 as usize);
        if m3 == MC || r3 == r1 || r3 == r2 || !fresh(r3) || !plain(r3) {
            return None;
        }
        let row3 = &self.rows[r3];
        let (_, s) = single(&row3[m3])?;
        let (p, q, t) = (&row1[MA], &row1[MB], &row3[1 - m3]);
        if !proportional(p, q) || !proportional(p, t) {
            return None;
        }
        // λ = q0/p0, τ = t0/p0, K = sτkk'λ²/(νμ²) = s·k·k'·t0·q0² / (p0³·ν·μ²).
        let (p0, q0, t0) = (p[0].1, q[0].1, t[0].1);
        Some(Triple {
            r2,
            r3,
            x2,
            x4,
            k_num: s * k * k2 * t0 * q0.square(),
            k_den: p0.square() * p0 * nu * mu.square(),
        })
    }

    /// Upper bounds `(columns, boolean columns)` for what [`Self::linear`] can
    /// eliminate and how many columns digits can pair afterwards: the substitution
    /// removes one column per purely linear row, and digits pair boolean columns,
    /// which it never eliminates.
    pub(crate) fn linear_bounds(&self) -> (usize, usize) {
        let constant = |t: &Terms| t.iter().all(|&(c, _)| c == 0);
        let linear_rows = self
            .rows
            .iter()
            .zip(&self.row_alive)
            .filter(|&(row, &alive)| {
                alive
                    && row[MD].is_empty()
                    && row[ME].is_empty()
                    && (constant(&row[MA]) || constant(&row[MB]))
            })
            .count();
        let booleans = self.boolean_columns().iter().filter(|&&b| b).count();
        (linear_rows, booleans)
    }

    /// Columns with a boolean row; these are never eliminated by [`Self::linear`],
    /// so they stay available to [`Self::digits`].
    fn boolean_columns(&self) -> Vec<bool> {
        let mut out = vec![false; self.num_cols];
        for (r, row) in self.rows.iter().enumerate() {
            if self.row_alive[r] {
                if let Some(b) = boolean_column(row) {
                    if (b as usize) < self.num_cols {
                        out[b as usize] = true;
                    }
                }
            }
        }
        out
    }

    /// Linear-row elimination; returns the number of columns removed.
    pub(crate) fn linear(&mut self) -> usize {
        let protected = self.boolean_columns();
        let mut occ: Vec<Vec<u32>> = vec![Vec::new(); self.num_cols];
        for (r, row) in self.rows.iter().enumerate() {
            if !self.row_alive[r] {
                continue;
            }
            for t in row {
                for &(col, _) in t {
                    if (col as usize) < self.num_cols
                        && occ[col as usize].last() != Some(&(r as u32))
                    {
                        occ[col as usize].push(r as u32);
                    }
                }
            }
        }
        let mut found = 0;
        let mut rows_of = Vec::new();
        for r in 0..self.rows.len() {
            if !self.row_alive[r] {
                continue;
            }
            let row = &self.rows[r];
            if !row[MD].is_empty() || !row[ME].is_empty() {
                continue;
            }
            let constant = |t: &Terms| t.iter().all(|&(c, _)| c == 0);
            let l = if constant(&row[MA]) {
                combine(coeff(&row[MA], 0), &row[MB], -Fr::one(), &row[MC])
            } else if constant(&row[MB]) {
                combine(coeff(&row[MB], 0), &row[MA], -Fr::one(), &row[MC])
            } else {
                continue;
            };
            // Pick the eligible column with the fewest other entries.
            let mut best: Option<(usize, u32, Fr)> = None;
            for &(v, lv) in &l {
                if !self.private(v) || protected[v as usize] {
                    continue;
                }
                rows_of.clear();
                rows_of.extend(
                    occ[v as usize]
                        .iter()
                        .copied()
                        .filter(|&q| q as usize != r && self.row_alive[q as usize]),
                );
                rows_of.sort_unstable();
                rows_of.dedup();
                let mut uses = 0;
                for &q in &rows_of {
                    uses += self.rows[q as usize]
                        .iter()
                        .filter(|t| contains(t, v))
                        .count();
                    if uses > MAX_LINEAR_USES {
                        break;
                    }
                }
                if uses <= MAX_LINEAR_USES && best.is_none_or(|(u, _, _)| uses < u) {
                    best = Some((uses, v, lv));
                }
            }
            let Some((_, v, lv)) = best else {
                continue;
            };
            let scale = -lv.inverse().expect("non-zero coefficient");
            let expr: Terms = l
                .iter()
                .filter(|&&(c, _)| c != v)
                .map(|&(c, x)| (c, x * scale))
                .collect();
            let mut targets: Vec<u32> = std::mem::take(&mut occ[v as usize]);
            targets.sort_unstable();
            targets.dedup();
            for q in targets {
                let q = q as usize;
                if q == r || !self.row_alive[q] {
                    continue;
                }
                let mut changed = false;
                for t in self.rows[q].iter_mut() {
                    changed |= substitute(t, v, &expr);
                }
                if changed {
                    for &(c, _) in &expr {
                        occ[c as usize].push(q as u32);
                    }
                }
            }
            self.remove_row(r);
            self.col_alive[v as usize] = false;
            found += 1;
        }
        self.num_linear += found;
        found
    }

    /// Find disjoint digit pairs without changing the system.
    pub(crate) fn plan_digits(&self) -> DigitPlan {
        let mut bool_rows: FastMap<u32, Vec<u32>> = FastMap::default();
        let mut bool_row_of = vec![u32::MAX; self.rows.len()];
        for (r, row) in self.rows.iter().enumerate() {
            if !self.row_alive[r] {
                continue;
            }
            if let Some(b) = boolean_column(row) {
                if self.private(b) {
                    bool_rows.entry(b).or_default().push(r as u32);
                    bool_row_of[r] = b;
                }
            }
        }
        // Signature of each boolean column: its other entries, in (row, matrix) order.
        let mut sigs: FastMap<u32, Vec<(u32, u8, Fr)>> =
            bool_rows.keys().map(|&b| (b, Vec::new())).collect();
        for (r, row) in self.rows.iter().enumerate() {
            if !self.row_alive[r] {
                continue;
            }
            for (m, t) in row.iter().enumerate() {
                for &(col, v) in t {
                    if bool_row_of[r] == col {
                        continue;
                    }
                    if let Some(s) = sigs.get_mut(&col) {
                        s.push((r as u32, m as u8, v));
                    }
                }
            }
        }
        let mut bools: Vec<u32> = bool_rows.keys().copied().collect();
        bools.sort_unstable();
        // `b1` is a partner of `b0` when its signature is `b0`'s with coefficients doubled.
        let half = Fr::from(2u64).inverse().expect("2 is invertible");
        let mut by_half: FastMap<Vec<(u32, u8, Fr)>, Vec<u32>> = FastMap::default();
        for &b in &bools {
            let s = &sigs[&b];
            if !s.is_empty() {
                let key = s.iter().map(|&(r, m, v)| (r, m, v * half)).collect();
                by_half.entry(key).or_default().push(b);
            }
        }
        let partners = |b: u32| -> &[u32] { by_half.get(&sigs[&b]).map_or(&[], Vec::as_slice) };
        let mut has_low = FastSet::default();
        for &b in &bools {
            for &c in partners(b) {
                if c != b {
                    has_low.insert(c);
                }
            }
        }
        // Walk each chain b → partner → partner …, pairing consecutive links.
        let mut used = FastSet::default();
        let mut pairs = Vec::new();
        let starts = bools.iter().copied().filter(|b| !has_low.contains(b));
        for b in starts.chain(bools.iter().copied()) {
            let mut cur = Some(b);
            while let Some(lo) = cur {
                if used.contains(&lo) || sigs[&lo].is_empty() {
                    break;
                }
                let Some(&hi) = partners(lo)
                    .iter()
                    .find(|&&c| c != lo && !used.contains(&c))
                else {
                    break;
                };
                used.insert(lo);
                used.insert(hi);
                pairs.push((lo, hi));
                cur = partners(hi)
                    .iter()
                    .copied()
                    .find(|&c| c != hi && !used.contains(&c));
            }
        }
        // Booleans used nowhere else pair up among themselves.
        let idle: Vec<u32> = bools
            .iter()
            .copied()
            .filter(|b| sigs[b].is_empty() && !used.contains(b))
            .collect();
        for pair in idle.chunks_exact(2) {
            pairs.push((pair[0], pair[1]));
        }
        let mut uses = FastMap::default();
        let mut removed_rows = 0;
        for &(lo, hi) in &pairs {
            uses.insert(lo, sigs[&lo].iter().map(|&(r, m, _)| (r, m)).collect());
            removed_rows += bool_rows[&lo].len() + bool_rows[&hi].len();
        }
        DigitPlan {
            pairs,
            bool_rows,
            uses,
            removed_rows,
        }
    }

    pub(crate) fn apply_digits(&mut self, plan: DigitPlan) {
        for (lo, hi) in plan.pairs {
            let e = u32::try_from(self.num_cols + self.digits.len()).expect("checked by caller");
            for &(r, m) in &plan.uses[&lo] {
                let t = &mut self.rows[r as usize][m as usize];
                let c = coeff(t, lo);
                debug_assert_eq!(coeff(t, hi), c.double());
                t.retain(|&(col, _)| col != lo && col != hi);
                t.push((e, c));
            }
            for &b in &[lo, hi] {
                for &r in &plan.bool_rows[&b] {
                    self.remove_row(r as usize);
                }
                self.col_alive[b as usize] = false;
            }
            self.rows.push([
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                vec![(e, Fr::one())],
            ]);
            self.row_alive.push(true);
            self.digits.push((lo, hi));
        }
    }
}

struct Triple {
    r2: usize,
    r3: usize,
    x2: u32,
    x4: u32,
    /// `K = k_num / k_den` (both non-zero): the rewritten row is `−K⁻¹·c3 + p⁵ = 0`.
    k_num: Fr,
    k_den: Fr,
}

/// `e(e−1)(e−2)(e−3)`, the digit polynomial.
#[inline(always)]
pub(crate) fn digit_poly(e: Fr) -> Fr {
    let three = Fr::from(3u64);
    let u = e * (e - three);
    u * (u + Fr::from(2u64))
}

/// `x⁵`.
#[inline(always)]
pub(crate) fn pow5(x: Fr) -> Fr {
    let x2 = x.square();
    x2.square() * x
}
