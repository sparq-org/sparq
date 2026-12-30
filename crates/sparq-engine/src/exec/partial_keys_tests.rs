use super::partial_keys::WORK;
use super::*;

/// A xorshift generator.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
}

/// Rows over some of five variables. Each of a few kinds of rows binds other ones.
fn table(random: &mut Random, most: usize) -> Bindings {
    let mut names = vec!["a", "b", "c", "d", "e"];
    for _ in 0..random.below(4) {
        names.remove(random.below(names.len()));
    }
    let first = random.below(names.len());
    names.rotate_left(first);
    let (kinds, often) = (1 + random.below(4), random.below(4));
    let kinds: Vec<u64> = (0..kinds)
        .map(|_| (0..5).fold(0, |bits, i| bits | u64::from(random.below(4) >= often) << i))
        .collect();
    let values = 1 + random.below(25);
    let rows = (0..random.below(most + 1)).map(|_| {
        let kind = kinds[random.below(kinds.len())];
        let cell = |i: usize| match kind >> i & 1 {
            1 => random.below(values) as Id + 1,
            _ => NO_ID,
        };
        (0..names.len()).map(cell).collect()
    });
    let rows = rows.collect();
    let vars = names.into_iter().map(Variable::new_unchecked).collect();
    Bindings::unsorted(vars, rows)
}

/// The pairs of rows that agree, whether they bind a common variable, and the joined row.
fn pairs(left: &Bindings, right: &Bindings) -> Vec<(usize, bool, Row)> {
    let mut pairs = Vec::new();
    for (i, l) in left.rows.iter().enumerate() {
        for r in &right.rows {
            let mut row = l.clone();
            let (mut agree, mut common) = (true, false);
            for (c, v) in right.vars.iter().enumerate() {
                match left.col(v) {
                    None => row.push(r[c]),
                    Some(at) if l[at] == NO_ID => row[at] = r[c],
                    Some(at) if r[c] != NO_ID => {
                        agree &= l[at] == r[c];
                        common = true;
                    }
                    Some(_) => {}
                }
            }
            if agree {
                pairs.push((i, common, row));
            }
        }
    }
    pairs
}

fn copy(b: &Bindings) -> Bindings {
    Bindings::unsorted(b.vars.clone(), b.rows.clone())
}

fn columns(b: &Bindings, order: &[Variable]) -> Vec<Row> {
    let at: Vec<usize> = order.iter().map(|v| b.col(v).unwrap()).collect();
    b.rows
        .iter()
        .map(|r| at.iter().map(|&c| r[c]).collect())
        .collect()
}

fn sorted(mut rows: Vec<Row>) -> Vec<Row> {
    rows.sort();
    rows
}

