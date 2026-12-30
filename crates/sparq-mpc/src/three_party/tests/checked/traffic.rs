//! Derive all six schedules from the public table sizes. No calls to
//! the checked codec, batch builder, proof dimensions or fold counter.

use super::*;

const EMPTY: Links = [[0; 3]; 3];
fn all(n: usize) -> Links {
    let mut r = EMPTY;
    for (i, j) in LINKS {
        r[i][j] = n;
    }
    r
}

#[derive(Default)]
struct Cost {
    binary: [usize; 3],
    prime: [usize; 3],
    panels: usize,
    digits: [usize; 3],
    extras: Links,
    levels: Vec<Links>,
    tests: [Links; 4],
    reshare: Links,
    maps: [Links; 2],
    early: Links,
    last: Links,
    markers: Links,
    prepare: [Links; 4],
}

fn pack(n: usize, bits: usize) -> usize {
    (n * bits).div_ceil(64)
}

impl Cost {
    fn binary_tree(&mut self, bins: usize, mut k: usize) {
        product_words(&mut self.levels, k, bins);
        while k > 1 {
            let parts = k.div_ceil(4);
            for part in 0..parts {
                let width = (part + 1) * k / parts - part * k / parts;
                let subsets = (1 << width) - 1;
                for (i, n) in self.binary.iter_mut().enumerate() {
                    let own = third(bins, i);
                    *n += 2 * own * (subsets - width) + (bins - own) * (subsets - 1);
                }
            }
            k = parts;
        }
    }

    fn test(&mut self, dealer: usize, n: usize, amount: Option<usize>, cols: usize) {
        let (p, q) = ((dealer + 1) % 3, (dealer + 2) % 3);
        // s, three levels of tables, kappa, kappa times each value.
        self.tests[0][dealer][p] += n * (1 + 4 + 1 + 1 + cols) + pack(n, 16);
        self.panels += n * (4 + 1 + 1);
        self.prime[dealer] += n * (1 + 2 * cols);
        if let Some(a) = amount {
            let words = (a * (a + 3)).div_ceil(128);
            self.tests[0][dealer][p] += n * (words + 2 + 2 * cols);
            self.extras[dealer][p] += 2 * pack(n, a);
            self.digits[dealer] += n * 2 * a.div_ceil(10);
            // The three products with each v share its two cross terms.
            self.prime[dealer] += n * (1 + 2);
        }
        for (i, j) in [(p, q), (q, p)] {
            for (r, width) in [64, 16, 4, 1].into_iter().enumerate() {
                self.tests[r][i][j] += pack(n, width);
            }
            if let Some(a) = amount {
                let width = a + 1 + (a + 1).next_power_of_two().ilog2() as usize;
                self.tests[0][i][j] += pack(n, a);
                self.tests[1][i][j] += pack(n, 1);
                self.tests[2][i][j] += n;
                self.extras[i][j] += pack(n, width);
                self.digits[i] += n * (width.div_ceil(10) + a.div_ceil(10));
                self.prime[i] += n * 2;
                if cols == 0 {
                    self.prime[i] += 3 * n;
                } else {
                    self.digits[i] += n * cols;
                }
            } else {
                self.prime[i] += n * if cols == 0 { 1 } else { 2 * cols };
            }
        }
    }

    fn map(&mut self, stage: usize, roles: [usize; 3], n: usize) {
        let [a, b, c] = roles;
        let r = if stage == 2 {
            &mut self.markers
        } else {
            &mut self.maps[stage]
        };
        map_words(r, roles, n);
        self.extras[c][b] += n;
        // B -> A, w, and use of the two non-zero outputs.
        self.prime[b] += n;
        self.prime[c] += 2 * n;
        self.prime[a] += n;
    }

    fn product(
        &mut self,
        d: usize,
        n: usize,
        inputs: usize,
        outputs: usize,
        last: bool,
        sum: bool,
    ) {
        let (p, q) = ((d + 1) % 3, (d + 2) % 3);
        let weights = inputs - outputs;
        let subsets = (outputs + 1) * (1 << weights) - 1 - inputs;
        let r = if last {
            &mut self.last
        } else {
            &mut self.early
        };
        r[d][q] += n * (subsets - usize::from(sum));
        self.prime[d] += 2 * n * subsets;
        for (i, j) in [(p, q), (q, p)] {
            r[i][j] += n * inputs;
            self.prime[i] += n * outputs * ((2 << weights) - 1 - usize::from(sum));
        }
    }

