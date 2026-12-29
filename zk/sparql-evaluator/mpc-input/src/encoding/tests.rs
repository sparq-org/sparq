use super::*;

const VECTOR: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../crates/sparq-mpc/tests/data/three-party-store.txt"
));

fn bytes(hex: &str) -> [u8; 32] {
    assert_eq!(hex.len(), 64);
    std::array::from_fn(|i| u8::from_str_radix(&hex[2 * i..][..2], 16).unwrap())
}

fn field<'a>(text: &'a str, prefix: &str) -> &'a str {
    text.lines()
        .find_map(|line| line.strip_prefix(prefix))
        .unwrap()
}

fn words(section: &str, name: &str) -> Vec<u64> {
    let mut fields = section.split_whitespace();
    assert_eq!(fields.next(), Some(name));
    let len: usize = fields.next().unwrap().parse().unwrap();
    let words: Vec<_> = fields
        .map(|w| u64::from_str_radix(w, 16).unwrap())
        .collect();
    assert_eq!(words.len(), len);
    words
}

#[test]
fn engine_store_vector() {
    let (small, large) = VECTOR.split_once("\n# A second plan.").unwrap();
    check_store_example(small);
    // Its windows start at different words, and one key is in its second bucket.
    check_store_example(large);
    assert!(field(large, "M ").parse::<u32>().unwrap() > 2);
    assert!(large.contains("\nchosen 1 bucket "));
}