#[test]
fn random_tables_join_as_defined() {
    let count = std::env::var("JOINS").map_or(300, |n| n.parse().unwrap());
    let start: u64 = std::env::var("JOINS_SEED").map_or(1, |n| n.parse().unwrap());
    let graph = Graph::load_str("", "turtle").unwrap();
    let mut local = LocalVocab::default();
    let (mut looked_up, mut large) = (0, 0);
    for seed in 0..count {
        let random = &mut Random((start + seed).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let (left, right) = (table(random, 180), table(random, 180));
        let pairs = pairs(&left, &right);
        let (vars, _, _) = join_layout(&left, &right);
        WORK.set((0, 0));

        let joined = join_bindings(copy(&left), copy(&right));
        let expected = pairs.iter().map(|p| p.2.clone()).collect();
        assert_eq!(sorted(columns(&joined, &vars)), sorted(expected), "{seed}");

        // The solutions of the rows on the left come in the order of these rows.
        let mut expected = Vec::new();
        let mut ends = Vec::new();
        let mut next = pairs.iter().peekable();
        for (i, row) in left.rows.iter().enumerate() {
            let before = expected.len();
            while let Some((_, _, row)) = next.next_if(|p| p.0 == i) {
                expected.push(row.clone());
            }
            if before == expected.len() {
                let mut row = row.clone();
                row.resize(vars.len(), NO_ID);
                expected.push(row);
            }
            ends.push((before, expected.len()));
        }
        let shared = left.vars.iter().filter(|v| right.col(v).is_some()).count();
        let joined = left_outer_join(&graph, &mut local, copy(&left), copy(&right), None);
        let mut joined = columns(&joined.unwrap(), &vars);
        assert_eq!(joined.len(), expected.len(), "{seed}");
        if shared == 1 {
            // A merge join sorts them.
            ends = vec![(0, expected.len())];
        }
        for (start, end) in ends {
            joined[start..end].sort();
            expected[start..end].sort();
        }
        assert_eq!(joined, expected, "{seed}");

        let removed: FxHashSet<usize> = pairs.iter().filter(|p| p.1).map(|p| p.0).collect();
        let kept = left.rows.iter().enumerate();
        let kept: Vec<Row> = kept
            .filter(|(i, _)| !removed.contains(i))
            .map(|(_, r)| r.clone())
            .collect();
        assert_eq!(minus_bindings(left, right).rows, kept, "{seed}");

        looked_up += usize::from(WORK.get().1 > 0);
        large += usize::from(pairs.len() > 500);
    }
    println!("{looked_up} with tables, {large} with many matches");
    assert!(looked_up * 4 > count as usize && large * 10 > count as usize);
}

/// `rows` rows of `columns` columns. Row `i` binds those of its kind, and has the number `i`.
fn numbered(names: &str, rows: usize, bound: impl Fn(usize, usize) -> bool) -> Bindings {
    let vars: Vec<_> = names
        .chars()
        .map(|c| Variable::new_unchecked(c.to_string()))
        .collect();
    let cell = |i, c| if bound(i, c) { i as Id + 1 } else { NO_ID };
    let rows = (0..rows).map(|i| (0..vars.len()).map(|c| cell(i, c)).collect());
    let rows = rows.collect();
    Bindings::unsorted(vars, rows)
}

type Join = fn(Bindings, Bindings) -> Bindings;

fn outer(left: Bindings, right: Bindings) -> Bindings {
    let graph = Graph::load_str("", "turtle").unwrap();
    left_outer_join(&graph, &mut LocalVocab::default(), left, right, None).unwrap()
}

/// The rows of a UNION bind ?a or ?b. Few of them are compared with all of the others.
#[test]
fn few_rows_are_compared_one_by_one() {
    let known = || numbered("ab", 3000, |_, _| true);
    let some = || numbered("abx", 3000, |i, c| c != i % 2);
    let joins: [(&str, Join, usize, usize); 3] = [
        ("join", join_bindings, 3000, 1),
        ("outer", outer, 3000, 1),
        ("minus", minus_bindings, 0, 1),
    ];
    for (name, join, rows, tables) in joins {
        for swap in [false, true] {
            WORK.set((0, 0));
            let result = if swap {
                join(some(), known())
            } else {
                join(known(), some())
            };
            assert_eq!(result.rows.len(), rows, "{name}");
            // Rows with ?a and rows with ?b look for different keys.
            let kinds = if swap { 2 } else { 1 };
            assert_eq!(WORK.get(), (32 * kinds, tables * kinds), "{name} {swap}");
        }
    }
}

/// When comparing is cheaper, or tables would take too much memory.
#[test]
fn rows_are_compared_without_a_table() {
    let left = |rows| numbered("abcdefg", rows, |_, c| c < 6);
    let right = |rows, kinds: usize| {
        numbered("abcdefgx", rows, move |i, c| {
            c > 5 || (i % kinds) >> c & 1 == 0
        })
    };
    for (left, right, tables, compared) in [
        (left(500), right(500, 2), 1, 32),
        (left(32), right(500, 2), 0, 32),
        (left(33), right(500, 2), 1, 32),
        // Few rows.
        (left(500), right(15, 2), 0, 500),
        (left(500), right(16, 1), 1, 32),
        // Each row would look into many tables.
        (left(500), right(500, 31), 1, 32),
        (left(500), right(500, 32), 0, 500),
        (left(500), right(2000, 32), 1, 32),
        (left(500), right(2000, 33), 0, 500),
        // Rows that bind other columns have their own table, but only the first eight.
        (right(500, 8), left(500), 8, 256),
        (right(990, 9), left(500), 8, 256 + 110),
    ] {
        let name = format!("{} {}", left.rows.len(), right.rows.len());
        let pairs = pairs(&left, &right).into_iter();
        let removed: FxHashSet<_> = pairs.filter(|p| p.1).map(|p| p.0).collect();
        let kept = left.rows.len() - removed.len();
        WORK.set((0, 0));
        assert_eq!(minus_bindings(left, right).rows.len(), kept, "{name}");
        assert_eq!(WORK.get(), (compared, tables), "{name}");
    }
}

#[test]
fn limits_hold_for_partial_keys() {
    let left = || numbered("ab", 3000, |_, _| true);
    let right = || numbered("abx", 3000, |i, c| c != i % 2);
    // A table is not worth failing the query.
    let budget = |max_bytes| crate::QueryBudget {
        max_bytes: Some(max_bytes),
        ..crate::QueryBudget::unlimited()
    };
    for (max_bytes, tables) in [(400_000, 1), (100_000, 0)] {
        WORK.set((0, 0));
        budget::with_budget(&budget(max_bytes), || {
            assert_eq!(minus_bindings(left(), right()).rows.len(), 0);
            assert!(!budget::exhausted(0));
        });
        assert_eq!(WORK.get().1, tables);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let late = crate::QueryBudget {
            deadline: Some(std::time::Instant::now()),
            ..crate::QueryBudget::unlimited()
        };
        // MINUS looks at the deadline while it compares its first row.
        for (join, compared) in [(join_bindings as Join, 0), (minus_bindings, 1)] {
            WORK.set((0, 0));
            let result = budget::with_budget(&late, || join(left(), right()));
            assert_eq!((result.rows.len(), WORK.get()), (0, (compared, 0)));
        }
    }
    // Each pair of rows is a solution. The join stops soon after the limit.
    let unbound = |rows| numbered("ab", rows, |_, _| false);
    for (rows, others, most) in [(2000, 2000, 100_000), (15, 3000, 1000)] {
        let few = crate::QueryBudget {
            max_rows: Some(most),
            ..crate::QueryBudget::unlimited()
        };
        let result = budget::with_budget(&few, || join_bindings(unbound(rows), unbound(others)));
        let rows = result.rows.len();
        assert!((most + 1..most + 10_000).contains(&rows), "{rows}");
    }
}

#[test]
fn rows_of_the_smaller_side_are_looked_up() {
    let many = || numbered("ab", 3000, |i, c| c != i % 2);
    let few = || numbered("ab", 20, |_, _| true);
    for swap in [false, true] {
        WORK.set((0, 0));
        let result = if swap {
            join_bindings(few(), many())
        } else {
            join_bindings(many(), few())
        };
        assert_eq!((result.rows.len(), WORK.get()), (20, (64, 2)));
    }
}

/// The bound columns have to fit into 64 bits.
#[test]
fn many_shared_columns_are_compared() {
    for (columns, tables) in [(64, 1), (65, 0)] {
        let names: String = (0..columns).map(|i| char::from(b'0' + i)).collect();
        let last = usize::from(columns) - 1;
        let left = || numbered(&names, 100, |_, _| true);
        let right = || numbered(&names, 100, |_, c| c == last);
        WORK.set((0, 0));
        assert_eq!(join_bindings(left(), right()).rows.len(), 100);
        assert_eq!(minus_bindings(left(), right()).rows.len(), 0);
        assert_eq!(WORK.get().1, 2 * tables, "{columns}");
    }
}
