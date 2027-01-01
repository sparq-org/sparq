//! Measures joins on a few rows from the indexes, so that the order of the joins does not
//! rest on the assumption that patterns are independent.
//!
//! This follows index-based join sampling (Leis et al., CIDR 2017). An index counts the
//! matches of a row in the next pattern without reading them. The mean over evenly spaced
//! rows gives the size of the join, and evenly spaced matches stand for its result. Only
//! the joins of the chosen plan are measured. If that changes the plan, its joins follow.

use super::*;
use crate::dp::{DpConfig, JoinTree, QueryGraph};

/// The least and the most rows that stand for one input.
const ROWS: (usize, usize) = (8, 64);
/// The lookups that measure one join.
const FIRST: usize = 2 * ROWS.0;
/// The cost that a plan has to have for each lookup that measures it.
const SHARE: f64 = 256.0;
/// A range this many times larger than the cost of the plan makes a wrong estimate so
/// expensive that the first join is measured anyway.
const RISK: f64 = 32.0;
/// Splits that the planner compares in the time of one lookup.
const SPLITS: usize = 64;
/// Rows of a sample that the estimate of the planner counts for.
const PLANNED: f64 = 4.0;
/// Plan again only if a plan costs this many times more or less than expected.
const SURPRISE: f64 = 1.2;

/// The result of a join. Its rows are the matches of some earlier rows in one pattern.
struct Sample {
    size: f64,
    pattern: usize,
    /// Rows of the join without `pattern`, with a value per variable, and their matches.
    from: Vec<(Vec<Id>, usize)>,
}

pub(super) struct Sampler<'a> {
    graph: &'a Graph,
    prepared: &'a [Prepared],
    /// Per pattern and position, the index of the variable.
    vars: &'a [[Option<usize>; 3]],
    /// By the set of joined patterns.
    samples: FxHashMap<u64, Sample>,
    used: usize,
    limit: usize,
}

impl<'a> Sampler<'a> {
    pub(super) fn new(
        graph: &'a Graph,
        prepared: &'a [Prepared],
        vars: &'a [[Option<usize>; 3]],
    ) -> Self {
        Self {
            graph,
            prepared,
            vars,
            samples: FxHashMap::default(),
            used: 0,
            limit: 0,
        }
    }

    /// Measures the joins of `plan` and plans again, until the cost is no surprise.
    pub(super) fn refine(
        &mut self,
        qg: &mut QueryGraph,
        plan: JoinTree,
        cfg: DpConfig,
    ) -> JoinTree {
        let cost = qg.cost(&plan);
        let risk = |p: &Prepared| p.est as f64 >= RISK * cost;
        if self.raise_limit(qg, &plan) && self.prepared.iter().any(risk) {
            self.limit = self.limit.max(FIRST);
        }
        if self.limit < FIRST {
            return plan;
        }
        let mut best: Option<JoinTree> = None;
        let mut next = plan;
        loop {
            let expected = qg.cost(&next);
            let measured = loop {
                if self.measure_inputs(qg, &next).is_some() {
                    break true;
                }
                // The first joins can show that the plan is worth more lookups.
                if !self.raise_limit(qg, &next) {
                    break false;
                }
            };
            let cost = qg.cost(&next);
            self.raise_limit(qg, &next);
            // Joins that were not measured may cost more than expected.
            let margin = if measured { 1.0 } else { 2.0 };
            let last = match best {
                Some(best) if qg.cost(&best) <= margin * cost => best,
                _ => next,
            };
            let better = expected > SURPRISE * cost;
            let worse = cost > SURPRISE * expected;
            let again = worse || self.measure_pairs(qg) || better;
            if !again || !worse && self.spend(qg.splits.get() / SPLITS).is_none() {
                return last;
            }
            next = match crate::dp::plan(qg, cfg.max_subgraphs) {
                Some(next) if next != last => next,
                _ => return last,
            };
            best = Some(last);
        }
    }

