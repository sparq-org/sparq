//! Compare the holder's search with an exhaustive one on small random wallets.
//! The oracle shares only the final check of a view with the search.
use super::*;
use crate::bbs::SecretKey;
use crate::tests::{cover_document, cover_request};

type Mask = Vec<bool>;

// One visibility for each position shown by several rows.
fn compatible(plan: &Plan, rows: &[&Row]) -> bool {
    let mut masks = HashMap::<Vec<Term>, Mask>::new();
    rows.iter().all(|row| {
        let (facts, local) = plan.row_disclosure(row).unwrap();
        facts.into_iter().enumerate().all(|(i, fact)| {
            let hidden: Mask = (0..3).map(|j| local.classes[3 * i + j].is_some()).collect();
            let key = if rdf::required(&fact) {
                vec![fact[0].clone()]
            } else {
                fact.to_vec()
            };
            *masks.entry(key).or_insert(hidden.clone()) == hidden
        })
    })
}

struct Oracle<'a> {
    req: &'a QueryRequest,
    plan: Plan,
    // Each set of documents of different issuers, with its positive rows.
    sets: Vec<(Vec<&'a Credential>, Vec<Row>)>,
}

impl<'a> Oracle<'a> {
    fn new(req: &'a QueryRequest, wallet: &[&'a Credential]) -> Self {
        let plan = req.plan().unwrap();
        let mut sets = Vec::new();
        for set in 1..(1usize << wallet.len()) {
            let docs: Vec<_> = (0..wallet.len())
                .filter(|i| set >> i & 1 != 0)
                .map(|i| wallet[i])
                .collect();
            let mut issuers = HashSet::new();
            if docs.len() <= MAX_CREDENTIALS
                && docs.iter().all(|d| issuers.insert(issuer_iri(req, d)))
            {
                let rows = plan
                    .wallet_rows(facts(&docs), Selection::Available)
                    .unwrap_or_default();
                sets.push((docs, rows));
            }
        }
        Self { req, plan, sets }
    }

    // The fewest views, then bytes, over every bag of rows and every choice
    // of a supplier for each statement.
    fn cheapest(&self, answer: &Answer, every: bool) -> Option<(usize, usize)> {
        let mut best = None;
        for (docs, rows) in &self.sets {
            for bag in 1..(1usize << rows.len()) {
                let bag: Vec<_> = (0..rows.len())
                    .filter(|i| bag >> i & 1 != 0)
                    .map(|i| &rows[i])
                    .collect();
                let owned: Vec<Row> = bag.iter().map(|&row| row.clone()).collect();
                let size = self.req.max_result_size;
                if self.plan.answer(&owned, None, size).as_ref() == Ok(answer)
                    && compatible(&self.plan, &bag)
                    && (every || !self.is_redundant(&owned, answer))
                {
                    let cost = self.suppliers(docs, &owned, answer);
                    best = best.into_iter().chain(cost).min();
                }
            }
        }
        best
    }

    // Whether some row of a CONSTRUCT adds nothing to the graph.
    fn is_redundant(&self, rows: &[Row], answer: &Answer) -> bool {
        matches!(answer, Answer::Construct { .. })
            && (0..rows.len()).any(|skip| {
                let mut rest = rows.to_vec();
                rest.remove(skip);
                let size = self.req.max_result_size;
                self.plan.answer(&rest, None, size).as_ref() == Ok(answer)
            })
    }

    fn suppliers(
        &self,
        docs: &[&'a Credential],
        rows: &[Row],
        answer: &Answer,
    ) -> Option<(usize, usize)> {
        let origins = self.plan.origins(rows);
        let mut assignments = vec![HashMap::new()];
        for fact in &origins {
            assignments = assignments
                .iter()
                .flat_map(|chosen: &HashMap<_, _>| {
                    (0..docs.len())
                        .filter(|&i| docs[i].facts.contains(fact))
                        .map(|i| {
                            let mut next = chosen.clone();
                            next.insert(fact, i);
                            next
                        })
                })
                .collect();
        }
        let costs = assignments.into_iter().filter_map(|chosen| {
            let candidate = prepare_candidate(
                self.req,
                &self.plan,
                docs,
                rows,
                answer.clone(),
                chosen,
                HOLDER,
            );
            candidate.ok().map(|c| (c.cost().0, c.cost().1))
        });
        costs.min()
    }

    // Every slice of the wallet in projection order, repeating a tuple as
    // often as it has rows with different keys.
    fn slices(&self, wallet: &[&Credential], limit: usize) -> Vec<Answer> {
        let rows = self
            .plan
            .wallet_rows(facts(wallet), Selection::Available)
            .unwrap();
        let mut counts = BTreeMap::<Vec<String>, (Vec<Term>, HashSet<Vec<Term>>)>::new();
        for (i, row) in rows.iter().enumerate() {
            let tuple = self.plan.tuple(row);
            let name = tuple.iter().map(ToString::to_string).collect();
            let key = match self.plan.witness_keys() {
                Some(vars) => vars.iter().map(|v| row[v].clone()).collect(),
                None => vec![oxrdf::Literal::from(i as i64).into()],
            };
            let entry = counts.entry(name).or_insert((tuple, HashSet::new()));
            entry.1.insert(key);
        }
        let mut places = Vec::new();
        for (tuple, keys) in counts.into_values() {
            places.extend(std::iter::repeat_n(tuple, keys.len()));
        }
        let mut found = Vec::new();
        let mut indices: Vec<_> = (0..limit).collect();
        while limit <= places.len() {
            let rows = indices.iter().map(|&i| places[i].clone()).collect();
            let slice = self.plan.partial(rows);
            if !found.contains(&slice) {
                found.push(slice);
            }
            if !query::next_combination(&mut indices, places.len()) {
                break;
            }
        }
        found
    }

    // Take each tuple in order, as often as some choice of rows allows.
    fn greedy(&self, wallet: &[&Credential], single: bool) -> Option<Answer> {
        let selected = self
            .plan
            .wallet_rows(facts(wallet), Selection::Available)
            .unwrap();
        let mut rows = selected;
        self.plan.sort_rows(&mut rows, |row| row);
        let mut bags: Vec<Vec<&Row>> = vec![Vec::new()];
        for group in rows.chunk_by(|a, b| self.plan.tuple(a) == self.plan.tuple(b)) {
            let mut next: Vec<Vec<&Row>> = Vec::new();
            for part in 0..(1usize << group.len()) {
                let part: Vec<_> = (0..group.len())
                    .filter(|i| part >> i & 1 != 0)
                    .map(|i| &group[i])
                    .collect();
                let mut keys = HashSet::new();
                let distinct = self.plan.witness_keys().is_none_or(|vars| {
                    part.iter()
                        .all(|row| keys.insert(vars.iter().map(|v| &row[v]).collect::<Vec<_>>()))
                });
                if distinct && (!single || part.len() < 2) {
                    next.extend(bags.iter().map(|bag| [&bag[..], &part[..]].concat()));
                }
            }
            next.retain(|bag| compatible(&self.plan, bag));
            let most = next.iter().map(Vec::len).max().unwrap();
            next.retain(|bag| bag.len() == most);
            bags = next;
        }
        let bag: Vec<_> = bags[0].iter().map(|&row| row.clone()).collect();
        self.plan.answer(&bag, None, self.req.max_result_size).ok()
    }

    // Every choice of one document per issuer that supplies the wallet's rows.
    fn choices(&self, wallet: &[&'a Credential]) -> Vec<Vec<&'a Credential>> {
        let mut groups = BTreeMap::<&str, Vec<&Credential>>::new();
        let rows = self.plan.wallet_rows(facts(wallet), Selection::Available);
        let used = self.plan.origins(&rows.unwrap());
        for &doc in wallet
            .iter()
            .filter(|doc| doc.facts.iter().any(|f| used.contains(f)))
        {
            groups
                .entry(issuer_iri(self.req, doc).unwrap())
                .or_default()
                .push(doc);
        }
        groups.into_values().fold(vec![Vec::new()], |sets, group| {
            let extend = |set: &Vec<_>| {
                let set = set.clone();
                let docs = group.iter();
                docs.map(move |&doc| [&set[..], &[doc]].concat())
                    .collect::<Vec<_>>()
            };
            sets.iter().flat_map(extend).collect()
        })
    }
}

const HOLDER: Holder<'static> = Holder {
    policy: Selection::SeparateMasks,
    budget: &|_| usize::MAX,
};

struct Random(u32);

impl Random {
    fn draw(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 7) as usize % n
    }
}

