//! Compare the holder's search with an exhaustive one on small random wallets.
//! The oracle shares only the final check of a view with the search.
use super::*;
use crate::bbs::SecretKey;
use crate::tests::{cover_document, cover_request, document_at};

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
        let mut counts = BTreeMap::<Vec<String>, HashMap<Vec<Term>, &Row>>::new();
        for (i, row) in rows.iter().enumerate() {
            let tuple = self.plan.tuple(row);
            let name = tuple.iter().map(ToString::to_string).collect();
            let key = match self.plan.witness_keys() {
                Some(vars) => vars.iter().map(|v| row[v].clone()).collect(),
                None => vec![oxrdf::Literal::from(i as i64).into()],
            };
            counts.entry(name).or_default().insert(key, row);
        }
        let places: Vec<_> = counts.values().flat_map(HashMap::values).collect();
        let mut found = Vec::new();
        let mut indices: Vec<_> = (0..limit).collect();
        while limit <= places.len() {
            let rows: Vec<_> = indices.iter().map(|&i| (*places[i]).clone()).collect();
            // A graph can be empty if its template needs other terms.
            let slice = self.plan.answer(&rows, None, self.req.max_result_size);
            found.extend(slice.ok().filter(|slice| !found.contains(slice)));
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

pub(crate) struct Random(pub u32);

impl Random {
    pub(crate) fn draw(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 7) as usize % n
    }
}

fn random_wallet(
    random: &mut Random,
    keys: &[SecretKey],
    one_root: bool,
    profile: Profile,
) -> Vec<Credential> {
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
        .map(|(i, body)| (i, i % if count == 6 { 5 } else { 3 }, body))
        .map(|(i, issuer, body)| match one_root {
            true => document_at(profile, "urn:r", keys, issuer, body),
            false => document_at(profile, &format!("urn:r{i}"), keys, issuer, body),
        })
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
        4 => format!("SELECT ?s {{ {arms} }} GROUP BY ?s LIMIT {limit}"),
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
    later: usize,
}

// Shapes in which rows differ only in what they link: joined operands of a
// range, repeated keys, sliced graphs and optional parts.
fn linking_query(random: &mut Random) -> String {
    let mut arms = Vec::new();
    for _ in 0..1 + random.draw(4) {
        let g = random.draw(3);
        arms.push(match random.draw(8) {
            0 => format!("{{ VALUES ?s {{ :g{g} }} ?x :p ?y . ?z :p ?y }}"),
            1 => format!("{{ VALUES ?s {{ :g{g} }} ?x :p ?y . ?z :p ?w }}"),
            2 => format!("{{ VALUES ?s {{ :g{g} }} ?x :n ?m . ?z :n ?m FILTER(?m >= 1) }}"),
            3 => format!("{{ VALUES ?s {{ :g{g} }} ?x :n ?m . :g{g} :p ?z FILTER(?m >= 1) }}"),
            4 => "{ ?s :n ?m . ?x :n ?m FILTER(?m >= 1) }".to_owned(),
            5 => format!("{{ VALUES ?s {{ :g{g} }} ?x :p ?x }}"),
            6 => "{ ?s :p ?x OPTIONAL { ?s :q ?w } }".to_owned(),
            _ => "{ ?s a ?t . ?s cred:issuer ?i }".to_owned(),
        });
    }
    let arms = arms.join(" UNION ");
    let limit = 1 + random.draw(3);
    let query = match random.draw(8) {
        0 => format!("SELECT DISTINCT ?s {{ {arms} }}"),
        1 => format!("SELECT ?s {{ {arms} }}"),
        2 => "SELECT ?s { ?s ?p ?o . ?x ?p ?o } GROUP BY ?s ?p".to_owned(),
        3 => format!("SELECT ?p {{ ?s ?p ?o }} GROUP BY ?p ?s LIMIT {limit}"),
        4 | 5 => {
            let template = [
                ":y :is ?o",
                "_:b :is ?o",
                "?s :is :y . :y :is ?o",
                "_:b :is ?o . ?s :is :y",
                "_:b :is :y . ?s :is :y",
            ][random.draw(5)];
            let body = [
                "?s :p ?o",
                "?s :n ?o",
                "?s :q ?o . ?s :p ?x",
                "?s :p ?o . ?x :p ?o",
                "{ ?s :p ?o } UNION { ?s :p ?o }",
                "{ ?s :p ?o } UNION { ?x :p ?s . ?x :p ?o }",
                "{ ?s :p ?o } UNION { ?s :q ?o }",
            ][random.draw(7)];
            format!("CONSTRUCT {{ {template} }} {{ {body} }} LIMIT {limit}")
        }
        _ => format!("SELECT DISTINCT ?s {{ {arms} }} LIMIT {limit}"),
    };
    format!("PREFIX : <urn:> PREFIX cred: <https://www.w3.org/2018/credentials#> {query}")
}