    /// An expensive plan is worth a look at the joins that it does not start with. Returns
    /// whether one of them is much smaller than expected.
    fn measure_pairs(&mut self, qg: &mut QueryGraph) -> bool {
        let pairs: Vec<_> = qg
            .pairs()
            .filter(|(a, b)| !self.samples.contains_key(&(1 << a | 1 << b)))
            .collect();
        let mut smaller = false;
        if self.used + FIRST * pairs.len() <= self.limit {
            for (a, b) in pairs {
                let (few, many) = if self.prepared[a].est <= self.prepared[b].est {
                    (a, b)
                } else {
                    (b, a)
                };
                let expected = qg.card(1 << a | 1 << b);
                if self.extend(qg, 1 << few, many).is_none() {
                    break;
                }
                smaller |= expected > SURPRISE * qg.card(1 << a | 1 << b);
            }
        }
        smaller
    }

    fn raise_limit(&mut self, qg: &QueryGraph, plan: &JoinTree) -> bool {
        // Lookups in a compressed store take longer.
        let share = SHARE * (bind_probe_cost(self.graph) / BIND_PROBE_COST) as f64;
        let limit = (qg.cost(plan) / share) as usize;
        let more = limit > self.limit;
        self.limit = limit.max(self.limit);
        more
    }

    fn spend(&mut self, lookups: usize) -> Option<()> {
        let used = self.used + lookups;
        (used <= self.limit).then(|| self.used = used)
    }

    /// The size of the whole result is the same for every plan.
    fn measure_inputs(&mut self, qg: &mut QueryGraph, plan: &JoinTree) -> Option<()> {
        if let JoinTree::Join(l, r) = plan {
            self.measure(qg, l)?;
            self.measure(qg, r)?;
        }
        Some(())
    }

    fn measure(&mut self, qg: &mut QueryGraph, plan: &JoinTree) -> Option<u64> {
        let (l, r) = match plan {
            JoinTree::Leaf(i) => return Some(1 << i),
            JoinTree::Join(l, r) => (self.measure(qg, l)?, self.measure(qg, r)?),
        };
        // The same number of rows represents the smaller input better.
        let (mut set, mut rest) = if qg.card(l) <= qg.card(r) {
            (l, r)
        } else {
            (r, l)
        };
        while rest != 0 {
            let next = qg.smallest_neighbour(set, rest)?;
            self.extend(qg, set, next)?;
            set |= 1 << next;
            rest &= !(1 << next);
        }
        Some(set)
    }

    /// Measures the join of the set `s` with one more pattern.
    fn extend(&mut self, qg: &mut QueryGraph, s: u64, pattern: usize) -> Option<()> {
        let joined = s | 1 << pattern;
        if self.samples.contains_key(&joined) {
            return Some(());
        }
        let (mut rows, size) = self.rows(s)?;
        let all = rows.len() as f64 >= size;
        if !all && rows.len() < ROWS.0 {
            rows.clear();
        }
        self.spend(rows.len())?;
        let mut from = Vec::with_capacity(rows.len());
        for row in rows {
            let count = self.graph.store().estimate(&self.bind(pattern, &row));
            from.push((row, count));
        }
        if !from.is_empty() {
            let n = from.len() as f64;
            let mean = from.iter().map(|(_, c)| *c as f64).sum::<f64>() / n;
            let squares = from
                .iter()
                .map(|(_, c)| (*c as f64 - mean).powi(2))
                .sum::<f64>();
            let measured = if all {
                mean * size
            } else {
                // A few rows can miss the ones with many matches, and too low an estimate
                // does more harm than one that is too high. So add the standard error, and
                // count the estimate of the planner like some more rows.
                let known = n / (n + PLANNED);
                known * (mean + squares.sqrt() / n) * size + (1.0 - known) * qg.card(joined)
            };
            qg.set_card(joined, measured);
        }
        let size = qg.card(joined);
        self.samples.insert(
            joined,
            Sample {
                size,
                pattern,
                from,
            },
        );
        Some(())
    }