    fn finish(mut self, plan: &Plan) -> Vec<Links> {
        let groups = plan.query.groups;
        let total = plan.query.output == Output::Total;
        let bits = !total || groups > 1;
        let mut opened = if total { groups } else { 0 };
        for d in 0..3 {
            let (p, q, n) = ((d + 1) % 3, (d + 2) % 3, third(groups, d));
            if total {
                self.prepare[0][d][q] += groups;
            }
            if !bits {
                continue;
            }
            opened += pack(n, 1);
            if total {
                self.prepare[0][d][p] += pack(n, 61) + 5 * n + pack(n, 16);
                self.prime[d] += 61 * n;
                self.panels += n * 6;
            } else {
                self.prepare[0][d][p] += 2 * pack(n, 61) + 4 * (64 + 16 + 2) * n;
                self.prime[d] += 122 * n;
                for b in &mut self.binary {
                    *b += n * (16 * 64 + 256 * (16 + 2));
                }
            }
            let widths = if total {
                [64, 16, 4, 1]
            } else {
                [64, 64, 16, 1]
            };
            for (i, j) in [(p, q), (q, p)] {
                for (r, w) in self.prepare.iter_mut().zip(widths) {
                    r[i][j] += pack(n, w);
                }
            }
        }
        let mut schedule = vec![all(8), all(4)];
        schedule.extend(self.levels);
        schedule.extend(self.tests);
        if plan.needs_rows() {
            schedule.extend(self.maps);
            if plan.sizes.len() > 3 {
                schedule.push(self.early);
            }
            schedule.push(self.last);
            if groups > 1 {
                schedule.push(self.markers);
            }
        } else if !plan.sums_with_tests() {
            schedule.push(self.reshare);
        }
        schedule.extend(&self.prepare[..if bits { 4 } else { 1 }]);
        let steps = |n: usize, panels: usize| {
            let mut limit = 1 << 17;
            let chunks = if n + panels <= 1 << 26 {
                96
            } else if n + panels <= 1 << 30 {
                64
            } else {
                32
            };
            while limit * chunks < n + panels {
                limit *= 2;
            }
            let depth = |x: usize| x.next_power_of_two().ilog2() as usize;
            if panels == 0 && n < limit {
                return depth(n + 2);
            }
            let mut remaining = 2;
            let mut total = 0;
            for mut size in [n, panels] {
                while size != 0 {
                    let chunk = size.min(limit);
                    total += depth(chunk);
                    remaining += 1;
                    size -= chunk;
                }
            }
            total + depth(remaining)
        };
        for c in 0..3 {
            let folds = steps(self.prime[c], self.digits[c]) + steps(self.binary[c], self.panels);
            let packed = usize::from(self.panels > 0);
            let digits = usize::from(self.digits[c] > 0);
            self.extras[c][(c + 1) % 3] += 12 + 4 * folds + 252 * packed + 36 * digits;
            self.extras[c][(c + 2) % 3] += 12 + 4 * folds + 4 * packed + 4 * digits;
        }
        schedule.extend([self.extras, all(16), all(opened)]);
        schedule
    }
}