fn compare(cases: std::ops::Range<u32>) -> Tally {
    compare_queries(cases, random_query, true, Profile::Matches)
}

// The compact profile prices its range proofs differently. The draws
// of the wallets and queries are those of the other profiles.
fn compare_queries(
    cases: std::ops::Range<u32>,
    random_query: fn(&mut Random) -> String,
    one_root: bool,
    profile: Profile,
) -> Tally {
    let keys = [1, 2, 3, 4, 5].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let mut tally = Tally::default();
    for case in cases {
        let mut random = Random(0x9e37_79b9_u32.wrapping_mul(case + 1) | 1);
        let wallet = random_wallet(&mut random, &keys, one_root, profile);
        let wallet: Vec<_> = wallet.iter().collect();
        let query = random_query(&mut random);
        let mut req = cover_request(&query, &keys);
        req.profile = profile;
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
                // The holder skips a slice if its own solutions do not fit, also
                // if those of another slice would give the same graph.
                (Ok(candidate), Some((answer, _)))
                    if candidate.result != *answer
                        && matches!(answer, Answer::Construct { .. }) =>
                {
                    let cost = Some((candidate.cost().0, candidate.cost().1));
                    let least = [false, true].map(|all| oracle.cheapest(&candidate.result, all));
                    assert!(least.contains(&cost), "{}", context());
                    tally.later += 1;
                }
                (Ok(candidate), Some((answer, cost))) => {
                    assert_eq!(&candidate.result, answer, "{}", context());
                    let found = (candidate.cost().0, candidate.cost().1);
                    // The oracle leaves out sets of solutions with one that
                    // adds nothing to the graph.
                    let least = match answer {
                        Answer::Construct { .. } if found < cost => {
                            oracle.cheapest(answer, true).unwrap()
                        }
                        _ => cost,
                    };
                    assert_eq!(found, least, "{}", context());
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
fn search_matches_the_oracle_on_rows_that_differ_in_links_1() {
    let tally = compare_queries(0..120, linking_query, false, Profile::Matches);
    assert!(tally.proved > 20 && tally.refused > 5, "{tally:?}");
}

#[test]
fn search_matches_the_oracle_on_rows_that_differ_in_links_2() {
    let tally = compare_queries(120..240, linking_query, false, Profile::Matches);
    assert!(tally.proved > 20 && tally.refused > 5, "{tally:?}");
}

#[test]
fn search_matches_the_oracle_with_one_aggregate_range_proof() {
    let tally = compare_queries(0..120, random_query, true, Profile::CompactMatches);
    assert!(tally.proved > 40 && tally.refused > 10, "{tally:?}");
}

#[test]
fn search_matches_the_oracle_with_one_aggregate_for_linked_rows() {
    let tally = compare_queries(0..160, linking_query, false, Profile::CompactMatches);
    assert!(tally.proved > 20 && tally.refused > 5, "{tally:?}");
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

fn find<'a>(req: &'a QueryRequest, wallet: &[&'a Credential]) -> Result<(Answer, usize, usize)> {
    let plan = req.plan().unwrap();
    select(req, &plan, wallet, HOLDER, Error::ResultNotProvable).map(|found| {
        let (views, bytes, _) = found.cost();
        (found.result.clone(), views, bytes)
    })
}

#[test]
fn witnesses_with_equal_statements_can_differ_in_their_links() {
    let keys = [SecretKey::from_bytes(&[1; 32]).unwrap()];
    let long = "w".repeat(600);
    let body = format!(
        "<urn:x1> <urn:p> <urn:h1> .\n<urn:y1> <urn:q> <urn:h1> .\n\
         <urn:z1> <urn:r> <urn:o> .\n<urn:{long}> <urn:v> <urn:k> .\n"
    );
    let wallet = [cover_document(&keys, 0, &body)];
    let wallet: Vec<_> = wallet.iter().collect();
    let a = "{ VALUES ?s { :a } :z1 :r :o }";
    // This arm conflicts with the first one, so `:t` is left out. Any view
    // that links the two objects would prove it.
    let t = "{ VALUES ?s { :t } ?x :p ?h . ?y :q ?h . ?z :r :o }";
    let linked = "{ VALUES ?s { :b } ?x :p ?h . ?y :q ?h }";
    let apart = "{ VALUES ?s { :b } ?x :p ?i . ?y :q ?j }";
    let longer = format!("{{ VALUES ?s {{ :b }} ?x :p ?i . ?y :q ?j . :{long} :v :k }}");
    let other = format!("{{ VALUES ?s {{ :b }} ?x :p ?i . :{long} :v :k }}");
    let half = "{ VALUES ?s { :c } ?y :q ?j }";
    for (arms, count) in [
        (vec![a, t, apart], 2),
        (vec![a, t, linked, apart], 2),
        (vec![a, t, apart, linked], 2),
        (vec![a, t, linked, &longer], 2),
        (vec![a, t, half, &other], 3),
        (vec![a, t, half, linked, &other], 3),
    ] {
        let query = format!(
            "PREFIX : <urn:> SELECT DISTINCT ?s {{ {} }}",
            arms.join(" UNION ")
        );
        let req = cover_request(&query, &keys);
        let (Answer::Select { rows, .. }, ..) = find(&req, &wallet).expect(&query) else {
            unreachable!()
        };
        assert_eq!(rows.len(), count, "{query}");
    }
}

#[test]
fn a_later_row_can_join_two_range_proofs() {
    for profile in [Profile::Matches, Profile::CompactMatches] {
        later_row_joins_two_range_proofs(profile);
    }
}

fn later_row_joins_two_range_proofs(profile: Profile) {
    let keys = [SecretKey::from_bytes(&[1; 32]).unwrap()];
    let five = "\"5\"^^<http://www.w3.org/2001/XMLSchema#integer>";
    let mut body = format!("<urn:a> <urn:n> {five} .\n<urn:b> <urn:n> {five} .\n");
    let long = "0".repeat(30_000);
    for (i, (x, y)) in [("a", "a"), ("a", "a"), ("b", "b"), ("a", "b")]
        .into_iter()
        .enumerate()
    {
        let key = [long.as_str(), "k1", "k2", "k3"][i];
        body += &format!(
            "<urn:z{i}> <urn:k> <urn:{key}> .\n<urn:z{i}> <urn:x> <urn:{x}> .\n<urn:z{i}> <urn:y> <urn:{y}> .\n"
        );
    }
    let wallet = [document_at(profile, "urn:r", &keys, 0, &body)];
    let wallet: Vec<_> = wallet.iter().collect();
    let query = "PREFIX : <urn:> SELECT DISTINCT ?k {
        ?z :k ?k . ?z :x ?x . ?z :y ?y . ?x :n ?m . ?y :n ?m FILTER(?m >= 1) } LIMIT 3";
    let mut req = cover_request(query, &keys);
    req.profile = profile;
    // Reduce the cap until only the three short names fit. One proof covers
    // the joined operands of these rows, but the first two alone need two.
    req.max_presentation_bytes = 200_000;
    let mut sizes = vec![];
    let last = loop {
        match find(&req, &wallet) {
            Ok((answer, _, size)) => {
                req.max_presentation_bytes = size - 1;
                sizes.push((answer, size));
            }
            Err(e) => break e,
        }
    };
    assert_eq!(last, Error::Capacity);
    let (answer, size) = sizes.last().unwrap();
    let Answer::Select { rows, .. } = answer else {
        unreachable!()
    };
    let names: Vec<_> = rows.iter().map(|row| row[0].to_string()).collect();
    assert_eq!(names, ["<urn:k1>", "<urn:k2>", "<urn:k3>"]);
    for cap in [*size, size + 1_000, size + 20_000] {
        req.max_presentation_bytes = cap;
        assert_eq!(find(&req, &wallet).unwrap(), (answer.clone(), 1, *size));
    }
}

#[test]
fn a_sliced_construct_takes_the_solutions_with_the_smallest_view() {
    let keys = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let wallet = [
        cover_document(
            &keys,
            0,
            "<urn:x1> <urn:p> <urn:o> .\n<urn:x3> <urn:p> <urn:o> .\n",
        ),
        cover_document(&keys, 1, "<urn:x2> <urn:p> <urn:o> .\n"),
    ];
    let wallet: Vec<_> = wallet.iter().collect();
    for template in [":y :is ?o", "_:b :is ?o", ":y :is ?o . _:b :is ?o"] {
        let query = format!("PREFIX : <urn:> CONSTRUCT {{ {template} }} {{ ?x :p ?o }} LIMIT 2");
        let req = cover_request(&query, &keys);
        assert_eq!(find(&req, &wallet).unwrap().1, 1, "{query}");
    }
}

#[test]
fn a_sliced_construct_counts_each_solution_once() {
    let keys = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let wallet = [
        cover_document(
            &keys,
            0,
            "<urn:g1> <urn:p> <urn:o> .\n<urn:g2> <urn:p> <urn:o> .\n",
        ),
        cover_document(&keys, 1, "<urn:g0> <urn:p> <urn:o> .\n"),
    ];
    let wallet: Vec<_> = wallet.iter().collect();
    // Several solutions show the same statements. The choice among them is
    // random, so repeat each search.
    for (body, limit) in [
        ("?s :p ?o . ?x :p ?o", 2),
        ("?s :p ?o . ?x :p ?o", 3),
        ("{ ?s :p ?o } UNION { ?s :p ?o }", 3),
    ] {
        let query = format!("PREFIX : <urn:> CONSTRUCT {{ :y :is ?o }} {{ {body} }} LIMIT {limit}");
        let req = cover_request(&query, &keys);
        for _ in 0..20 {
            assert_eq!(find(&req, &wallet).unwrap().1, 1, "{query}");
        }
    }
}

#[test]
fn a_sliced_construct_needs_one_solution_for_a_shared_triple() {
    let keys = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let lines =
        "<urn:a> <urn:p> <urn:o1> .\n<urn:b> <urn:p> <urn:o3> .\n<urn:b> <urn:p> <urn:o4> .\n";
    let wallet = [
        cover_document(&keys, 0, lines),
        cover_document(&keys, 1, "<urn:a> <urn:p> <urn:o2> .\n"),
    ];
    let wallet: Vec<_> = wallet.iter().collect();
    for template in ["_:b :is :y . ?s :is :y", "_:b :is \"_:c\" . ?s :is \"_:c\""] {
        let query = format!("PREFIX : <urn:> CONSTRUCT {{ {template} }} {{ ?s :p ?o }} LIMIT 3");
        let req = cover_request(&query, &keys);
        for _ in 0..20 {
            assert_eq!(find(&req, &wallet).unwrap().1, 1, "{query}");
        }
    }
}

#[test]
fn a_sliced_construct_over_many_solutions_takes_little_work() {
    let keys = [1, 2, 3, 4].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let wallet: Vec<_> = (0..4)
        .map(|k| {
            let lines = (0..100).map(|i| format!("<urn:a{k}x{i}> <urn:p> <urn:o{}> .\n", i % 3));
            cover_document(&keys, k, &lines.collect::<String>())
        })
        .collect();
    let wallet: Vec<_> = wallet.iter().collect();
    for (template, issuers, limit) in [
        (":y :is :o", 1, 1),
        (":y :is :o", 4, 5),
        (":y :is ?o", 1, 1),
        (":y :is ?o", 4, 5),
        ("_:b :is ?o", 4, 5),
    ] {
        let query =
            format!("PREFIX : <urn:> CONSTRUCT {{ {template} }} {{ ?s :p ?o }} LIMIT {limit}");
        let req = cover_request(&query, &keys);
        let plan = req.plan().unwrap();
        let found = select(
            &req,
            &plan,
            &wallet[..issuers],
            HOLDER,
            Error::ResultNotProvable,
        );
        assert_eq!(found.unwrap().view.len(), 1, "{query}");
    }
}

#[test]
fn many_equal_rows_leave_a_quick_choice() {
    let keys = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let body = |name: &str, n: usize| -> String {
        (0..n)
            .map(|i| format!("<urn:{name}{i}> <urn:p> <urn:o{name}{i}> .\n"))
            .collect()
    };
    let one = [cover_document(&keys, 0, &body("s", 250))];
    let two = [
        cover_document(&keys, 0, &body("s", 100)),
        cover_document(&keys, 1, &body("t", 100)),
    ];
    let join = "SELECT ?p { ?s ?p ?o . ?s :p ?o . ?t :p ?u }";
    for (query, wallet, limits, found) in [
        (join, &one[..], &[20, 40, 70, 300, 600][..], true),
        // Hidden statements of two issuers could be the same one.
        ("SELECT ?p { ?s ?p ?o }", &two[..], &[110], false),
    ] {
        let wallet: Vec<_> = wallet.iter().collect();
        for limit in limits {
            let mut req = cover_request(&format!("PREFIX : <urn:> {query} LIMIT {limit}"), &keys);
            req.max_result_size = 1000;
            let outcome = find(&req, &wallet);
            assert_eq!(outcome.is_ok(), found, "{query} {limit}");
        }
    }
}

// Two range proofs that share no position still share the tail of one
// aggregate, so the solver cannot price their places apart.
#[test]
fn independent_range_proofs_share_the_tail_of_one_aggregate() {
    let keys = [SecretKey::from_bytes(&[1; 32]).unwrap()];
    let five = "\"5\"^^<http://www.w3.org/2001/XMLSchema#integer>";
    let body = format!("<urn:a> <urn:n> {five} .\n<urn:b> <urn:m> {five} .\n");
    let query = "PREFIX : <urn:> SELECT ?s {
        { VALUES ?s { :x } ?a :n ?v FILTER (?v >= 1) } UNION
        { VALUES ?s { :y } ?b :m ?w FILTER (?w >= 1) } }";
    let mut statements = Vec::new();
    for (profile, parts) in [(Profile::Matches, 2), (Profile::CompactMatches, 1)] {
        let wallet = [document_at(profile, "urn:r", &keys, 0, &body)];
        let wallet: Vec<_> = wallet.iter().collect();
        let mut req = cover_request(query, &keys);
        req.profile = profile;
        let plan = req.plan().unwrap();
        let rows = plan.wallet_rows(facts(&wallet), HOLDER.policy).unwrap();
        let (model, units) = Model::new(&req, &plan, &wallet, rows).unwrap();
        let mut search = Search {
            request: &req,
            holder: HOLDER,
            model,
            relevant: vec![0],
            work: 0,
            checks: 0,
            cut: false,
            recent: Vec::new(),
        };
        let target = search.admit(&units, &wallet, usize::MAX);
        assert_eq!(target.len(), 2);
        let demands = search.row_demands(&units, &target);
        let held = search.held(&[0]);
        let (seats, open) = search.available(&demands, &held).unwrap();
        let mut solver = Solver::new(&search.model, seats, &[0], Goal::Smallest);
        assert_eq!(solver.split(open.clone()).len(), parts, "{profile:?}");
        // Both profiles show the same statements, and the compact one
        // pays the tail of two proofs once.
        let (cost, _) = solver.solve(open, UNBOUNDED).unwrap();
        let ranges: Cost = search.model.ranges.iter().sum();
        let width = search.model.widths.iter().sum();
        statements.push(cost - ranges - search.model.tail(width));
    }
    assert_eq!(statements[0], statements[1]);
}

// After any part of the best assignment, the bound of the remaining places
// stays below what the best assignment still pays. Rows that each prove the
// value of one object leave two proofs of one range until the last row links
// them, so the bound must count the smaller tail of the aggregate as well.
#[test]
fn the_bound_of_the_open_places_never_exceeds_the_best_remainder() {
    let keys = [SecretKey::from_bytes(&[1; 32]).unwrap()];
    let five = "\"5\"^^<http://www.w3.org/2001/XMLSchema#integer>";
    let mut body = format!("<urn:a> <urn:n> {five} .\n<urn:b> <urn:n> {five} .\n");
    for (i, (x, y)) in [("a", "a"), ("b", "b"), ("a", "b")].into_iter().enumerate() {
        body += &format!("<urn:z{i}> <urn:x> <urn:{x}> .\n<urn:z{i}> <urn:y> <urn:{y}> .\n");
    }
    let query = "PREFIX : <urn:> SELECT ?z {
        ?z :x ?x . ?z :y ?y . ?x :n ?m . ?y :n ?m FILTER(?m >= 1) }";
    for profile in [Profile::Matches, Profile::CompactMatches] {
        let wallet = [document_at(profile, "urn:r", &keys, 0, &body)];
        let wallet: Vec<_> = wallet.iter().collect();
        let mut req = cover_request(query, &keys);
        req.profile = profile;
        let plan = req.plan().unwrap();
        let rows = plan.wallet_rows(facts(&wallet), HOLDER.policy).unwrap();
        let (model, units) = Model::new(&req, &plan, &wallet, rows).unwrap();
        let mut search = Search {
            request: &req,
            holder: HOLDER,
            model,
            relevant: vec![0],
            work: 0,
            checks: 0,
            cut: false,
            recent: Vec::new(),
        };
        let target = search.admit(&units, &wallet, usize::MAX);
        let demands = search.row_demands(&units, &target);
        let held = search.held(&[0]);
        let (seats, open) = search.available(&demands, &held).unwrap();
        let mut solver = Solver::new(&search.model, seats, &[0], Goal::Smallest);
        let (best, picks) = solver.solve(open.clone(), UNBOUNDED).unwrap();
        assert!(picks.len() >= 3, "{profile:?}");
        for subset in 0..1u32 << picks.len() {
            let mark = solver.trail.len();
            let mut paid = 0;
            for (i, &(seat, pick)) in picks.iter().enumerate() {
                if subset >> i & 1 == 1 {
                    paid += solver.assign(seat, pick);
                }
            }
            let rest: Vec<_> = open
                .iter()
                .filter(|(seat, _)| {
                    let i = picks.iter().position(|p| p.0 == *seat).unwrap();
                    subset >> i & 1 == 0
                })
                .cloned()
                .collect();
            let low: Cost = solver.split(rest).iter().map(|part| part.low).sum();
            assert!(low <= best - paid, "{profile:?} {subset:b}");
            solver.undo(mark);
        }
    }
}

// Places that share nothing but the aggregate form one part, so the bound
// must count the tail that their new proofs will add, or the search tries
// every combination of their options.
#[test]
fn the_tail_of_new_proofs_keeps_independent_places_cheap_to_search() {
    let keys = [SecretKey::from_bytes(&[1; 32]).unwrap()];
    let five = "\"5\"^^<http://www.w3.org/2001/XMLSchema#integer>";
    let rows = 16;
    let long = "m".repeat(40);
    let mut body = String::new();
    for i in 0..rows {
        body += &format!("<urn:a{i}> <urn:n> {five} .\n<urn:a{i}> <urn:{long}> {five} .\n");
    }
    let query = "PREFIX : <urn:> SELECT DISTINCT ?a { ?a ?p ?v FILTER(?v >= 1) }";
    let mut work = Vec::new();
    for profile in [Profile::Matches, Profile::CompactMatches] {
        let wallet = [document_at(profile, "urn:r", &keys, 0, &body)];
        let wallet: Vec<_> = wallet.iter().collect();
        let mut req = cover_request(query, &keys);
        req.profile = profile;
        let plan = req.plan().unwrap();
        let found = plan.wallet_rows(facts(&wallet), HOLDER.policy).unwrap();
        let (model, units) = Model::new(&req, &plan, &wallet, found).unwrap();
        let mut search = Search {
            request: &req,
            holder: HOLDER,
            model,
            relevant: vec![0],
            work: 0,
            checks: 0,
            cut: false,
            recent: Vec::new(),
        };
        let target = search.admit(&units, &wallet, usize::MAX);
        let demands = search.row_demands(&units, &target);
        let held = search.held(&[0]);
        let (seats, open) = search.available(&demands, &held).unwrap();
        assert_eq!(open.len(), rows, "{profile:?}");
        assert!(open.iter().all(|(_, options)| options.len() == 2));
        let mut solver = Solver::new(&search.model, seats, &[0], Goal::Smallest);
        let (cost, picks) = solver.solve(open, UNBOUNDED).unwrap();
        assert_eq!(picks.len(), rows);
        work.push((cost, solver.work));
    }
    // Without the tail in the bound the joined part takes thousands of
    // times the work of the separate parts.
    let (_, apart) = work[0];
    let (_, joined) = work[1];
    assert!(joined < 50 * apart, "{work:?}");
}

// A narrow range needs fewer rounds, which can pay for a longer statement.
#[test]
fn the_width_of_a_range_decides_between_witnesses() {
    let keys = [SecretKey::from_bytes(&[1; 32]).unwrap()];
    let five = "\"5\"^^<http://www.w3.org/2001/XMLSchema#integer>";
    let size = |extra: usize| {
        let long = "m".repeat(extra);
        let body = format!("<urn:a> <urn:n> {five} .\n<urn:a> <urn:{long}> {five} .\n");
        let query = format!(
            "PREFIX : <urn:> SELECT DISTINCT ?a {{
            {{ ?a :n ?v FILTER (?v >= 1) }} UNION
            {{ ?a :{long} ?v FILTER (?v >= 1 && ?v <= 5) }} }}"
        );
        let wallet = [document_at(
            Profile::CompactMatches,
            "urn:r",
            &keys,
            0,
            &body,
        )];
        let mut req = cover_request(&query, &keys);
        req.profile = Profile::CompactMatches;
        find(&req, &wallet.iter().collect::<Vec<_>>()).unwrap().2
    };
    let (narrow, wide) = (size(10), size(4000));
    let rounds = crate::aggregate::tail_bytes(64) - crate::aggregate::tail_bytes(4);
    for extra in [100, rounds - 100, rounds, rounds + 100, 2000] {
        assert_eq!(size(extra), wide.min(narrow + extra - 10), "{extra}");
    }
    assert!((rounds - 100..rounds + 100).contains(&(wide - narrow)));
}