    /// Evenly spaced rows of the join of the set `s`, and its size.
    fn rows(&mut self, s: u64) -> Option<(Vec<Vec<Id>>, f64)> {
        if s.is_power_of_two() {
            let pattern = s.trailing_zeros() as usize;
            let est = self.prepared[pattern].est;
            let vars = self
                .vars
                .iter()
                .flatten()
                .flatten()
                .max()
                .map_or(0, |v| v + 1);
            self.samples.entry(s).or_insert_with(|| Sample {
                size: est as f64,
                pattern,
                from: vec![(vec![NO_ID; vars], est)],
            });
        }
        let total: usize = self.samples.get(&s)?.from.iter().map(|(_, c)| c).sum();
        let most = (self.limit / (4 * self.prepared.len())).clamp(ROWS.0, ROWS.1);
        let n = total.min(most);
        if n == 0 {
            return Some((Vec::new(), self.samples.get(&s)?.size));
        }
        self.spend(n)?;
        let Sample {
            size,
            pattern,
            from,
        } = self.samples.get(&s)?;
        let mut from = from.iter();
        let (mut current, mut before) = (from.next()?, 0);
        let mut rows = Vec::with_capacity(n);
        for i in 0..n {
            let at = (total * i + total / 2) / n;
            while at >= before + current.1 {
                before += current.1;
                current = from.next()?;
            }
            let found = self.bind(*pattern, &current.0);
            // A pending change can hide the row.
            if let Some(found) = self.graph.store().row_at(&found, at - before) {
                rows.push(self.extended(*pattern, &current.0, found));
            }
        }
        Some((rows, *size))
    }

    /// The row with the values that a match of the pattern adds.
    fn extended(&self, pattern: usize, row: &[Id], found: [Id; 3]) -> Vec<Id> {
        let mut row = row.to_vec();
        for (var, id) in self.vars[pattern].iter().zip(found) {
            if let Some(var) = var {
                row[*var] = id;
            }
        }
        row
    }