fn random_wallet(random: &mut Random, keys: &[SecretKey]) -> Vec<Credential> {
    // Sometimes more issuers than one presentation can hold.
    let count = [2, 3, 4, 6][random.draw(4)];
    let mut bodies = vec![String::new(); count];
    let mut facts = Vec::new();
    for i in 0..3 {
        facts.push(format!("<urn:g{i}> <urn:p> <urn:g{i}> .\n"));
        facts.push(format!("<urn:f{i}> <urn:p> <urn:o{}> .\n", random.draw(2)));
        facts.push(format!("<urn:g{i}> <urn:q> <urn:v{i}> .\n"));
        let n = random.draw(3);
        facts.push(format!(
            "<urn:g{i}> <urn:n> \"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n"
        ));
    }
    for fact in facts {
        for _ in 0..1 + random.draw(2) {
            let to = random.draw(bodies.len());
            if !bodies[to].contains(&fact) {
                bodies[to].push_str(&fact);
            }
        }
    }
    let mut wallet: Vec<_> = bodies
        .iter()
        .enumerate()
        .filter(|(_, body)| !body.is_empty())
        .map(|(i, body)| cover_document(keys, i % if count == 6 { 5 } else { 3 }, body))
        .collect();
    wallet.sort_by_key(|c| (c.issuer.to_bytes(), c.document_hash()));
    wallet.dedup_by(|a, b| a.issuer == b.issuer && a.facts == b.facts);
    wallet
}