pub(super) fn predict(plan: &Plan) -> Vec<Links> {
    let mut cost = Cost::default();
    let rows = plan.needs_rows();
    let g = plan.query.groups;
    let sums = 1 + usize::from(g > 1 && plan.query.output == Output::Total);
    let cols = if plan.sums_with_tests() { g * sums } else { 0 };
    let wide = plan.rows + if g > 1 { g } else { 0 };
    let owners = (0..plan.holders())
        .filter(|&h| plan.query.fact_rows[h] != 0)
        .collect::<Vec<_>>()
        .repeat(plan.parts);
    let block = |f: usize| 3 * f / owners.len();
    for (j, size) in plan.sizes.iter().enumerate() {
        let bins = size.bins;
        let distinct = j == plan.query.joins.len();
        let (bound, weight) = if distinct {
            (&plan.query.fact_rows, Weight::Absent)
        } else {
            let join = &plan.query.joins[j];
            (&join.register_rows, join.weight)
        };
        let stored = bound.iter().filter(|&&n| n != 0).count();
        let mut counts = vec![0; owners.len()];
        let mut tests = vec![];
        for &(reg, step) in &size.steps {
            let mut selected = vec![];
            let amount = match weight {
                Weight::Pairs { max_amount } => {
                    Some((max_amount * bound[reg] as u64).max(1).ilog2() as usize + 1)
                }
                _ => None,
            };
            for (f, &h) in owners.iter().enumerate() {
                let shared = if distinct {
                    reg < h
                } else {
                    h != reg || stored == 1
                };
                if shared {
                    selected.push(f);
                    counts[f] += 1;
                }
            }
            if !selected.is_empty() {
                let store = 4 * ((bins / size.bucket - 1) * step / 64) + 128;
                for b in &mut cost.binary {
                    *b += 2 * store;
                }
            }
            if amount.is_some() {
                tests.push((selected, amount));
            }
        }
        let active: Vec<_> = (0..owners.len()).filter(|&f| counts[f] > 0).collect();
        if !matches!(weight, Weight::Pairs { .. }) {
            for k in 2..=stored {
                let count = counts.iter().filter(|&&n| n == k).count();
                if count > 0 {
                    cost.binary_tree(count * bins, k);
                }
            }
            tests.push((active.clone(), None));
        }
        for (batch, amount) in tests {
            let size = bins * batch.len();
            for (i, &f) in batch.iter().enumerate() {
                if rows {
                    cost.test((block(f) + j) % 3, bins, amount, cols);
                } else {
                    // Packing ends at a table boundary too.
                    for d in 0..3 {
                        let start = (d * size / 3).max(i * bins);
                        let end = ((d + 1) * size / 3).min((i + 1) * bins);
                        if end > start {
                            cost.test(d, end - start, amount, cols);
                        }
                    }
                }
            }
        }
        if rows {
            for f in active {
                let d = block(f);
                let (p, q) = ((d + 1) % 3, (d + 2) % 3);
                let (first, last) = match j % 3 {
                    0 => ([p, q, d], [p, d, q]),
                    1 => ([d, q, p], [p, d, q]),
                    _ => ([d, p, q], [q, d, p]),
                };
                let n = (plan.rows + bins).max(wide);
                cost.map(0, first, n);
                cost.map(1, last, n);
                if matches!(weight, Weight::Pairs { .. }) && stored > 1 && bound[owners[f]] != 0 {
                    for &side in &first[..2] {
                        cost.prime[side] += bins;
                    }
                }
            }
        } else if cols == 0 {
            for i in 0..3 {
                cost.reshare[i][(i + 2) % 3] += active.len() * bins;
                cost.prime[i] += 2 * active.len() * bins;
            }
        }
    }
    if rows {
        let joins = plan.sizes.len();
        for f in 0..owners.len() {
            let d = block(f);
            let k = if joins > 3 {
                let parts = joins.div_ceil(4);
                for i in 0..parts {
                    let w = (i + 1) * joins / parts - i * joins / parts;
                    cost.product(d, wide, w, 1, false, false);
                }
                parts
            } else {
                joins
            };
            cost.product(d, wide, k + sums, sums, true, g == 1);
            if g > 1 {
                cost.map(2, [(d + 1) % 3, (d + 2) % 3, d], wide * sums);
            } else if f + 1 == owners.len() || block(f + 1) != d {
                cost.last[d][(d + 2) % 3] += 1;
            }
        }
    }
    cost.finish(plan)
}

pub(super) fn check(plan: &Plan, holders: &[HolderRows]) -> [Outcome; 3] {
    let schedule = predict(plan);
    let (_, inputs) = expected_links(plan);
    let actual = std::sync::Mutex::new(vec![[vec![], vec![], vec![]]; holders.len() + 3]);
    let results = intercept(plan, holders, true, &|(from, to), index, message| {
        if from >= 3 || index != 0 {
            actual.lock().unwrap()[from][to].push(message.len() + 1);
        }
    });
    let actual = actual.into_inner().unwrap();
    let outcomes: [Outcome; 3] = results
        .into_iter()
        .map(Result::unwrap)
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    for (p, o) in outcomes.iter().enumerate() {
        assert_eq!(
            o.phases.iter().map(|x| x.traffic.rounds).sum::<u64>(),
            schedule.len() as u64
        );
        let mut sent = 0;
        for q in 0..3 {
            let expected = schedule
                .iter()
                .map(|r| r[p][q])
                .filter(|&n| n > 0)
                .map(|n| n + 1)
                .collect::<Vec<_>>();
            assert_eq!(actual[p][q], expected, "{p} -> {q} {:?}", plan.query);
            sent += expected.iter().sum::<usize>();
        }
        assert_eq!(
            o.phases.iter().map(|x| x.traffic.sent_bytes).sum::<u64>(),
            8 * sent as u64
        );
        let mut input = 0;
        for (h, expected) in inputs.iter().enumerate() {
            assert_eq!(actual[3 + h][p].iter().sum::<usize>(), expected[p]);
            input += expected[p];
        }
        assert_eq!(
            o.phases.iter().map(|x| x.traffic.input_bytes).sum::<u64>(),
            8 * input as u64
        );
    }
    outcomes
}