fn check_store_example(example: &str) {
    let mut sections = example.trim().split("\n\n").peekable();
    let plan = sections.next().unwrap();
    let run = bytes(field(plan, "run "));
    let digest = bytes(field(plan, "digest "));
    let digest =
        std::array::from_fn(|i| u64::from_le_bytes(digest[8 * i..][..8].try_into().unwrap()));
    let number = |prefix| field(plan, prefix).parse::<u32>().unwrap();
    let (holder, join, buckets, step) = (
        number("holder "),
        number("join "),
        number("M "),
        number("q "),
    );
    let bucket = number("bucket ");
    assert_eq!(buckets * bucket, number("B "));
    let seed = store_key(&digest, holder, join);
    assert_eq!(seed, bytes(field(plan, "stream_key ")));
    let mut register = field(plan, "register pairs:").split_whitespace();
    let max_amount = register.next().unwrap().parse().unwrap();
    let max_rows = register.nth(holder as usize).unwrap().parse().unwrap();
    let layout = StoreLayout::new(buckets, step, max_rows, Some(max_amount)).unwrap();
    let bits = layout.bits.unwrap();
    assert_eq!(bits, number("l ") as usize);

    let key_and_rows = |section: &str| {
        let key = JoinKey::of_term(field(section, "key "));
        assert_eq!(
            key.0.map(u64::to_le_bytes).concat(),
            bytes(field(section, "key_hash "))
        );
        let rows = key.store_rows(&run, join, buckets as usize);
        for (i, (u, row)) in rows.iter().enumerate() {
            let prefix = format!("candidate {i} ");
            assert_eq!(
                field(section, &prefix),
                format!("bucket {u} row {row:032x}")
            );
        }
        (key, rows)
    };
    let mut equations = vec![];
    while let Some(section) = sections.next_if(|s| s.starts_with("register amount ")) {
        let amount: u64 = field(section, "register amount ").parse().unwrap();
        let (_, rows) = key_and_rows(section);
        equations.extend(rows.map(|(u, row)| (u, row, amount)));
    }
    let (s, t) = layout.encode(equations.clone(), seed).unwrap();
    let t = t.unwrap();
    assert_eq!(s, words(sections.next().unwrap(), "S"));
    assert_eq!(t, words(sections.next().unwrap(), "T"));
    assert_eq!(
        pack(&t, bits).collect::<Vec<_>>(),
        words(sections.next().unwrap(), "T_packed")
    );
    let digits = bits.div_ceil(4);
    let dot = |store: &[u64], u: usize, row: u128| {
        let start = 4 * (u * step as usize / 64);
        (0..128)
            .filter(|i| row >> i & 1 == 1)
            .fold(0, |sum, i| sum ^ store[start + i])
    };
    for (u, row, amount) in equations {
        assert_eq!((dot(&s, u, row), dot(&t, u, row)), (0, amount));
    }

    let facts: Vec<_> = sections
        .take_while(|s| s.starts_with("fact holder "))
        .collect();
    assert_eq!(facts.len(), 2);
    for section in facts {
        let (_, rows) = key_and_rows(section);
        let chosen = field(section, "chosen ");
        let bin: u32 = chosen.split_whitespace().nth(4).unwrap().parse().unwrap();
        assert!(bin < number("B "));
        let u = (bin / bucket) as usize;
        let i = rows.iter().position(|&(b, _)| u == b).unwrap();
        let row = rows[i].1;
        assert_eq!(chosen, format!("{i} bucket {u} bin {bin} row {row:032x}"));
        let (test, amount) = (dot(&s, u, row), dot(&t, u, row));
        let matched = u64::from(test == 0);
        let weight = matched * amount;
        assert_eq!(
            field(section, "dot_S "),
            format!("{test:016x} dot_T {amount:0digits$x} match {matched} weight {weight}")
        );
    }
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn opening(words: Vec<u64>) -> Opening {
    let len = words.len();
    Opening {
        salts: [[0; 4]; 3],
        placement: vec![],
        parts: [words, vec![0; len], vec![0; len]],
    }
}

fn integer_cell(n: u64) -> Option<String> {
    Some(format!("\"{n}\"^^<{INTEGER}>"))
}

fn holder_zero(own: Own) -> (Statement, Vec<Row>, Opening) {
    let pairs = own == Own::Sums;
    let section = if pairs { "pairs:15" } else { "once" };
    let (plan, example) = VECTOR
        .split_once(&format!("{section} holder 0 groups 2 output total\n"))
        .unwrap();
    let bins = field(plan, "B ").parse::<u32>().unwrap();
    let bucket = field(plan, "bucket ").parse().unwrap();
    let mut placement = BTreeMap::new();
    let mut words = vec![];
    let mut values = vec![0; 4 * bins as usize];
    for bin in 0..bins {
        let line = field(example, &format!("bin {bin} "));
        let row = u128::from_str_radix(line.split_whitespace().last().unwrap(), 16).unwrap();
        words.extend([row as u64, (row >> 64) as u64]);
        if let Some(entry) = line.strip_prefix("key ") {
            let key = entry.split_whitespace().next().unwrap();
            placement.insert(JoinKey::of_term(key), bin);
            let group = entry.split_once(" group ").unwrap().1;
            let (group, rest) = group.split_once(" value ").unwrap();
            let at = group.parse::<usize>().unwrap() * bins as usize + bin as usize;
            values[at] = rest.split_whitespace().next().unwrap().parse().unwrap();
            values[2 * bins as usize + at] = 1;
        }
    }
    words.extend(values);
    if pairs {
        words.extend(
            field(example, "own_sums ")
                .split_whitespace()
                .map(|n| n.parse::<u64>().unwrap()),
        );
    }
    let mut rows = vec![];
    // SumQuery contributes one per row. Expand the example's amounts into unit rows.
    for line in VECTOR
        .lines()
        .filter_map(|s| s.strip_prefix("register holder 0 key "))
    {
        let (key, amount) = line.split_once(" amount ").unwrap();
        let row = vec![integer_cell(0), Some(key.to_owned())];
        rows.extend(std::iter::repeat_n(row, amount.parse().unwrap()));
    }
    let register = Shape::OwnRegister {
        max_rows: 9,
        max_amount: pairs.then_some(15),
        key: vec![1],
    };
    for (id, group, value) in [(1, 0, 6), (2, 1, 11), (3, 0, 13)] {
        rows.push(vec![
            integer_cell(1),
            Some(format!("<https://example.org/0/{id}>")),
            Some(format!("<urn:g{group}>")),
            integer_cell(value),
        ]);
    }
    let fact = Shape::Fact {
        bins,
        bucket,
        max_rows: 3,
        max_value: 1000,
        key: vec![1],
        group: Some(2),
        groups: vec!["<urn:g0>".into(), "<urn:g1>".into()],
        plan_groups: 2,
        value: Some(3),
        counts: false,
        shows_groups: true,
        own: Some(own),
    };
    let statement = Statement {
        plan: [0; 4],
        run: bytes(field(VECTOR, "run ")),
        holder: 0,
        query: String::new(),
        tables: vec![
            Table {
                number: 0,
                shape: register,
            },
            Table {
                number: 1,
                shape: fact,
            },
        ],
    };
    let mut fact = opening(words);
    fact.placement = placement.into_values().collect();
    (statement, rows, fact)
}

#[test]
fn holder_zero_shares_only_the_fact_table() {
    for mode in [Own::ZeroRows, Own::Sums] {
        let (statement, rows, fact) = holder_zero(mode);
        let openings = std::slice::from_ref(&fact);
        assert_eq!(statement.tables[0].shape.words(), Ok(0));
        assert_eq!(statement.tables[1].shape.words(), Ok(fact.parts[0].len()));
        assert_eq!(
            check(&statement, &rows, openings, sha256).unwrap(),
            [commitments(&statement, 1, &fact, sha256)]
        );
        assert!(check(&statement, &rows, &[], sha256).is_err());
        assert!(check(&statement, &rows, &[fact, opening(vec![])], sha256).is_err());
    }
}

#[test]
fn a_local_zero_row_keeps_its_value_and_presence_when_moved() {
    let (statement, rows, mut fact) = holder_zero(Own::ZeroRows);
    let check_fact = |fact: &Opening| check(&statement, &rows, std::slice::from_ref(fact), sha256);
    let original = check_fact(&fact).unwrap();
    // The example has two buckets. Move the local match in bin zero
    // to the last bin of the other bucket. Both binary rows stay zero.
    let key = fact.placement.iter().position(|&b| b == 0).unwrap();
    fact.placement[key] = 7;
    let wrong_values = Err(Rejected("the values are not the sums of the rows"));
    assert_eq!(check_fact(&fact), wrong_values);
    let bins = 8;
    let group_one = 3 * bins;
    fact.parts[0].swap(group_one, group_one + 7);
    assert_eq!(check_fact(&fact), wrong_values);
    let presence = group_one + 2 * bins;
    fact.parts[0].swap(presence, presence + 7);
    assert_ne!(check_fact(&fact).unwrap(), original);
}

#[test]
fn local_matches_and_each_local_sum_follow_from_the_register() {
    let (once, rows, fact) = holder_zero(Own::ZeroRows);
    let (pairs, _, sums) = holder_zero(Own::Sums);
    for bin in [0, 1, 4] {
        let mut changed = fact.clone();
        let row = 2 * bin..2 * bin + 2;
        if bin == 4 {
            changed.parts[0][row].fill(0);
        } else {
            changed.parts[0][row.clone()].copy_from_slice(&sums.parts[0][row]);
        }
        assert_eq!(
            check(&once, &rows, &[changed], sha256),
            Err(Rejected("the bins do not encode the fact keys"))
        );
    }
    let end = sums.parts[0].len();
    for at in end - 4..end {
        let mut changed = sums.clone();
        changed.parts[0][at] += 1;
        assert_eq!(
            check(&pairs, &rows, &[changed], sha256),
            Err(Rejected("the values are not the sums of the rows"))
        );
    }
    let mut invalid = sums;
    invalid.parts[1][end - 1] = P;
    assert_eq!(
        check(&pairs, &rows, &[invalid], sha256),
        Err(Rejected("a word is not a field element"))
    );
}

#[test]
fn local_computation_requires_the_matching_register() {
    for mode in [Own::ZeroRows, Own::Sums] {
        let (mut statement, rows, values) = holder_zero(mode);
        let local = statement.tables.remove(0);
        let fact = statement.tables.pop().unwrap();
        let limit = (mode == Own::Sums).then_some(15);
        let shared = Table {
            number: 0,
            shape: Shape::Register {
                buckets: 2,
                step: 1,
                max_rows: 9,
                max_amount: limit,
                key: vec![1],
            },
        };
        let layout = StoreLayout::new(2, 1, 9, limit).unwrap();
        let mut equations = vec![];
        for (id, amount) in [(1, 4), (2, 5)] {
            let key = JoinKey::of_term(&format!("<https://example.org/0/{id}>"));
            let candidates = key.store_rows(&statement.run, 0, 2);
            equations.extend(candidates.map(|(u, row)| (u, row, amount)));
        }
        let (mut store, amounts) = layout
            .encode(equations, store_key(&statement.plan, 0, 0))
            .unwrap();
        if let Some(amounts) = amounts {
            store.extend(pack(&amounts, layout.bits.unwrap()));
        }
        let register = opening(store);
        // Even when facts come first, the store and the local result use the same register.
        statement.tables = vec![fact.clone(), shared.clone()];
        let expected = [
            commitments(&statement, 1, &values, sha256),
            commitments(&statement, 0, &register, sha256),
        ];
        assert_eq!(
            check(&statement, &rows, &[values, register.clone()], sha256).unwrap(),
            expected
        );

        // Empty facts isolate the shape rules from the contents of the bins.
        statement.tables = vec![local.clone()];
        assert!(check(&statement, &[], &[], sha256).is_err());
        for own in [None, Some(Own::ZeroRows), Some(Own::Sums)] {
            let mut table = fact.clone();
            let Shape::Fact { own: slot, .. } = &mut table.shape else {
                unreachable!()
            };
            *slot = own;
            let empty = opening(vec![0; table.shape.words().unwrap()]);
            let only_fact = std::slice::from_ref(&empty);
            statement.tables = vec![table];
            assert_eq!(
                check(&statement, &[], only_fact, sha256).is_ok(),
                own.is_none()
            );
            statement.tables.insert(0, local.clone());
            assert_eq!(
                check(&statement, &[], only_fact, sha256).is_ok(),
                own == Some(mode)
            );
            statement.tables[0] = shared.clone();
            assert_eq!(
                check(&statement, &rows[..9], &[register.clone(), empty], sha256).is_ok(),
                own.is_none() || own == Some(mode)
            );
        }
    }
}

#[test]
fn a_local_register_still_checks_keys_and_limits() {
    let (mut statement, mut rows, fact) = holder_zero(Own::Sums);
    let openings = [fact];
    rows[0][1] = None;
    assert_eq!(
        check(&statement, &rows, &openings, sha256),
        Err(Rejected("a join key is not bound"))
    );
    rows[0][1] = rows[1][1].clone();
    for (max_rows, limit, why) in [
        (8, 1, "the holder has more rows than the plan allows"),
        (9, 0, "a register row has an amount above the limit"),
        (9, P / 9 + 1, "the register amount limit is too large"),
        (9, u64::MAX, "the register amount limit is too large"),
    ] {
        statement.tables[0].shape = Shape::OwnRegister {
            max_rows,
            max_amount: Some(limit),
            key: vec![1],
        };
        assert_eq!(
            check(&statement, &rows, &openings, sha256),
            Err(Rejected(why))
        );
    }
}

#[test]
fn local_products_use_the_full_width_before_reduction() {
    let (mut statement, mut rows, mut fact) = holder_zero(Own::Sums);
    let Shape::Fact { max_value, .. } = &mut statement.tables[1].shape else {
        unreachable!()
    };
    *max_value = P - 1;
    // Ten copies of the second key make 10 * (P - 1) larger than u64::MAX.
    let Shape::OwnRegister { max_rows, .. } = &mut statement.tables[0].shape else {
        unreachable!()
    };
    *max_rows = 14;
    rows[10][3] = integer_cell(P - 1);
    rows.extend(std::iter::repeat_n(rows[4].clone(), 5));
    // Group one, bin zero, then its weighted value and presence sums.
    let end = fact.parts[0].len();
    fact.parts[0][24] = P - 1;
    fact.parts[0][end - 3] = P - 10;
    fact.parts[0][end - 1] = 10;
    check(&statement, &rows, &[fact], sha256).unwrap();
}

#[test]
fn a_dependent_equation_stops_encoding_even_when_consistent() {
    let layout = StoreLayout::new(4, 1, 1, Some(1)).unwrap();
    // The windows all start at zero. The last row is the XOR of the first two.
    for rhs in [0, 1] {
        let rows = vec![(0, 1, 1), (1, 2, 1), (2, 3, rhs)];
        assert!(layout.encode(rows, [0; 32]).is_err());
    }
    assert!(layout.encode(vec![(3, 0, 0)], [0; 32]).is_err());
}

#[test]
fn invalid_sizes_are_rejected_before_allocating() {
    for (buckets, step) in [(1, 1), (2, 0), (u32::MAX, u32::MAX)] {
        assert!(StoreLayout::new(buckets, step, 1, None).is_err());
    }
    for amount in [P, u64::MAX] {
        assert!(StoreLayout::new(4, 1, 2, Some(amount)).is_err());
    }
    // The match store alone fits, but the packed amount store does not.
    assert!(StoreLayout::new(8192, 255, 4096, None).is_ok());
    assert!(StoreLayout::new(8192, 255, 4096, Some(1)).is_err());
}

#[test]
fn fact_sizes_are_bounded_before_narrowing_to_guest_words() {
    for (bins, bucket, groups) in [
        (8, 0, 1),
        (9, 4, 1),
        (4, 4, 1),
        (0, 1, 1),
        (8, 4, 0),
        (8194, 1, 1),
        (8, 4, u32::MAX),
        (8, 4, 1 << 28),
        (u32::MAX, 1, u32::MAX),
    ] {
        assert!(FactLayout::new(bins, bucket, groups, true, None).is_err());
    }
    // A 32-bit product of eight bins and twice 2^28 groups wraps to zero.
    assert!(FactLayout::new(8, 4, 1 << 28, true, Some(Own::Sums)).is_err());
    let at_limit = FactLayout::new(2, 1, 99_999, true, None).unwrap();
    assert_eq!(at_limit.words, MAX_WORDS);
    assert!(FactLayout::new(2, 1, 99_999, true, Some(Own::Sums)).is_err());
    assert!(FactLayout::new(2, 1, 100_000, true, None).is_err());
}

#[test]
fn empty_bins_need_zero_rows_values_and_indicators() {
    let table = Table {
        number: 1,
        shape: Shape::Fact {
            bins: 4,
            bucket: 2,
            max_rows: 1,
            max_value: 1,
            key: vec![1],
            group: Some(2),
            groups: vec!["<urn:a>".into(), "<urn:b>".into()],
            plan_groups: 2,
            value: None,
            counts: true,
            shows_groups: true,
            own: None,
        },
    };
    // Eight full-width XOR words, then eight sums and eight indicators.
    let mut opening = Opening {
        salts: [[0; 4]; 3],
        placement: vec![],
        parts: [vec![0; 24], vec![1; 24], vec![P - 1; 24]],
    };
    opening.parts[1][..8].fill(u64::MAX);
    opening.parts[2][..8].fill(u64::MAX);
    let amounts = Amounts::new();
    check_fact(&[0; 32], &table, &[], &amounts, &opening).unwrap();
    for at in 0..24 {
        opening.parts[0][at] = 1;
        assert!(
            check_fact(&[0; 32], &table, &[], &amounts, &opening).is_err(),
            "word {at}"
        );
        opening.parts[0][at] = 0;
    }
}

#[test]
fn each_part_has_only_field_elements() {
    let (statement, rows, mut fact) = holder_zero(Own::ZeroRows);
    for part in &mut fact.parts[1..] {
        part.iter_mut().for_each(|word| *word = 0);
    }
    let zero = (16..fact.parts[0].len())
        .find(|&at| fact.parts[0][at] == 0)
        .unwrap();
    for part in 0..3 {
        // The sum is right, because P is another way to write zero.
        fact.parts[part][zero] = P;
        assert_eq!(
            check(&statement, &rows, std::slice::from_ref(&fact), sha256),
            Err(Rejected("a word is not a field element")),
            "part {part}"
        );
        fact.parts[part][zero] = 0;
    }
    check(&statement, &rows, &[fact], sha256).unwrap();
}

#[test]
fn cells_have_the_terms_that_the_engine_takes() {
    let (statement, rows, fact) = holder_zero(Own::ZeroRows);
    let why = |row: usize, column: usize, term: &str| {
        let mut rows = rows.clone();
        rows[row][column] = Some(term.to_owned());
        check(&statement, &rows, std::slice::from_ref(&fact), sha256).unwrap_err()
    };
    let fact_row = rows.len() - 3;
    for datatype in ["decimal", "int", "nonNegativeInteger", "string"] {
        let six = format!("\"6\"^^<http://www.w3.org/2001/XMLSchema#{datatype}>");
        let number = Rejected("a value is not a whole number that the engine can add");
        assert_eq!(why(fact_row, 3, &six), number, "{datatype}");
    }
    for (row, column) in [(0, 1), (fact_row, 1), (fact_row, 2), (fact_row, 3)] {
        let blank = Rejected("a cell is not an IRI or a literal");
        assert_eq!(why(row, column, "_:b0"), blank, "row {row} column {column}");
    }
    let unlisted = Rejected("a row has a group that is not in the list");
    assert_eq!(why(fact_row, 2, "<urn:g2>"), unlisted);
}

#[test]
fn the_list_of_groups_fits_the_plan() {
    let (mut statement, rows, fact) = holder_zero(Own::ZeroRows);
    let mut why = |list: &[&str]| {
        let Shape::Fact { groups, .. } = &mut statement.tables[1].shape else {
            unreachable!()
        };
        *groups = list.iter().map(ToString::to_string).collect();
        check(&statement, &rows, std::slice::from_ref(&fact), sha256).err()
    };
    assert_eq!(why(&["<urn:g0>", "<urn:g1>"]), None);
    let twice = Rejected("the list of groups has a term twice");
    assert_eq!(why(&["<urn:g0>", "<urn:g0>"]), Some(twice));
    let too_many = Rejected("the list of groups does not fit the query");
    assert_eq!(why(&["<urn:g0>", "<urn:g1>", "<urn:g2>"]), Some(too_many));
    assert_eq!(why(&[]), Some(too_many));
}