fn random_query(random: &mut Random) -> String {
    let mut arms = Vec::new();
    for _ in 0..2 + random.draw(4) {
        let g = random.draw(3);
        let f = random.draw(3);
        let join = ["", " . ?b :q ?c", " . ?b :q :v0"][random.draw(3)];
        arms.push(match random.draw(8) {
            0 => "{ ?s :p ?y }".to_owned(),
            1 => "{ ?z :p ?s . ?z :q ?w }".to_owned(),
            2 | 3 => {
                let o = random.draw(2);
                format!("{{ VALUES ?s {{ :g{g} }} ?x :p :o{o}{join} }}")
            }
            4 => format!("{{ VALUES ?s {{ :g{g} }} :f{f} :p ?y{join} }}"),
            5 => format!("{{ VALUES ?s {{ :g{g} }} ?e :n ?m{join} FILTER(?m >= 1) }}"),
            6 => format!("{{ VALUES ?s {{ :g{g} }} :g{f} :n ?m FILTER(?m >= 1 && ?m <= 7) }}"),
            _ => format!("{{ VALUES ?s {{ :g{g} }} :g{f} :p ?y{join} }}"),
        });
    }
    let arms = arms.join(" UNION ");
    let limit = 1 + random.draw(3);
    let query = match random.draw(9) {
        0 => format!("SELECT DISTINCT ?s {{ {arms} }}"),
        1 => format!("SELECT ?s {{ {arms} }} GROUP BY ?s"),
        2 => format!("SELECT ?s {{ {arms} }}"),
        3 => format!("SELECT ?s {{ {arms} }} LIMIT {limit}"),
        4 => format!("CONSTRUCT {{ ?s :is :seen }} {{ SELECT DISTINCT ?s {{ {arms} }} }}"),
        5 => [
            "CONSTRUCT { ?s :is ?p } { ?s ?p ?o }",
            "CONSTRUCT { :x :seen ?o } { ?s :p ?o }",
            "CONSTRUCT { ?s :is :seen . :x :seen ?o } { ?s :p ?o }",
        ][random.draw(3)]
        .to_owned(),
        _ => format!("SELECT DISTINCT ?s {{ {arms} }} LIMIT {limit}"),
    };
    format!("PREFIX : <urn:> {query}")
}