    /// The pattern with the values of `row` filled in.
    fn bind(&self, pattern: usize, row: &[Id]) -> IdPattern {
        let mut bound = self.prepared[pattern].id_pat;
        for (slot, var) in bound.iter_mut().zip(self.vars[pattern]) {
            let value = var.map(|v| row[v]).filter(|id| *id != NO_ID);
            *slot = slot.or(value);
        }
        bound
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write;

    const CFG: DpConfig = DpConfig {
        max_subgraphs: 4096,
    };

    /// A graph from lines of Turtle, with plain and with compressed indexes.
    fn graphs(write: impl Fn(&mut String)) -> [Graph; 2] {
        let mut ttl = String::from("@prefix : <urn:> .\n");
        write(&mut ttl);
        let graph = Graph::load_str(&ttl, "turtle").unwrap();
        [graph.fork(), graph.into_compressed()]
    }

    /// A query with one string per pattern.
    struct Case<'a> {
        graph: &'a Graph,
        body: &'a [&'a str],
        prepared: Vec<Prepared>,
        vars: Vec<[Option<usize>; 3]>,
        qg: QueryGraph,
    }

    impl<'a> Case<'a> {
        fn new(graph: &'a Graph, body: &'a [&'a str]) -> Self {
            let query = format!("PREFIX : <urn:> SELECT * {{ {} }}", body.join(" . "));
            let prepared = prepare_bgp(graph, &wcoj_tests::bgp(&query)).unwrap();
            let (qg, vars) = query_graph(graph, &prepared);
            Self {
                graph,
                body,
                prepared,
                vars,
                qg,
            }
        }

        fn blind_plan(&self) -> JoinTree {
            crate::dp::plan(&self.qg, CFG.max_subgraphs).unwrap()
        }

        /// The plan after sampling, the lookups, and their limit.
        fn refined_plan(&mut self) -> (JoinTree, usize, usize) {
            let plan = self.blind_plan();
            let mut sampler = Sampler::new(self.graph, &self.prepared, &self.vars);
            let plan = sampler.refine(&mut self.qg, plan, CFG);
            (plan, sampler.used, sampler.limit)
        }

        /// How many rows the patterns of `set` have together.
        fn size(&self, set: u64) -> usize {
            let body = self.body.iter().enumerate();
            let chosen: Vec<_> = body
                .filter(|(i, _)| set >> i & 1 == 1)
                .map(|(_, p)| *p)
                .collect();
            let query = format!("PREFIX : <urn:> SELECT * {{ {} }}", chosen.join(" . "));
            let run = || crate::query(self.graph, &query).unwrap().rows.len();
            crate::without_dp_planner(run)
        }

        /// The rows that the joins before the last one write.
        fn written(&self, plan: &JoinTree) -> usize {
            fn sets(plan: &JoinTree, out: &mut Vec<u64>) -> u64 {
                match plan {
                    JoinTree::Leaf(i) => 1 << i,
                    JoinTree::Join(l, r) => {
                        let set = sets(l, out) | sets(r, out);
                        out.push(set);
                        set
                    }
                }
            }
            let mut joins = Vec::new();
            sets(plan, &mut joins);
            joins.pop();
            joins.into_iter().map(|set| self.size(set)).sum()
        }
    }

    #[test]
    fn dependent_patterns_change_the_plan() {
        // The few subjects with the tag have most of the links, except the first ones.
        let graphs = graphs(|ttl| {
            for s in 0..36_000 {
                writeln!(ttl, ":s{s} :link :o{} ; :part 1, 2, 3, 4 .", s % 50).unwrap();
                if s % 40 == 0 {
                    writeln!(ttl, ":s{s} :tag :hot .").unwrap();
                    let links = if s < 9000 { 0 } else { 40 };
                    (0..links).for_each(|o| writeln!(ttl, ":s{s} :link :x{o} .").unwrap());
                }
            }
        });
        for graph in &graphs {
            let mut case = Case::new(graph, &["?s :tag :hot", "?s :link ?o", "?s :part ?p"]);
            let links = 900 + 675 * 40;
            assert_eq!(case.written(&case.blind_plan()), links);
            let (plan, ..) = case.refined_plan();
            assert_eq!(case.written(&plan), 900 * 4);
            let share = case.qg.card(0b011) / links as f64;
            assert!((0.6..1.2).contains(&share), "{share}");
            // The executor takes the same plan.
            assert_eq!(plan_bgp_dp(graph, &case.prepared, CFG), Some(plan));
        }
    }

    #[test]
    fn an_empty_join_comes_first() {
        // No subject has both :b and :c. The planner would start with :a.
        let graphs = graphs(|ttl| {
            for s in 0..9000 {
                let half = if s % 2 == 0 { "b" } else { "c" };
                writeln!(ttl, ":s{s} :{half} 1, 2, 3 .").unwrap();
                if s % 3 > 0 {
                    writeln!(ttl, ":s{s} :a {}, 8 .", s % 7).unwrap();
                }
            }
        });
        for graph in &graphs {
            let mut case = Case::new(graph, &["?s :a ?x", "?s :b ?y", "?s :c ?z"]);
            assert_ne!(case.written(&case.blind_plan()), 0);
            let (plan, ..) = case.refined_plan();
            assert_eq!(case.written(&plan), 0);
        }
    }

    #[test]
    fn sizes_are_exact_when_every_row_is_drawn() {
        let graphs = graphs(|ttl| {
            for s in 0..200 {
                writeln!(ttl, ":s{s} :part :p{}, :p{} .", s % 5, s % 11 + 5).unwrap();
                writeln!(ttl, ":p{} :name {s} .", s % 13).unwrap();
            }
            writeln!(ttl, ":s1 :tag :t . :s2 :tag :t . :s7 :tag :t .").unwrap();
        });
        let body = ["?s :tag :t", "?s :part ?p", "?p :name ?n"];
        for graph in &graphs {
            let mut case = Case::new(graph, &body);
            let mut sampler = Sampler::new(graph, &case.prepared, &case.vars);
            sampler.limit = usize::MAX;
            for (set, pattern) in [(0b001, 1), (0b011, 2)] {
                sampler.extend(&mut case.qg, set, pattern).unwrap();
                let joined = set | 1 << pattern;
                assert_eq!(case.qg.card(joined).round() as usize, case.size(joined));
            }
        }
    }

    #[test]
    fn a_sample_without_matches_does_not_mean_an_empty_join() {
        let graphs = graphs(|ttl| {
            for s in 0..5000 {
                let other = if s == 4321 { s } else { s + 5000 };
                writeln!(ttl, ":s{s} :a 1 . :s{other} :b 1 . :s{s} :c 1 .").unwrap();
            }
        });
        for graph in &graphs {
            let mut case = Case::new(graph, &["?s :a ?x", "?s :b ?y", "?s :c ?z"]);
            let before = case.qg.card(0b011);
            let mut sampler = Sampler::new(graph, &case.prepared, &case.vars);
            sampler.limit = 1000;
            sampler.extend(&mut case.qg, 0b001, 1).unwrap();
            let after = case.qg.card(0b011);
            assert!((1.0..before / 2.0).contains(&after), "{before} {after}");
        }
    }

    #[test]
    fn the_cost_of_a_plan_limits_its_lookups() {
        let links = |n: usize| {
            graphs(move |ttl| {
                for s in 0..n {
                    let (o, p) = (s * 7 % n, s * 3 % (n / 2));
                    writeln!(ttl, ":s{s} :a :s{o} ; :b :s{p} ; :c {} .", s % 9).unwrap();
                }
            })
        };
        let body = ["?s :a ?t", "?t :b ?u", "?u :c ?x", "?s :b ?v", "?v :c ?y"];
        for graph in &links(100) {
            let mut case = Case::new(graph, &body);
            let blind = case.blind_plan();
            let (plan, used, _) = case.refined_plan();
            assert_eq!((plan, used), (blind, 0));
        }
        for n in [400, 600, 800, 1000, 2000, 4000] {
            let limits = links(n).map(|graph| {
                let mut case = Case::new(&graph, &body);
                let (_, used, limit) = case.refined_plan();
                assert!(used <= limit, "{used} of {limit}");
                assert!(limit as f64 * SHARE < 2.0 * case.qg.cost(&case.blind_plan()));
                limit
            });
            assert!(
                limits[1] < limits[0],
                "a compressed store takes longer: {limits:?}"
            );
        }
    }

    #[test]
    fn a_large_range_makes_a_cheap_plan_worth_a_look() {
        // The planner expects one row per key, so the last join looks cheap.
        let graphs = graphs(|ttl| {
            for s in 0..80_000 {
                let group = if s < 20_000 { s } else { 0 };
                writeln!(ttl, ":s{s} :of :g{group} .").unwrap();
            }
            for (tag, groups) in [(1, 100), (2, 200), (3, 400), (4, 800)] {
                for g in 0..groups {
                    writeln!(ttl, ":g{g} :tag {tag} ; :size{tag} {g} .").unwrap();
                }
            }
        });
        for graph in &graphs {
            let sampled = |tag: usize| {
                let (tag, size) = (format!("?g :tag {tag}"), format!("?g :size{tag} ?n"));
                let body = [tag.as_str(), size.as_str(), "?s :of ?g"];
                let mut case = Case::new(graph, &body);
                let blind = case.blind_plan();
                let mut sampler = Sampler::new(graph, &case.prepared, &case.vars);
                sampler.raise_limit(&case.qg, &blind);
                sampler.limit < FIRST && case.refined_plan().1 > 0
            };
            assert!((1..=4).any(sampled));
        }
    }

    #[test]
    fn answers_do_not_depend_on_samples() {
        let mut seed = 5u64;
        let mut below = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 33) % n
        };
        let mut ttl = String::from("@prefix : <urn:> .\n");
        for s in 0..3000 {
            for p in ["a", "b", "c", "d"] {
                // Half of the links go to a few nodes.
                let to = if below(2) == 0 { below(4) } else { below(3000) };
                if below(4) > 0 {
                    writeln!(ttl, ":n{s} :{p} :n{to} .").unwrap();
                }
            }
        }
        let bodies: [&[&str]; 4] = [
            &["?x :a ?y", "?x :b ?z", "?y :c ?z"],
            &["?x :a :n1", "?x :b ?y", "?y :c ?z", "?z :d ?x"],
            &["?x :a ?y", "?y :b ?z", "?z :c :n2", "?x :d :n3"],
            &["?x :a :n1", "?x :b ?y", "?x :c ?y", "?x :d ?z"],
        ];
        let loaded = Graph::load_str(&ttl, "turtle").unwrap();
        let mut changed = loaded.fork();
        let update =
            "PREFIX : <urn:> DELETE { ?x :a ?y } INSERT { ?y :b ?x } WHERE { ?x :a ?y ; :d :n1 }";
        crate::update_in_place(&mut changed, update).unwrap();
        let mut lookups = 0;
        for graph in [
            loaded.fork(),
            loaded.into_compressed(),
            changed.fork(),
            changed.into_compressed(),
        ] {
            for body in bodies {
                let query = format!("PREFIX : <urn:> SELECT * {{ {} }}", body.join(" . "));
                let run = || {
                    let rows = crate::query(&graph, &query).unwrap().rows;
                    let mut rows: Vec<_> = rows.iter().map(|row| format!("{row:?}")).collect();
                    rows.sort_unstable();
                    rows
                };
                assert_eq!(run(), crate::without_dp_planner(run), "{body:?}");
                lookups += Case::new(&graph, body).refined_plan().1;
            }
        }
        assert!(lookups > 100, "{lookups}");
    }
}