#[derive(Debug, Default)]
struct Tally {
    cases: usize,
    proved: usize,
    refused: usize,
    wider: usize,
}

fn compare(cases: std::ops::Range<u32>) -> Tally {
    let keys = [1, 2, 3, 4, 5].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let mut tally = Tally::default();
    for case in cases {
        let mut random = Random(0x9e37_79b9_u32.wrapping_mul(case + 1) | 1);
        let wallet = random_wallet(&mut random, &keys);
        let wallet: Vec<_> = wallet.iter().collect();
        let query = random_query(&mut random);
        let mut req = cover_request(&query, &keys);
        let plan = match req.plan() {
            Ok(plan) => plan,
            Err(_) => continue,
        };
        match plan.wallet_rows(facts(&wallet), Selection::Available) {
            Ok(rows) if (1..=9).contains(&rows.len()) => (),
            _ => continue,
        }
        for tight in [false, true] {
            let oracle = Oracle::new(&req, &wallet);
            let targets = match plan.limit {
                Some(limit) => oracle.slices(&wallet, limit),
                None => oracle.greedy(&wallet, false).into_iter().collect(),
            };
            let expected = targets
                .iter()
                .find_map(|t| oracle.cheapest(t, false).map(|cost| (t, cost)));
            let found = select(&req, &plan, &wallet, HOLDER, Error::ResultNotProvable);
            let context = || {
                format!(
                    "case {case} tight {tight}\n{query}\n{:#?}",
                    wallet
                        .iter()
                        .map(|c| c
                            .facts
                            .iter()
                            .map(|f| f.each_ref().map(ToString::to_string).join(" "))
                            .collect::<Vec<_>>())
                        .collect::<Vec<_>>()
                )
            };
            tally.cases += 1;
            match (&found, expected) {
                (Ok(candidate), Some((answer, cost))) => {
                    assert_eq!(&candidate.result, answer, "{}", context());
                    assert_eq!(
                        (candidate.cost().0, candidate.cost().1),
                        cost,
                        "{}",
                        context()
                    );
                }
                (Ok(candidate), None) => {
                    assert!(plan.limit.is_none(), "{}", context());
                    let cost = Some((candidate.cost().0, candidate.cost().1));
                    match oracle.cheapest(&candidate.result, false) {
                        // More solutions of a CONSTRUCT than it needs.
                        None => {
                            assert!(cost >= oracle.cheapest(&candidate.result, true));
                            tally.wider += 1;
                        }
                        best => assert_eq!(cost, best, "{}", context()),
                    }
                }
                (Err(e), None) => {
                    tally.refused += 1;
                    if plan.limit.is_none() {
                        let forms = [Some(false), plan.is_reducible().then_some(true)];
                        for documents in oracle.choices(&wallet) {
                            for single in forms.into_iter().flatten() {
                                let answer = oracle.greedy(&documents, single);
                                let cost = answer.and_then(|t| oracle.cheapest(&t, false));
                                assert_eq!(cost, None, "{}", context());
                            }
                        }
                    }
                    assert!(
                        matches!(e, Error::Capacity | Error::ResultNotProvable),
                        "{}",
                        context()
                    );
                }
                (Err(e), Some(_)) => panic!("{e:?} {expected:?} {}", context()),
            }
            let Ok(candidate) = found else { break };
            tally.proved += 1;
            if case % 16 == 0 {
                let p = candidate.finish(&req).unwrap();
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                req.max_presentation_bytes = p.encode().unwrap().len() - 1;
            } else {
                req.max_presentation_bytes = candidate.cost().1 - 1;
            }
        }
    }
    tally
}

// The cases are fixed. Widen the range to look for new ones.
fn check_cases(part: u32) {
    let tally = compare(60 * part..60 * (part + 1));
    assert!(tally.proved > 20 && tally.refused > 5, "{tally:?}");
}

#[test]
fn search_matches_the_oracle_on_random_wallets_1() {
    check_cases(0);
}

#[test]
fn search_matches_the_oracle_on_random_wallets_2() {
    check_cases(1);
}

#[test]
fn search_matches_the_oracle_on_random_wallets_3() {
    check_cases(2);
}

#[test]
fn a_repeated_row_can_replace_its_first_witness_to_fill_a_limit() {
    // The first match of `:g0` hides a statement that every other one shows.
    // The random comparison found these case numbers.
    for case in [101_638, 120_849, 121_242] {
        assert_eq!(compare(case..case + 1).proved, 1);
    }
}

#[test]
fn a_construct_shows_more_solutions_only_if_the_smallest_set_does_not_fit() {
    let keys = [SecretKey::from_bytes(&[1; 32]).unwrap()];
    let body: String = (0..12)
        .map(|i| {
            format!(
                "<urn:s{i}> <urn:n> <urn:v{i}> .\n<urn:s{i}> <urn:g> <urn:g{}> .\n",
                i % 2
            )
        })
        .collect();
    let wallet = [cover_document(&keys, 0, &body)];
    let wallet: Vec<_> = wallet.iter().collect();
    let query = "PREFIX : <urn:> CONSTRUCT { ?g :has :member } { ?s :n ?n . ?s :g ?g }";
    let mut req = cover_request(query, &keys);
    let find = |req: &QueryRequest| {
        let plan = req.plan().unwrap();
        select(req, &plan, &wallet, HOLDER, Error::ResultNotProvable)
            .map(|found| (found.result.clone(), found.cost()))
    };
    let (graph, small) = find(&req).unwrap();
    // Two solutions of two statements, with the two of the credential root.
    assert_eq!(small.2, 6);
    req.max_presentation_bytes = small.1 - 1;
    let (same, wide) = find(&req).unwrap();
    assert_eq!(same, graph);
    assert_eq!(wide.2, 26);
    req.max_presentation_bytes = wide.1 - 1;
    assert_eq!(find(&req).unwrap_err(), Error::Capacity);
}

#[test]
fn many_documents_and_conflicts_stay_within_the_work_allowance() {
    let keys = [1, 2, 3, 4].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let lines: Vec<_> = (0..180)
        .map(|n| {
            let (i, j) = (n / 3, n % 3);
            format!("<urn:s{i}> <urn:p{}> <urn:x{}> .\n", i * j % 7, (i + j) % 9)
        })
        .collect();
    let part = |k: usize| -> String {
        let lines = lines.iter().enumerate();
        lines
            .filter(|(i, _)| (i * 31 + k * 17) % 13 < 5)
            .map(|(_, line)| line.as_str())
            .collect()
    };
    let split: Vec<_> = (0..64)
        .map(|k| cover_document(&keys, k % 4, &part(k)))
        .collect();
    let single = [cover_document(&keys, 0, &lines.concat())];
    // Sixty subjects and the credential root.
    let conflicts = "SELECT DISTINCT ?s { { ?s ?p ?x } UNION { ?s ?p ?x . ?t ?q ?x }
        UNION { VALUES ?s { :s1 :s2 :s3 :s4 } ?t ?q ?x . ?t :p1 ?y } }";
    for (query, wallet, cap) in [
        (conflicts, &single[..], 1_000_000),
        ("SELECT DISTINCT ?s { ?s ?p ?x }", &split[..], 1_000_000),
        (
            "SELECT DISTINCT ?s { ?s ?p ?x } LIMIT 30",
            &single[..],
            50_000,
        ),
    ] {
        let mut req = cover_request(&format!("PREFIX : <urn:> {query}"), &keys);
        req.max_result_size = 100;
        req.max_presentation_bytes = cap;
        let plan = req.plan().unwrap();
        let wallet: Vec<_> = wallet.iter().collect();
        match select(&req, &plan, &wallet, HOLDER, Error::ResultNotProvable) {
            Ok(found) => {
                let Answer::Select { rows, .. } = &found.result else {
                    unreachable!()
                };
                assert_eq!((found.cost().0, rows.len()), (1, 61), "{query}");
            }
            Err(e) => assert_eq!((e, cap), (Error::Capacity, 50_000), "{query}"),
        }
    }
}
